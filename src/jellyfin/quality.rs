use super::{Client, MediaSource, read, send};
use serde::Deserialize;
use std::{
    io::{self, Read},
    time::{Duration, Instant},
};

const BITRATES: [u32; 14] = [
    120_000_000,
    80_000_000,
    60_000_000,
    40_000_000,
    20_000_000,
    15_000_000,
    10_000_000,
    8_000_000,
    6_000_000,
    4_000_000,
    3_000_000,
    1_500_000,
    720_000,
    420_000,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    #[default]
    Auto,
    Original,
    Bitrate(u32),
}

impl Quality {
    pub fn from_id(id: u32) -> Option<Self> {
        match id {
            0 => Some(Self::Auto),
            1 => Some(Self::Original),
            rate if BITRATES.contains(&rate) => Some(Self::Bitrate(rate)),
            _ => None,
        }
    }

    pub fn id(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::Original => 1,
            Self::Bitrate(rate) => rate,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Auto => "Auto".into(),
            Self::Original => "Original".into(),
            Self::Bitrate(rate) if rate >= 1_000_000 => {
                format!("{} Mbps", rate as f64 / 1_000_000.0)
            }
            Self::Bitrate(rate) => format!("{} kbps", rate / 1000),
        }
    }

    pub fn options() -> impl Iterator<Item = Self> {
        Self::options_from(0)
    }

    fn options_from(start: usize) -> impl Iterator<Item = Self> {
        [Self::Auto, Self::Original]
            .into_iter()
            .chain(BITRATES[start..].iter().copied().map(Self::Bitrate))
    }

    pub(super) fn bitrates(source: &MediaSource, selected: Option<Self>) -> Vec<Self> {
        let video = source
            .media_streams
            .iter()
            .find(|stream| stream.track.kind == "Video");
        let rate = video
            .and_then(|stream| stream.bit_rate)
            .or(source.bitrate)
            .unwrap_or(0);
        let reference = if rate <= 20_000_000
            && video.is_some_and(|stream| {
                matches!(stream.track.codec.as_deref(), Some("hevc" | "av1" | "vp9"))
            }) {
            rate * 3 / 2
        } else {
            rate
        };
        let start = BITRATES
            .iter()
            .rposition(|&cap| u64::from(cap) > reference)
            .unwrap_or(0);
        let start = if reference == 0 { 0 } else { start };
        let start = match selected {
            Some(Self::Bitrate(rate)) => BITRATES
                .iter()
                .position(|&cap| cap == rate)
                .map_or(start, |index| start.min(index)),
            _ => start,
        };
        Self::options_from(start).collect()
    }

    pub(super) fn limit(self, client: &Client) -> Option<u32> {
        match self {
            Self::Auto => client.detect_bitrate(),
            Self::Original => Some(i32::MAX as u32),
            Self::Bitrate(rate) => Some(rate),
        }
    }
}

impl Client {
    fn detect_bitrate(&self) -> Option<u32> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Endpoint {
            is_in_network: bool,
        }
        let timeout = Duration::from_secs(2);
        let endpoint: Endpoint = read(self.get(&["System", "Endpoint"]).timeout(timeout)).ok()?;
        if endpoint.is_in_network {
            return None;
        }
        let mut measured = None;
        for (size, threshold) in [
            (160_000_u32, 4_000_000.0),
            (1_000_000, 20_000_000.0),
            (3_000_000, 50_000_000.0),
        ] {
            let Ok(mut response) = send(
                self.get(&["Playback", "BitrateTest"])
                    .query(&[("size", size)])
                    .header(reqwest::header::CACHE_CONTROL, "no-cache, no-store")
                    .timeout(timeout),
            ) else {
                break;
            };
            let started = Instant::now();
            let Ok(bytes) = io::copy(&mut (&mut response).take(u64::from(size)), &mut io::sink())
            else {
                break;
            };
            if bytes != u64::from(size) {
                break;
            }
            let rate = bytes as f64 * 8.0 / started.elapsed().as_secs_f64();
            measured = Some((rate * 0.7).clamp(1.0, 120_000_000.0) as u32);
            if rate < threshold {
                break;
            }
        }
        measured
    }
}
