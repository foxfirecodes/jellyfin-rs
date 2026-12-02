use crate::{
    files::Source,
    store::{PlaybackPreferences, SubtitleMode},
};
use anyhow::{Context, Result, ensure};
use jellyfin_protocol::TICKS_PER_MS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{cmp::Reverse, fmt::Write as _, fs, io::Read, path::Path};

const MAX_SUBTITLE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subtitle {
    source: Source,
    pub language: Option<String>,
    language_name: String,
    default: bool,
    forced: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Choice<'a> {
    pub(super) index: i32,
    pub(super) language: Option<&'a str>,
    pub(super) default: bool,
    pub(super) forced: bool,
    pub(super) external: bool,
}

pub(super) struct Selection<'a> {
    mode: SubtitleMode,
    preferred: Option<&'a str>,
    matching_audio: bool,
}

impl<'a> Selection<'a> {
    pub(super) fn new(prefs: &'a PlaybackPreferences, audio: Option<&str>) -> Self {
        let preferred = language_code(prefs.subtitle_language_preference.as_deref());
        Self {
            mode: prefs.subtitle_mode,
            preferred,
            matching_audio: preferred.is_some() && language_matches(audio, preferred),
        }
    }

    fn prefers(&self, track: &Choice<'_>) -> bool {
        self.preferred.is_none() || language_matches(track.language, self.preferred)
    }

    fn forced(&self, track: &Choice<'_>) -> bool {
        track.forced && (self.prefers(track) || track.language.is_none())
    }

    pub(super) fn recommended(&self, tracks: &[Choice<'_>]) -> Option<i32> {
        let best = |eligible: &dyn Fn(&Choice<'_>) -> bool| {
            tracks
                .iter()
                .filter(|track| eligible(track))
                .max_by_key(|track| {
                    let preferred = self.prefers(track);
                    (
                        (
                            track.default,
                            preferred && !track.forced,
                            preferred && track.forced,
                            track.forced && track.language.is_none(),
                            track.forced,
                        ),
                        track.external,
                        Reverse(track.index),
                    )
                })
                .map(|track| track.index)
        };
        let forced = || {
            tracks
                .iter()
                .filter(|track| self.forced(track))
                .max_by_key(|track| {
                    (
                        self.prefers(track),
                        track.language.is_none(),
                        track.default,
                        track.external,
                        Reverse(track.index),
                    )
                })
                .map(|track| track.index)
        };
        match self.mode {
            SubtitleMode::None => None,
            SubtitleMode::Default => best(&|track| track.external || track.default || track.forced),
            SubtitleMode::Smart if !self.matching_audio => best(&|track| self.prefers(track)),
            SubtitleMode::Always => {
                best(&|track| !track.forced && self.prefers(track)).or_else(forced)
            }
            SubtitleMode::Smart | SubtitleMode::OnlyForced => forced(),
        }
    }

    pub(super) fn score(&self, track: &Choice<'_>) -> Option<u32> {
        let eligible = match self.mode {
            SubtitleMode::None => false,
            SubtitleMode::Default => track.external || track.default || track.forced,
            SubtitleMode::Smart if !self.matching_audio => self.prefers(track),
            SubtitleMode::Always => !track.forced && self.prefers(track),
            SubtitleMode::Smart | SubtitleMode::OnlyForced => self.forced(track),
        };
        eligible.then(|| {
            let language = if language_matches(track.language, self.preferred) {
                101
            } else {
                1
            };
            let forced = 1 + u32::from(track.forced);
            let default = 1 + u32::from(track.default);
            let delivery = if track.external { 222 } else { 111 };
            language * 100_000 + forced * 10_000 + default * 1000 + delivery
        })
    }
}

#[derive(Clone, Copy)]
pub enum SubtitleFormat {
    Srt,
    Vtt,
    Json,
}

impl SubtitleFormat {
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "srt" => Some(Self::Srt),
            "vtt" => Some(Self::Vtt),
            "js" | "json" => Some(Self::Json),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Json => "js",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Srt => "application/x-subrip",
            Self::Vtt => "text/vtt",
            Self::Json => "application/json",
        }
    }
}

impl Subtitle {
    pub(super) fn belongs_to(&self, video: &Path) -> bool {
        self.source.path.parent() == video.parent()
            && self
                .source
                .path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("srt"))
            && self.source.size() <= MAX_SUBTITLE_BYTES
    }
    pub(super) fn choice(&self, index: usize) -> Choice<'_> {
        Choice {
            index: index as i32,
            language: self.language.as_deref(),
            default: self.default,
            forced: self.forced,
            external: true,
        }
    }

    pub fn discover(video: &Path) -> Result<Vec<Self>> {
        let directory = video.parent().context("video directory")?;
        let Some(stem) = video.file_stem().and_then(|name| name.to_str()) else {
            return Ok(Vec::new());
        };
        let mut tracks = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
            {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            if !name
                .get(..stem.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(stem))
            {
                continue;
            }
            let Some((language, language_name, default, forced)) =
                filename_suffix(&name[stem.len()..])
            else {
                continue;
            };
            if let Ok(source) = Source::open(&path)
                && source.size() <= MAX_SUBTITLE_BYTES
                && source.open_file().is_ok()
            {
                tracks.push(Self {
                    source,
                    language: language.map(str::to_owned),
                    language_name: language_name.to_owned(),
                    default,
                    forced,
                });
            }
        }
        tracks.sort_by(|a, b| a.source.path.cmp(&b.source.path));
        Ok(tracks)
    }

    pub fn dto(&self, index: usize, score: Option<u32>) -> Value {
        let default = if self.default { " - Default" } else { "" };
        let forced = if self.forced { " - Forced" } else { "" };
        json!({
            "Index": index, "Type": "Subtitle", "Codec": "subrip", "TimeBase": "1/1000",
            "Language": self.language, "LocalizedLanguage": self.language_name,
            "LocalizedDefault": "Default", "LocalizedForced": "Forced",
            "LocalizedExternal": "External", "IsExternal": true, "Score": score,
            "IsTextSubtitleStream": true, "SupportsExternalStream": true,
            "IsDefault": self.default, "IsForced": self.forced, "IsHearingImpaired": false,
            "DisplayTitle": format!("{}{default}{forced} - SUBRIP - External", self.language_name)
        })
    }

    // None means the indexed file is unavailable or has changed since publication.
    pub fn read(&self, format: SubtitleFormat) -> Result<Option<Vec<u8>>> {
        let Ok(file) = self.source.open_file() else {
            return Ok(None);
        };
        let mut bytes = Vec::with_capacity(self.source.size() as usize);
        let size = file.take(MAX_SUBTITLE_BYTES + 1).read_to_end(&mut bytes)?;
        if size as u64 != self.source.size()
            || Source::open(&self.source.path).ok().as_ref() != Some(&self.source)
        {
            return Ok(None);
        }
        if matches!(format, SubtitleFormat::Srt) {
            return Ok(Some(bytes));
        }
        let text = std::str::from_utf8(&bytes)?
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n");
        let mut lines = text.lines().peekable();
        let mut cues = Vec::new();
        while let Some(id) = lines.next() {
            if id.trim().is_empty() {
                continue;
            }
            let (start, end) = lines
                .next()
                .and_then(|line| line.split_once("-->"))
                .context("SRT cue has no time range")?;
            let mut text = String::new();
            while lines.peek().is_some_and(|line| !line.trim().is_empty()) {
                let line = lines.next().expect("peeked cue text");
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(line);
            }
            let start = timestamp(start.trim())?;
            let end = timestamp(end.trim())?;
            ensure!(end > start, "SRT cue ends before it starts");
            cues.push(Cue {
                id: id.trim(),
                text,
                start,
                end,
            });
        }
        let encoded = match format {
            SubtitleFormat::Json => serde_json::to_vec(&CueTrack { track_events: cues })?,
            SubtitleFormat::Vtt => {
                let mut vtt = String::from("WEBVTT");
                for cue in cues {
                    let _ = write!(
                        vtt,
                        "\n\n{} --> {}\n{}",
                        vtt_clock(cue.start),
                        vtt_clock(cue.end),
                        cue.text
                    );
                }
                vtt.into_bytes()
            }
            SubtitleFormat::Srt => unreachable!("SRT is delivered unchanged"),
        };
        Ok(Some(encoded))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CueTrack<'a> {
    track_events: Vec<Cue<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Cue<'a> {
    id: &'a str,
    text: String,
    #[serde(rename = "StartPositionTicks")]
    start: i64,
    #[serde(rename = "EndPositionTicks")]
    end: i64,
}

fn timestamp(value: &str) -> Result<i64> {
    let (clock, millis) = value.split_once(',').context("SRT timestamp separator")?;
    let (hours, rest) = clock.split_once(':').context("SRT timestamp hours")?;
    let (minutes, seconds) = rest.split_once(':').context("SRT timestamp minutes")?;
    ensure!(
        hours.len() == 2 && minutes.len() == 2 && seconds.len() == 2 && millis.len() == 3,
        "invalid SRT timestamp"
    );
    let hours: u32 = hours.parse()?;
    let minutes: u32 = minutes.parse()?;
    let seconds: u32 = seconds.parse()?;
    let millis: u32 = millis.parse()?;
    ensure!(
        minutes < 60 && seconds < 60 && millis < 1000,
        "invalid SRT timestamp"
    );
    Ok(i64::from(((hours * 60 + minutes) * 60 + seconds) * 1000 + millis) * TICKS_PER_MS)
}

fn vtt_clock(ticks: i64) -> String {
    let millis = ticks / TICKS_PER_MS;
    let hours = millis / 3_600_000;
    let minutes = millis / 60_000 % 60;
    let seconds = millis / 1000 % 60;
    let fraction = millis % 1000;
    if hours == 0 {
        format!("{minutes:02}:{seconds:02}.{fraction:03}")
    } else {
        format!("{hours:02}:{minutes:02}:{seconds:02}.{fraction:03}")
    }
}

fn filename_suffix(suffix: &str) -> Option<(Option<&'static str>, &'static str, bool, bool)> {
    let mut spoken = None;
    let mut default = false;
    let mut forced = false;
    if !suffix.is_empty() {
        for token in suffix.strip_prefix('.')?.split('.') {
            if token.eq_ignore_ascii_case("default") {
                default = true;
            } else if token.eq_ignore_ascii_case("forced") {
                forced = true;
            } else if spoken.is_none() {
                spoken = Some(language(token)?);
            } else {
                return None;
            }
        }
    }
    let (language, name) = spoken.map_or((None, "Undefined"), |(code, name)| (Some(code), name));
    Some((language, name, default, forced))
}

fn languages() -> impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)> {
    // ISO 639-2 names and codes for languages that also have a two-letter code.
    include_str!("subtitle-languages.tsv")
        .lines()
        .filter_map(|line| {
            let (short, rest) = line.split_once('\t')?;
            let (code, rest) = rest.split_once('\t')?;
            let (alternate, name) = rest.split_once('\t')?;
            Some((
                short,
                if alternate.is_empty() {
                    code
                } else {
                    alternate
                },
                code,
                name,
            ))
        })
}

pub(super) fn language(suffix: &str) -> Option<(&'static str, &'static str)> {
    languages().find_map(|(short, code, alternate, name)| {
        [short, code, alternate]
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(suffix))
            .then_some((code, name))
    })
}

pub fn cultures() -> Vec<Value> {
    let mut languages: Vec<_> = languages().collect();
    languages.sort_unstable_by_key(|&(_, _, _, name)| name);
    languages
        .into_iter()
        .map(|(short, code, alternate, name)| {
            let aliases = if code == alternate {
                vec![code]
            } else {
                vec![code, alternate]
            };
            json!({
                "Name": name, "DisplayName": name, "TwoLetterISOLanguageName": short,
                "ThreeLetterISOLanguageName": code, "ThreeLetterISOLanguageNames": aliases,
            })
        })
        .collect()
}

fn language_code(value: Option<&str>) -> Option<&str> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| language(value).map_or(value, |(code, _)| code))
}

pub(super) fn language_matches(left: Option<&str>, right: Option<&str>) -> bool {
    language_code(left)
        .zip(language_code(right))
        .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_conversion_uses_the_indexed_file_version() -> Result<()> {
        let data = tempfile::tempdir()?;
        let directory = data.path().canonicalize()?;
        let movie = directory.join("Harbor.mp4");
        let sidecar = directory.join("Harbor.en.srt");
        let srt = "\u{feff}1\r\n00:00:02,125 --> 00:00:04,250\r\nFirst line\r\nSecond line\r\n";
        fs::write(&sidecar, srt)?;
        fs::write(directory.join("Harbor Extra.en.srt"), srt)?;
        let tracks = Subtitle::discover(&movie)?;
        let [track] = tracks.as_slice() else {
            panic!("expected only the matching sidecar");
        };
        assert_eq!(track.language.as_deref(), Some("eng"));
        let cues: Value = serde_json::from_slice(&track.read(SubtitleFormat::Json)?.unwrap())?;
        assert_eq!(
            cues["TrackEvents"][0],
            json!({
                "Id": "1", "Text": "First line\nSecond line",
                "StartPositionTicks": 21_250_000, "EndPositionTicks": 42_500_000
            })
        );
        assert_eq!(
            track.read(SubtitleFormat::Srt)?.as_deref(),
            Some(srt.as_bytes())
        );
        let next = directory.join("replacement.stage");
        fs::write(&next, "1\n00:00:00,010 --> 00:00:00,009\nBackwards\n")?;
        fs::rename(next, sidecar)?;
        assert!(track.read(SubtitleFormat::Srt)?.is_none());
        let new_tracks = Subtitle::discover(&movie)?;
        assert!(new_tracks[0].read(SubtitleFormat::Json).is_err());
        Ok(())
    }
}
