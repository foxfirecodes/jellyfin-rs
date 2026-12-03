use super::{Catalog, Item, Kind, json};
use crate::catalog::{cultures, language_codes};
use std::collections::{BTreeSet, HashMap, HashSet};

fn language(code: Option<&str>) -> &str {
    let code = code
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .unwrap_or("und");
    language_codes(code).map_or(code, |(canonical, _)| canonical)
}

pub(super) fn requested<'a>(query: &'a super::super::Options, key: &str) -> HashSet<&'a str> {
    query
        .list(key)
        .filter(|code| !code.is_empty())
        .map(|code| language(Some(code)))
        .collect()
}

fn sources<'a>(catalog: &'a Catalog, item: &'a Item) -> impl Iterator<Item = &'a Item> {
    std::iter::once(item)
        .filter(|item| item.is_video())
        .flat_map(|item| catalog.movie_versions(item))
        .chain(
            std::iter::once(item)
                .filter(|item| matches!(item.kind, Kind::Series))
                .flat_map(|series| catalog.episodes(series)),
        )
        .chain(
            std::iter::once(item)
                .filter(|item| matches!(item.kind, Kind::Season(_)))
                .flat_map(|season| catalog.children(&season.id)),
        )
}

fn visit_languages(
    catalog: &Catalog,
    item: &Item,
    kind: &str,
    mut visit: impl FnMut(&str) -> bool,
) -> bool {
    sources(catalog, item).any(|source| {
        source.video().is_some_and(|video| {
            video
                .tracks
                .iter()
                .filter(|track| track.codec_type == kind)
                .any(|track| visit(language(track.language())))
        }) || (kind == "subtitle"
            && source
                .external_subtitles()
                .any(|(_, track)| visit(language(track.language.as_deref()))))
    })
}

pub(super) fn matches(catalog: &Catalog, item: &Item, kind: &str, chosen: &HashSet<&str>) -> bool {
    chosen.is_empty()
        || visit_languages(catalog, item, kind, |code| {
            chosen.contains(code) || chosen.iter().any(|value| value.eq_ignore_ascii_case(code))
        })
}

pub(super) fn options(catalog: &Catalog, items: &[&Item], kind: &str) -> serde_json::Value {
    let mut values = BTreeSet::new();
    for item in items {
        visit_languages(catalog, item, kind, |code| {
            values.insert(code.to_owned());
            false
        });
    }
    let labels: HashMap<_, _> = cultures()
        .into_iter()
        .filter_map(|record| {
            Some((
                record["ThreeLetterISOLanguageName"].as_str()?.to_owned(),
                record["DisplayName"].as_str()?.to_owned(),
            ))
        })
        .collect();
    let mut pairs: Vec<_> = values
        .into_iter()
        .map(|code| {
            let label = labels
                .get(&code)
                .map_or_else(|| code.clone(), |name| format!("{name} ({code})"));
            (label, code)
        })
        .collect();
    pairs.sort_unstable();
    json!(
        pairs
            .into_iter()
            .map(|(name, value)| json!({"Name": name, "Value": value}))
            .collect::<Vec<_>>()
    )
}
