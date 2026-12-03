use super::{Client, home::ItemImage, read, send};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Url;
use serde::Deserialize;
use serde_json::json;
use std::{io::Read, time::Duration};

pub const MAX_ASSET_BYTES: usize = 20 * 1024 * 1024;
#[cfg(not(target_os = "android"))]
pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];
pub const SUBTITLE_EXTENSIONS: &[&str] = &["sub", "srt", "vtt", "ass", "ssa", "mks"];
pub const IMAGE_TYPES: &[&str] = &[
    "Primary", "Backdrop", "Banner", "Thumb", "Logo", "Art", "Disc", "Box", "BoxRear", "Menu",
];

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ImageProvider {
    pub name: String,
    pub supported_images: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteImages {
    pub total_record_count: usize,
    #[serde(default)]
    pub images: Vec<RemoteImage>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteImage {
    pub url: String,
    pub thumbnail_url: Option<String>,
    pub provider_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Culture {
    pub display_name: String,
    #[serde(rename = "ThreeLetterISOLanguageName")]
    pub code: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RemoteSubtitle {
    pub id: String,
    pub name: String,
    pub provider_name: String,
    pub format: Option<String>,
    pub is_hash_match: Option<bool>,
    pub forced: Option<bool>,
    pub hearing_impaired: Option<bool>,
    pub author: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SubtitleManagement {
    pub upload_formats: Vec<String>,
    pub can_search: bool,
}

impl Client {
    pub fn image_providers(&self, id: &str) -> Result<Vec<ImageProvider>> {
        read(self.get(&["Items", id, "RemoteImages", "Providers"]))
    }

    pub fn search_images(
        &self,
        id: &str,
        kind: &str,
        provider: &str,
        all_languages: bool,
        offset: usize,
        limit: usize,
    ) -> Result<RemoteImages> {
        read(self.get(&["Items", id, "RemoteImages"]).query(&[
            ("type", kind),
            ("providerName", provider),
            (
                "includeAllLanguages",
                if all_languages { "true" } else { "false" },
            ),
            ("startIndex", &offset.to_string()),
            ("limit", &limit.to_string()),
        ]))
    }

    pub fn existing_image_preview(&self, id: &str, image: &ItemImage) -> Result<Vec<u8>> {
        let index = image.image_index.map(|index| index.to_string());
        let mut route = vec!["Items", id, "Images", &image.image_type];
        route.extend(index.as_deref());
        read_preview(send(
            self.get(&route)
                .query(&[("maxWidth", "256"), ("format", "Jpg")]),
        )?)
    }

    pub fn remote_image_preview(&self, url: &str) -> Result<Vec<u8>> {
        let url = Url::parse(url).context("Invalid artwork preview URL")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none(),
            "Invalid artwork preview URL"
        );
        // Provider URLs are external. Never attach the Jellyfin authorization header.
        read_preview(send(self.http.get(url).timeout(Duration::from_secs(8)))?)
    }

    pub fn download_item_image(&self, id: &str, kind: &str, image: &RemoteImage) -> Result<()> {
        send(
            self.post(&["Items", id, "RemoteImages", "Download"], &json!({}))
                .query(&[("type", kind), ("imageUrl", image.url.as_str())]),
        )?;
        Ok(())
    }

    pub fn upload_item_image(&self, id: &str, kind: &str, bytes: &[u8]) -> Result<()> {
        let format = image::guess_format(bytes).context("Select a supported image file")?;
        ensure!(
            matches!(
                format,
                image::ImageFormat::Jpeg
                    | image::ImageFormat::Png
                    | image::ImageFormat::WebP
                    | image::ImageFormat::Gif
                    | image::ImageFormat::Bmp
            ),
            "Select a JPEG, PNG, WebP, GIF, or BMP image"
        );
        send(
            self.http
                .post(self.url(&["Items", id, "Images", kind]))
                .header(reqwest::header::AUTHORIZATION, &self.authorization)
                .header(reqwest::header::CONTENT_TYPE, format.to_mime_type())
                .body(STANDARD.encode(bytes)),
        )?;
        Ok(())
    }

    pub fn reorder_item_image(&self, id: &str, image: &ItemImage, target: i32) -> Result<()> {
        let index = image.image_index.context("This image has no position")?;
        ensure!(
            self.item_images(id)?.contains(image),
            "The image changed on the server. Reload the editor."
        );
        send(
            self.post(
                &[
                    "Items",
                    id,
                    "Images",
                    &image.image_type,
                    &index.to_string(),
                    "Index",
                ],
                &json!({}),
            )
            .query(&[("newIndex", target)]),
        )?;
        Ok(())
    }

    pub fn subtitle_languages(&self) -> Result<Vec<Culture>> {
        let mut languages: Vec<Culture> = read(self.get(&["Localization", "Cultures"]))?;
        languages.retain(|language| !language.code.is_empty());
        languages.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        Ok(languages)
    }

    pub fn search_subtitles(
        &self,
        id: &str,
        language: &str,
        perfect: bool,
    ) -> Result<Vec<RemoteSubtitle>> {
        read(
            self.get(&["Items", id, "RemoteSearch", "Subtitles", language])
                .query(&[("isPerfectMatch", perfect)]),
        )
    }

    pub fn download_subtitle(&self, id: &str, subtitle: &str) -> Result<()> {
        self.add_subtitle(
            id,
            self.post(
                &["Items", id, "RemoteSearch", "Subtitles", subtitle],
                &json!({}),
            )
            .timeout(Duration::from_secs(35)),
        )
    }

    fn add_subtitle(&self, id: &str, request: reqwest::blocking::RequestBuilder) -> Result<()> {
        let count = |item: super::Item| {
            item.media_streams
                .unwrap_or_default()
                .into_iter()
                .filter(|track| track.kind == "Subtitle" && track.is_external == Some(true))
                .count()
        };
        let details = self.item_details(id)?;
        if details.subtitle_management.is_some() {
            send(request)?;
            return Ok(());
        }
        let before = count(details);
        send(request)?;
        // Jellyfin queues the stream refresh after saves and can return 204 when a provider fails.
        for _ in 0..12 {
            if count(self.item_details(id)?) > before {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        anyhow::bail!(
            "Jellyfin did not report a new subtitle. Reload the editor before trying again."
        )
    }

    pub fn upload_subtitle(
        &self,
        id: &str,
        format: &str,
        language: &str,
        forced: bool,
        hearing_impaired: bool,
        bytes: &[u8],
    ) -> Result<()> {
        ensure!(
            SUBTITLE_EXTENSIONS.contains(&format),
            "Select a supported subtitle file"
        );
        self.add_subtitle(
            id,
            self.post(
                &["Videos", id, "Subtitles"],
                &json!({
                    "Data": STANDARD.encode(bytes), "Format": format, "Language": language,
                    "IsForced": forced, "IsHearingImpaired": hearing_impaired,
                }),
            ),
        )
    }
}

fn read_preview(response: reqwest::blocking::Response) -> Result<Vec<u8>> {
    const LIMIT: u64 = 5 * 1024 * 1024;
    let mut bytes = Vec::new();
    response.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "Image preview is too large");
    Ok(bytes)
}
