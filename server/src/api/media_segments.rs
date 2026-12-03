use super::{ApiResult, BAD_REQUEST, Json, Path, Scope, library::page, stable_id};
use serde_json::{Value, json};

pub(super) async fn get(scope: Scope, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let item = scope.item(&id)?;
    let selected = scope
        .query
        .list("includesegmenttypes")
        .map(segment_filter)
        .collect::<Option<Vec<_>>>()
        .ok_or(BAD_REQUEST)?;
    if item.segments.is_empty() {
        return Ok(page([], 0, 0));
    }
    let video = item.video();
    let Some(file) = video.as_ref().and_then(|video| video.source.file()) else {
        return Ok(page([], 0, 0));
    };
    if !scope.catalog.verify_root(item).await || !file.is_current().await {
        return Ok(page([], 0, 0));
    }
    let matches = |kind| selected.is_empty() || selected.contains(&kind);
    let items: Vec<_> = item
        .segments
        .iter()
        .filter_map(|segment| {
            let kind = segment.kind.name();
            matches(kind).then(|| {
                let key = format!("{kind}:{}:{}", segment.start_ticks, segment.end_ticks);
                json!({
                    "Id": stable_id(&item.id, key.as_bytes()),
                    "ItemId": item.id,
                    "Type": kind,
                    "StartTicks": segment.start_ticks,
                    "EndTicks": segment.end_ticks,
                })
            })
        })
        .collect();
    let count = items.len();
    Ok(page(items, count, 0))
}

fn segment_filter(value: &str) -> Option<&'static str> {
    [
        "Unknown",
        "Commercial",
        "Preview",
        "Recap",
        "Outro",
        "Intro",
    ]
    .iter()
    .enumerate()
    .find_map(|(index, kind)| {
        (value.eq_ignore_ascii_case(kind) || value.parse::<usize>().ok() == Some(index))
            .then_some(*kind)
    })
}
