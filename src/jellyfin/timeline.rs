use super::{Client, read};
use anyhow::Result;
use jellyfin_protocol::TICKS_PER_MS;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

mod tiles;
use tiles::TileLayout;
pub(crate) use tiles::Tiles;

#[derive(Default)]
pub(crate) struct Timeline {
    #[cfg(any(not(target_os = "android"), test))]
    pub duration_ms: Option<i64>,
    pub chapters: Vec<Chapter>,
    pub tiles: Option<Tiles>,
}

#[derive(Serialize)]
pub(crate) struct Chapter {
    pub millis: i64,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TimelineDto {
    run_time_ticks: Option<i64>,
    chapters: Option<Vec<ChapterDto>>,
    trickplay: Option<HashMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChapterDto {
    start_position_ticks: i64,
    name: Option<String>,
}

impl Client {
    pub(crate) fn timeline(&self, media_source: &str) -> Result<Timeline> {
        let details: TimelineDto = read(self.get(&["Items", media_source]).query(&[
            ("userId", self.user_id.as_str()),
            ("fields", "Chapters,Trickplay"),
        ]))?;
        let tiles = details
            .trickplay
            .as_ref()
            .and_then(|sources| {
                sources.iter().find(|(id, _)| {
                    *id == media_source
                        || uuid::Uuid::parse_str(id)
                            .ok()
                            .is_some_and(|id| uuid::Uuid::parse_str(media_source).ok() == Some(id))
                })
            })
            .and_then(|(_, widths)| {
                widths
                    .as_object()?
                    .iter()
                    .filter_map(|(width, data)| {
                        let layout: TileLayout = serde_json::from_value(data.clone()).ok()?;
                        (width.parse::<u32>().ok() == Some(layout.width) && layout.valid())
                            .then_some(layout)
                    })
                    .min_by_key(|layout| layout.width)
                    .map(|layout| self.tiles(media_source, layout))
            });
        let mut timeline = Timeline::from(details);
        timeline.tiles = tiles;
        Ok(timeline)
    }
}

impl From<TimelineDto> for Timeline {
    fn from(details: TimelineDto) -> Self {
        #[cfg(any(not(target_os = "android"), test))]
        let duration_ms = details
            .run_time_ticks
            .map(|ticks| ticks / TICKS_PER_MS)
            .filter(|millis| *millis > 0);
        let mut chapter_starts: Vec<_> = details
            .chapters
            .unwrap_or_default()
            .into_iter()
            .filter(|chapter| {
                chapter.start_position_ticks >= 0
                    && details
                        .run_time_ticks
                        .is_none_or(|end| chapter.start_position_ticks < end)
            })
            .map(|chapter| (chapter.start_position_ticks / TICKS_PER_MS, chapter.name))
            .collect();
        chapter_starts.sort_by_key(|(millis, _)| *millis);
        chapter_starts.dedup_by_key(|(millis, _)| *millis);
        let chapters = chapter_starts
            .into_iter()
            .enumerate()
            .map(|(index, (millis, title))| Chapter {
                millis,
                name: title
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| format!("Chapter {}", index + 1)),
            })
            .collect();
        Self {
            #[cfg(any(not(target_os = "android"), test))]
            duration_ms,
            chapters,
            tiles: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chapter_labels_follow_valid_ordered_positions_on_the_source() {
        let dto = serde_json::from_value::<TimelineDto>(json!({
            "RunTimeTicks": 120_000_000,
            "Chapters": [
                {"StartPositionTicks": 70_010_000, "Name": "Crossing"},
                {"StartPositionTicks": -1, "Name": "Outside"},
                {"StartPositionTicks": 0, "Name": " "},
                {"StartPositionTicks": 70_010_001, "Name": "Duplicate"},
                {"StartPositionTicks": 120_000_000, "Name": "After end"}
            ]
        }))
        .unwrap();
        let timeline = Timeline::from(dto);
        assert_eq!(timeline.duration_ms, Some(12000));
        assert_eq!(
            timeline
                .chapters
                .iter()
                .map(|chapter| (chapter.millis, chapter.name.as_str()))
                .collect::<Vec<_>>(),
            [(0, "Chapter 1"), (7001, "Crossing")]
        );
    }
}
