use crate::{
    jellyfin::{
        Client, Stream,
        segments::{Action, Preferences, Segment},
    },
    job::Job,
};
use eframe::egui;

#[derive(Default)]
pub(super) struct PlaybackSegments {
    loading: Option<Job<Vec<Segment>>>,
    ranges: Vec<Segment>,
    cursor: Cursor,
}

#[derive(Default)]
struct Cursor {
    previous: Option<i64>,
    active: Option<Segment>,
    prompt: Option<Segment>,
}

#[derive(Default)]
pub(super) struct Changes {
    pub automatic: Option<Segment>,
    #[cfg(target_os = "android")]
    pub prompt_changed: bool,
}

impl PlaybackSegments {
    pub fn new(
        ctx: &egui::Context,
        client: &Client,
        stream: &Stream,
        preferences: Preferences,
    ) -> Self {
        let loading = (stream.has_segments
            && preferences.enabled().next().is_some()
            && matches!(stream.url.scheme(), "http" | "https"))
        .then(|| {
            let (client, source) = (client.clone(), stream.source.media_source_id.clone());
            Job::start(ctx, move || client.media_segments(&source, preferences))
        });
        Self {
            loading,
            ..Self::default()
        }
    }

    pub fn update(&mut self, position: i64, preferences: Preferences) -> Changes {
        if let Some(result) = self.loading.as_ref().and_then(Job::take) {
            self.loading = None;
            self.ranges = result.unwrap_or_default();
        }
        self.cursor.sample(&self.ranges, position, preferences)
    }

    pub fn prompt(&self) -> Option<Segment> {
        self.cursor.prompt
    }
}

impl Cursor {
    fn sample(&mut self, segments: &[Segment], position: i64, preferences: Preferences) -> Changes {
        if segments.is_empty() {
            return Changes::default();
        }
        let previous = self.previous.replace(position);
        let current = segments
            .iter()
            .copied()
            .find(|s| s.start <= position && position < s.end);
        let entering = self.active != current;
        self.active = current;
        let prompt = current.filter(|s| {
            preferences.action(s.kind) == Action::AskToSkip
                && s.end - s.start >= 3_000
                && s.end - position > 1_000
        });
        #[cfg(target_os = "android")]
        let prompt_changed = prompt != self.prompt;
        self.prompt = prompt;
        let automatic = current.filter(|s| {
            entering
                && preferences.action(s.kind) == Action::Skip
                && s.end - s.start >= 1_000
                && previous.is_none_or(|before| before <= s.start)
        });
        Changes {
            automatic,
            #[cfg(target_os = "android")]
            prompt_changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::segments::Kind;

    #[test]
    fn automatic_skip_fires_once_on_entry_and_leaves_an_explicit_rewind_alone() {
        let intro = Segment {
            kind: Kind::Intro,
            start: 0,
            end: 9000,
        };
        let prefs = Preferences {
            intro: Action::Skip,
            ..Default::default()
        };
        let mut cursor = Cursor::default();
        assert_eq!(cursor.sample(&[intro], 100, prefs).automatic, Some(intro));
        assert_eq!(cursor.sample(&[intro], 120, prefs).automatic, None);
        cursor.sample(&[intro], 9000, prefs);
        assert_eq!(cursor.sample(&[intro], 1000, prefs).automatic, None);
    }

    #[test]
    fn offers_prompt_inside_the_window_until_skip_would_save_one_second_or_less() {
        let intro = Segment {
            kind: Kind::Intro,
            start: 100,
            end: 9000,
        };
        let mut cursor = Cursor::default();
        for (position, expected) in [
            (0, None),
            (100, Some(intro)),
            (7999, Some(intro)),
            (8000, None),
            (9000, None),
            (1000, Some(intro)),
        ] {
            cursor.sample(&[intro], position, Preferences::default());
            assert_eq!(cursor.prompt, expected, "position {position}");
        }
    }
}
