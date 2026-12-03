use std::{fmt::Write, sync::Arc, time::Instant};

use super::{
    ApiError, ApiResult, BAD_REQUEST, NOT_FOUND, Scope, State, key, stable_id, video_item,
};
use crate::{
    files,
    remux::{HlsContainer, Plan, RemuxError, SizeLimits},
};
use axum::{
    Json,
    extract::{Path, State as ExtractState},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

pub(super) async fn own_playback_session(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Vec<Value>>> {
    let empty = || Ok(Json(Vec::new()));
    let Some(device) = scope.device_id.as_deref() else {
        return empty();
    };
    if scope.query.get("deviceid").is_some_and(|id| id != device) {
        return empty();
    }
    let server = &state.0;
    let Some(plan) = server
        .remux
        .as_ref()
        .and_then(|remux| remux.active_for_device(&scope.session.token_hash, device))
        .filter(|plan| plan.allows(scope.session.account.transcode))
    else {
        return empty();
    };
    let Ok((item, video)) = video_item(&scope, plan.item_id()) else {
        return empty();
    };
    if !scope.catalog.verify_root(item).await || plan.verify_source().await.is_err() {
        return empty();
    }
    Ok(Json(vec![json!({
        "Id": stable_id(&server.store.server_id, scope.token.as_bytes()),
        "DeviceId": device,
        "UserId": scope.session.account.id,
        "ServerId": server.store.server_id,
        "NowPlayingItem": {"Id": item.id},
        "PlayState": {"PlayMethod": "Transcode"},
        "TranscodingInfo": plan.transcoding_info(&video),
    })]))
}

pub(super) fn playlist_auth(play: &str, token: &str) -> String {
    format!("PlaySessionId={play}&ApiKey={token}")
}

fn select_output(plan: &Plan, scope: &Scope) -> ApiResult<String> {
    let mut query = String::new();
    let mut number = |key: &str, name: &str| -> ApiResult<Option<u32>> {
        scope
            .query
            .get(key)
            .map(|value| {
                let value = value.parse::<u32>().map_err(|_| BAD_REQUEST)?;
                write!(query, "&{name}={value}").expect("writing to a string");
                Ok(value)
            })
            .transpose()
    };
    let width = number("maxwidth", "MaxWidth")?;
    let height = number("maxheight", "MaxHeight")?
        .into_iter()
        .chain(number("height", "Height")?)
        .min();
    let max_framerate = scope
        .query
        .get("maxframerate")
        .map(|value| {
            let rate = value.parse::<f64>().map_err(|_| BAD_REQUEST)?;
            if !rate.is_finite() || rate <= 0.0 {
                return Err(BAD_REQUEST);
            }
            write!(query, "&MaxFramerate={rate}").expect("writing to a string");
            Ok(rate)
        })
        .transpose()?;
    if !plan.select_output(SizeLimits { width, height }, max_framerate) {
        return Err(BAD_REQUEST);
    }
    Ok(query)
}

fn playlist(body: String) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        body,
    )
        .into_response()
}

fn chosen_rendition(plan: &Arc<Plan>, scope: &Scope) -> ApiResult<Arc<Plan>> {
    match scope.query.get("rendition") {
        None => Ok(plan.clone()),
        Some("lower") => plan.lower_rendition().cloned().ok_or(NOT_FOUND),
        Some(_) => Err(NOT_FOUND),
    }
}

pub(super) async fn hls_playlist(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    kind: Playlist,
) -> ApiResult<Response> {
    let item = scope.item(&id)?;
    if !scope.catalog.verify_root(item).await {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    let play = scope
        .query
        .get("playsessionid")
        .and_then(key)
        .ok_or(NOT_FOUND)?;
    let remux = state.0.remux.as_ref().ok_or(NOT_FOUND)?;
    let plan = remux
        .find(&play, &scope.session.token_hash, &item.id)
        .filter(|plan| plan.allows(scope.session.account.transcode))
        .ok_or(NOT_FOUND)?;
    let plan = chosen_rendition(&plan, &scope)?;
    let mut auth = playlist_auth(&play, &scope.token) + &select_output(&plan, &scope)?;
    if scope.query.get("rendition") == Some("lower") {
        auth.push_str("&Rendition=lower");
    }
    match kind {
        Playlist::Master => {
            if scope.query.get("rendition").is_some() {
                return Err(NOT_FOUND);
            }
            plan.verify_source().await?;
            let bandwidth = plan
                .bandwidth()
                .filter(|rate| *rate > 0)
                .unwrap_or(2_000_000);
            let video_range = plan
                .video_range()
                .map_or_else(String::new, |range| format!(",VIDEO-RANGE={range}"));
            let codecs = plan
                .av1_codec_string()
                .map_or_else(String::new, |codecs| format!(",CODECS=\"{codecs}\""));
            let mut master =
                format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH={bandwidth}{video_range}{codecs}");
            if let Some(low) = plan.lower_rendition()
                && low.select_output(
                    SizeLimits {
                        width: None,
                        height: None,
                    },
                    None,
                )
                && let (Some((high, rate)), Some((size, _))) =
                    (plan.rendition_attributes(), low.rendition_attributes())
            {
                writeln!(
                    master,
                    ",RESOLUTION={}x{},FRAME-RATE={rate:.3}\nmain.m3u8?{auth}",
                    high.width, high.height
                )
                .expect("write master");
                let bandwidth = low.bandwidth().unwrap_or(2_000_000);
                writeln!(master, "#EXT-X-STREAM-INF:BANDWIDTH={bandwidth}{video_range},RESOLUTION={}x{},FRAME-RATE={rate:.3}\nmain.m3u8?{auth}&Rendition=lower", size.width, size.height).expect("write variant");
            } else {
                writeln!(master, "\nmain.m3u8?{auth}").expect("write master");
            }
            Ok(playlist(master))
        }
        Playlist::Media => {
            if plan.is_live() {
                let output = remux.live_output(&plan).await?;
                let manifest = output.playlist(&plan).await?;
                return Ok(playlist(live_manifest(&manifest, plan.container, &auth)));
            }
            let segments = remux.timeline(&plan).await?;
            let target = segments
                .iter()
                .map(|segment| segment.duration.ceil() as u64)
                .max()
                .unwrap_or(1);
            let version = if plan.container == HlsContainer::Fmp4 {
                7
            } else {
                6
            };
            let mut manifest = format!(
                "#EXTM3U\n#EXT-X-VERSION:{version}\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-INDEPENDENT-SEGMENTS\n"
            );
            if plan.container == HlsContainer::Fmp4 {
                writeln!(manifest, "#EXT-X-MAP:URI=\"hls1/main/-1.mp4?{auth}\"")
                    .expect("writing to a string");
            }
            let ext = plan.container.extension();
            for (ordinal, segment) in segments.iter().enumerate() {
                writeln!(
                    manifest,
                    "#EXTINF:{:.6},\nhls1/main/{ordinal}.{ext}?{auth}",
                    segment.duration
                )
                .expect("writing to a string");
            }
            manifest.push_str("#EXT-X-ENDLIST\n");
            Ok(playlist(manifest))
        }
    }
}

fn live_manifest(manifest: &str, container: HlsContainer, auth: &str) -> String {
    let mut body = String::with_capacity(manifest.len());
    let suffix = format!(".{}", container.extension());
    for line in manifest.lines() {
        if line == "#EXT-X-MAP:URI=\"init.mp4\"" {
            writeln!(body, "#EXT-X-MAP:URI=\"hls1/main/-1.mp4?{auth}\"").expect("write playlist");
        } else if let Some(number) = line
            .strip_prefix("segment-")
            .and_then(|file| file.strip_suffix(&suffix))
            && let Ok(ordinal) = number.parse::<usize>()
        {
            writeln!(body, "hls1/main/{ordinal}{suffix}?{auth}").expect("write playlist");
        } else if line.starts_with('#') {
            writeln!(body, "{line}").expect("write playlist");
        }
    }
    body
}

pub(super) enum Playlist {
    Master,
    Media,
}

pub(super) async fn master(
    state: ExtractState<State>,
    scope: Scope,
    id: Path<String>,
) -> ApiResult<Response> {
    hls_playlist(state, scope, id, Playlist::Master).await
}

pub(super) async fn main(
    state: ExtractState<State>,
    scope: Scope,
    id: Path<String>,
) -> ApiResult<Response> {
    hls_playlist(state, scope, id, Playlist::Media).await
}

pub(super) async fn media(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, file)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let item = scope.item(&id)?;
    if !scope.catalog.verify_root(item).await {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    let play = scope
        .query
        .get("playsessionid")
        .and_then(key)
        .ok_or(NOT_FOUND)?;
    let remux = state.0.remux.as_ref().ok_or(NOT_FOUND)?;
    let plan = remux
        .find(&play, &scope.session.token_hash, &item.id)
        .filter(|plan| plan.allows(scope.session.account.transcode))
        .ok_or(NOT_FOUND)?;
    let plan = chosen_rendition(&plan, &scope)?;
    select_output(&plan, &scope)?;
    if !plan.encoder_accepts_size() {
        // An effective odd height fails the upstream encoder before it can serve media.
        return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR));
    }
    if plan.is_live() {
        let output = remux.live_output(&plan).await?;
        let asset = if file == "-1.mp4" && plan.container == HlsContainer::Fmp4 {
            "init.mp4".to_owned()
        } else {
            let (ordinal, suffix) = file.split_once('.').ok_or(NOT_FOUND)?;
            let ordinal = ordinal.parse::<usize>().map_err(|_| NOT_FOUND)?;
            if suffix != plan.container.extension() {
                return Err(NOT_FOUND);
            }
            format!("segment-{ordinal}.{suffix}")
        };
        let directory = output.directory();
        let reply = files::serve(directory, directory.join(asset), method, headers).await;
        plan.verify_source().await?;
        return Ok(reply);
    }
    if file == "-1.mp4" && plan.container == HlsContainer::Fmp4 {
        let started = Instant::now();
        let result = remux.init(&plan).await;
        plan.note_delivery(started, result.as_ref().err(), None);
        let init = result?;
        return Ok((
            [
                (header::CONTENT_TYPE, "video/mp4"),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            init,
        )
            .into_response());
    }
    let ext = plan.container.extension();
    let ordinal = file
        .split_once('.')
        .filter(|(_, suffix)| *suffix == ext)
        .map(|(number, _)| number)
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or(NOT_FOUND)?;
    let started = Instant::now();
    let result = remux.segment(&plan, ordinal).await;
    plan.note_delivery(
        started,
        result.as_ref().err(),
        Some(scope.query.get("rendition") == Some("lower")),
    );
    let fragment = result?;
    let directory = fragment.directory();
    Ok(files::serve(
        directory,
        directory.join(format!("segment-0.{ext}")),
        method,
        headers,
    )
    .await)
}

pub(super) async fn stop_encoding(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> StatusCode {
    if let Some(remux) = &state.0.remux
        && let Some(play) = scope.query.get("playsessionid").and_then(key)
    {
        remux.stop(&scope.session.token_hash, Some(&play), None);
    }
    StatusCode::NO_CONTENT
}

impl From<RemuxError> for ApiError {
    fn from(error: RemuxError) -> Self {
        match error {
            RemuxError::Busy => Self(StatusCode::SERVICE_UNAVAILABLE),
            RemuxError::SourceChanged => Self(StatusCode::CONFLICT),
            RemuxError::Cancelled | RemuxError::NoSuchSegment => NOT_FOUND,
            RemuxError::Failed(error) => {
                eprintln!("{error:#}");
                Self(StatusCode::BAD_GATEWAY)
            }
        }
    }
}
