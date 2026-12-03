use super::{
    ApiError, ApiResult, BAD_REQUEST, ExtractState, Json, NOT_FOUND, Path, Scope, State,
    StatusCode, key,
};
use crate::catalog::{IdentifyError, Kind, Library, Provider, ProviderId};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct RemoteQuery {
    item_id: Option<String>,
    search_info: SearchInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SearchInfo {
    #[serde(default)]
    name: String,
    year: Option<u16>,
    #[serde(default)]
    provider_ids: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct SearchChoice {
    provider_ids: BTreeMap<String, String>,
}

fn provider_id(ids: &BTreeMap<String, String>) -> ApiResult<Option<ProviderId>> {
    let mut identity = None;
    for (name, value) in ids {
        let Some(provider) = [Provider::Tmdb, Provider::Tvdb, Provider::AniList]
            .into_iter()
            .find(|provider| name.eq_ignore_ascii_case(provider.key()))
        else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        if identity.is_some() {
            return Err(BAD_REQUEST);
        }
        let id = value
            .trim()
            .parse()
            .ok()
            .filter(|id| *id > 0)
            .ok_or(BAD_REQUEST)?;
        identity = Some(ProviderId { provider, id });
    }
    Ok(identity)
}

fn error(error: IdentifyError) -> ApiError {
    match error {
        IdentifyError::Disabled => ApiError(StatusCode::SERVICE_UNAVAILABLE),
        IdentifyError::Missing | IdentifyError::UnknownId => NOT_FOUND,
        IdentifyError::Failed(error) => error.into(),
    }
}

pub(super) async fn external_ids(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    let item = scope.item(&id)?;
    if !item.can_identify() {
        return Err(NOT_FOUND);
    }
    let directory = if matches!(item.kind, Kind::Series) {
        "tv"
    } else {
        "movie"
    };
    let providers: Vec<_> = state
        .0
        .catalog
        .identification_providers(item)?
        .into_iter()
        .map(|provider| {
            let url = match provider {
                Provider::Tmdb => format!("https://www.themoviedb.org/{directory}/{{0}}"),
                Provider::Tvdb => "https://thetvdb.com/?tab=series&id={0}".into(),
                Provider::AniList => "https://anilist.co/anime/{0}".into(),
            };
            json!({"Name": provider.name(), "Key": provider.key(), "UrlFormatString": url})
        })
        .collect();
    Ok(Json(json!(providers)))
}

pub(super) async fn search(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(kind): Path<String>,
    Json(body): Json<RemoteQuery>,
) -> ApiResult<Json<Vec<Value>>> {
    scope.require_admin()?;
    let library = match kind.as_str() {
        "movie" => Library::Movies,
        "series" => Library::Shows,
        _ => return Err(NOT_FOUND),
    };
    let item = if let Some(id) = body
        .item_id
        .filter(|id| key(id).is_some_and(|key| !key.chars().all(|c| c == '0')))
    {
        let item = scope.item(&id)?;
        if !item.can_identify() || matches!(item.kind, Kind::Series) != (library == Library::Shows)
        {
            return Err(NOT_FOUND);
        }
        Some(item)
    } else {
        None
    };
    let name = body.search_info.name.trim();
    let id = provider_id(&body.search_info.provider_ids)?;
    if name.len() > 512 || (name.is_empty() && id.is_none()) {
        return Err(BAD_REQUEST);
    }
    state
        .0
        .catalog
        .search_identification(library, item, name, body.search_info.year, id)
        .await
        .map(Json)
        .map_err(error)
}

pub(super) async fn apply(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(choice): Json<SearchChoice>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let item = scope.item(&id)?;
    let provider_id = provider_id(&choice.provider_ids)?.ok_or(BAD_REQUEST)?;
    let replace = scope.query.flag("replaceallimages").unwrap_or(true);
    state
        .0
        .catalog
        .apply_identification(&item.id, provider_id, replace)
        .await
        .map_err(error)?;
    Ok(StatusCode::NO_CONTENT)
}
