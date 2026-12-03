use super::Video;
use crate::files::Source;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

const SUFFIX: &str = ".segments.json";
const MAX_BYTES: u64 = 32 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum SegmentType {
    Intro,
    Outro,
    Recap,
    Preview,
    Commercial,
}

impl SegmentType {
    pub fn name(self) -> &'static str {
        match self {
            Self::Intro => "Intro",
            Self::Outro => "Outro",
            Self::Recap => "Recap",
            Self::Preview => "Preview",
            Self::Commercial => "Commercial",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Segment {
    #[serde(rename = "Type")]
    pub kind: SegmentType,
    pub start_ticks: i64,
    pub end_ticks: i64,
}

pub(super) fn is_sidecar(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(SUFFIX))
}

pub(super) fn read(video: &Video, item_id: &str) -> Vec<Segment> {
    match load(video) {
        Ok(segments) => segments,
        Err(error) => {
            crate::report::warn(
                format_args!("Media segments for item={item_id} were rejected"),
                format_args!("{error:#}"),
            );
            Vec::new()
        }
    }
}

fn load(video: &Video) -> Result<Vec<Segment>> {
    let (Some(media), Some(duration)) = (video.source.file(), video.duration_ticks()) else {
        return Ok(Vec::new());
    };
    if video.growing() || video.discontinuous() {
        return Ok(Vec::new());
    }
    let mut sidecar = media.path.as_os_str().to_owned();
    sidecar.push(SUFFIX);
    let sidecar = PathBuf::from(sidecar);
    match fs::symlink_metadata(&sidecar) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        result => ensure!(
            result?.is_file(),
            "expected a regular media segment sidecar"
        ),
    }
    let source = Source::open(&sidecar)?;
    ensure!(
        source.size() <= MAX_BYTES,
        "media segment sidecar is too large"
    );
    let mut bytes = Vec::new();
    source
        .open_file()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "media segment sidecar is too large"
    );
    ensure!(
        Source::open(&sidecar)? == source,
        "media segment sidecar changed while reading"
    );
    ensure!(
        Source::open(&media.path)? == *media,
        "media changed while reading segments"
    );
    parse(&bytes, duration)
}

fn parse(bytes: &[u8], duration: i64) -> Result<Vec<Segment>> {
    let mut segments: Vec<Segment> = serde_json::from_slice(bytes)?;
    ensure!(segments.len() <= 128, "too many media segments");
    segments.sort_by_key(|segment| segment.start_ticks);
    let mut previous_end = 0;
    for segment in &segments {
        ensure!(
            previous_end <= segment.start_ticks
                && segment.start_ticks < segment.end_ticks
                && segment.end_ticks <= duration,
            "media segments must have nonoverlapping bounds within the video runtime"
        );
        previous_end = segment.end_ticks;
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_orders_valid_segments_and_rejects_ambiguous_timelines() {
        let valid = br#"[
            {"Type":"Outro","StartTicks":50,"EndTicks":90},
            {"Type":"Intro","StartTicks":0,"EndTicks":50}
        ]"#;
        assert_eq!(parse(valid, 90).unwrap()[0].kind, SegmentType::Intro);
        assert!(parse(valid, 89).is_err());
        for invalid in [
            br#"[{"Type":"Intro","StartTicks":-1,"EndTicks":10}]"#.as_slice(),
            br#"[{"Type":"Intro","StartTicks":10,"EndTicks":10}]"#,
            br#"[{"Type":"Intro","StartTicks":0,"EndTicks":20},{"Type":"Outro","StartTicks":19,"EndTicks":30}]"#,
        ] {
            assert!(parse(invalid, 90).is_err());
        }
    }
}
