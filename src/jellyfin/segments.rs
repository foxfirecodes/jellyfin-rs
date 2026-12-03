use super::{Client, read};
use anyhow::Result;
use jellyfin_protocol::TICKS_PER_MS;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) enum Kind {
    Intro,
    Preview,
    Recap,
    Commercial,
    Outro,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Intro,
        Self::Preview,
        Self::Recap,
        Self::Commercial,
        Self::Outro,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Intro => "Intro",
            Self::Preview => "Preview",
            Self::Recap => "Recap",
            Self::Commercial => "Commercial",
            Self::Outro => "Outro",
        }
    }

    pub fn skip_label(self) -> &'static str {
        match self {
            Self::Intro => "Skip intro",
            Self::Preview => "Skip preview",
            Self::Recap => "Skip recap",
            Self::Commercial => "Skip commercial",
            Self::Outro => "Skip outro",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(crate) enum Action {
    None,
    AskToSkip,
    Skip,
}

impl Action {
    pub const ALL: [Self; 3] = [Self::None, Self::AskToSkip, Self::Skip];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::AskToSkip => "Ask to skip",
            Self::Skip => "Skip",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub intro: Action,
    pub preview: Action,
    pub recap: Action,
    pub commercial: Action,
    pub outro: Action,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            intro: Action::AskToSkip,
            preview: Action::None,
            recap: Action::None,
            commercial: Action::None,
            outro: Action::AskToSkip,
        }
    }
}

impl Preferences {
    pub fn action_mut(&mut self, kind: Kind) -> &mut Action {
        match kind {
            Kind::Intro => &mut self.intro,
            Kind::Preview => &mut self.preview,
            Kind::Recap => &mut self.recap,
            Kind::Commercial => &mut self.commercial,
            Kind::Outro => &mut self.outro,
        }
    }

    pub fn action(mut self, kind: Kind) -> Action {
        *self.action_mut(kind)
    }

    pub fn enabled(self) -> impl Iterator<Item = Kind> {
        Kind::ALL
            .into_iter()
            .filter(move |&kind| self.action(kind) != Action::None)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Segment {
    pub kind: Kind,
    pub start: i64,
    pub end: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireSegment {
    #[serde(rename = "Type")]
    kind: String,
    item_id: Option<String>,
    start_ticks: Option<i64>,
    end_ticks: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct QueryResult {
    items: Option<Vec<WireSegment>>,
}

impl Client {
    pub(crate) fn media_segments(
        &self,
        source: &str,
        preferences: Preferences,
    ) -> Result<Vec<Segment>> {
        let expected = Uuid::parse_str(source)?;
        let query: Vec<_> = preferences
            .enabled()
            .map(|kind| ("includeSegmentTypes", kind.label()))
            .collect();
        let result: QueryResult = read(self.get(&["MediaSegments", source]).query(&query))?;
        let mut segments: Vec<_> = result
            .items
            .unwrap_or_default()
            .into_iter()
            .filter_map(|segment| {
                (Uuid::parse_str(segment.item_id.as_deref()?).ok()? == expected).then_some(())?;
                let kind = preferences
                    .enabled()
                    .find(|kind| kind.label() == segment.kind)?;
                let (start, end) = (segment.start_ticks?, segment.end_ticks?);
                (0 <= start && start < end).then_some(Segment {
                    kind,
                    start: start / TICKS_PER_MS,
                    end: end / TICKS_PER_MS,
                })
            })
            .collect();
        segments.sort_by_key(|segment| (segment.start, segment.end));
        Ok(segments)
    }
}
