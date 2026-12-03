use super::{
    ApiError, ApiResult, BAD_REQUEST, ExtractState, Json, NOT_FOUND, Path, Scope, State, StatusCode,
};
use crate::{
    catalog::{Item, Kind, MAX_SUBTITLE_BYTES, SubtitleUpload, language_codes},
    files::Source,
    open_subtitles::{Match, Search},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;

pub(super) const MAX_UPLOAD_JSON: usize = (MAX_SUBTITLE_BYTES as usize).div_ceil(3) * 4 + 16 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Upload {
    data: String,
    format: String,
    language: String,
    #[serde(default)]
    is_forced: bool,
    #[serde(default)]
    is_hearing_impaired: bool,
}

async fn local_video<'a>(scope: &'a Scope, id: &str) -> ApiResult<(&'a Item, Source)> {
    scope.require_admin()?;
    let (item, video) = super::video_item(scope, id)?;
    let source = video.source.file().ok_or(NOT_FOUND)?.clone();
    if !scope.catalog.verify_root(item).await {
        return Err(NOT_FOUND);
    }
    Ok((item, source))
}

pub(super) async fn upload(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(body): Json<Upload>,
) -> ApiResult<StatusCode> {
    let (item, source) = local_video(&scope, &id).await?;
    if !body.format.eq_ignore_ascii_case("srt") {
        return Err(ApiError(StatusCode::UNSUPPORTED_MEDIA_TYPE));
    }
    let bytes = STANDARD.decode(body.data).map_err(|_| BAD_REQUEST)?;
    if bytes.len() as u64 > MAX_SUBTITLE_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let upload = SubtitleUpload::new(
        bytes,
        &body.language,
        body.is_forced,
        body.is_hearing_impaired,
    )
    .map_err(|_| BAD_REQUEST)?;
    save(&state, item, &source, upload).await
}

pub(super) async fn remove(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, index)): Path<(String, i32)>,
) -> ApiResult<StatusCode> {
    let (item, _) = local_video(&scope, &id).await?;
    if !state
        .0
        .catalog
        .remove_managed_subtitle(&item.id, index)
        .await?
    {
        return Err(NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn search(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, language)): Path<(String, String)>,
) -> ApiResult<Json<Vec<Match>>> {
    let (item, source) = local_video(&scope, &id).await?;
    let (language, short_language) = language_codes(&language).ok_or(BAD_REQUEST)?;
    let Some(provider) = &state.0.open_subtitles else {
        return Ok(Json(Vec::new()));
    };
    let (title, episode) = match item.kind {
        Kind::Movie(_) => (item.display_name(), None),
        Kind::Episode(_, _) => {
            let season = scope.catalog.parent(item).ok_or(NOT_FOUND)?;
            let series = scope.catalog.parent(season).ok_or(NOT_FOUND)?;
            let (Some(season), Some(episode)) = (season.kind.index(), item.kind.index()) else {
                return Ok(Json(Vec::new()));
            };
            (series.display_name(), Some((season, episode)))
        }
        _ => return Err(NOT_FOUND),
    };
    let results = provider
        .search(
            &item.id,
            source,
            Search {
                title,
                year: item.production_year(),
                tmdb: item.tmdb_id(),
                episode,
                language,
                short_language,
                perfect: scope.query.flag("isperfectmatch").unwrap_or(false),
            },
        )
        .await
        .map_err(|_| ApiError(StatusCode::BAD_GATEWAY))?;
    Ok(Json(results))
}

pub(super) async fn download(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, offer)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let (item, source) = local_video(&scope, &id).await?;
    let provider = state
        .0
        .open_subtitles
        .as_ref()
        .ok_or(ApiError(StatusCode::SERVICE_UNAVAILABLE))?;
    if !source.is_current().await {
        return Err(NOT_FOUND);
    }
    let upload = provider
        .download(&item.id, &source, &offer)
        .await
        .map_err(|_| ApiError(StatusCode::BAD_GATEWAY))?
        .ok_or(NOT_FOUND)?;
    save(&state, item, &source, upload).await
}

async fn save(
    state: &State,
    item: &Item,
    source: &Source,
    upload: SubtitleUpload,
) -> ApiResult<StatusCode> {
    if !state
        .0
        .catalog
        .add_managed_subtitle(&item.id, source, upload)
        .await?
    {
        return Err(NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}
