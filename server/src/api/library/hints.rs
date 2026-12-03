use super::{Catalog, Item, Kind, check_query_user, matching, search_text};
use crate::api::{ApiResult, BAD_REQUEST, Scope, State};
use axum::{Json, extract::State as ExtractState};
use serde_json::{Value, json};

pub(in crate::api) async fn search_hints(
    ExtractState(state): ExtractState<State>,
    mut scope: Scope,
) -> ApiResult<Json<Value>> {
    check_query_user(&scope)?;
    let query = &scope.query;
    let term = query
        .get("searchterm")
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 1024)
        .ok_or(BAD_REQUEST)?;
    let term = search_text(term);
    let start = query.number("startindex").unwrap_or(0);
    let limit = query.number("limit").unwrap_or(100).min(100);
    // These flags describe program attributes on stock. Local videos and show folders have no such attributes.
    let scope_has_hints = query.flag("includemedia") != Some(false)
        && query.flag("isseries") != Some(true)
        && (query.flag("ismovie") != Some(true)
            || query.get("includeitemtypes").is_none()
            || query.list("includeitemtypes").any(|kind| {
                kind.eq_ignore_ascii_case("Movie") || kind.eq_ignore_ascii_case("Trailer")
            }));
    scope.query.0.remove("searchterm");
    let history = state.0.store.watch(&scope.session.account.id)?;
    let mut results: Vec<_> = matching(&scope, &history, true)?
        .into_iter()
        .filter(|item| {
            scope_has_hints
                && !term.is_empty()
                && matches!(item.kind, Kind::Movie(_) | Kind::Series | Kind::Episode(..))
        })
        .filter_map(|item| rank(item, &term).map(|score| (std::cmp::Reverse(score), item)))
        .collect();
    results.sort_unstable_by(|(left, a), (right, b)| left.cmp(right).then_with(|| a.id.cmp(&b.id)));
    let total = results.len();
    let hints: Vec<_> = results
        .into_iter()
        .skip(start)
        .take(limit)
        .map(|(_, item)| hint(&scope.catalog, item))
        .collect();
    Ok(Json(
        json!({"SearchHints": hints, "TotalRecordCount": total}),
    ))
}

fn rank(item: &Item, term: &str) -> Option<u8> {
    let title = search_text(item.display_name());
    if title == term {
        Some(4)
    } else if title.starts_with(term) {
        Some(3)
    } else if title
        .match_indices(term)
        .any(|(index, _)| title[..index].ends_with(' '))
    {
        Some(2)
    } else if title.contains(term) || search_text(item.sort_title()).contains(term) {
        Some(1)
    } else {
        None
    }
}

fn hint(catalog: &Catalog, item: &Item) -> Value {
    let season = matches!(item.kind, Kind::Episode(..))
        .then(|| catalog.parent(item))
        .flatten();
    let series = season.and_then(|season| catalog.parent(season));
    let backdrop = [Some(item), series]
        .into_iter()
        .flatten()
        .find_map(|owner| owner.backdrops().first().map(|art| (&owner.id, &art.tag)));
    let thumb = [Some(item), series]
        .into_iter()
        .flatten()
        .find_map(|owner| owner.thumb.as_ref().map(|art| (&owner.id, &art.tag)));
    json!({
        "Name": item.display_name(), "Id": item.id, "ItemId": item.id,
        "Type": item.kind.name(), "IsFolder": !item.is_video(),
        "MediaType": if item.is_video() { "Video" } else { "Unknown" },
        "ProductionYear": item.production_year(),
        "IndexNumber": item.kind.index(), "ParentIndexNumber": season.and_then(|season| season.kind.index()),
        "Series": series.map(Item::display_name),
        "RunTimeTicks": item.video().and_then(|video| video.duration_ticks()),
        "PrimaryImageTag": item.primary().map(|art| &art.tag),
        "PrimaryImageAspectRatio": item.primary().map(|art| art.aspect_ratio),
        "BackdropImageItemId": backdrop.map(|(owner, _)| owner),
        "BackdropImageTag": backdrop.map(|(_, tag)| tag),
        "ThumbImageItemId": thumb.map(|(owner, _)| owner),
        "ThumbImageTag": thumb.map(|(_, tag)| tag),
    })
}
