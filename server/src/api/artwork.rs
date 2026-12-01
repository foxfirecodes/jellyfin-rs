use super::{ApiError, ApiResult, Options};
use crate::{files::Source, store::stable_id};
use axum::{
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use image::{
    DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits,
    codecs::jpeg::JpegEncoder, imageops::FilterType,
};
use std::io::{BufReader, Cursor};
use tokio::sync::OwnedSemaphorePermit;

const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SOURCE_SIDE: u32 = 8192;
const MAX_SOURCE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;

pub(super) struct Resize {
    max_width: Option<u32>,
    fill_width: Option<u32>,
    fill_height: Option<u32>,
    quality: u8,
    webp: bool,
}

impl Resize {
    pub(super) fn from_query(
        query: &Options,
        headers: &HeaderMap,
        primary: bool,
    ) -> ApiResult<Option<Self>> {
        let parse = |value: &str| {
            value
                .trim()
                .parse::<i32>()
                .map_err(|_| ApiError(StatusCode::BAD_REQUEST))
        };
        let fill_axis = |key| {
            query
                .get(key)
                .map(|value| {
                    u32::try_from(parse(value)?).map_err(|_| ApiError(StatusCode::BAD_REQUEST))
                })
                .transpose()
        };
        let (fill_width, fill_height) = if primary {
            (fill_axis("fillwidth")?, fill_axis("fillheight")?)
        } else {
            (None, None)
        };
        if !query.0.contains_key("maxwidth") && fill_width.is_none() && fill_height.is_none() {
            return Ok(None);
        }
        let max_width = query
            .get("maxwidth")
            .filter(|value| !value.trim().is_empty())
            .map(parse)
            .transpose()?
            .and_then(|width| u32::try_from(width).ok())
            .filter(|width| *width > 0);
        let quality = query
            .get("quality")
            .map(parse)
            .transpose()?
            .unwrap_or(100)
            .clamp(1, 100) as u8;
        let webp = headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|entry| {
                let mut parts = entry.split(';').map(str::trim);
                parts
                    .next()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("image/webp"))
                    && !parts.any(|option| {
                        option
                            .strip_prefix("q=")
                            .and_then(|value| value.parse::<f32>().ok())
                            == Some(0.0)
                    })
            });
        Ok(Some(Self {
            max_width,
            fill_width,
            fill_height,
            quality,
            webp,
        }))
    }

    fn dimensions(&self, width: u32, height: u32) -> (u32, u32) {
        let (mut target_width, mut target_height) = fill_dimensions(
            width,
            height,
            self.fill_width.unwrap_or_default(),
            self.fill_height.unwrap_or_default(),
        );
        if let Some(max_width) = self.max_width {
            target_width = target_width.min(max_width);
            target_height = ((f64::from(height) * f64::from(target_width) / f64::from(width))
                .round_ties_even() as u32)
                .max(1);
        }
        (target_width, target_height)
    }

    fn can_pass_through(&self, width: u32, height: u32) -> bool {
        self.quality >= 90
            && self.max_width.is_none_or(|limit| limit >= width)
            && self.fill_width.is_none_or(|minimum| minimum >= width)
            && self.fill_height.is_none_or(|minimum| minimum >= height)
    }
}

fn fill_dimensions(width: u32, height: u32, fill_width: u32, fill_height: u32) -> (u32, u32) {
    if fill_width >= width || fill_height >= height || (fill_width == 0 && fill_height == 0) {
        return (width, height);
    }
    let width_scale = u64::from(fill_width) * u64::from(height);
    let height_scale = u64::from(fill_height) * u64::from(width);
    if width_scale >= height_scale {
        (fill_width, width_scale.div_ceil(u64::from(width)) as u32)
    } else {
        (height_scale.div_ceil(u64::from(height)) as u32, fill_height)
    }
}

enum Rendition {
    Original,
    NotModified(String),
    Encoded {
        tag: String,
        mime: &'static str,
        bytes: Vec<u8>,
    },
}

pub(super) async fn serve(
    source: Source,
    tag: String,
    method: Method,
    headers: HeaderMap,
    resize: Option<(Resize, OwnedSemaphorePermit)>,
) -> ApiResult<Response> {
    let rendition = match resize {
        Some((resize, permit)) => {
            let input = source.clone();
            let source_tag = tag.clone();
            let validators = headers.clone();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                render(&input, &source_tag, &validators, resize)
            })
            .await
            .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR))??
        }
        None => Rendition::Original,
    };

    if !source.is_current().await {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    let (mut response, etag) = match rendition {
        Rendition::Original => {
            let etag = quote(&tag);
            let response = if matches_validator(&headers, &etag) {
                StatusCode::NOT_MODIFIED.into_response()
            } else {
                source.serve(method, headers).await
            };
            (response, etag)
        }
        Rendition::NotModified(etag) => (StatusCode::NOT_MODIFIED.into_response(), etag),
        Rendition::Encoded { tag, mime, bytes } => {
            let response = ([(header::CONTENT_TYPE, mime)], bytes).into_response();
            (response, tag)
        }
    };
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        let headers = response.headers_mut();
        headers.insert(header::ETAG, etag.parse().expect("hexadecimal image tag"));
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-cache"),
        );
        headers.append(header::VARY, HeaderValue::from_static("Accept"));
    }
    Ok(response)
}

fn render(source: &Source, tag: &str, headers: &HeaderMap, resize: Resize) -> ApiResult<Rendition> {
    if source.size() > MAX_SOURCE_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let file = source
        .open_file()
        .map_err(|_| ApiError(StatusCode::CONFLICT))?;
    let mut reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY))?;
    let input_format = reader.format();
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY));
    }
    if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE));
    }
    if resize.can_pass_through(width, height) {
        return Ok(Rendition::Original);
    }
    let (target_width, target_height) = resize.dimensions(width, height);
    let format = if resize.webp {
        ImageFormat::WebP
    } else if input_format == Some(ImageFormat::Jpeg) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    };
    // Lossless WebP and PNG encoders have no quality setting.
    let quality = (format == ImageFormat::Jpeg).then_some(resize.quality);
    let variant = format!("artwork-v1:{target_width}x{target_height}:{format:?}:{quality:?}");
    let etag = quote(&stable_id(tag, variant.as_bytes()));
    if matches_validator(headers, &etag) {
        return Ok(Rendition::NotModified(etag));
    }

    limits
        .reserve(decoder.total_bytes())
        .map_err(decode_error)?;
    decoder.set_limits(limits).map_err(decode_error)?;
    let decoded = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    let resized = if (target_width, target_height) == (width, height) {
        decoded
    } else {
        decoded.resize_exact(target_width, target_height, FilterType::Triangle)
    };
    let mut bytes = Vec::new();
    match quality {
        Some(quality) => {
            resized.write_with_encoder(JpegEncoder::new_with_quality(&mut bytes, quality))
        }
        None => resized.write_to(&mut Cursor::new(&mut bytes), format),
    }
    .map_err(decode_error)?;
    Ok(Rendition::Encoded {
        tag: etag,
        mime: format.to_mime_type(),
        bytes,
    })
}

fn decode_error(error: ImageError) -> ApiError {
    if matches!(error, ImageError::Limits(_)) {
        ApiError(StatusCode::PAYLOAD_TOO_LARGE)
    } else {
        ApiError(StatusCode::UNPROCESSABLE_ENTITY)
    }
}

fn quote(tag: &str) -> String {
    format!("\"{tag}\"")
}

fn matches_validator(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(',').map(str::trim))
        .any(|value| value == "*" || value.strip_prefix("W/").unwrap_or(value) == etag)
}
