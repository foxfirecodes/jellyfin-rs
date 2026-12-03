use anyhow::{Context, Result, bail, ensure};
pub use jellyfin_protocol::PlayMethod;
use jellyfin_protocol::{PlaybackReport, TICKS_PER_MS};
use reqwest::{StatusCode, Url, blocking as http};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Read, time::Duration};
use uuid::Uuid;

pub mod assets;
pub(crate) mod details;
#[cfg(target_os = "android")]
pub(crate) mod downloads;
pub mod home;
pub mod identify;
mod playback_preferences;
mod quality;
pub mod quick_connect;
pub(crate) mod remote;
pub mod search;
pub(crate) mod segments;
pub mod syncplay;
pub(crate) mod timeline;

pub use playback_preferences::{Language, ViewerPlayback};
pub use quality::Quality;

pub const PAGE_SIZE: usize = 48;

#[derive(Clone)]
pub struct Client {
    http: http::Client,
    base: Url,
    authorization: String,
    device_id: Uuid,
    token: String,
    user_id: String,
    server_id: Option<String>,
    episode_autoplay: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(default, rename = "Type")]
    pub kind: ItemKind,
    pub collection_type: Option<String>,
    pub media_type: Option<String>,
    pub status: Option<String>,
    pub timer_id: Option<String>,
    pub primary_image_aspect_ratio: Option<f32>,
    pub series_id: Option<String>,
    pub series_name: Option<String>,
    pub season_id: Option<String>,
    pub season_name: Option<String>,
    pub index_number: Option<i32>,
    pub parent_index_number: Option<i32>,
    pub production_year: Option<i32>,
    pub run_time_ticks: Option<i64>,
    pub image_tags: Option<HashMap<String, String>>,
    pub user_data: Option<UserData>,
    pub overview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) people: Option<Vec<details::Credit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) external_urls: Option<Vec<details::ExternalLink>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) local_trailer_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) special_feature_count: Option<u32>,
    pub media_streams: Option<Vec<MediaStream>>,
    #[serde(rename = "JellyfinRustSubtitleManagement", skip_serializing)]
    pub subtitle_management: Option<assets::SubtitleManagement>,
    pub media_sources: Option<Vec<ItemMediaSource>>,
    #[serde(skip)]
    pub playback_options: PlaybackOptions,
    pub container: Option<String>,
    pub can_download: Option<bool>,
    pub can_delete: Option<bool>,
    pub album: Option<String>,
    pub artists: Option<Vec<String>>,
    pub is_folder: Option<bool>,
    pub child_count: Option<u32>,
    pub playlist_item_id: Option<String>,
    #[serde(
        rename = "JellyfinRustCanManageList",
        skip_serializing_if = "Option::is_none"
    )]
    pub can_manage_list: Option<bool>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub backdrop_image_tags: Option<Vec<String>>,
    pub parent_thumb_item_id: Option<String>,
    pub parent_thumb_image_tag: Option<String>,
    pub parent_backdrop_item_id: Option<String>,
    pub parent_backdrop_image_tags: Option<Vec<String>>,
    pub series_primary_image_tag: Option<String>,
    pub series_thumb_image_tag: Option<String>,
    pub album_id: Option<String>,
    pub album_primary_image_tag: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct MediaStream {
    #[serde(rename = "Type")]
    pub kind: String,
    pub codec: Option<String>,
    pub display_title: Option<String>,
    pub index: i32,
    pub language: Option<String>,
    pub is_external: Option<bool>,
    #[serde(rename = "JellyfinRustCanRemoveSubtitle", skip_serializing)]
    pub can_remove_subtitle: Option<bool>,
    pub video_range: Option<String>,
    supports_external_stream: Option<bool>,
    #[serde(skip_serializing)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ItemMediaSource {
    pub id: String,
    pub name: Option<String>,
    #[cfg(any(
        target_os = "android",
        all(target_os = "linux", feature = "gstreamer-player")
    ))]
    pub default_subtitle_stream_index: Option<i32>,
    #[cfg(target_os = "android")]
    pub default_audio_stream_index: Option<i32>,
    #[serde(default)]
    pub media_streams: Vec<MediaStream>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaybackOptions {
    pub source: Option<String>,
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Movie,
    Trailer,
    Series,
    Season,
    Episode,
    Folder,
    CollectionFolder,
    BoxSet,
    Video,
    MusicVideo,
    Playlist,
    Studio,
    Person,
    MusicArtist,
    MusicAlbum,
    Genre,
    MusicGenre,
    Audio,
    AudioBook,
    Book,
    #[serde(alias = "LiveTVChannel")]
    TvChannel,
    Channel,
    Program,
    Recording,
    Timer,
    SeriesTimer,
    PhotoAlbum,
    Photo,
    #[default]
    #[serde(other)]
    Other,
}

impl ItemKind {
    pub fn playable(self) -> bool {
        matches!(
            self,
            Self::Movie
                | Self::Trailer
                | Self::Episode
                | Self::Video
                | Self::MusicVideo
                | Self::Audio
                | Self::AudioBook
                | Self::TvChannel
                | Self::Program
                | Self::Recording
        )
    }

    pub fn audio(self) -> bool {
        matches!(self, Self::Audio | Self::AudioBook)
    }

    pub fn live(self) -> bool {
        matches!(self, Self::TvChannel | Self::Program)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserData {
    pub playback_position_ticks: Option<i64>,
    #[cfg(any(target_os = "android", test))]
    pub last_played_date: Option<String>,
    pub is_favorite: Option<bool>,
    pub played: Option<bool>,
    pub played_percentage: Option<f32>,
    pub unplayed_item_count: Option<u32>,
}

impl Item {
    pub fn playable(&self) -> bool {
        if self.kind != ItemKind::Program {
            return self.kind.playable();
        }
        let now = jiff::Timestamp::now();
        let start = self
            .start_date
            .as_deref()
            .and_then(|date| date.parse::<jiff::Timestamp>().ok());
        let end = self
            .end_date
            .as_deref()
            .and_then(|date| date.parse::<jiff::Timestamp>().ok());
        self.channel_id.is_some()
            && start.is_none_or(|start| start <= now)
            && end.is_none_or(|end| now < end)
    }

    pub fn resume_ms(&self) -> i64 {
        self.user_data
            .as_ref()
            .and_then(|data| data.playback_position_ticks)
            .unwrap_or(0)
            .max(0)
            / TICKS_PER_MS
    }

    pub fn duration_ms(&self) -> Option<i64> {
        self.run_time_ticks.map(|ticks| ticks / TICKS_PER_MS)
    }

    pub fn title(&self) -> &str {
        &self.name
    }

    pub fn playback_title(&self) -> String {
        let mut title = String::new();
        if self.kind == ItemKind::Episode {
            if let Some(series) = &self.series_name {
                title.push_str(series);
                title.push_str(" - ");
            }
            if let (Some(season), Some(episode)) = (self.parent_index_number, self.index_number) {
                title.push_str(&format!("S{season}:E{episode} - "));
            }
        }
        title.push_str(&self.name);
        if self.kind == ItemKind::Movie
            && let Some(year) = self.production_year
        {
            title.push_str(&format!(" ({year})"));
        }
        title
    }

    pub fn favorite(&self) -> bool {
        self.user_data
            .as_ref()
            .and_then(|data| data.is_favorite)
            .unwrap_or(false)
    }

    pub fn played(&self) -> bool {
        self.user_data
            .as_ref()
            .and_then(|data| data.played)
            .unwrap_or(false)
    }

    pub fn folder(&self) -> bool {
        self.is_folder.unwrap_or(matches!(
            self.kind,
            ItemKind::Series
                | ItemKind::Season
                | ItemKind::Folder
                | ItemKind::CollectionFolder
                | ItemKind::BoxSet
                | ItemKind::MusicAlbum
                | ItemKind::MusicArtist
                | ItemKind::Channel
                | ItemKind::Playlist
                | ItemKind::PhotoAlbum
        ))
    }

    pub fn subtitle(&self) -> String {
        match self.kind {
            ItemKind::Episode => {
                let number = match (self.parent_index_number, self.index_number) {
                    (Some(season), Some(episode)) => format!("S{season:02} E{episode:02}"),
                    (_, Some(episode)) => format!("Episode {episode}"),
                    _ => String::new(),
                };
                match &self.series_name {
                    Some(series) if !number.is_empty() => format!("{series} · {number}"),
                    Some(series) => series.clone(),
                    None => number,
                }
            }
            ItemKind::Audio | ItemKind::AudioBook | ItemKind::MusicAlbum => self
                .artists
                .as_deref()
                .filter(|artists| !artists.is_empty())
                .map(|artists| artists.join(", "))
                .or_else(|| self.album.clone())
                .unwrap_or_default(),
            ItemKind::Program | ItemKind::Timer | ItemKind::SeriesTimer => {
                let zone = jiff::tz::TimeZone::system();
                let time = |raw: Option<&str>| {
                    raw.and_then(|value| value.parse::<jiff::Timestamp>().ok())
                        .map(|stamp| {
                            stamp
                                .to_zoned(zone.clone())
                                .strftime("%-I:%M %p")
                                .to_string()
                        })
                };
                match (
                    time(self.start_date.as_deref()),
                    time(self.end_date.as_deref()),
                ) {
                    (Some(start), Some(end)) => format!("{start} – {end}"),
                    (Some(start), None) => start,
                    _ => self.channel_name.clone().unwrap_or_default(),
                }
            }
            _ => self
                .production_year
                .map(|year| year.to_string())
                .unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Page {
    pub items: Vec<Item>,
    total_record_count: Option<usize>,
}

pub struct ItemPage {
    pub items: Vec<Item>,
    pub next: Option<usize>,
}

impl Page {
    fn into_items(self, start: usize, limit: usize) -> ItemPage {
        let end = start + self.items.len();
        let more = !self.items.is_empty()
            && self
                .total_record_count
                .filter(|count| *count > 0)
                .map_or(self.items.len() == limit, |count| end < count);
        ItemPage {
            items: self.items,
            next: more.then_some(end),
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ImageRef {
    pub item_id: String,
    pub kind: &'static str,
    pub tag: String,
}

impl ImageRef {
    fn new(id: &str, kind: &'static str, tag: &str) -> Self {
        Self {
            item_id: id.to_owned(),
            kind,
            tag: tag.to_owned(),
        }
    }
}

impl Item {
    pub fn series_poster(&self) -> Option<ImageRef> {
        Some(ImageRef {
            item_id: self.series_id.clone()?,
            kind: "Primary",
            tag: self.series_primary_image_tag.clone()?,
        })
    }

    pub fn image(&self, landscape: bool, inherit_episode: bool) -> Option<ImageRef> {
        let own = |kind| self.tagged_image(kind);
        let backdrop = || self.backdrop_image();
        let inherited = || self.parent_landscape_image();
        let series = || self.series_poster();
        let album = || {
            self.album_id
                .as_deref()
                .zip(self.album_primary_image_tag.as_deref())
                .map(|(id, tag)| ImageRef::new(id, "Primary", tag))
        };
        if landscape && inherit_episode && self.kind == ItemKind::Episode {
            inherited()
                .or_else(|| own("Thumb"))
                .or_else(backdrop)
                .or_else(|| own("Primary"))
                .or_else(series)
        } else if landscape {
            own("Thumb")
                .or_else(backdrop)
                .or_else(|| own("Primary"))
                .or_else(inherited)
                .or_else(series)
                .or_else(album)
        } else {
            own("Primary")
                .or_else(series)
                .or_else(album)
                .or_else(|| own("Thumb"))
                .or_else(backdrop)
        }
    }

    fn tagged_image(&self, kind: &'static str) -> Option<ImageRef> {
        Some(ImageRef::new(
            &self.id,
            kind,
            self.image_tags.as_ref()?.get(kind)?,
        ))
    }

    fn backdrop_image(&self) -> Option<ImageRef> {
        Some(ImageRef::new(
            &self.id,
            "Backdrop",
            self.backdrop_image_tags.as_ref()?.first()?,
        ))
    }

    fn parent_landscape_image(&self) -> Option<ImageRef> {
        self.parent_thumb_item_id
            .as_deref()
            .zip(self.parent_thumb_image_tag.as_deref())
            .map(|(id, tag)| ImageRef::new(id, "Thumb", tag))
            .or_else(|| {
                Some(ImageRef::new(
                    self.parent_backdrop_item_id.as_deref()?,
                    "Backdrop",
                    self.parent_backdrop_image_tags.as_ref()?.first()?,
                ))
            })
    }

    pub(crate) fn home_episode_image(
        &self,
        landscape: bool,
        episode_images: bool,
    ) -> Option<ImageRef> {
        if episode_images {
            let primary = || self.tagged_image("Primary");
            let landscape_image = || self.tagged_image("Thumb").or_else(|| self.backdrop_image());
            let own = if landscape {
                landscape_image().or_else(primary)
            } else {
                primary().or_else(landscape_image)
            };
            if own.is_some() {
                return own;
            }
        }
        self.series_id
            .as_deref()
            .zip(self.series_thumb_image_tag.as_deref())
            .map(|(id, tag)| ImageRef::new(id, "Thumb", tag))
            .or_else(|| self.parent_landscape_image())
            .or_else(|| self.series_poster())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Authentication {
    user: User,
    access_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct User {
    id: String,
    #[serde(default)]
    name: String,
    configuration: Option<serde_json::Map<String, Value>>,
    server_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaybackInfo {
    #[serde(default)]
    media_sources: Vec<MediaSource>,
    play_session_id: Option<String>,
    error_code: Option<String>,
}

impl PlaybackInfo {
    fn source(&self, requested: Option<&str>, direct: bool) -> Result<&MediaSource> {
        if let Some(code) = &self.error_code {
            if code == "NoCompatibleStream" {
                return Err(NoCompatibleStream.into());
            }
            bail!("Jellyfin could not play this item ({code})");
        }
        let sources = self
            .media_sources
            .iter()
            .filter(|source| requested.is_none_or(|id| id == source.id));
        sources
            .clone()
            .find(|source| direct && source.supports_direct_play)
            .or_else(|| {
                sources
                    .clone()
                    .find(|source| source.transcoding_url.is_some())
            })
            .or_else(|| sources.into_iter().next())
            .context("The server did not offer a compatible video stream")
    }
}

#[derive(Debug)]
pub(crate) struct NoCompatibleStream;

impl std::fmt::Display for NoCompatibleStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Jellyfin could not play this item (NoCompatibleStream)")
    }
}

impl std::error::Error for NoCompatibleStream {}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MediaSource {
    id: String,
    has_segments: Option<bool>,
    container: Option<String>,
    bitrate: Option<u64>,
    transcode_reasons: Option<Vec<String>>,
    supports_direct_play: bool,
    supports_direct_stream: bool,
    transcoding_url: Option<String>,
    live_stream_id: Option<String>,
    default_audio_stream_index: Option<i32>,
    default_subtitle_stream_index: Option<i32>,
    #[serde(default)]
    media_streams: Vec<PlaybackMediaStream>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaybackMediaStream {
    #[serde(flatten)]
    track: MediaStream,
    video_range_type: Option<String>,
    color_space: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    bit_depth: Option<u32>,
    bit_rate: Option<u64>,
    real_frame_rate: Option<f64>,
    average_frame_rate: Option<f64>,
    profile: Option<String>,
    channels: Option<u32>,
    sample_rate: Option<u32>,
}

pub struct Stream {
    pub url: Url,
    pub source: PlaybackSource,
    pub details: PlaybackDetails,
    pub quality_options: Vec<Quality>,
    pub tracks: StreamTracks,
    pub encoding: Option<Encoding>,
    pub(crate) has_segments: bool,
    #[cfg(not(target_os = "android"))]
    pub initial_audio: Option<usize>,
    #[cfg(not(target_os = "android"))]
    pub initial_subtitle: Option<usize>,
    #[cfg(not(target_os = "android"))]
    pub audio_only: bool,
    #[cfg(not(target_os = "android"))]
    pub subtitles_off: bool,
    #[cfg(not(target_os = "android"))]
    pub text_subtitles: TextSubtitles,
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    pub wayland_subtitles: Option<WaylandSubtitles>,
    #[cfg(target_os = "android")]
    pub clock: Option<(i64, std::time::Instant)>,
    #[cfg(target_os = "android")]
    pub media3_options: Option<Value>,
}

pub struct Encoding {
    client: Client,
    id: Option<String>,
}

impl Encoding {
    pub fn disarm(&mut self) {
        self.id = None;
    }

    pub fn stop(mut self) {
        if let Some(id) = self.id.take() {
            self.client.stop_encoding(&id);
        }
    }
}

impl Drop for Encoding {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let client = self.client.clone();
            std::thread::spawn(move || client.stop_encoding(&id));
        }
    }
}

pub struct StreamTracks {
    audio: Vec<i32>,
    subtitles: Vec<i32>,
}

impl StreamTracks {
    pub fn audio(&self, ordinal: usize) -> Option<i32> {
        self.audio.get(ordinal).copied()
    }

    pub fn subtitle(&self, ordinal: usize) -> Option<i32> {
        self.subtitles.get(ordinal).copied()
    }
}

impl Stream {
    pub fn restore_tracks(&mut self, choices: &PlaybackOptions) {
        let ordinal = |tracks: &[i32], index| tracks.iter().position(|&track| Some(track) == index);
        let audio = (self.source.method == PlayMethod::DirectPlay)
            .then(|| ordinal(&self.tracks.audio, choices.audio))
            .flatten();
        let subtitle = ordinal(&self.tracks.subtitles, choices.subtitle);
        #[cfg(not(target_os = "android"))]
        {
            self.initial_audio = audio;
            self.initial_subtitle = subtitle;
            if let Some(index) = choices.subtitle {
                let id = -1 - i64::from(index);
                self.text_subtitles.selected = self
                    .text_subtitles
                    .tracks
                    .iter()
                    .any(|track| track.id == id)
                    .then_some(id);
                self.subtitles_off =
                    index < 0 || (subtitle.is_none() && self.text_subtitles.selected.is_none());
                #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
                if let Some(wayland) = &mut self.wayland_subtitles {
                    wayland.selected = if wayland.sidecars.iter().any(|track| track.id == id) {
                        Some(id)
                    } else {
                        subtitle.map(|ordinal| ordinal as i64)
                    };
                }
            }
        }
        #[cfg(target_os = "android")]
        if let Some(options) = &mut self.media3_options {
            options["audio"] = json!(audio);
            if let Some(index) = choices.subtitle {
                let id = format!("jellyfin-subtitle-{index}");
                let sidecar = options["subtitles"].as_array().is_some_and(|tracks| {
                    tracks.iter().any(|track| track["id"].as_str() == Some(&id))
                });
                options["sidecar"] = json!(if sidecar { &id } else { "" });
                options["subtitle"] = if sidecar {
                    Value::Null
                } else {
                    json!(subtitle.map_or(-1, |ordinal| ordinal as i32))
                };
            }
        }
    }
}

pub type PlaybackDetails = Vec<(&'static str, String)>;

impl MediaSource {
    fn tracks(&self) -> impl Iterator<Item = &MediaStream> {
        self.media_streams.iter().map(|stream| &stream.track)
    }

    fn playback_details(
        &self,
        url: &Url,
        method: PlayMethod,
        audio: Option<i32>,
    ) -> PlaybackDetails {
        let mut rows = vec![(
            "Playback method",
            match method {
                PlayMethod::DirectPlay => "Direct Play",
                PlayMethod::DirectStream => "Direct Stream",
                PlayMethod::Transcode => "Transcoding",
            }
            .into(),
        )];
        let query = |name| {
            url.query_pairs()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.into_owned())
        };
        if method != PlayMethod::DirectPlay && url.path().ends_with(".m3u8") {
            let delivery = query("SegmentContainer")
                .filter(|value| !value.is_empty())
                .map_or_else(|| "HLS".into(), |container| format!("HLS · {container}"));
            rows.push(("Delivery", delivery));
        }
        if let Some(container) = &self.container {
            rows.push(("Source container", container.clone()));
        }
        if let Some(bitrate) = self.bitrate.filter(|&bitrate| bitrate > 0) {
            rows.push(("Source bitrate", format_bitrate(bitrate)));
        }
        for (kind, label, index) in [
            ("Video", "Source video", None),
            (
                "Audio",
                "Source audio",
                audio.or(self.default_audio_stream_index),
            ),
        ] {
            let mut tracks = self
                .media_streams
                .iter()
                .filter(|stream| stream.track.kind == kind);
            if let Some(track) = tracks
                .clone()
                .find(|stream| Some(stream.track.index) == index)
                .or_else(|| tracks.next())
            {
                let mut parts = Vec::new();
                if let Some(codec) = &track.track.codec {
                    parts.push(codec.to_uppercase());
                }
                if let Some(profile) = &track.profile {
                    parts.push(profile.clone());
                }
                if let (Some(w), Some(h)) = (track.width, track.height) {
                    parts.push(format!("{w} × {h}"));
                }
                if let Some(fps) = track.real_frame_rate.or(track.average_frame_rate) {
                    parts.push(format!("{fps:.2} fps"));
                }
                if let Some(depth) = track.bit_depth {
                    parts.push(format!("{depth}-bit"));
                }
                if let Some(channels) = track.channels {
                    parts.push(format!("{channels} ch"));
                }
                if let Some(rate) = track.sample_rate {
                    parts.push(format!("{rate} Hz"));
                }
                if let Some(bitrate) = track.bit_rate.filter(|&bitrate| bitrate > 0) {
                    parts.push(format_bitrate(bitrate));
                }
                if !parts.is_empty() {
                    rows.push((label, parts.join(" · ")));
                }
                if kind == "Video" {
                    let color = [
                        track
                            .video_range_type
                            .as_ref()
                            .or(track.track.video_range.as_ref()),
                        track.color_primaries.as_ref(),
                        track.color_transfer.as_ref(),
                        track.color_space.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                    if !color.is_empty() {
                        rows.push(("Source color", color.join(" · ")));
                    }
                }
            }
        }
        if method != PlayMethod::DirectPlay {
            let requested_reasons = query("TranscodeReasons").unwrap_or_default();
            let reasons = self
                .transcode_reasons
                .as_deref()
                .filter(|reasons| !reasons.is_empty())
                .map_or_else(
                    || requested_reasons.split(',').collect(),
                    |reasons| reasons.iter().map(String::as_str).collect::<Vec<_>>(),
                );
            let reasons = reasons
                .iter()
                .filter(|reason| !reason.is_empty())
                .map(|reason| {
                    let mut label = String::new();
                    for (i, ch) in reason.chars().enumerate() {
                        if i > 0
                            && ch.is_ascii_uppercase()
                            && label.ends_with(|c: char| c.is_ascii_lowercase())
                        {
                            label.push(' ');
                        }
                        label.push(ch);
                    }
                    label
                })
                .collect::<Vec<_>>();
            if !reasons.is_empty() {
                rows.push(("Transcode reasons", reasons.join(" · ")));
            }
        }
        rows
    }
}

fn format_bitrate(bitrate: u64) -> String {
    if bitrate >= 1_000_000 {
        format!("{:.2} Mbps", bitrate as f64 / 1_000_000.0)
    } else {
        format!("{} kbps", bitrate / 1_000)
    }
}

#[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
#[derive(Clone)]
pub struct WaylandSubtitles {
    pub sidecars: Vec<SidecarSubtitle>,
    pub selected: Option<i64>,
}

#[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
#[derive(Clone)]
pub struct SidecarSubtitle {
    pub id: i64,
    pub embedded_index: Option<i32>,
    pub label: String,
    pub url: Url,
    pub extension: &'static str,
}

#[cfg(not(target_os = "android"))]
#[derive(Clone)]
pub struct TextSubtitles {
    pub tracks: Vec<TextSubtitle>,
    pub selected: Option<i64>,
    pub(crate) http: http::Client,
}

#[cfg(not(target_os = "android"))]
#[derive(Clone)]
pub struct TextSubtitle {
    pub id: i64,
    pub label: String,
    pub(crate) url: Url,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PlaybackSource {
    pub media_source_id: String,
    pub play_session_id: String,
    pub method: PlayMethod,
    pub live_stream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_play_session_id: Option<String>,
}

#[derive(Clone, Copy, Default)]
pub struct StreamRequest {
    pub force_transcode: bool,
    pub quality: Option<Quality>,
    pub quality_change: bool,
}

#[derive(Clone, Copy, Default)]
pub struct PlaybackPosition {
    pub millis: i64,
    pub paused: bool,
}

#[derive(Clone, Copy)]
pub enum ReportKind {
    Started,
    Progress,
    Stopped,
}

impl Client {
    fn new(server: &str, device_id: Uuid) -> Result<Self> {
        let base = server_url(server)?;
        let device = std::env::consts::OS;
        let version = env!("CARGO_PKG_VERSION");
        let authorization = format!(
            r#"MediaBrowser Client="Jellyfin Rust", Device="{device}", DeviceId="{device_id}", Version="{version}""#
        );
        let http = http::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("Could not initialize networking")?;
        Ok(Self {
            http,
            base,
            authorization,
            device_id,
            token: String::new(),
            user_id: String::new(),
            server_id: None,
            episode_autoplay: true,
        })
    }

    pub fn sign_in(
        server: &str,
        username: &str,
        password: &str,
        device_id: Uuid,
    ) -> Result<(Self, String)> {
        let client = Self::new(server, device_id)?;
        let response = client.post(
            &["Users", "AuthenticateByName"],
            &json!({"Username": username, "Pw": password}),
        );
        let auth: Authentication = read(response).context("Sign-in failed")?;
        let (client, name) = client.authenticated(auth)?;
        Ok((
            client,
            if name.is_empty() {
                username.to_owned()
            } else {
                name
            },
        ))
    }

    fn authenticated(mut self, auth: Authentication) -> Result<(Self, String)> {
        self.set_token(auth.access_token)?;
        self.load_viewer_preferences(&auth.user);
        self.user_id = auth.user.id;
        Ok((self, auth.user.name))
    }

    pub fn restore(server: &str, token: String, device_id: Uuid) -> Result<Option<(Self, String)>> {
        let mut client = Self::new(server, device_id)?;
        client.set_token(token)?;
        match read::<User>(client.get(&["Users", "Me"])) {
            Ok(user) => {
                client.load_viewer_preferences(&user);
                client.user_id = user.id;
                Ok(Some((client, user.name)))
            }
            Err(error) if error.is::<Unauthorized>() => Ok(None),
            Err(error) => Err(error).context("Could not restore your Jellyfin session"),
        }
    }

    fn load_viewer_preferences(&mut self, user: &User) {
        self.server_id.clone_from(&user.server_id);
        if let Some(configuration) = &user.configuration {
            self.set_episode_autoplay(&ViewerPlayback::from_configuration(configuration));
        }
    }

    pub fn access_token(&self) -> &str {
        &self.token
    }

    fn set_token(&mut self, token: String) -> Result<()> {
        ensure!(
            !token.is_empty() && !token.contains(['"', '\\']),
            "The server returned an invalid access token"
        );
        self.authorization
            .push_str(&format!(r#", Token="{token}""#));
        self.token = token;
        Ok(())
    }

    pub fn server(&self) -> &Url {
        &self.base
    }

    pub(crate) fn server_id(&self) -> Option<&str> {
        self.server_id.as_deref()
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn children(&self, parent: &str, start: usize) -> Result<ItemPage> {
        self.items(
            self.get(&["Items"])
                .query(&[("parentId", parent), ("sortBy", "SortName")]),
            start,
        )
    }

    pub fn seasons(&self, series: &str) -> Result<Vec<Item>> {
        let page: Page = read(
            self.get(&["Shows", series, "Seasons"])
                .query(&[("userId", &self.user_id)]),
        )?;
        Ok(page.items)
    }

    pub fn episodes(&self, series: &str, season: Option<&str>, start: usize) -> Result<ItemPage> {
        let mut request = self
            .episode_request(series)
            .query(&[("fields", "Overview,CanDelete,CanDownload")]);
        if let Some(season) = season {
            request = request.query(&[("seasonId", season)]);
        }
        self.items(request, start)
    }

    fn episode_request(&self, series: &str) -> http::RequestBuilder {
        self.get(&["Shows", series, "Episodes"])
            .query(&[("isMissing", "false"), ("isVirtualUnaired", "false")])
    }

    pub fn season_episode_rail(&self, series: &str, season: &str) -> Result<Vec<Item>> {
        let page: Page = read(
            self.episode_request(series)
                .query(&[("seasonId", season), ("userId", self.user_id.as_str())])
                .timeout(Duration::from_secs(4)),
        )?;
        Ok(page.items)
    }

    pub fn following_episodes(&self, series: &str, current: &str) -> Result<Vec<Item>> {
        let page: Page = read(
            self.episode_request(series)
                .query(&[("userId", self.user_id.as_str()), ("startItemId", current)])
                .query(&[("limit", 100)])
                .timeout(Duration::from_secs(4)),
        )?;
        Ok(page
            .items
            .into_iter()
            .skip_while(|item| item.id != current)
            .skip(1)
            .filter(|item| item.kind == ItemKind::Episode)
            .collect())
    }

    fn items(&self, request: http::RequestBuilder, start: usize) -> Result<ItemPage> {
        let page: Page = read(
            request
                .query(&[("userId", &self.user_id)])
                .query(&[("startIndex", start), ("limit", PAGE_SIZE)]),
        )?;
        Ok(page.into_items(start, PAGE_SIZE))
    }

    pub fn artwork(&self, image: &ImageRef) -> Result<Vec<u8>> {
        let response = send(
            self.get(&["Items", &image.item_id, "Images", image.kind])
                .query(&[
                    ("tag", image.tag.as_str()),
                    ("maxWidth", "480"),
                    ("maxHeight", "540"),
                    ("format", "Jpg"),
                ]),
        )?;
        let mut bytes = Vec::new();
        response.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 2 * 1024 * 1024, "Artwork is too large");
        Ok(bytes)
    }

    pub fn stream(
        &self,
        item: &Item,
        position_ms: i64,
        options: StreamRequest,
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))] wayland: bool,
        #[cfg(target_os = "android")] profile: Value,
    ) -> Result<Stream> {
        let item_id = if item.kind == ItemKind::Program {
            item.channel_id
                .as_deref()
                .context("Jellyfin did not return the channel for this program")?
        } else {
            &item.id
        };
        let audio_only = item.kind.audio();
        let choices = &item.playback_options;
        let force_transcode = options.force_transcode;
        let direct = !force_transcode
            && (choices.audio.is_none() || cfg!(target_os = "android") || options.quality_change);
        #[cfg(not(target_os = "android"))]
        let profile = device_profile();
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        let profile = if wayland && !force_transcode {
            let mut profile = profile;
            let subtitles = profile["SubtitleProfiles"]
                .as_array_mut()
                .expect("desktop subtitle profiles");
            for format in [
                "srt", "subrip", "vtt", "webvtt", "ass", "ssa", "pgs", "pgssub",
            ] {
                subtitles.insert(0, json!({"Format": format, "Method": "External"}));
            }
            subtitles.insert(
                0,
                json!({"Format": "dvdsub", "Method": "External", "Container": "mks"}),
            );
            profile
        } else {
            profile
        };
        let mut request = json!({
            "UserId": self.user_id,
            "IsPlayback": true,
            "StartTimeTicks": position_ms.saturating_mul(TICKS_PER_MS),
            "AutoOpenLiveStream": item.kind.live(),
            "MediaSourceId": choices.source,
            "AudioStreamIndex": choices.audio,
            "SubtitleStreamIndex": choices.subtitle,
            "EnableDirectPlay": direct,
            "EnableDirectStream": direct,
            "EnableTranscoding": true,
            "AlwaysBurnInSubtitleWhenTranscoding": false,
            "AllowVideoStreamCopy": !force_transcode,
            "AllowAudioStreamCopy": !force_transcode,
            "DeviceProfile": profile,
        });
        if let Some(rate) = options.quality.and_then(|quality| quality.limit(self)) {
            request["MaxStreamingBitrate"] = json!(rate);
        }
        let route = ["Items", item_id, "PlaybackInfo"];
        let response = send(self.post(&route, &request))?;
        #[cfg(target_os = "android")]
        let clock = response
            .headers()
            .get(reqwest::header::DATE)
            .and_then(|date| {
                jiff::fmt::rfc2822::DateTimeParser::new()
                    .parse_timestamp(date.as_bytes())
                    .ok()
            })
            .map(|date| (date.as_millisecond(), std::time::Instant::now()));
        let mut info: PlaybackInfo = read_json(response)?;
        let mut source = info.source(choices.source.as_deref(), direct)?;
        let encoding = |info: &PlaybackInfo, source: &MediaSource| {
            (!(direct && source.supports_direct_play) && source.transcoding_url.is_some()).then(
                || Encoding {
                    client: self.clone(),
                    id: info.play_session_id.clone().filter(|id| !id.is_empty()),
                },
            )
        };
        let mut active_encoding = encoding(&info, source);
        let video_defaults = !audio_only && !item.kind.live();
        let selected_subtitle = choices
            .subtitle
            .or(source.default_subtitle_stream_index)
            .or(video_defaults.then_some(-1));
        if !audio_only
            && !(direct && source.supports_direct_play)
            && (selected_subtitle.is_some_and(|index| index >= 0)
                || source.transcoding_url.as_deref().is_some_and(|path| {
                    stream_url(&self.base, path).is_ok_and(|url| has_server_subtitle(&url))
                }))
        {
            // An unsupported track can make Jellyfin offer a burn-in transcode even
            // with AlwaysBurnInSubtitleWhenTranscoding disabled.
            let id = source.id.clone();
            request["MediaSourceId"] = json!(id);
            request["SubtitleStreamIndex"] = json!(-1);
            info = read(self.post(&route, &request))?;
            source = info.source(Some(&id), direct)?;
            active_encoding = encoding(&info, source);
        }
        let play_session_id = info
            .play_session_id
            .as_ref()
            .filter(|id| !id.is_empty())
            .context("The server did not create a playback session")?;
        let (url, method) = if direct && source.supports_direct_play {
            let mut url = self.url(&[
                if audio_only { "Audio" } else { "Videos" },
                item_id,
                "stream",
            ]);
            url.query_pairs_mut()
                .append_pair("static", "true")
                .append_pair("mediaSourceId", &source.id)
                .append_pair("deviceId", &self.device_id.to_string())
                .append_pair("playSessionId", play_session_id)
                .append_pair("ApiKey", &self.token);
            if let Some(id) = &source.live_stream_id {
                url.query_pairs_mut().append_pair("LiveStreamId", id);
            }
            (url, PlayMethod::DirectPlay)
        } else {
            let path = source
                .transcoding_url
                .as_deref()
                .context("The server did not offer a transcoded stream")?;
            let mut url = stream_url(&self.base, path)?;
            ensure!(
                !has_server_subtitle(&url),
                "Jellyfin did not offer a video stream with separate subtitles"
            );
            if !audio_only
                && !url.query_pairs().any(|(key, value)| {
                    key.eq_ignore_ascii_case("SubtitleStreamIndex") && value == "-1"
                })
            {
                url.query_pairs_mut()
                    .append_pair("SubtitleStreamIndex", "-1");
            }
            if !url
                .query_pairs()
                .any(|(key, _)| key.eq_ignore_ascii_case("ApiKey"))
            {
                url.query_pairs_mut().append_pair("ApiKey", &self.token);
            }
            let method = if !force_transcode && source.supports_direct_stream {
                PlayMethod::DirectStream
            } else {
                PlayMethod::Transcode
            };
            (url, method)
        };
        let details = source.playback_details(&url, method, choices.audio);
        #[cfg(target_os = "android")]
        let details = {
            let mut details = details;
            let hevc_ranges = profile["CodecProfiles"].as_array().and_then(|codecs| {
                codecs.iter().find(|codec| codec["Codec"] == "hevc")?["Conditions"]
                    .as_array()?
                    .iter()
                    .find(|condition| condition["Property"] == "VideoRangeType")?["Value"]
                    .as_str()
            });
            details.push((
                "Device HEVC ranges",
                hevc_ranges
                    .map_or_else(|| "Unavailable".into(), |ranges| ranges.replace('|', ", ")),
            ));
            let dd_plus = profile["DirectPlayProfiles"]
                .as_array()
                .is_some_and(|profiles| {
                    profiles.iter().any(|p| {
                        p["Type"] == "Video"
                            && p["Container"] == "mkv"
                            && p["AudioCodec"].as_str().is_some_and(|codecs| {
                                codecs.split(',').any(|codec| codec == "eac3")
                            })
                    })
                });
            details.push((
                "Device DD+ in MKV",
                if dd_plus { "Supported" } else { "Unavailable" }.into(),
            ));
            details
        };
        let embedded = |kind| {
            source
                .tracks()
                .filter(|track| track.kind == kind && track.is_external != Some(true))
                .map(|track| track.index)
                .collect()
        };
        let mut stream = Stream {
            details,
            url,
            has_segments: source.has_segments.unwrap_or(false),
            source: PlaybackSource {
                media_source_id: source.id.clone(),
                play_session_id: play_session_id.clone(),
                method,
                live_stream_id: source.live_stream_id.clone(),
                previous_play_session_id: None,
            },
            quality_options: if audio_only || item.kind.live() {
                Vec::new()
            } else {
                Quality::bitrates(source, options.quality)
            },
            tracks: if method == PlayMethod::DirectPlay {
                StreamTracks {
                    audio: embedded("Audio"),
                    subtitles: embedded("Subtitle"),
                }
            } else {
                StreamTracks {
                    audio: choices
                        .audio
                        .or(source.default_audio_stream_index)
                        .into_iter()
                        .collect(),
                    subtitles: Vec::new(),
                }
            },
            encoding: active_encoding,
            #[cfg(not(target_os = "android"))]
            initial_audio: None,
            #[cfg(not(target_os = "android"))]
            initial_subtitle: None,
            #[cfg(not(target_os = "android"))]
            audio_only,
            #[cfg(not(target_os = "android"))]
            subtitles_off: choices.subtitle == Some(-1),
            #[cfg(not(target_os = "android"))]
            text_subtitles: self.text_subtitles(
                item_id,
                source,
                selected_subtitle,
                (video_defaults || options.quality_change) && method != PlayMethod::DirectPlay,
            ),
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            wayland_subtitles: (wayland && !audio_only).then(|| {
                self.wayland_subtitles(
                    item_id,
                    source,
                    selected_subtitle,
                    method == PlayMethod::DirectPlay,
                )
            }),
            #[cfg(target_os = "android")]
            clock,
            #[cfg(target_os = "android")]
            media3_options: (!audio_only).then(|| {
                self.media3_options(
                    item_id,
                    source,
                    choices,
                    selected_subtitle,
                    method == PlayMethod::DirectPlay,
                )
            }),
        };
        if video_defaults || options.quality_change {
            stream.restore_tracks(&PlaybackOptions {
                source: None,
                audio: choices.audio.or(source.default_audio_stream_index),
                subtitle: selected_subtitle,
            });
        }
        Ok(stream)
    }

    fn subtitle_url(&self, item_id: &str, source: &str, index: i32, format: &str) -> Url {
        let mut url = self.url(&[
            "Videos",
            item_id,
            source,
            "Subtitles",
            &index.to_string(),
            &format!("Stream.{format}"),
        ]);
        url.query_pairs_mut().append_pair("ApiKey", &self.token);
        url
    }

    #[cfg(not(target_os = "android"))]
    fn text_subtitles(
        &self,
        item_id: &str,
        source: &MediaSource,
        selected: Option<i32>,
        extracted: bool,
    ) -> TextSubtitles {
        // Libmpv's own track IDs are positive.
        let id = |index| -1 - i64::from(index);
        let tracks: Vec<_> = source
            .tracks()
            .filter(|track| {
                track.kind == "Subtitle"
                    && track.index >= 0
                    && (track.is_external == Some(true)
                        || (extracted && track.supports_external_stream == Some(true)))
            })
            .filter_map(|track| {
                let format = match track.codec.as_deref()?.to_ascii_lowercase().as_str() {
                    "srt" | "subrip" => "srt",
                    "vtt" | "webvtt" => "vtt",
                    _ => return None,
                };
                Some(TextSubtitle {
                    id: id(track.index),
                    label: track
                        .display_title
                        .clone()
                        .or_else(|| track.language.clone())
                        .unwrap_or_else(|| format!("Subtitle {}", i64::from(track.index) + 1)),
                    url: self.subtitle_url(item_id, &source.id, track.index, format),
                })
            })
            .collect();
        let selected = selected
            .map(id)
            .filter(|id| tracks.iter().any(|track| track.id == *id));
        TextSubtitles {
            tracks,
            selected,
            http: self.http.clone(),
        }
    }

    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    fn wayland_subtitles(
        &self,
        item_id: &str,
        source: &MediaSource,
        selected: Option<i32>,
        embedded: bool,
    ) -> WaylandSubtitles {
        // GstPlay track indexes are nonnegative and relative to the track type.
        let sidecar_id = |index| -1 - i64::from(index);
        let mut embedded_count = 0;
        let sidecars = source
            .tracks()
            .filter(|stream| stream.kind == "Subtitle")
            .filter_map(|stream| {
                let embedded_index = (stream.is_external != Some(true)).then(|| {
                    let index = embedded_count;
                    embedded_count += 1;
                    index
                });
                if embedded_index.is_some() && stream.supports_external_stream != Some(true) {
                    return None;
                }
                let extension = wayland_subtitle_extension(stream)?;
                let format = if extension == "mks" {
                    "dvdsub"
                } else {
                    extension
                };
                let url = self.subtitle_url(item_id, &source.id, stream.index, format);
                Some(SidecarSubtitle {
                    id: sidecar_id(stream.index),
                    embedded_index: embedded_index.filter(|_| embedded),
                    label: stream
                        .display_title
                        .clone()
                        .or_else(|| stream.language.clone())
                        .unwrap_or_else(|| format!("Subtitle {}", stream.index + 1)),
                    url,
                    extension,
                })
            })
            .collect::<Vec<_>>();
        let selected = selected.filter(|index| *index >= 0).and_then(|index| {
            let id = sidecar_id(index);
            if sidecars.iter().any(|sidecar| sidecar.id == id) {
                return Some(id);
            }
            if !embedded {
                return None;
            }
            source
                .tracks()
                .filter(|stream| stream.kind == "Subtitle" && stream.is_external != Some(true))
                .position(|stream| stream.index == index)
                .map(|ordinal| ordinal as i64)
        });
        WaylandSubtitles { sidecars, selected }
    }

    #[cfg(target_os = "android")]
    fn media3_options(
        &self,
        item_id: &str,
        source: &MediaSource,
        choices: &PlaybackOptions,
        subtitle_index: Option<i32>,
        direct: bool,
    ) -> Value {
        let audio_index = choices.audio.or(source.default_audio_stream_index);
        let embedded = |kind: &str, selected: Option<i32>| {
            source
                .tracks()
                .filter(|stream| stream.kind == kind && stream.is_external != Some(true))
                .position(|stream| Some(stream.index) == selected)
        };
        let audio = direct.then(|| embedded("Audio", audio_index)).flatten();
        let subtitle = if subtitle_index.is_some_and(|index| index < 0) {
            Some(-1)
        } else if direct {
            embedded("Subtitle", subtitle_index).map(|ordinal| ordinal as i32)
        } else {
            None
        };
        let mut selected_sidecar = "".to_owned();
        let subtitles: Vec<_> = source
            .tracks()
            .filter(|stream| {
                stream.kind == "Subtitle"
                    && (stream.is_external == Some(true)
                        || (!direct && stream.supports_external_stream == Some(true)))
            })
            .filter_map(|stream| {
                let (extension, mime) = media3_subtitle_format(stream.codec.as_deref()?)?;
                let id = format!("jellyfin-subtitle-{}", stream.index);
                if Some(stream.index) == subtitle_index {
                    selected_sidecar = id.clone();
                }
                let url = self.subtitle_url(item_id, &source.id, stream.index, extension);
                Some(json!({
                    "id": id,
                    "url": url.as_str(),
                    "mime": mime,
                    "language": stream.language.as_deref().unwrap_or_default(),
                    "label": stream.display_title.as_deref().unwrap_or_default(),
                }))
            })
            .collect();
        json!({"audio": audio, "subtitle": subtitle, "sidecar": selected_sidecar, "subtitles": subtitles})
    }

    pub fn report(
        &self,
        item_id: &str,
        source: &PlaybackSource,
        kind: ReportKind,
        position: PlaybackPosition,
    ) -> Result<()> {
        let route: &[&str] = match kind {
            ReportKind::Started => &["Sessions", "Playing"],
            ReportKind::Progress => &["Sessions", "Playing", "Progress"],
            ReportKind::Stopped => &["Sessions", "Playing", "Stopped"],
        };
        send(
            self.post(
                route,
                &PlaybackReport {
                    item_id,
                    media_source_id: Some(source.media_source_id.as_str()),
                    play_session_id: Some(source.play_session_id.as_str()),
                    previous_play_session_id: source.previous_play_session_id.as_deref(),
                    live_stream_id: source.live_stream_id.as_deref(),
                    position_ticks: Some(position.millis.saturating_mul(TICKS_PER_MS)),
                    is_paused: Some(position.paused),
                    can_seek: Some(true),
                    play_method: Some(source.method),
                    failed: None,
                },
            )
            .timeout(Duration::from_secs(3)),
        )?;
        Ok(())
    }

    fn stop_encoding(&self, session: &str) {
        let _ = send(
            self.http
                .delete(self.url(&["Videos", "ActiveEncodings"]))
                .header(reqwest::header::AUTHORIZATION, &self.authorization)
                .query(&[
                    ("deviceId", self.device_id.to_string()),
                    ("playSessionId", session.into()),
                ])
                .timeout(Duration::from_secs(3)),
        );
    }

    pub fn items_by_id(&self, ids: &[&str]) -> Result<Vec<Item>> {
        Ok(self
            .items(
                self.get(&["Items"])
                    .query(&[("ids", ids.join(","))])
                    .timeout(Duration::from_secs(3)),
                0,
            )?
            .items)
    }

    pub fn sign_out(&self) {
        let _ = send(
            self.post(&["Sessions", "Logout"], &json!({}))
                .timeout(Duration::from_secs(3)),
        );
    }

    pub(crate) fn revoke_saved(server: &str, token: String, device_id: Uuid) {
        if let Ok(mut client) = Self::new(server, device_id)
            && client.set_token(token).is_ok()
        {
            client.sign_out();
        }
    }

    fn url(&self, path: &[&str]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("validated HTTP base URL")
            .pop_if_empty()
            .extend(path);
        url
    }

    fn get(&self, path: &[&str]) -> http::RequestBuilder {
        self.http
            .get(self.url(path))
            .header(reqwest::header::AUTHORIZATION, &self.authorization)
    }

    fn post(&self, path: &[&str], body: &impl Serialize) -> http::RequestBuilder {
        self.post_request(path).json(body)
    }

    fn post_request(&self, path: &[&str]) -> http::RequestBuilder {
        self.http
            .post(self.url(path))
            .header(reqwest::header::AUTHORIZATION, &self.authorization)
    }
}

#[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
pub(crate) fn wayland_subtitle_extension(stream: &MediaStream) -> Option<&'static str> {
    if stream.kind != "Subtitle" || stream.index < 0 {
        return None;
    }
    match stream.codec.as_deref()?.to_ascii_lowercase().as_str() {
        "srt" | "subrip" => Some("srt"),
        "vtt" | "webvtt" => Some("vtt"),
        "ass" => Some("ass"),
        "ssa" => Some("ssa"),
        "pgs" | "pgssub" | "sup" => Some("sup"),
        "dvdsub" | "vobsub" | "sub" => Some("mks"),
        "mov_text" | "ttml" | "sami" => Some("srt"),
        _ => None,
    }
}

pub(crate) fn server_url(server: &str) -> Result<Url> {
    let server = server.trim();
    ensure!(!server.is_empty(), "Enter the Jellyfin server address");
    let url = if server.contains("://") {
        server.to_owned()
    } else {
        format!("http://{server}")
    };
    let mut url =
        Url::parse(&url).map_err(|_| anyhow::anyhow!("Enter a valid Jellyfin server address"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host().is_some(),
        "Use an HTTP or HTTPS server address"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Enter the server address without credentials, a query, or a fragment"
    );
    if !url.path().ends_with('/') {
        url.path_segments_mut()
            .expect("validated HTTP base URL")
            .push("");
    }
    Ok(url)
}

fn stream_url(base: &Url, path: &str) -> Result<Url> {
    ensure!(
        !path.starts_with("//"),
        "The server returned an invalid video URL"
    );
    let path = if base.path() != "/" && path.starts_with(base.path()) {
        path
    } else {
        path.trim_start_matches('/')
    };
    let url = base
        .join(path)
        .map_err(|_| anyhow::anyhow!("The server returned an invalid video URL"))?;
    ensure!(
        url.origin() == base.origin() && url.path().starts_with(base.path()),
        "The video URL points outside this Jellyfin server"
    );
    Ok(url)
}

fn has_server_subtitle(url: &Url) -> bool {
    // Jellyfin also sends SubtitleMethod=Encode when it has no subtitle to encode.
    url.query_pairs().any(|(key, value)| {
        let index = if key.eq_ignore_ascii_case("SubtitleStreamIndex") {
            Some(value.as_ref())
        } else if key.eq_ignore_ascii_case("Params") {
            // In Jellyfin's packed streaming parameters, slot 7 overrides the index.
            value.split(';').nth(7)
        } else {
            None
        };
        index.is_some_and(|index| index.parse::<i32>().is_ok_and(|index| index >= 0))
    })
}

#[cfg(target_os = "android")]
fn media3_subtitle_format(codec: &str) -> Option<(&'static str, &'static str)> {
    Some(match codec.to_ascii_lowercase().as_str() {
        "srt" | "subrip" => ("srt", "application/x-subrip"),
        "vtt" | "webvtt" => ("vtt", "text/vtt"),
        "ttml" => ("ttml", "application/ttml+xml"),
        "ass" => ("ass", "text/x-ssa"),
        "ssa" => ("ssa", "text/x-ssa"),
        _ => return None,
    })
}

#[derive(Debug)]
struct Unauthorized;

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Jellyfin rejected the credentials or the session has expired")
    }
}

impl std::error::Error for Unauthorized {}

fn send(request: http::RequestBuilder) -> Result<http::Response> {
    let response = request
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Jellyfin request failed")?;
    send_response(response)
}

fn send_response(response: http::Response) -> Result<http::Response> {
    let status = response.status();
    match status {
        StatusCode::UNAUTHORIZED => Err(Unauthorized.into()),
        StatusCode::FORBIDDEN => bail!("This Jellyfin account does not have permission"),
        status if status.is_redirection() => bail!(
            "The server redirected the request. Use its final address, including HTTPS and any base path"
        ),
        status if !status.is_success() => bail!("Jellyfin returned HTTP {status}"),
        _ => Ok(response),
    }
}

fn read<T: DeserializeOwned>(request: http::RequestBuilder) -> Result<T> {
    read_json(send(request)?)
}

fn read_json<T: DeserializeOwned>(response: http::Response) -> Result<T> {
    response
        .json()
        .map_err(reqwest::Error::without_url)
        .context("Could not read the Jellyfin response")
}

#[cfg(not(target_os = "android"))]
fn device_profile() -> Value {
    let direct = json!({"Type": "Video", "Container": "mkv,mp4,m4v,avi,mov,webm,mpeg,mpg,mpegts,ts,m2ts,wmv,flv,ogv,asf"});
    let mut subtitles = [
        "srt", "subrip", "vtt", "webvtt", "ass", "ssa", "pgs", "pgssub", "dvbsub", "dvdsub",
        "vobsub", "sub",
    ]
    .map(|format| json!({"Format": format, "Method": "Embed"}))
    .to_vec();
    subtitles.extend(
        ["srt", "subrip", "vtt", "webvtt"]
            .map(|format| json!({"Format": format, "Method": "External"})),
    );
    json!({
        "Name": "Jellyfin Rust",
        "MaxStreamingBitrate": 120_000_000,
        "MaxStaticBitrate": 200_000_000,
        "DirectPlayProfiles": [direct, {"Type": "Audio", "Container": "mp3,aac,m4a,mp4,flac,ogg,wav,opus", "AudioCodec": "mp3,aac,flac,vorbis,pcm_s16le,opus"}],
        "TranscodingProfiles": [{
            "Type": "Video", "Context": "Streaming", "Protocol": "hls", "Container": "ts",
            "VideoCodec": "h264", "AudioCodec": "aac", "MaxAudioChannels": "2"
        }, {"Type": "Audio", "Context": "Streaming", "Protocol": "http", "Container": "mp3", "AudioCodec": "mp3", "MaxAudioChannels": "2"}],
        "SubtitleProfiles": subtitles
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_info_keeps_source_color_and_excludes_authenticated_urls() {
        let source: MediaSource = serde_json::from_value(json!({
            "Id": "id", "SupportsDirectPlay": false, "SupportsDirectStream": false,
            "Container": "mkv", "Bitrate": 42_000_000, "TranscodeReasons": null,
            "MediaStreams": [
                {"Type": "Video", "Index": 0, "Codec": "hevc", "Width": 3840, "Height": 2160,
                 "BitDepth": 10, "RealFrameRate": 24.0, "VideoRangeType": "HDR10", "ColorTransfer": "smpte2084"},
                {"Type": "Audio", "Index": 1, "Codec": "aac", "Channels": 2},
                {"Type": "Audio", "Index": 2, "Codec": "eac3", "Channels": 6}
            ]
        })).unwrap();
        let url = Url::parse("https://example.test/Videos/id/master.m3u8?ApiKey=secret&SegmentContainer=ts&TranscodeReasons=VideoCodecNotSupported").unwrap();
        let rows = source.playback_details(&url, PlayMethod::Transcode, Some(2));
        assert!(rows.contains(&("Playback method", "Transcoding".into())));
        assert!(rows.contains(&("Delivery", "HLS · ts".into())));
        assert!(rows.contains(&("Source color", "HDR10 · smpte2084".into())));
        assert!(rows.contains(&("Source audio", "EAC3 · 6 ch".into())));
        assert!(rows.contains(&("Transcode reasons", "Video Codec Not Supported".into())));
        assert!(!serde_json::to_string(&rows).unwrap().contains("secret"));
    }

    #[test]
    fn playback_detects_subtitles_selected_in_server_stream_urls() {
        let base = server_url("https://example.test/jellyfin").unwrap();
        for (query, subtitles) in [
            ("VideoCodec=h264", false),
            ("SubtitleMethod=Encode&SubtitleStreamIndex=-1", false),
            ("SubtitleMethod=Encode", false),
            ("subtitleStreamIndex=0", true),
            ("SubtitleStreamIndex=-1&SubtitleStreamIndex=3", true),
            ("SubtitleStreamIndex=-1&Params=%3B%3B%3B%3B%3B%3B%3B0", true),
        ] {
            let url = stream_url(&base, &format!("/Videos/id/master.m3u8?{query}")).unwrap();
            assert_eq!(has_server_subtitle(&url), subtitles, "{query}");
        }
    }

    #[test]
    fn playback_urls_preserve_the_server_base_path() {
        let base = server_url("https://example.test/jellyfin").unwrap();
        for path in [
            "/Videos/id/master.m3u8",
            "/jellyfin/Videos/id/master.m3u8",
            "Videos/id/master.m3u8",
        ] {
            let url = stream_url(&base, &format!("{path}?segmentContainer=ts")).unwrap();
            assert_eq!(
                url.as_str(),
                "https://example.test/jellyfin/Videos/id/master.m3u8?segmentContainer=ts"
            );
        }
    }

    #[test]
    fn playback_urls_cannot_send_credentials_outside_the_server() {
        let base = server_url("https://example.test/jellyfin").unwrap();
        for path in ["//other.test/video", "https://other.test/video", "../video"] {
            assert!(stream_url(&base, path).is_err());
        }
    }
}
