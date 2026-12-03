use super::{ApiResult, ExtractState, Item, Json, Kind, Path, Scope, State, dto, page};
use crate::catalog::{CreditKind, Provider};
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::HashSet};

pub(super) fn provider_links(item: &Item, data: &mut Value) {
    let local = item.local_provider_links();
    let online = item.additional_provider_id();
    let mut links = Vec::new();
    if online.is_some_and(|identity| identity.provider == Provider::Tvdb) {
        links.push(link("Metadata provided by TheTVDB", "https://thetvdb.com/"));
    }
    if let Some(kind) = match item.kind {
        Kind::Movie(_) => Some("movie"),
        Kind::Series => Some("tv"),
        _ => None,
    } {
        if let Some(id) = item.tmdb_id().or(local.tmdb) {
            data["ProviderIds"]["Tmdb"] = json!(id.to_string());
            links.push(link(
                "TMDB",
                format!("https://www.themoviedb.org/{kind}/{id}"),
            ));
        }
        if let Some(id) = &local.imdb {
            data["ProviderIds"]["Imdb"] = json!(id);
            links.push(link("IMDb", format!("https://www.imdb.com/title/{id}")));
        }
    }
    if matches!(item.kind, Kind::Series)
        && let Some(id) = online
            .filter(|identity| identity.provider == Provider::Tvdb)
            .map(|identity| identity.id)
            .or(local.tvdb)
    {
        data["ProviderIds"]["Tvdb"] = json!(id.to_string());
        links.push(link(
            "TheTVDB",
            format!("https://thetvdb.com/dereferrer/series/{id}"),
        ));
    }
    if !links.is_empty() {
        data["ExternalUrls"] = json!(links);
    }
}

fn link(name: &str, url: impl AsRef<str>) -> Value {
    json!({"Name": name, "Url": url.as_ref()})
}

pub(in crate::api) async fn similar(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let item = scope.item(&id)?;
    let movie = matches!(item.kind, Kind::Movie(_));
    if !movie && !matches!(item.kind, Kind::Series) {
        return Ok(page([], 0, 0));
    }
    let genres = item
        .genres()
        .iter()
        .map(|genre| super::browse_name(genre))
        .collect::<HashSet<_>>();
    let people = |item: &Item, kind| {
        item.credits()
            .iter()
            .filter(|credit| credit.kind == kind)
            .map(|credit| super::person_id(&credit.name))
            .collect::<HashSet<_>>()
    };
    let actors = people(item, CreditKind::Actor);
    let directors = people(item, CreditKind::Director);
    if genres.is_empty() && (!movie || actors.is_empty() && directors.is_empty()) {
        return Ok(page([], 0, 0));
    }
    let mut ranked = scope
        .visible_items()
        .filter(|candidate| {
            candidate.watch_id() != item.watch_id()
                && if movie {
                    matches!(candidate.kind, Kind::Movie(_))
                } else {
                    matches!(candidate.kind, Kind::Series)
                }
        })
        .filter_map(|candidate| {
            let other_genres = candidate
                .genres()
                .iter()
                .map(|genre| super::browse_name(genre))
                .collect::<HashSet<_>>();
            let mut score = 10 * genres.intersection(&other_genres).count();
            if movie {
                score += 15
                    * people(candidate, CreditKind::Actor)
                        .intersection(&actors)
                        .count();
                score += 50
                    * people(candidate, CreditKind::Director)
                        .intersection(&directors)
                        .count();
            }
            (score > 0).then(|| {
                (
                    Reverse(score),
                    super::browse_name(candidate.sort_title()),
                    candidate,
                )
            })
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        (&left.0, &left.1, &left.2.id).cmp(&(&right.0, &right.1, &right.2.id))
    });
    ranked.truncate(scope.query.number("limit").unwrap_or(12).min(100));
    let history = state.0.store.watch(&scope.session.account.id)?;
    Ok(page(
        ranked.iter().map(|(_, _, candidate)| {
            dto(
                &scope.catalog,
                &state.0.store.server_id,
                candidate,
                &history,
                None,
                scope.session.account.download,
            )
        }),
        ranked.len(),
        0,
    ))
}
