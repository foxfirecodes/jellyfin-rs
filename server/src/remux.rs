mod index;
mod live;

const TS_DISCONTINUITY_SECONDS: f64 = 2.0;

use crate::{
    catalog::{
        EmbeddedSubtitle, ExplicitVideoDecoder, FrameSize, H264Input, Main10Codec, Main10Color,
        Sdr8Color, Sdr8Decoder, Track, Video, VideoSource,
    },
    files::Source,
    store::Store,
};
use anyhow::{Context, Result, bail, ensure};
use axum::body::Bytes;
use index::{IndexCache, PacketIndex};
use jellyfin_protocol::TICKS_PER_MS;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{
    process::{Child, Command},
    sync::{OnceCell, Semaphore, watch},
};
use tokio_util::sync::{CancellationToken, DropGuard};

const PLAYBACK_IDLE: Duration = Duration::from_secs(30 * 60);
const WORKER_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const WORKER_SLOTS: u32 = 4;
const SEGMENT_SECONDS: f64 = 6.0;
const MAX_ENCODE_SEGMENT_SECONDS: f64 = 12.0;
const MAX_FIXED_SEGMENTS: i64 = 65_536;
pub const H264_PROFILE: &str = "high";
pub const HEVC_HDR10_PROFILE: &str = "main10";
// AV1 represents levels as sequence level indices. Index 8 is Main tier 4.0.
pub const AV1_LEVEL: u32 = 8;
pub const AV1_MAX_BITRATE: u64 = 12_000_000;
pub const AAC_SAMPLE_RATE: u32 = 48_000;
const AAC_FRAME_SAMPLES: i64 = 1024;
const SDR_TONEMAP: &str =
    "tonemapx=tonemap=bt2390:desat=0:peak=100:t=bt709:m=bt709:p=bt709:range=tv";
const VAAPI_SDR_TONEMAP: &str =
    "tonemap_vaapi=format=nv12:matrix=bt709:primaries=bt709:transfer=bt709";
const BT709_PROPERTIES: &str =
    "setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709";
const MAX_SUBTITLE_BYTES: u64 = 64 * 1024 * 1024;

pub struct Remux {
    scratch: TempDir,
    registry: Mutex<Registry>,
    indexes: IndexCache,
    slots: Arc<Semaphore>,
    tcp_feed: Option<Arc<live::TcpFeed>>,
    pub software_h264: bool,
    pub software_aac: bool,
    pub software_hevc: bool,
    allow_av1_encoding: bool,
    hevc_hdr10_vaapi: bool,
    software_tonemap: bool,
    dovi_tonemap: bool,
    software_pgs: bool,
    software_ass: bool,
    software_deinterlace: bool,
    vaapi_device: Option<VaapiDevice>,
    av1_decoder: Option<&'static str>,
    av1_vaapi: bool,
    sdr8_vaapi: Vec<Sdr8Decoder>,
    hevc_main10_vaapi: bool,
    vp9_decoder: bool,
    vp9_vaapi: bool,
    vp9_hdr_vaapi: bool,
}

#[derive(Clone)]
struct VaapiDevice {
    path: PathBuf,
    hdr10_tonemap: bool,
}

#[derive(Default)]
struct Registry {
    entries: HashMap<String, Entry>,
    closed: bool,
}

struct Entry {
    plan: Arc<Plan>,
    last_request: Instant,
}

pub struct Plan {
    item_id: String,
    owner: OfferOwner,
    source: PlaybackSource,
    source_bitrate: Option<u64>,
    video: HlsVideo,
    output: OnceLock<VideoOutput>,
    pub container: HlsContainer,
    audio: HlsAudio,
    reasons: Vec<&'static str>,
    subtitle: Option<BurnInSubtitle>,
    fixed_duration: Option<i64>,
    resume_seconds: f64,
    cancel: CancellationToken,
    timeline: Arc<OnceCell<Timeline>>,
    init: OnceCell<Initialization>,
    ts_started: AtomicBool,
    pending: Mutex<PendingFragments>,
    observation: Arc<Mutex<PlaybackObservation>>,
    adaptive_web: bool,
    lower: OnceLock<Arc<Plan>>,
}

#[derive(Default)]
struct PlaybackObservation {
    fragment: Option<(Duration, FragmentStages)>,
    wait: Option<(Duration, Option<&'static str>)>,
    last_delivery_lower: bool,
}

struct FragmentStages {
    video_decode: &'static str,
    scale: Option<&'static str>,
    tone_map: Option<&'static str>,
    video_encode: &'static str,
    audio: &'static str,
}

#[derive(Default)]
struct PendingFragments {
    requests: HashMap<usize, Weak<Flight<Fragment>>>,
    last_requested: Option<usize>,
    lookahead: Option<(usize, Arc<Flight<Fragment>>)>,
}

impl PendingFragments {
    fn requested(&mut self, ordinal: usize) {
        self.last_requested = Some(ordinal);
        if self.lookahead.as_ref().is_some_and(|(next, flight)| {
            !(*next == ordinal || *next == ordinal + 1)
                || flight.result.borrow().as_ref().is_some_and(Result::is_err)
        }) {
            self.lookahead = None;
        }
    }
}

struct Initialization {
    bytes: Bytes,
    first_media: Mutex<Option<(usize, Arc<Fragment>)>>,
}

enum PlaybackSource {
    File(Source),
    Live(live::Live),
}

#[derive(Clone)]
pub struct OfferOwner {
    pub user_id: String,
    pub library_id: String,
    pub token_hash: Vec<u8>,
    pub device_id: Option<String>,
}

struct BurnInSubtitle {
    index: i32,
    codec: EmbeddedSubtitle,
    extraction: Mutex<Option<SubtitleExtraction>>,
}

enum SubtitleExtraction {
    Running(Weak<Flight<TempDir>>),
    Ready(Arc<TempDir>),
}

#[derive(Clone, Copy)]
pub enum HlsVideo {
    Copy {
        index: i32,
        codec: CopiedVideo,
    },
    H264 {
        index: i32,
        bitrate: u64,
        bandwidth: u64,
        level: u32,
        max_level: u32,
        sizing: H264Sizing,
    },
    HevcHdr10 {
        index: i32,
        source: FrameSize,
        size: FrameSize,
        frame_rate: f64,
        level: u32,
        bitrate: u64,
        bandwidth: u64,
    },
    Av1 {
        index: i32,
        input: Av1Input,
        size: FrameSize,
        frame_rate: f64,
        bitrate: u64,
        bandwidth: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Av1Input {
    Av1,
    Hevc,
}

impl Av1Input {
    pub fn from_track(track: &Track) -> Option<(Self, FrameSize)> {
        let (input, size) = track.h264_input()?;
        let decoder = match input {
            H264Input::Profile0 {
                decoder: ExplicitVideoDecoder::Av1,
                color: Sdr8Color::Bt709,
            } => Self::Av1,
            H264Input::Sdr8 {
                decoder: Some(Sdr8Decoder::HevcMain),
                color: Sdr8Color::Bt709,
            } => Self::Hevc,
            _ => return None,
        };
        Some((decoder, size))
    }

    fn decoder(self) -> &'static str {
        match self {
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopiedVideo {
    H264,
    Hevc,
    HevcHdr10,
}

impl CopiedVideo {
    pub fn codec(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc | Self::HevcHdr10 => "hevc",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct SizeLimits {
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl SizeLimits {
    pub fn fit(self, source: FrameSize) -> Option<FrameSize> {
        let mut size = source.downscale(self.width, self.height)?;
        if self.width.is_none()
            && let Some(height) = self.height.filter(|height| *height < source.height)
        {
            // Jellyfin's height-only filter keeps the requested height. Its paired fit rounds both axes.
            size.height = height;
        }
        Some(size)
    }

    pub fn tighten(self, explicit: Self) -> Self {
        Self {
            width: self.width.into_iter().chain(explicit.width).min(),
            height: self.height.into_iter().chain(explicit.height).min(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct H264Sizing {
    pub source: FrameSize,
    pub profile: SizeLimits,
    pub normalization_bitrate: Option<u64>,
    pub input: H264Input,
    pub allow_uhd: bool,
    pub allow_smaller: bool,
    pub source_rate: f64,
    pub frame_rate: f64,
    pub allow_slower: bool,
}

impl H264Sizing {
    pub fn limits(self, explicit: SizeLimits, frame_rate: f64) -> SizeLimits {
        let mut limits = self.profile.tighten(explicit);
        if let Some(bitrate) = self.normalization_bitrate
            && let Some(width) = bitrate_width(bitrate, frame_rate)
            && (!self.allow_uhd || width < self.source.width)
            && limits.width.is_none_or(|cap| width < cap)
        {
            limits.width = Some(width);
            if !self.allow_uhd {
                // Preserve the measured height-only behavior of the existing path.
                limits.height = None;
            }
        }
        limits
    }

    pub fn fit(self, limits: SizeLimits, max_level: u32) -> Option<FrameSize> {
        let ceiling = match (self.allow_uhd, max_level) {
            (true, 51..) => SizeLimits::default(),
            (true, 50) => SizeLimits {
                width: Some(2560),
                height: Some(1440),
            },
            _ if matches!(self.input, H264Input::Main10 { .. }) => SizeLimits {
                width: Some(1920),
                height: Some(1080),
            },
            _ => SizeLimits::default(),
        };
        limits.tighten(ceiling).fit(self.source)
    }
}

pub fn low_bitrate_boost(bitrate: u64) -> f64 {
    match bitrate {
        ..=500_000 => 4.0,
        500_001..=1_000_000 => 3.0,
        1_000_001..=2_000_000 => 2.5,
        2_000_001..=3_000_000 => 2.0,
        _ => 1.0,
    }
}

pub fn bitrate_width(bitrate: u64, frame_rate: f64) -> Option<u32> {
    // Jellyfin's resolution budget is expressed in equivalent H.264 SDR bitrate at 30 fps.
    let cadence = if frame_rate <= 30.0 {
        30.0 / frame_rate
    } else {
        (30.0 / frame_rate).sqrt()
    };
    let equivalent = (bitrate as f64 * low_bitrate_boost(bitrate) * cadence).round() as u64;
    [
        (365_000, 416),
        (730_000, 640),
        (1_100_000, 768),
        (3_000_000, 960),
        (6_000_000, 1280),
        (13_500_000, 1920),
        (28_000_000, 2560),
        (50_000_000, 3840),
    ]
    .into_iter()
    .find(|(max, _)| equivalent <= *max)
    .map(|(_, width)| width)
}

#[derive(Clone, Copy, PartialEq)]
struct VideoOutput {
    size: FrameSize,
    frame_rate: f64,
    level: u32,
}

impl HlsVideo {
    fn index(self) -> i32 {
        match self {
            Self::Copy { index, .. }
            | Self::H264 { index, .. }
            | Self::HevcHdr10 { index, .. }
            | Self::Av1 { index, .. } => index,
        }
    }

    pub fn codec(self) -> &'static str {
        match self {
            Self::Copy { codec, .. } => codec.codec(),
            Self::H264 { .. } => "h264",
            Self::HevcHdr10 { .. } => "hevc",
            Self::Av1 { .. } => "av1",
        }
    }

    pub fn encodes(self) -> bool {
        !matches!(self, Self::Copy { .. })
    }
}

#[derive(Clone, Copy)]
pub enum CopiedAudio {
    Aac { adts: bool },
    Opus,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HlsContainer {
    Fmp4,
    MpegTs,
}

impl HlsContainer {
    pub fn from_profile(container: &str) -> Option<Self> {
        if container.eq_ignore_ascii_case("mp4") {
            Some(Self::Fmp4)
        } else if container.eq_ignore_ascii_case("ts") {
            Some(Self::MpegTs)
        } else {
            None
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Fmp4 => "mp4",
            Self::MpegTs => "ts",
        }
    }
}

#[derive(Clone, Copy)]
pub enum HlsAudio {
    Silent,
    Copy {
        index: i32,
        codec: CopiedAudio,
    },
    Aac {
        index: i32,
        channels: u32,
        mix: AacMix,
    },
}

#[derive(Clone, Copy)]
pub enum AacMix {
    Preserve,
    StereoDownmix,
    SideToBack,
}

impl HlsAudio {
    pub fn index(self) -> Option<i32> {
        match self {
            Self::Silent => None,
            Self::Copy { index, .. } | Self::Aac { index, .. } => Some(index),
        }
    }

    pub fn nominal_bitrate(self, source: Option<&Track>) -> u64 {
        match self {
            Self::Silent => 0,
            Self::Copy { .. } => source.and_then(Track::bitrate).unwrap_or(192_000),
            Self::Aac { channels, .. } => u64::from(aac_bitrate(channels)),
        }
    }

    pub fn peak_bitrate(self, source: Option<&Track>) -> Option<u64> {
        let (rate, channels) = match self {
            Self::Silent => return Some(0),
            Self::Copy { .. } => {
                let track = source?;
                if track.codec_name.as_deref() == Some("opus") {
                    // Reserve the supported mono/stereo encoder range from RFC 6716.
                    return Some(510_000);
                }
                (track.sample_rate()?, track.channels()?)
            }
            Self::Aac { channels, .. } => (AAC_SAMPLE_RATE, channels),
        };
        // AAC-LC allows 6144 bits per channel in a 1024-sample frame.
        Some(6 * u64::from(rate) * u64::from(channels))
    }
}

pub fn aac_bitrate(channels: u32) -> u32 {
    (128_000 * channels).min(640_000)
}

pub fn h264_level(size: FrameSize, frame_rate: f64) -> Option<u32> {
    let width = size.width.div_ceil(16);
    let height = size.height.div_ceil(16);
    let blocks = width * height;
    let blocks_per_second = f64::from(blocks) * frame_rate;
    // Minimum supported level for the coded picture and its macroblock rate.
    [
        (31, 3600, 108_000.0),
        (32, 5120, 216_000.0),
        (40, 8192, 245_760.0),
        (42, 8704, 522_240.0),
        (50, 22080, 589_824.0),
        (51, 36864, 983_040.0),
    ]
    .into_iter()
    .find(|&(_, max_blocks, max_rate)| {
        blocks <= max_blocks
            && width * width <= 8 * max_blocks
            && height * height <= 8 * max_blocks
            && blocks_per_second <= max_rate
    })
    .map(|(level, _, _)| level)
}

pub struct Fragment {
    directory: TempDir,
}

type WorkerResult<T> = Option<Result<Arc<T>, RemuxError>>;

struct Flight<T> {
    result: watch::Receiver<WorkerResult<T>>,
    _cancel_if_unobserved: DropGuard,
}

impl<T> Flight<T> {
    fn new(cancel: &CancellationToken) -> (Arc<Self>, watch::Sender<WorkerResult<T>>) {
        let (send, result) = watch::channel(None);
        (
            Arc::new(Self {
                result,
                _cancel_if_unobserved: cancel.clone().drop_guard(),
            }),
            send,
        )
    }

    async fn wait(&self, requester: &CancellationToken) -> Result<Arc<T>, RemuxError> {
        let mut receiver = self.result.clone();
        tokio::select! {
            biased;
            _ = requester.cancelled() => Err(RemuxError::Cancelled),
            result = receiver.wait_for(Option::is_some) => {
                result.context("media worker exited").map_err(RemuxError::failed)?
                    .as_ref().expect("worker sent a result").clone()
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum RemuxError {
    Busy,
    Cancelled,
    NoSuchSegment,
    SourceChanged,
    Failed(Arc<anyhow::Error>),
}

pub enum TextAsset {
    Ass(i32),
    Font { index: i32, size: u64 },
}

impl Remux {
    pub fn playback_capabilities(&self) -> Value {
        let vaapi = self.vaapi_device.as_ref().map(|device| {
            json!({
                "Device": device.path,
                "H264ScaleEncodeProbe": true,
                "Hdr10ToSdrProbe": device.hdr10_tonemap,
                "HevcHdr10DecodeEncodeAdvertised": self.hevc_hdr10_vaapi,
                "Av1EncodeEnabled": self.allow_av1_encoding,
                "DecodeProfiles": {
                    "Av1Profile0": self.av1_vaapi,
                    "Vp9Profile0": self.vp9_vaapi,
                    "Vp9Profile2": self.vp9_hdr_vaapi,
                    "HevcMain10": self.hevc_main10_vaapi,
                    "HevcMain": self.sdr8_vaapi.contains(&Sdr8Decoder::HevcMain),
                    "H264High": self.sdr8_vaapi.contains(&Sdr8Decoder::AvcHigh),
                },
            })
        });
        json!({
            "Mode": if vaapi.is_some() { "VA-API" } else { "Software" },
            "Hardware": vaapi,
            "Software": {
                "H264": self.software_h264, "HevcMain10": self.software_hevc, "AAC": self.software_aac,
                "ToneMap": self.software_tonemap, "DolbyVisionToneMap": self.dovi_tonemap,
                "Deinterlace": self.software_deinterlace, "ASSBurnIn": self.software_ass, "PGSBurnIn": self.software_pgs,
            },
        })
    }

    pub async fn open(
        transcode_dir: &Path,
        vaapi_device: Option<PathBuf>,
        allow_av1_encoding: bool,
        store: Arc<Store>,
        live_ts: Option<SocketAddr>,
    ) -> Result<Option<Self>> {
        let cancel = CancellationToken::new();
        async fn ffmpeg(args: &[&str], cancel: &CancellationToken) -> Option<String> {
            let mut command = std::process::Command::new("ffmpeg");
            command.args(args);
            crate::process::output(command, Duration::from_secs(2), cancel)
                .await
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        }
        let available = ffmpeg(&["-version"], &cancel).await.is_some();
        if !available {
            ensure!(vaapi_device.is_none(), "VA-API requires FFmpeg in PATH");
            return Ok(None);
        }
        let (encoders, filters, decoders) = tokio::join!(
            ffmpeg(&["-hide_banner", "-encoders"], &cancel),
            ffmpeg(&["-hide_banner", "-filters"], &cancel),
            ffmpeg(&["-hide_banner", "-decoders"], &cancel),
        );
        ensure!(
            encoders.is_some() && filters.is_some() && decoders.is_some(),
            "could not read FFmpeg capabilities within the startup deadline"
        );
        let has = |listing: &Option<String>, name| {
            listing.as_ref().is_some_and(|text| {
                text.lines()
                    .any(|line| line.split_whitespace().nth(1) == Some(name))
            })
        };
        let has_encoder = |name| has(&encoders, name);
        let has_filter = |name| has(&filters, name);
        let has_decoder = |name| has(&decoders, name);
        let software_tonemap = has_filter("tonemapx");
        let (x265, tone_options, vaapi_profiles) = tokio::join!(
            async {
                if has_encoder("libx265") && has_decoder("hevc") {
                    ffmpeg(&["-hide_banner", "-h", "encoder=libx265"], &cancel).await
                } else {
                    None
                }
            },
            async {
                if software_tonemap {
                    ffmpeg(&["-hide_banner", "-h", "filter=tonemapx"], &cancel).await
                } else {
                    None
                }
            },
            async {
                let device = vaapi_device.as_ref()?;
                let mut command = std::process::Command::new("vainfo");
                command.args(["--display", "drm", "--device"]).arg(device);
                crate::process::output(command, Duration::from_secs(2), &cancel)
                    .await
                    .ok()
                    .filter(|output| output.status.success())
            },
        );
        let software_hevc = has_encoder("libx265")
            && has_decoder("hevc")
            && x265.is_some_and(|text| {
                text.lines().any(|line| {
                    line.trim()
                        .strip_prefix("Supported pixel formats:")
                        .is_some_and(|formats| {
                            formats
                                .split_whitespace()
                                .any(|format| format == "yuv420p10le")
                        })
                })
            });
        let dovi_tonemap = tone_options.is_some_and(|text| {
            text.lines()
                .any(|line| line.split_whitespace().next() == Some("apply_dovi"))
        });
        let av1_decoder = ["libdav1d", "libaom-av1"]
            .into_iter()
            .find(|name| has_decoder(name));
        let vp9_decoder = has_decoder("vp9");
        let vaapi_supports = |name, entrypoint| {
            vaapi_profiles.as_ref().is_some_and(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .any(|(profile, entry)| profile.trim() == name && entry.trim() == entrypoint)
            })
        };
        let vaapi_decodes = |name| vaapi_supports(name, "VAEntrypointVLD");
        let vaapi_encodes = |name| {
            ["VAEntrypointEncSlice", "VAEntrypointEncSliceLP"]
                .iter()
                .any(|entry| vaapi_supports(name, *entry))
        };
        let hevc_hdr10_vaapi = has_encoder("hevc_vaapi")
            && vaapi_decodes("VAProfileHEVCMain10")
            && vaapi_encodes("VAProfileHEVCMain10");
        let av1_vaapi = has_decoder("av1") && vaapi_decodes("VAProfileAV1Profile0");
        ensure!(
            !allow_av1_encoding
                || av1_vaapi && has_encoder("av1_vaapi") && vaapi_encodes("VAProfileAV1Profile0"),
            "--allow-av1-encoding requires FFmpeg and a VA-API device with AV1 Main decode and encode"
        );
        let vaapi_device = if let Some(device) = vaapi_device {
            ensure!(
                has_encoder("libx264") && has_encoder("h264_vaapi"),
                "VA-API mode requires FFmpeg with libx264 and h264_vaapi"
            );
            let mut command = std::process::Command::new("ffmpeg");
            command
                .args(["-v", "error", "-nostdin", "-vaapi_device"])
                .arg(&device)
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=s=128x72:r=24",
                    "-vf",
                    "format=nv12,hwupload,scale_vaapi=w=96:h=54:format=nv12",
                    "-frames:v",
                    "1",
                    "-c:v",
                    "h264_vaapi",
                    "-f",
                    "null",
                    "-",
                ]);
            let output = crate::process::output(command, Duration::from_secs(3), &cancel)
                .await
                .context("check the configured VA-API device")?;
            ensure!(
                output.status.success(),
                "VA-API scale and H.264 encode failed on {}: {}",
                device.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            let mut hdr10_tonemap = false;
            if has_filter("tonemap_vaapi") {
                let mut probe = std::process::Command::new("ffmpeg");
                probe
                    .args(["-v", "error", "-nostdin", "-vaapi_device"])
                    .arg(&device)
                    .args(["-f", "lavfi", "-i", "color=s=128x72:r=24", "-vf"])
                    .arg(format!(
                        "format=p010le,setparams=colorspace=bt2020nc:color_primaries=bt2020:color_trc=smpte2084:range=tv,hwupload,{VAAPI_SDR_TONEMAP}"
                    ))
                    .args(["-frames:v", "1", "-c:v", "h264_vaapi", "-f", "null", "-"]);
                hdr10_tonemap = crate::process::output(probe, Duration::from_secs(3), &cancel)
                    .await
                    .is_ok_and(|output| output.status.success());
            }
            eprintln!("INFO VA-API enabled native_hdr10_tonemap={hdr10_tonemap}");
            Some(VaapiDevice {
                path: device,
                hdr10_tonemap,
            })
        } else {
            None
        };
        Ok(Some(Self {
            scratch: tempfile::Builder::new()
                .prefix("remux-")
                .tempdir_in(transcode_dir)
                .context("create temporary transcode directory")?,
            registry: Mutex::default(),
            indexes: IndexCache::new(store),
            slots: Arc::new(Semaphore::new(WORKER_SLOTS as usize)),
            tcp_feed: live_ts.map(live::TcpFeed::new).map(Arc::new),
            software_h264: has_encoder("libx264"),
            software_aac: has_encoder("aac"),
            software_hevc,
            allow_av1_encoding,
            hevc_hdr10_vaapi,
            software_tonemap,
            dovi_tonemap,
            software_pgs: has_filter("overlay"),
            software_ass: has_filter("subtitles") && has_decoder("ass"),
            software_deinterlace: has_filter("yadif") && has_decoder("mpeg2video"),
            vaapi_device,
            av1_decoder,
            av1_vaapi,
            sdr8_vaapi: [
                (
                    Sdr8Decoder::AvcBaseline,
                    "h264",
                    "VAProfileH264ConstrainedBaseline",
                ),
                (Sdr8Decoder::AvcMain, "h264", "VAProfileH264Main"),
                (Sdr8Decoder::AvcHigh, "h264", "VAProfileH264High"),
                (Sdr8Decoder::HevcMain, "hevc", "VAProfileHEVCMain"),
            ]
            .into_iter()
            .filter(|(_, decoder, profile)| has_decoder(decoder) && vaapi_decodes(profile))
            .map(|(codec, _, _)| codec)
            .collect(),
            hevc_main10_vaapi: has_decoder("hevc") && vaapi_decodes("VAProfileHEVCMain10"),
            vp9_decoder,
            vp9_vaapi: vp9_decoder && vaapi_decodes("VAProfileVP9Profile0"),
            vp9_hdr_vaapi: vp9_decoder && vaapi_decodes("VAProfileVP9Profile2"),
        }))
    }

    pub fn av1_input(&self, track: &Track) -> Option<(Av1Input, FrameSize)> {
        if !self.allow_av1_encoding {
            return None;
        }
        let input = Av1Input::from_track(track)?;
        (input.0 != Av1Input::Hevc || self.sdr8_vaapi.contains(&Sdr8Decoder::HevcMain))
            .then_some(input)
    }

    pub fn can_burn_in(&self, codec: EmbeddedSubtitle) -> bool {
        self.software_h264
            && match codec {
                EmbeddedSubtitle::Pgs => self.software_pgs,
                EmbeddedSubtitle::Ass => self.software_ass,
            }
    }

    pub async fn text_asset(
        &self,
        source: &Source,
        asset: TextAsset,
    ) -> Result<Vec<u8>, RemuxError> {
        let _slot = self.slots.try_acquire().map_err(|_| RemuxError::Busy)?;
        verify_source(source).await?;
        let directory = tempfile::tempdir_in(self.scratch.path())
            .context("create text asset scratch")
            .map_err(RemuxError::failed)?;
        let path = directory.path().join("asset");
        let mut command = media_command("ffmpeg");
        command.arg("-nostdin");
        let expected = match asset {
            TextAsset::Ass(index) => {
                command
                    .args(["-copyts", "-start_at_zero", "-i"])
                    .arg(&source.path)
                    .args(["-map", &format!("0:{index}"), "-c:s", "copy", "-fs"])
                    .arg(MAX_SUBTITLE_BYTES.to_string())
                    .args(["-f", "ass"])
                    .arg(&path);
                None
            }
            TextAsset::Font { index, size } => {
                command
                    .arg(format!("-dump_attachment:{index}"))
                    .arg(&path)
                    .arg("-i")
                    .arg(&source.path)
                    .args([
                        "-map",
                        "0:v:0",
                        "-frames:v",
                        "0",
                        "-c",
                        "copy",
                        "-f",
                        "null",
                        "-",
                    ]);
                Some(size)
            }
        };
        let mut child = command
            .spawn()
            .context("open text asset")
            .map_err(RemuxError::failed)?;
        let result = tokio::select! {
            _ = tokio::time::sleep(WORKER_TIMEOUT) => stop(&mut child, "text asset timed out").await,
            result = wait(&mut child) => result,
        };
        result.map_err(RemuxError::failed)?;
        verify_source(source).await?;
        let length = tokio::fs::metadata(&path)
            .await
            .context("check text asset size")
            .map_err(RemuxError::failed)?
            .len();
        if length == 0
            || length >= MAX_SUBTITLE_BYTES
            || expected.is_some_and(|expected| length != expected)
        {
            return Err(RemuxError::failed(anyhow::anyhow!(
                "invalid text asset size"
            )));
        }
        tokio::fs::read(path)
            .await
            .context("read text asset")
            .map_err(RemuxError::failed)
    }

    pub fn h264_input(&self, track: &Track) -> Option<(H264Input, FrameSize)> {
        let (input, size) = track.h264_input()?;
        if !self.software_h264
            || (matches!(input, H264Input::Interlaced) && !self.software_deinterlace)
            || (matches!(input, H264Input::Main10 { color, .. } if color.needs_tonemap())
                && !self.software_tonemap)
            || (matches!(
                input,
                H264Input::Main10 {
                    color: Main10Color::DolbyVision5,
                    ..
                }
            ) && !self.dovi_tonemap)
            || (matches!(input.explicit_decoder(), Some(ExplicitVideoDecoder::Av1))
                && self.av1_decoder.is_none())
            || (matches!(input.explicit_decoder(), Some(ExplicitVideoDecoder::Vp9))
                && !self.vp9_decoder)
        {
            return None;
        }
        Some((input, size))
    }

    pub fn insert(&self, id: &str, plan: Plan) -> bool {
        let mut registry = self.registry.lock().expect("remux registry");
        if registry.closed || registry.entries.len() >= 128 {
            return false;
        }
        registry.entries.insert(
            id.to_owned(),
            Entry {
                plan: Arc::new(plan),
                last_request: Instant::now(),
            },
        );
        true
    }

    pub fn find(&self, id: &str, owner: &[u8], item: &str) -> Option<Arc<Plan>> {
        let mut registry = self.registry.lock().expect("remux registry");
        let entry = registry.entries.get_mut(id)?;
        if entry.plan.owner.token_hash != owner || entry.plan.item_id != item {
            return None;
        }
        entry.last_request = Instant::now();
        Some(Arc::clone(&entry.plan))
    }

    pub fn active_for_device(&self, owner: &[u8], device: &str) -> Option<Arc<Plan>> {
        self.registry
            .lock()
            .expect("remux registry")
            .entries
            .values()
            .filter(|entry| {
                entry.plan.owner.token_hash == owner
                    && entry.plan.owner.device_id.as_deref() == Some(device)
                    && entry.plan.initialized()
            })
            .max_by_key(|entry| entry.last_request)
            .map(|entry| Arc::clone(&entry.plan))
    }

    pub fn stop(&self, owner: &[u8], id: Option<&str>, item: Option<&str>) {
        self.remove(|key, entry| {
            entry.plan.owner.token_hash == owner
                && id.is_none_or(|id| id == key)
                && item.is_none_or(|item| item == entry.plan.item_id)
        });
    }

    pub fn stop_disallowed(&self, account: &crate::store::Account) {
        self.remove(|_, entry| {
            entry.plan.owner.user_id == account.id
                && (!account.libraries.allows(&entry.plan.owner.library_id)
                    || !entry.plan.allows(account.transcode))
        });
    }

    pub fn stop_library(&self, library: &str) {
        self.remove(|_, entry| entry.plan.owner.library_id == library);
    }

    pub fn stop_items(&self, items: &std::collections::BTreeSet<String>) {
        self.remove(|_, entry| items.contains(&entry.plan.item_id));
    }

    pub fn stop_all(&self) {
        let mut registry = self.registry.lock().expect("remux registry");
        registry.closed = true;
        self.indexes.stop();
        for (_, entry) in registry.entries.drain() {
            entry.plan.cancel.cancel();
        }
    }

    pub async fn drained(&self) {
        // Include workers whose HTTP request already disconnected.
        let _permits = self.slots.acquire_many(WORKER_SLOTS).await;
        if let Some(feed) = &self.tcp_feed {
            feed.drained().await;
        }
    }

    pub async fn reap(self: Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            self.remove(|_, entry| entry.last_request.elapsed() >= PLAYBACK_IDLE);
        }
    }

    fn remove(&self, predicate: impl Fn(&str, &Entry) -> bool) {
        self.registry
            .lock()
            .expect("remux registry")
            .entries
            .retain(|id, entry| {
                if predicate(id, entry) {
                    entry.plan.cancel.cancel();
                    false
                } else {
                    true
                }
            });
    }

    pub async fn timeline<'a>(&self, plan: &'a Arc<Plan>) -> Result<&'a [Segment], RemuxError> {
        plan.verify_source().await?;
        let segments = if let Some(segments) = plan.timeline.get() {
            segments
        } else if let Some(segments) = plan.fixed_duration.and_then(|duration| {
            encoded_segments(
                duration,
                plan.short_intro().then_some(plan.resume_seconds),
                self.native_hdr10_timeline(plan),
            )
        }) {
            plan.timeline
                .get_or_init(|| async {
                    Timeline {
                        segments,
                        input: Vec::new(),
                    }
                })
                .await
        } else {
            // Join the source flight before acquiring the session's timeline cell so another
            // request for this session can keep the scan alive if the first one disconnects.
            let index = self
                .indexes
                .get(plan.file()?, &self.slots, &plan.cancel)
                .await?;
            plan.timeline
                .get_or_try_init(|| async {
                    Ok(Timeline {
                        segments: segments_for(plan, &index).map_err(RemuxError::failed)?,
                        input: index.spans.clone(),
                    })
                })
                .await?
        };
        if plan.cancel.is_cancelled() {
            return Err(RemuxError::Cancelled);
        }
        plan.verify_source().await?;
        Ok(&segments.segments)
    }

    fn native_hdr10_timeline(&self, plan: &Plan) -> bool {
        self.vaapi_device
            .as_ref()
            .is_some_and(|device| device.hdr10_tonemap)
            && self.hevc_main10_vaapi
            && plan.short_intro()
    }

    pub async fn transport_runtime(
        &self,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Option<i64>> {
        let index = self
            .indexes
            .get(source, &self.slots, cancel)
            .await
            .map_err(|error| anyhow::anyhow!("index MPEG-TS clock: {error:?}"))?;
        Ok(index
            .duration
            .filter(|_| !index.spans.is_empty())
            .map(|duration| (duration * (1000 * TICKS_PER_MS) as f64).round() as i64))
    }

    pub async fn init(&self, plan: &Arc<Plan>) -> Result<Bytes, RemuxError> {
        let segments = self.timeline(plan).await?;
        let init = plan
            .init
            .get_or_try_init(|| async {
                let mut remaining = plan.resume_seconds;
                let ordinal = segments
                    .iter()
                    .position(|segment| {
                        remaining -= segment.duration;
                        remaining < 0.0
                    })
                    .unwrap_or(segments.len() - 1);
                let fragment = self.get_segment(plan, ordinal, false).await?;
                let bytes = tokio::fs::read(fragment.directory().join("init.mp4"))
                    .await
                    .context("read HLS initialization")
                    .map_err(RemuxError::failed)?;
                // The client can request this media more than once after reading init.
                // Hold only the opening fragment until playback requests a different one.
                let reuse = plan.fixed_duration.is_some();
                Ok(Initialization {
                    bytes: Bytes::from(bytes),
                    first_media: Mutex::new(reuse.then_some((ordinal, fragment))),
                })
            })
            .await?;
        if plan.cancel.is_cancelled() {
            return Err(RemuxError::Cancelled);
        }
        plan.verify_source().await?;
        Ok(init.bytes.clone())
    }

    pub async fn segment(
        &self,
        plan: &Arc<Plan>,
        ordinal: usize,
    ) -> Result<Arc<Fragment>, RemuxError> {
        self.get_segment(plan, ordinal, true).await
    }

    async fn get_segment(
        &self,
        plan: &Arc<Plan>,
        ordinal: usize,
        requested: bool,
    ) -> Result<Arc<Fragment>, RemuxError> {
        let segments = self.timeline(plan).await?;
        let segment = *segments.get(ordinal).ok_or(RemuxError::NoSuchSegment)?;
        let lookahead = requested && self.native_hdr10_timeline(plan) && plan.keeps_h264_cadence();
        if lookahead {
            plan.pending
                .lock()
                .expect("pending remux fragments")
                .requested(ordinal);
        }
        let first = plan.init.get().and_then(|init| {
            let mut first = init.first_media.lock().expect("initial media fragment");
            if let Some((first_ordinal, fragment)) = first.as_ref()
                && *first_ordinal == ordinal
            {
                return Some(Arc::clone(fragment));
            }
            *first = None;
            None
        });
        let fragment = match first {
            Some(fragment) => fragment,
            None => {
                let subtitle = self.prepare_subtitle(plan).await?;
                let flight = {
                    let mut pending = plan.pending.lock().expect("pending remux fragments");
                    pending
                        .requests
                        .retain(|_, flight| flight.strong_count() != 0);
                    if let Some(flight) = pending.requests.get(&ordinal).and_then(Weak::upgrade) {
                        flight
                    } else {
                        let flight = self.start_fragment(plan, segment, subtitle, false)?;
                        pending.requests.insert(ordinal, Arc::downgrade(&flight));
                        flight
                    }
                };
                flight.wait(&plan.cancel).await?
            }
        };
        plan.verify_source().await?;
        if lookahead && let Some(next) = segments.get(ordinal + 1) {
            self.look_ahead(plan, ordinal, *next);
        }
        if plan.container == HlsContainer::MpegTs {
            plan.ts_started.store(true, Ordering::Relaxed);
        }
        Ok(fragment)
    }

    fn look_ahead(&self, plan: &Arc<Plan>, ordinal: usize, segment: Segment) {
        let mut pending = plan.pending.lock().expect("pending remux fragments");
        let next = ordinal + 1;
        if pending.last_requested != Some(ordinal)
            || plan.cancel.is_cancelled()
            || pending
                .lookahead
                .as_ref()
                .is_some_and(|(index, _)| *index == next)
        {
            return;
        }
        // Release the just-served lookahead. A seek also releases an obsolete job
        // unless another request has already joined it.
        pending.lookahead = None;
        let flight = pending
            .requests
            .get(&next)
            .and_then(Weak::upgrade)
            .or_else(|| self.start_fragment(plan, segment, None, true).ok());
        if let Some(flight) = flight {
            pending.requests.insert(next, Arc::downgrade(&flight));
            pending.lookahead = Some((next, flight));
        }
    }

    async fn prepare_subtitle(&self, plan: &Arc<Plan>) -> Result<Option<Arc<TempDir>>, RemuxError> {
        let Some(subtitle) = &plan.subtitle else {
            return Ok(None);
        };
        let flight = {
            let mut state = subtitle.extraction.lock().expect("subtitle extraction");
            let pending = match state.as_ref() {
                Some(SubtitleExtraction::Ready(directory)) => return Ok(Some(directory.clone())),
                Some(SubtitleExtraction::Running(flight)) => flight.upgrade(),
                None => None,
            };
            if let Some(flight) = pending {
                flight
            } else {
                let slot = self
                    .slots
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| RemuxError::Busy)?;
                let directory = tempfile::tempdir_in(self.scratch.path())
                    .context("create subtitle scratch")
                    .map_err(RemuxError::failed)?;
                let cancel = plan.cancel.child_token();
                let (flight, send) = Flight::new(&cancel);
                *state = Some(SubtitleExtraction::Running(Arc::downgrade(&flight)));
                let plan = Arc::clone(plan);
                let (index, codec) = (subtitle.index, subtitle.codec);
                tokio::spawn(async move {
                    let _slot = slot;
                    let result = async {
                        plan.verify_source().await?;
                        let copy = extract_subtitle(
                            &plan.file()?.path,
                            index,
                            codec,
                            directory.path(),
                            &cancel,
                        )
                        .await;
                        plan.verify_source().await?;
                        worker_result(&cancel, copy)?;
                        let directory = Arc::new(directory);
                        let subtitle = plan.subtitle.as_ref().expect("selected subtitle");
                        *subtitle.extraction.lock().expect("subtitle extraction") =
                            Some(SubtitleExtraction::Ready(directory.clone()));
                        Ok(directory)
                    }
                    .await;
                    drop(_slot);
                    let _ = send.send(Some(result));
                });
                flight
            }
        };
        flight.wait(&plan.cancel).await.map(Some)
    }

    fn start_fragment(
        &self,
        plan: &Arc<Plan>,
        segment: Segment,
        subtitle: Option<Arc<TempDir>>,
        lookahead: bool,
    ) -> Result<Arc<Flight<Fragment>>, RemuxError> {
        let mut slot = self
            .slots
            .clone()
            .try_acquire_many_owned(if lookahead { 2 } else { 1 })
            .map_err(|_| RemuxError::Busy)?;
        if lookahead {
            // Leave a worker available for a foreground request.
            drop(slot.split(1));
        }
        let directory = tempfile::tempdir_in(self.scratch.path())
            .context("create remux scratch")
            .map_err(RemuxError::failed)?;
        let cancel = plan.cancel.child_token();
        let (flight, send) = Flight::new(&cancel);
        let plan = Arc::clone(plan);
        let (software_decoder, device_decode) = match plan.video {
            HlsVideo::H264 { sizing, .. } => match sizing.input.explicit_decoder() {
                Some(ExplicitVideoDecoder::Av1) => (self.av1_decoder, self.av1_vaapi),
                Some(ExplicitVideoDecoder::Vp9) => {
                    let available = if matches!(sizing.input, H264Input::Main10 { .. }) {
                        self.vp9_hdr_vaapi
                    } else {
                        self.vp9_vaapi
                    };
                    (Some("vp9"), available)
                }
                None => (
                    None,
                    match sizing.input {
                        H264Input::Main10 {
                            codec: Main10Codec::Hevc,
                            ..
                        } => self.hevc_main10_vaapi,
                        H264Input::Sdr8 {
                            decoder: Some(decoder),
                            ..
                        } => self.sdr8_vaapi.contains(&decoder),
                        _ => false,
                    },
                ),
            },
            HlsVideo::HevcHdr10 { .. } => (None, self.hevc_hdr10_vaapi),
            HlsVideo::Av1 { .. } => (None, self.allow_av1_encoding),
            HlsVideo::Copy { .. } => (None, false),
        };
        let vaapi_device = self.vaapi_device.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let result = async {
                plan.verify_source().await?;
                let started = Instant::now();
                let result = package_fragment(
                    &plan,
                    segment,
                    directory.path(),
                    &cancel,
                    (vaapi_device.as_ref(), device_decode),
                    subtitle.as_ref().map(|directory| directory.path()),
                    software_decoder,
                )
                .await;
                plan.verify_source().await?;
                let stages = worker_result(&cancel, result)?;
                plan.observation
                    .lock()
                    .expect("playback observation")
                    .fragment = Some((started.elapsed(), stages));
                Ok(Arc::new(Fragment { directory }))
            }
            .await;
            let _ = send.send(Some(result));
        });
        Ok(flight)
    }
}

impl Fragment {
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }
}

impl RemuxError {
    fn failed(error: anyhow::Error) -> Self {
        Self::Failed(Arc::new(error))
    }
}

fn worker_result<T>(cancel: &CancellationToken, result: Result<T>) -> Result<T, RemuxError> {
    if cancel.is_cancelled() {
        return Err(RemuxError::Cancelled);
    }
    result.map_err(RemuxError::failed)
}

impl Plan {
    pub fn adaptive_web(mut self, enabled: bool) -> Self {
        self.adaptive_web = enabled;
        self
    }

    pub fn lower_rendition(&self) -> Option<&Arc<Self>> {
        if !self.adaptive_web || self.container != HlsContainer::Fmp4 || self.subtitle.is_some() {
            return None;
        }
        let HlsVideo::H264 {
            index,
            bitrate,
            bandwidth,
            level,
            max_level,
            mut sizing,
            ..
        } = self.video
        else {
            return None;
        };
        let PlaybackSource::File(file) = &self.source else {
            return None;
        };
        let high = self.output.get()?;
        if bitrate < 1_500_000 || high.size.height <= 540 {
            return None;
        }
        let limit = (bitrate / 3).min(2_500_000);
        sizing.profile = sizing.profile.tighten(SizeLimits {
            width: Some(high.size.width.min(854)),
            height: Some(high.size.height.min(480)),
        });
        sizing.normalization_bitrate = None;
        // Levels share the same cadence and source-time cuts, including the first resume window.
        sizing.frame_rate = high.frame_rate;
        sizing.allow_slower = false;
        let lower = self.lower.get_or_init(|| {
            Arc::new(Self {
                item_id: self.item_id.clone(),
                owner: self.owner.clone(),
                source: PlaybackSource::File(file.clone()),
                source_bitrate: self.source_bitrate,
                video: HlsVideo::H264 {
                    index,
                    bitrate: limit,
                    bandwidth: bandwidth - ((bitrate - limit) * 100 / 95),
                    level,
                    max_level,
                    sizing,
                },
                output: OnceLock::new(),
                container: self.container,
                audio: self.audio,
                reasons: self.reasons.clone(),
                subtitle: None,
                fixed_duration: self.fixed_duration,
                resume_seconds: self.resume_seconds,
                cancel: self.cancel.child_token(),
                timeline: self.timeline.clone(),
                init: OnceCell::new(),
                ts_started: AtomicBool::new(false),
                pending: Mutex::default(),
                observation: self.observation.clone(),
                adaptive_web: false,
                lower: OnceLock::new(),
            })
        });
        Some(lower)
    }

    pub fn rendition_attributes(&self) -> Option<(FrameSize, f64)> {
        self.output
            .get()
            .map(|output| (output.size, output.frame_rate))
    }

    pub fn note_delivery(
        &self,
        started: Instant,
        error: Option<&RemuxError>,
        media_rendition_lower: Option<bool>,
    ) {
        let failure = error.map(|error| match error {
            RemuxError::Cancelled => "Cancelled",
            RemuxError::Busy => "Worker busy",
            RemuxError::SourceChanged => "Media changed",
            RemuxError::NoSuchSegment => "Fragment unavailable",
            RemuxError::Failed(_) => "Packaging failed",
        });
        let mut observed = self.observation.lock().expect("playback observation");
        observed.wait = Some((started.elapsed(), failure));
        if let Some(lower) = media_rendition_lower.filter(|_| error.is_none()) {
            observed.last_delivery_lower = lower;
        }
    }

    pub fn observed_playback(&self) -> Value {
        let observation = self.observation.lock().expect("playback observation");
        json!({
            "LastFragmentWaitMs": observation.wait.map(|(wait, _)| wait.as_millis() as u64),
            "LastFragmentError": observation.wait.and_then(|(_, message)| message),
            "LastSuccessfulJob": observation.fragment.as_ref().map(|(elapsed, stages)| json!({
                "WorkerMs": elapsed.as_millis() as u64,
                "VideoDecode": stages.video_decode,
                "Scale": stages.scale,
                "ToneMap": stages.tone_map,
                "VideoEncode": stages.video_encode,
                "Audio": stages.audio,
            })),
        })
    }

    pub fn transport(&self) -> jellyfin_protocol::PlayMethod {
        use jellyfin_protocol::PlayMethod;
        if matches!(self.video, HlsVideo::Copy { .. })
            && !matches!(self.audio, HlsAudio::Aac { .. })
        {
            PlayMethod::DirectStream
        } else {
            PlayMethod::Transcode
        }
    }

    pub fn allows(&self, policy: crate::store::TranscodePolicy) -> bool {
        policy.allows(
            !matches!(self.video, HlsVideo::Copy { .. }),
            matches!(self.audio, HlsAudio::Aac { .. }),
        )
    }

    fn keeps_h264_cadence(&self) -> bool {
        matches!(self.video, HlsVideo::H264 { sizing, .. } if self.output.get()
            .is_some_and(|output| output.frame_rate == sizing.source_rate))
    }

    pub fn item_id(&self) -> &str {
        &self.item_id
    }

    pub fn transcoding_info(&self, video: &Video) -> Value {
        if let Some(lower) = self.lower.get()
            && self
                .observation
                .lock()
                .expect("playback observation")
                .last_delivery_lower
        {
            return lower.transcoding_info(video);
        }
        let track = |index| video.tracks.iter().find(|track| track.index == index);
        let picture = track(self.video.index());
        let (size, video_rate) = match self.video {
            HlsVideo::H264 { bitrate, .. } => {
                (self.output.get().map(|output| output.size), Some(bitrate))
            }
            HlsVideo::HevcHdr10 { size, bitrate, .. } | HlsVideo::Av1 { size, bitrate, .. } => {
                (Some(size), Some(bitrate))
            }
            HlsVideo::Copy { .. } => (
                picture.and_then(Track::frame_size),
                picture.and_then(Track::bitrate),
            ),
        };
        let audio = self.audio.index().and_then(track);
        let (audio_codec, channels, audio_rate) = match self.audio {
            HlsAudio::Silent => (None, None, Some(0)),
            HlsAudio::Aac { channels, .. } => (
                Some("aac"),
                Some(channels),
                Some(u64::from(aac_bitrate(channels))),
            ),
            HlsAudio::Copy { .. } => (
                audio.and_then(|track| track.codec_name.as_deref()),
                audio.and_then(Track::channels),
                audio.and_then(Track::bitrate),
            ),
        };
        json!({
            "VideoCodec": self.video.codec(),
            "AudioCodec": audio_codec,
            "Container": self.container.extension(),
            "Width": size.map(|size| size.width),
            "Height": size.map(|size| size.height),
            "AudioChannels": channels,
            "Bitrate": video_rate.zip(audio_rate).map(|(video, audio)| video.saturating_add(audio)),
            "IsVideoDirect": !self.video.encodes(),
            "IsAudioDirect": matches!(self.audio, HlsAudio::Copy { .. }),
            "TranscodeReasons": self.reasons,
        })
    }

    pub fn with_reasons(mut self, reasons: Vec<&'static str>) -> Self {
        self.reasons = reasons;
        self
    }

    fn short_intro(&self) -> bool {
        self.fixed_duration.is_some()
            && matches!(
                self.video,
                HlsVideo::H264 { sizing, .. }
                    if sizing.allow_uhd && matches!(sizing.input, H264Input::Main10 {
                        codec: Main10Codec::Hevc,
                        color: Main10Color::Hdr10,
                    })
            )
    }

    pub fn initialized(&self) -> bool {
        if self
            .lower
            .get()
            .is_some_and(|variant| variant.initialized())
        {
            return true;
        }
        if self.is_live() {
            return self.ts_started.load(Ordering::Relaxed);
        }
        match self.container {
            HlsContainer::Fmp4 => self.init.get().is_some(),
            HlsContainer::MpegTs => self.ts_started.load(Ordering::Relaxed),
        }
    }

    pub async fn verify_source(&self) -> Result<(), RemuxError> {
        if self.cancel.is_cancelled() {
            return Err(RemuxError::Cancelled);
        }
        match &self.source {
            PlaybackSource::Live(live) => live.verify_source().await?,
            PlaybackSource::File(source) => verify_source(source).await?,
        }
        if self.cancel.is_cancelled() {
            return Err(RemuxError::Cancelled);
        }
        Ok(())
    }

    pub fn select_output(&self, explicit: SizeLimits, max_framerate: Option<f64>) -> bool {
        if let HlsVideo::HevcHdr10 {
            size, frame_rate, ..
        }
        | HlsVideo::Av1 {
            size, frame_rate, ..
        } = self.video
        {
            // The negotiated geometry and level must describe every fragment.
            return explicit.width.is_none_or(|cap| size.width <= cap)
                && explicit.height.is_none_or(|cap| size.height <= cap)
                && max_framerate.is_none_or(|cap| frame_rate <= cap);
        }
        let HlsVideo::H264 {
            sizing,
            level,
            max_level,
            ..
        } = self.video
        else {
            return true;
        };
        if explicit == SizeLimits::default()
            && max_framerate.is_none()
            && self.output.get().is_some()
        {
            return true;
        }
        let frame_rate = max_framerate.map_or(sizing.frame_rate, |cap| cap.min(sizing.frame_rate));
        if frame_rate < sizing.frame_rate && (!sizing.allow_slower || frame_rate < 1.0) {
            return false;
        }
        let Some(size) = sizing.fit(sizing.limits(explicit, frame_rate), max_level) else {
            return false;
        };
        if !sizing.allow_smaller
            && Some(size)
                != sizing.fit(
                    sizing.limits(SizeLimits::default(), sizing.frame_rate),
                    max_level,
                )
        {
            return false;
        }
        let Some(required_level) = h264_level(size, frame_rate) else {
            return false;
        };
        let level = level.max(required_level);
        if level > max_level {
            return false;
        }
        // An initialization segment and every media fragment must describe the same stream.
        let output = VideoOutput {
            size,
            frame_rate,
            level,
        };
        *self.output.get_or_init(|| output) == output
    }

    pub fn encoder_accepts_size(&self) -> bool {
        self.output
            .get()
            .is_none_or(|output| output.size.height.is_multiple_of(2))
    }

    pub fn bandwidth(&self) -> Option<u64> {
        match self.video {
            HlsVideo::H264 { bandwidth, .. }
            | HlsVideo::HevcHdr10 { bandwidth, .. }
            | HlsVideo::Av1 { bandwidth, .. } => Some(bandwidth),
            HlsVideo::Copy { .. } => self.source_bitrate,
        }
    }

    pub fn video_range(&self) -> Option<&'static str> {
        match self.video {
            HlsVideo::Copy {
                codec: CopiedVideo::HevcHdr10,
                ..
            }
            | HlsVideo::HevcHdr10 { .. } => Some("PQ"),
            HlsVideo::Av1 { .. } => Some("SDR"),
            _ => None,
        }
    }

    pub fn av1_codec_string(&self) -> Option<String> {
        if !matches!(self.video, HlsVideo::Av1 { .. }) {
            return None;
        }
        let audio = match self.audio {
            HlsAudio::Silent => "",
            HlsAudio::Copy {
                codec: CopiedAudio::Opus,
                ..
            } => ",opus",
            HlsAudio::Copy { .. } | HlsAudio::Aac { .. } => ",mp4a.40.2",
        };
        Some(format!("av01.0.{AV1_LEVEL:02}M.08{audio}"))
    }

    pub fn new(
        item_id: String,
        video: &Video,
        picture: HlsVideo,
        (container, audio): (HlsContainer, HlsAudio),
        owner: OfferOwner,
        start_ticks: i64,
        subtitle: Option<(i32, EmbeddedSubtitle)>,
    ) -> Self {
        Self {
            item_id,
            owner,
            source: match &video.source {
                VideoSource::File(file) => PlaybackSource::File(file.clone()),
                VideoSource::Tcp(address) => PlaybackSource::Live(live::Live::tcp(*address)),
            },
            source_bitrate: video.bitrate,
            video: picture,
            output: OnceLock::new(),
            container,
            audio,
            reasons: Vec::new(),
            fixed_duration: (container == HlsContainer::Fmp4
                && matches!(picture, HlsVideo::H264 { sizing, .. } if matches!(sizing.input,
                    H264Input::Main10 { color: Main10Color::Bt709 | Main10Color::UnspecifiedSdr, .. }
                    | H264Input::Main10 { codec: Main10Codec::Hevc, color: Main10Color::Hdr10, .. }
                ))
                && matches!(audio, HlsAudio::Aac { .. })
                && subtitle.is_none())
            .then(|| video.zero_based_matroska_duration())
            .flatten(),
            subtitle: subtitle.map(|(index, codec)| BurnInSubtitle {
                index,
                codec,
                extraction: Mutex::default(),
            }),
            resume_seconds: if picture.encodes() {
                start_ticks.max(0) as f64 / (1000 * TICKS_PER_MS) as f64
            } else {
                0.0
            },
            cancel: CancellationToken::new(),
            timeline: Arc::default(),
            init: OnceCell::new(),
            ts_started: AtomicBool::new(false),
            pending: Mutex::default(),
            observation: Arc::default(),
            adaptive_web: false,
            lower: OnceLock::new(),
        }
    }

    pub fn follow_recording(mut self, source: Source) -> Self {
        self.source = PlaybackSource::Live(live::Live::recording(source));
        self
    }

    pub fn is_live(&self) -> bool {
        matches!(self.source, PlaybackSource::Live(_))
    }

    fn file(&self) -> Result<&Source, RemuxError> {
        match &self.source {
            PlaybackSource::File(source) => Ok(source),
            PlaybackSource::Live(_) => Err(RemuxError::NoSuchSegment),
        }
    }
}

async fn verify_source(source: &Source) -> Result<(), RemuxError> {
    if source.is_current().await {
        Ok(())
    } else {
        Err(RemuxError::SourceChanged)
    }
}

#[derive(Clone, Copy)]
pub struct Segment {
    pub duration: f64,
    start: Option<f64>,
    end: Option<f64>,
}

struct Timeline {
    segments: Vec<Segment>,
    input: Vec<index::TransportSpan>,
}

impl Timeline {
    async fn input(&self, command: &mut Command, source: &Source, directory: &Path) -> Result<()> {
        if self.input.is_empty() {
            command.arg("-i").arg(&source.path);
            return Ok(());
        }
        ensure!(
            cfg!(unix),
            "discontinuous MPEG-TS requires Unix file slices"
        );
        // The concat demuxer seeks on the virtual clock. Each subfile selects a
        // byte range so input seeks cannot land in a different occurrence of a raw timestamp.
        let mut manifest = String::from("ffconcat version 1.0\n");
        for (index, span) in self.input.iter().enumerate() {
            let end = self
                .input
                .get(index + 1)
                .map_or(source.size(), |next| next.offset);
            writeln!(
                manifest,
                "file 'subfile,,start,{},end,{end},,:source.ts'\nduration {:.6}",
                span.offset, span.duration
            )?;
        }
        tokio::fs::write(directory.join("input.ffconcat"), manifest).await?;
        #[cfg(unix)]
        tokio::fs::symlink(&source.path, directory.join("source.ts")).await?;
        command.args([
            "-protocol_whitelist",
            "file,subfile",
            "-format_whitelist",
            "concat,mpegts",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            "input.ffconcat",
        ]);
        Ok(())
    }
}

// Encoded tracks can use presentation-time cuts. FFmpeg seeks to the preceding
// keyframe and trims both outputs, so the VOD manifest needs only the indexed runtime.
fn encoded_segments(
    duration_ticks: i64,
    short_start_at: Option<f64>,
    bridge_startup: bool,
) -> Option<Vec<Segment>> {
    let second = 1000 * TICKS_PER_MS;
    let span = SEGMENT_SECONDS as i64 * second;
    if duration_ticks <= 0 || duration_ticks > MAX_FIXED_SEGMENTS * span {
        return None;
    }
    let resume_window = short_start_at.map(|position| {
        let ticks = (position * second as f64) as i64;
        let window = ticks.clamp(0, duration_ticks - 1) / span * span;
        if window >= span && duration_ticks - window < second {
            window - span
        } else {
            window
        }
    });
    let mut start = 0;
    let mut segments = Vec::new();
    // Keep a sub-second tail with the preceding fragment.
    loop {
        // Resume waits for the fragment containing its saved position, just like
        // a fresh start waits for segment zero. Keep both windows quick to encode.
        let length = match resume_window {
            Some(resume) if start < span || (resume..resume + span).contains(&start) => 2 * second,
            Some(resume)
                if bridge_startup
                    && (start < 2 * span
                        || (resume + span..resume + 2 * span).contains(&start)) =>
            {
                // Give the player more media before the first full-length encode.
                3 * second
            }
            _ => span,
        };
        if duration_ticks - start < length + second {
            break;
        }
        let end = start + length;
        segments.push(Segment {
            duration: length as f64 / second as f64,
            start: (start > 0).then_some(start as f64 / second as f64),
            end: Some(end as f64 / second as f64),
        });
        start = end;
    }
    segments.push(Segment {
        duration: (duration_ticks - start) as f64 / second as f64,
        start: (start > 0).then_some(start as f64 / second as f64),
        end: Some(duration_ticks as f64 / second as f64),
    });
    Some(segments)
}

#[cfg(test)]
mod timeline_tests {
    use super::{TICKS_PER_MS, encoded_segments};

    #[test]
    fn encoded_timeline_keeps_the_short_tail_with_the_last_fragment() {
        let segments = encoded_segments(18_250 * TICKS_PER_MS, None, false).unwrap();
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].start, None);
        assert_eq!(segments[0].end, Some(6.0));
        assert_eq!(segments[1].start, Some(6.0));
        assert_eq!(segments[1].end, Some(12.0));
        assert_eq!(segments[2].start, Some(12.0));
        assert_eq!(segments[2].end, Some(18.25));
        assert_eq!(segments[2].duration, 6.25);
        assert_eq!(
            segments.iter().map(|segment| segment.duration).sum::<f64>(),
            18.25
        );
    }

    #[test]
    fn short_intro_reaches_the_same_six_second_grid() {
        let segments = encoded_segments(18_250 * TICKS_PER_MS, Some(0.0), false).unwrap();
        assert_eq!(segments.len(), 5);
        assert_eq!(segments[0].end, Some(2.0));
        assert_eq!(segments[1].start, Some(2.0));
        assert_eq!(segments[1].end, Some(4.0));
        assert_eq!(segments[2].start, Some(4.0));
        assert_eq!(segments[2].end, Some(6.0));
        assert_eq!(segments[3].end, Some(12.0));
        assert_eq!(segments[4].end, Some(18.25));
    }

    #[test]
    fn short_resume_only_splits_its_saved_window() {
        let segments = encoded_segments(42_250 * TICKS_PER_MS, Some(26.5), false).unwrap();
        let boundaries = segments
            .iter()
            .map(|segment| segment.end.unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            boundaries,
            [
                2.0, 4.0, 6.0, 12.0, 18.0, 24.0, 26.0, 28.0, 30.0, 36.0, 42.25
            ]
        );
        let segments = encoded_segments(42_250 * TICKS_PER_MS, Some(42.1), false).unwrap();
        assert_eq!(segments.last().unwrap().start, Some(40.0));
    }

    #[test]
    fn native_startup_builds_buffer_before_requesting_full_fragments() {
        let segments = encoded_segments(48_250 * TICKS_PER_MS, Some(25.1), true).unwrap();
        let boundaries = segments
            .iter()
            .map(|segment| segment.end.unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            boundaries,
            [
                2.0, 4.0, 6.0, 9.0, 12.0, 18.0, 24.0, 26.0, 28.0, 30.0, 33.0, 36.0, 42.0, 48.25
            ]
        );
    }

    #[test]
    fn encoded_timeline_does_not_allocate_from_an_unbounded_header_duration() {
        assert!(encoded_segments(0, None, false).is_none());
        assert!(encoded_segments(i64::MAX, Some(7.0), true).is_none());
    }
}

#[cfg(test)]
mod lookahead_tests {
    use super::{CancellationToken, Flight, PendingFragments, RemuxError};

    #[test]
    fn repeated_reads_keep_the_next_job_and_a_seek_releases_it() {
        let cancel = CancellationToken::new();
        let (flight, _) = Flight::new(&cancel);
        let mut pending = PendingFragments {
            lookahead: Some((7, flight)),
            ..Default::default()
        };
        pending.requested(6);
        assert!(!cancel.is_cancelled());
        pending.requested(26);
        assert!(pending.lookahead.is_none() && cancel.is_cancelled());
    }

    #[test]
    fn a_failed_lookahead_does_not_replace_a_foreground_retry() {
        let cancel = CancellationToken::new();
        let (flight, result) = Flight::new(&cancel);
        result.send(Some(Err(RemuxError::Cancelled))).unwrap();
        let mut pending = PendingFragments {
            lookahead: Some((7, flight)),
            ..Default::default()
        };
        pending.requested(7);
        assert!(pending.lookahead.is_none());
    }
}

fn segments_for(plan: &Plan, index: &PacketIndex) -> Result<Vec<Segment>> {
    let video = index
        .streams
        .get(&plan.video.index())
        .context("remux video stream is missing")?;
    ensure!(
        !video.keyframes.is_empty(),
        "remux source has no timed video keyframe"
    );
    let audio = plan.audio.index().and_then(|id| index.streams.get(&id));
    let mut segments = Vec::new();
    let mut playlist_start = 0.0;
    let mut start = None;
    for keyframe in video.keyframes.iter().skip(1) {
        let pts = keyframe.pts - index.start;
        // Encoded pictures start on presentation boundaries. Copy jobs keep decode order.
        let cut = if plan.video.encodes() {
            Some(pts)
        } else {
            keyframe.dts.map(|dts| dts - index.start)
        };
        if pts >= playlist_start + SEGMENT_SECONDS
            && let Some(cut) = cut
            && start.is_none_or(|start| cut > start)
        {
            segments.push(Segment {
                duration: pts - playlist_start,
                start,
                end: Some(cut),
            });
            playlist_start = pts;
            start = Some(cut);
        }
    }
    let last_end = audio.map_or(video.end, |audio| video.end.max(audio.end)) - index.start;
    let duration = if last_end > playlist_start {
        last_end
    } else {
        index.duration.unwrap_or(0.0)
    };
    ensure!(
        duration > playlist_start,
        "remux final segment has no duration"
    );
    segments.push(Segment {
        duration: duration - playlist_start,
        start,
        end: None,
    });
    ensure!(
        !plan.video.encodes()
            || segments
                .iter()
                .all(|segment| segment.duration <= MAX_ENCODE_SEGMENT_SECONDS),
        "video keyframes are too far apart for bounded encoding"
    );
    Ok(segments)
}

fn media_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mov,matroska,webm,flv,mpegts,avi",
        ]);
    command
}

async fn extract_subtitle(
    source: &Path,
    index: i32,
    codec: EmbeddedSubtitle,
    directory: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    // Retain earlier cues on the source clock without reading video in fragment workers.
    let path = directory.join("subtitle.mks");
    ensure!(!cancel.is_cancelled(), "subtitle copy cancelled");
    let mut command = media_command("ffmpeg");
    command.args(["-nostdin", "-copyts"]);
    if codec == EmbeddedSubtitle::Ass {
        command.arg("-start_at_zero");
    }
    command
        .args(["-i"])
        .arg(source)
        .args(["-map", &format!("0:{index}")]);
    if codec == EmbeddedSubtitle::Ass {
        // Keep attachment filenames and MIME types for libass to load from the container.
        command.args(["-map", "0:t?", "-c:t", "copy"]);
    } else {
        command.args(["-map_metadata", "-1"]);
    }
    let mut child = command
        .args([
            "-map_chapters",
            "-1",
            "-c:s",
            "copy",
            "-avoid_negative_ts",
            "disabled",
            "-fs",
            &MAX_SUBTITLE_BYTES.to_string(),
            "-f",
            "matroska",
        ])
        .arg(&path)
        .spawn()
        .context("extract subtitle stream for burn-in")?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => stop(&mut child, "subtitle copy cancelled").await?,
        _ = tokio::time::sleep(WORKER_TIMEOUT) => stop(&mut child, "subtitle copy timed out").await?,
        result = wait(&mut child) => result?,
    }
    let length = tokio::fs::metadata(&path).await?.len();
    ensure!(
        length > 0 && length < MAX_SUBTITLE_BYTES,
        "subtitle input exceeds the extraction limit"
    );
    Ok(())
}

fn video_trim(segment: Segment) -> String {
    let mut filter = format!("trim=start={:.6}", segment.start.unwrap_or(0.0));
    if let Some(end) = segment.end {
        filter.push_str(&format!(":end={end:.6}"));
    }
    filter
}

fn vaapi_bt709_scale(size: FrameSize) -> String {
    format!(
        "scale_vaapi=w={}:h={}:format=nv12:out_color_matrix=bt709:out_range=tv:out_color_primaries=bt709:out_color_transfer=bt709",
        size.width, size.height
    )
}

async fn package_fragment(
    plan: &Plan,
    segment: Segment,
    directory: &Path,
    cancel: &CancellationToken,
    (vaapi_device, device_decode): (Option<&VaapiDevice>, bool),
    subtitle: Option<&Path>,
    software_decoder: Option<&str>,
) -> Result<FragmentStages> {
    let mut command = media_command("ffmpeg");
    let subtitle = plan
        .subtitle
        .as_ref()
        .zip(subtitle)
        .map(|(track, directory)| (track.codec, directory));
    command
        .current_dir(directory)
        .args(["-nostdin", "-fflags", "+genpts"]);
    let input = match plan.video {
        HlsVideo::H264 { sizing, .. } => Some(sizing.input),
        HlsVideo::Copy { .. } | HlsVideo::HevcHdr10 { .. } | HlsVideo::Av1 { .. } => None,
    };
    let main10_color = match input {
        Some(H264Input::Main10 { color, .. }) => Some(color),
        _ => None,
    };
    let tone_map = main10_color.is_some_and(Main10Color::needs_tonemap);
    let dovi5 = main10_color == Some(Main10Color::DolbyVision5);
    let deinterlace = matches!(input, Some(H264Input::Interlaced));
    let explicit_decoder = input.and_then(H264Input::explicit_decoder);
    let sdr8_color = match input {
        Some(H264Input::Profile0 { color, .. } | H264Input::Sdr8 { color, .. }) => Some(color),
        _ => None,
    };
    let bt709_sdr = sdr8_color == Some(Sdr8Color::Bt709);
    // Untagged SDR keeps its unspecified color properties through the software filter graph.
    let bt709_output =
        main10_color.is_some_and(|color| color != Main10Color::UnspecifiedSdr) || bt709_sdr;
    // The device path can drop individual color properties on partially tagged SDR.
    let vaapi_device = vaapi_device.filter(|_| sdr8_color != Some(Sdr8Color::Other));
    let decode_device = vaapi_device.filter(|_| device_decode);
    let vaapi = match plan.video {
        HlsVideo::H264 { .. } => {
            // Deinterlacing, subtitle burn-in and cadence conversion use CPU frames.
            decode_device.filter(|_| subtitle.is_none() && plan.keeps_h264_cadence())
        }
        HlsVideo::HevcHdr10 { .. } => decode_device,
        HlsVideo::Av1 { .. } => Some(decode_device.context("AV1 encoding requires VA-API")?),
        _ => None,
    };
    let upload_device = vaapi_device.filter(|_| vaapi.is_none() && input.is_some());
    let native_tonemap = plan.short_intro() && vaapi.is_some_and(|device| device.hdr10_tonemap);
    if let Some(device) = vaapi {
        command.args(["-hwaccel", "vaapi", "-hwaccel_device"]);
        if tone_map && !native_tonemap {
            // Share the device between the decoder and the upload after CPU tone mapping.
            let filter_threads = if plan
                .output
                .get()
                .is_some_and(|output| output.size.width > 1920 || output.size.height > 1080)
            {
                std::thread::available_parallelism().map_or(2, |cpus| {
                    let cpus = cpus.get();
                    // Allow extra CPU mapping threads when each job slot has room.
                    let per_worker = (cpus / WORKER_SLOTS as usize).clamp(4, 6);
                    cpus.clamp(2, per_worker)
                })
            } else {
                2
            };
            command.arg("hdrva").args([
                "-init_hw_device",
                &format!("vaapi=hdrva:{}", device.path.display()),
                "-filter_hw_device",
                "hdrva",
                "-filter_threads",
                &filter_threads.to_string(),
            ]);
        } else {
            command.arg(&device.path);
        }
        command.args(["-hwaccel_output_format", "vaapi"]);
    } else if main10_color.is_some()
        || explicit_decoder.is_some()
        || deinterlace
        || matches!(plan.video, HlsVideo::HevcHdr10 { .. })
    {
        let filter_threads = if main10_color == Some(Main10Color::Hdr10)
            && plan
                .output
                .get()
                .is_some_and(|output| output.size.width > 1920 || output.size.height > 1080)
            && std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() >= 6)
        {
            "4"
        } else {
            "2"
        };
        command.args(["-threads:v", "2", "-filter_threads", filter_threads]);
    }
    if let Some(device) = upload_device {
        // Upload the result of the CPU decode and filter graph.
        command.args([
            "-init_hw_device",
            &format!("vaapi=encode:{}", device.path.display()),
            "-filter_hw_device",
            "encode",
        ]);
    }
    if let HlsVideo::Av1 { input, .. } = plan.video {
        command.args([&format!("-c:{}", plan.video.index()), input.decoder()]);
    } else if let Some(codec) = explicit_decoder {
        let decoder = if vaapi.is_some() {
            codec.name()
        } else {
            software_decoder.context("no software decoder for the selected codec")?
        };
        command.args([&format!("-c:{}", plan.video.index()), decoder]);
    }
    if let Some(start) = segment.start {
        // Demuxers seek to a nearby indexed keyframe. Allow a little preroll and discard
        // packets by decode time so B-frame presentation order cannot cut a GOP in half.
        command.args(["-ss", &format!("{:.6}", (start - 1.0).max(0.0))]);
    }
    plan.timeline
        .get()
        .expect("fragment timeline")
        .input(
            &mut command,
            plan.file()
                .map_err(|_| anyhow::anyhow!("VOD file is missing"))?,
            directory,
        )
        .await?;
    if let Some((EmbeddedSubtitle::Pgs, directory)) = subtitle {
        // FFmpeg probes the native canvas from the compact subtitle input.
        // Synchronize its absolute packet clock to the video input's start time.
        command
            .args(["-isync", "0", "-i"])
            .arg(directory.join("subtitle.mks"))
            .args(["-map", "[burned]"]);
    } else {
        command.args(["-map", &format!("0:{}", plan.video.index())]);
    }
    command.args([
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-copyts",
        "-start_at_zero",
        "-avoid_negative_ts",
        "disabled",
        "-c",
        "copy",
    ]);
    if let Some(audio) = plan.audio.index() {
        command.args(["-map", &format!("0:{audio}")]);
    }
    if plan.container == HlsContainer::Fmp4 && plan.video.codec() == "hevc" {
        command.args(["-tag:v", "hvc1"]);
    }
    let aac_tail = segment
        .end
        .filter(|_| matches!(plan.audio, HlsAudio::Aac { .. }));
    if !plan.video.encodes() {
        let mut drop = Vec::new();
        // A demuxer such as Matroska can reconstruct DTS with millisecond rounding after a seek.
        if let Some(start) = segment.start {
            drop.push(format!("lt(dts*tb\\,{:.6})", start - 0.0011));
        }
        if let Some(end) = aac_tail {
            // The encoder reads one more audio frame. Keep copied pictures on their own cut.
            drop.push(format!("gte(dts*tb\\,{:.6})", end - 0.0011));
        }
        if !drop.is_empty() {
            command.args(["-bsf:v", &format!("noise=drop={}", drop.join("+"))]);
        }
    }
    if let HlsAudio::Copy { codec, .. } = plan.audio {
        let mut filters = Vec::new();
        if let Some(start) = segment.start {
            filters.push(format!("noise=drop=lt(dts*tb\\,{:.6})", start - 0.000001));
        } else if matches!(codec, CopiedAudio::Aac { .. }) {
            // AAC encoder priming can precede movie time zero. The fMP4 muxer
            // stores decode time as unsigned, which Media3 validates.
            filters.push("noise=drop=lt(dts\\,0)".into());
        }
        if plan.container == HlsContainer::Fmp4 && matches!(codec, CopiedAudio::Aac { adts: true })
        {
            // The HLS muxer's nested MP4 muxer needs AAC without ADTS framing.
            filters.push("aac_adtstoasc".into());
        }
        if !filters.is_empty() {
            command.args(["-bsf:a", &filters.join(",")]);
        }
    }
    if let HlsVideo::HevcHdr10 {
        source,
        size,
        level,
        bitrate,
        ..
    } = plan.video
    {
        let mut filters = video_trim(segment);
        if vaapi.is_some() {
            if size != source {
                filters.push_str(&format!(
                    ",scale_vaapi=w={}:h={}:format=p010le",
                    size.width, size.height
                ));
            }
            command.args([
                "-c:v",
                "hevc_vaapi",
                "-level:v",
                &level.to_string(),
                "-sei",
                "hdr",
                "-b:v",
                &(bitrate / 2).to_string(),
            ]);
        } else {
            if size != source {
                filters.push_str(&format!(",scale={}:{}", size.width, size.height));
            }
            // FFmpeg passes the decoded mastering display and light levels to libx265.
            let level = format!("{}.{}", level / 30, (level % 30) / 3);
            command.args([
                "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
                "-crf", "22", "-x265-params",
                &format!("level-idc={level}:high-tier=0:open-gop=0:repeat-headers=1:pools=4:frame-threads=2:log-level=error"),
            ]);
        }
        command.args([
            "-vf",
            &filters,
            "-profile:v",
            HEVC_HDR10_PROFILE,
            "-color_range",
            "tv",
            "-colorspace",
            "bt2020nc",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
            "-bf",
            "0",
            "-maxrate:v",
            &bitrate.to_string(),
            "-bufsize:v",
            &bitrate.to_string(),
            "-fps_mode:v",
            "passthrough",
            "-enc_time_base:v",
            "1:90000",
        ]);
    }
    if let HlsVideo::Av1 { size, bitrate, .. } = plan.video {
        command.args([
            "-vf",
            &format!("{},{}", video_trim(segment), vaapi_bt709_scale(size)),
            "-c:v",
            "av1_vaapi",
            "-profile:v",
            "main",
            "-level:v",
            &AV1_LEVEL.to_string(),
            "-bf",
            "0",
            "-rc_mode",
            "VBR",
            "-b:v",
            &(bitrate * 3 / 4).to_string(),
            "-maxrate:v",
            &bitrate.to_string(),
            "-bufsize:v",
            &(2 * bitrate).min(AV1_MAX_BITRATE).to_string(),
            "-color_range",
            "tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-fps_mode:v",
            "passthrough",
            "-enc_time_base:v",
            "1:90000",
        ]);
    }
    if let HlsVideo::H264 {
        bitrate, sizing, ..
    } = plan.video
    {
        let output = plan.output.get().context("H.264 output was not selected")?;
        // Resample on the absolute source clock before trimming. Each job has preroll,
        // so adjacent fragments use the same frame grid even after independent seeks.
        let mut filters = if deinterlace {
            // Match Jellyfin's default of one progressive frame per frame using decoded field order.
            String::from("yadif=0:-1:0,")
        } else {
            String::new()
        };
        if output.frame_rate < sizing.source_rate {
            filters.push_str(&format!("fps={},", output.frame_rate));
        }
        filters.push_str(&video_trim(segment));
        let size = output.size;
        if dovi5 {
            if vaapi.is_some() {
                // Unpack P010 without asking swscale to interpret the IPT matrix.
                // tonemapx still receives the parsed RPU and handles that matrix.
                filters.push_str(
                    ",hwdownload,format=p010le,setparams=colorspace=unknown,format=yuv420p10le",
                );
            }
            // The Profile 5 mapper needs planar 10-bit input. Resize in SDR
            // and convert to NV12 for VA-API only after reshaping the picture.
            filters.push_str(&format!(",{SDR_TONEMAP}:format=yuv420p:apply_dovi=1"));
            if vaapi.is_some() {
                filters.push_str(",format=nv12,hwupload");
                if size != sizing.source {
                    filters.push_str(&format!(
                        ",scale_vaapi=w={}:h={}:format=nv12",
                        size.width, size.height
                    ));
                }
            } else if size != sizing.source {
                filters.push_str(&format!(",scale={}:{}", size.width, size.height));
            }
        } else if vaapi.is_some() {
            if native_tonemap {
                filters.push_str(&format!(
                    ",scale_vaapi=w={}:h={}:format=p010le,{VAAPI_SDR_TONEMAP}",
                    size.width, size.height
                ));
            } else if tone_map {
                // tonemapx accepts packed P010. Converting to planar first costs
                // another full-frame CPU pass over each downloaded surface.
                filters.push_str(&format!(",scale_vaapi=w={}:h={}:format=p010le,hwdownload,format=p010le,{SDR_TONEMAP}:format=nv12,hwupload", size.width, size.height));
            } else if bt709_output {
                filters.push(',');
                filters.push_str(&vaapi_bt709_scale(size));
            } else if size != sizing.source || main10_color == Some(Main10Color::UnspecifiedSdr) {
                // Retain the source's color properties while scaling or reducing bit depth.
                filters.push_str(&format!(
                    ",scale_vaapi=w={}:h={}:format=nv12",
                    size.width, size.height
                ));
            }
        } else {
            if bt709_sdr {
                // The decoded frames can omit properties present in the source descriptor.
                filters.push(',');
                filters.push_str(BT709_PROPERTIES);
            }
            if size != sizing.source {
                // The scale filter adjusts SAR for any rounding to even coded dimensions.
                filters.push_str(&format!(",scale={}:{}", size.width, size.height));
            }
            match main10_color {
                Some(Main10Color::Hdr10 | Main10Color::Hlg) => {
                    filters.push_str(&format!(",{SDR_TONEMAP}:format=yuv420p"))
                }
                Some(Main10Color::Bt709 | Main10Color::UnspecifiedSdr) => {
                    filters.push_str(",format=yuv420p");
                }
                Some(Main10Color::DolbyVision5) | None => {}
            }
        }
        if upload_device.is_some() {
            filters.push_str(",format=nv12,hwupload");
        }
        if vaapi.is_some() || upload_device.is_some() {
            // Give UHD VBR room under the peak cap. Equal target and peak rates select CBR,
            // which pads even a simple UHD fragment to many megabytes.
            let target = if sizing.allow_uhd && (size.width > 1920 || size.height > 1080) {
                bitrate / 2
            } else {
                bitrate * 3 / 4
            };
            command.args(["-c:v", "h264_vaapi", "-b:v", &target.to_string()]);
        } else {
            command.args([
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-pix_fmt",
                "yuv420p",
                "-threads:v",
                "2",
                "-crf",
                "23",
            ]);
        }
        // tonemap_vaapi supplies the output color tags on its hardware frames.
        // Reapplying them through FFmpeg's output options inserts a software filter.
        if bt709_output && !native_tonemap {
            command.args([
                "-color_range",
                "tv",
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
            ]);
        }
        // A fresh closed GOP and no B-frames make each fragment independently decodable
        // on the same absolute presentation timeline as the audio.
        command.args([
            "-profile:v",
            H264_PROFILE,
            "-level:v",
            &output.level.to_string(),
            "-bf",
            "0",
            "-maxrate:v",
            &bitrate.to_string(),
            "-bufsize:v",
            &(2 * bitrate).to_string(),
            "-fps_mode:v",
            "passthrough",
            "-enc_time_base:v",
            "1:90000",
        ]);
        if matches!(subtitle, Some((EmbeddedSubtitle::Pgs, _))) {
            command.args([
                "-filter_complex_threads",
                "2",
                "-filter_complex",
                &format!(
                    "[0:{}]{filters}[picture];[1:0]scale={}:{}:flags=bilinear[sub];[picture][sub]overlay=eof_action=pass[burned]",
                    plan.video.index(), size.width, size.height,
                ),
            ]);
        } else {
            if let Some((EmbeddedSubtitle::Ass, assets)) = subtitle {
                // A fixed local filename needs no FFmpeg filtergraph escaping.
                tokio::fs::hard_link(assets.join("subtitle.mks"), directory.join("subtitle.mks"))
                    .await?;
                filters.push_str(&format!(
                    ",subtitles=filename=subtitle.mks:original_size={}x{}",
                    sizing.source.width, sizing.source.height
                ));
            }
            command.args(["-vf", &filters]);
        }
    }
    if let HlsAudio::Aac { channels, mix, .. } = plan.audio {
        let start = aac_cut_sample(segment.start.unwrap_or(0.0));
        let warmup = (start - 2 * AAC_FRAME_SAMPLES).max(0);
        // Place every join on the same AAC frame grid. Feed the encoder preroll and discard
        // those packets and its priming so consecutive jobs meet at one sample timestamp.
        let timing = format!("aresample={AAC_SAMPLE_RATE}:async=1:first_pts={warmup}");
        let mut filter = match mix {
            // Match Jellyfin's default boost and normalized integer stereo mix.
            AacMix::StereoDownmix => format!("volume=2,{timing}:ochl=stereo:osf=s16"),
            // The AAC-LC standard six-channel configuration uses the back pair.
            // Keep the surround signals at unity gain and avoid a PCE in ADTS.
            AacMix::SideToBack => {
                format!("{timing},channelmap=FL|FR|FC|LFE|SL|SR:channel_layout=5.1")
            }
            AacMix::Preserve => timing,
        };
        let mut drop = format!("lt(dts\\,{start})");
        if let Some(end) = aac_tail {
            let end = aac_cut_sample(end);
            // Prime the last retained frame's AAC overlap before discarding the
            // trailing packet. Flushing with zeros would fade the next segment's start.
            filter.push_str(&format!(
                ",atrim=end_sample={}",
                end - warmup + AAC_FRAME_SAMPLES
            ));
            drop.push_str(&format!("+gte(dts\\,{end})"));
        }
        command.args([
            "-c:a",
            "aac",
            "-profile:a",
            "aac_low",
            "-ac",
            &channels.to_string(),
            "-b:a",
            &aac_bitrate(channels).to_string(),
            "-af",
            &filter,
            "-bsf:a",
            &format!("noise=drop={drop}"),
        ]);
    }
    if let Some(end) = segment.end {
        let read_end = if aac_tail.is_some() {
            end + AAC_FRAME_SAMPLES as f64 / f64::from(AAC_SAMPLE_RATE)
        } else {
            end
        };
        command.args(["-to", &format!("{read_end:.6}")]);
    }
    ensure!(!cancel.is_cancelled(), "remux cancelled");
    let (kind, options) = match plan.container {
        // Keep absolute decode times in fragments started by separate FFmpeg processes.
        HlsContainer::Fmp4 => ("fmp4", "movflags=+frag_discont+skip_sidx"),
        // Only the transport counters restart. The nested muxer must preserve the shared
        // media clock even when the first copied B-frame GOP has negative decode times.
        HlsContainer::MpegTs => (
            "mpegts",
            "mpegts_copyts=1:mpegts_flags=+initial_discontinuity:avoid_negative_ts=disabled",
        ),
    };
    let ext = plan.container.extension();
    // The nested HLS muxer may compare against the absolute packet clock after a seek.
    // The worker already trimmed the requested interval. Keep every packet in one file.
    let split_after = segment
        .end
        .unwrap_or(segment.start.unwrap_or_default() + segment.duration)
        .max(segment.duration)
        + 10.0;
    let arguments = command
        .as_std()
        .get_args()
        .filter_map(|arg| arg.to_str())
        .collect::<Vec<_>>();
    let has_filter = |name: &str| arguments.iter().any(|arg| arg.contains(name));
    let stages = FragmentStages {
        video_decode: if !plan.video.encodes() {
            "Copy"
        } else if vaapi.is_some() {
            "VA-API"
        } else {
            "CPU"
        },
        scale: if has_filter("scale_vaapi=") {
            Some("VA-API")
        } else if has_filter("scale=") {
            Some("CPU")
        } else {
            None
        },
        tone_map: if has_filter("tonemap_vaapi=") {
            Some("VA-API")
        } else if has_filter("tonemapx=") {
            Some("CPU")
        } else {
            None
        },
        video_encode: arguments
            .windows(2)
            .find(|pair| pair[0] == "-c:v")
            .and_then(|pair| match pair[1] {
                "libx264" => Some("libx264 (CPU)"),
                "libx265" => Some("libx265 (CPU)"),
                "h264_vaapi" => Some("h264_vaapi"),
                "hevc_vaapi" => Some("hevc_vaapi"),
                "av1_vaapi" => Some("av1_vaapi"),
                _ => None,
            })
            .unwrap_or("Copy"),
        audio: match plan.audio {
            HlsAudio::Aac { .. } => "AAC (CPU)",
            HlsAudio::Copy { .. } => "Copy",
            HlsAudio::Silent => "None",
        },
    };
    let mut child = command
        .args([
            "-f",
            "hls",
            "-hls_time",
            &format!("{split_after:.6}"),
            "-hls_segment_type",
            kind,
            "-hls_segment_options",
            options,
            "-hls_segment_filename",
            &format!("segment-%d.{ext}"),
            "segment.m3u8",
        ])
        .spawn()
        .context("start FFmpeg remux")?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => stop(&mut child, "remux cancelled").await?,
        _ = tokio::time::sleep(WORKER_TIMEOUT) => stop(&mut child, "remux timed out").await?,
        result = wait(&mut child) => result?,
    }
    ensure!(
        tokio::fs::metadata(directory.join(format!("segment-0.{ext}")))
            .await?
            .len()
            > 0
            && !tokio::fs::try_exists(directory.join(format!("segment-1.{ext}"))).await?,
        "FFmpeg must deliver one fragment per requested segment"
    );
    Ok(stages)
}

fn aac_cut_sample(seconds: f64) -> i64 {
    let frames = seconds * f64::from(AAC_SAMPLE_RATE) / AAC_FRAME_SAMPLES as f64;
    frames.floor() as i64 * AAC_FRAME_SAMPLES
}

async fn wait(child: &mut Child) -> Result<()> {
    let status = child.wait().await.context("wait for media worker")?;
    ensure!(status.success(), "media worker failed ({status})");
    Ok(())
}

async fn stop<T>(child: &mut Child, reason: &str) -> Result<T> {
    child.kill().await.context("stop media worker")?;
    bail!("{reason}")
}
