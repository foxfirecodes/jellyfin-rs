use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, Url, blocking as http};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Read, time::Duration};
use uuid::Uuid;

pub mod assets;
pub mod home;
pub mod syncplay;

pub const PAGE_SIZE: usize = 48;
const TICKS_PER_MS: i64 = 10_000;

#[derive(Clone)]
pub struct Client {
    http: http::Client,
    base: Url,
    authorization: String,
    device_id: Uuid,
    token: String,
    user_id: String,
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
    pub media_streams: Option<Vec<MediaStream>>,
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
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub backdrop_image_tags: Option<Vec<String>>,
    pub parent_thumb_item_id: Option<String>,
    pub parent_thumb_image_tag: Option<String>,
    pub parent_backdrop_item_id: Option<String>,
    pub parent_backdrop_image_tags: Option<Vec<String>>,
    pub series_primary_image_tag: Option<String>,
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
    #[serde(skip_serializing)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ItemMediaSource {
    pub id: String,
    pub name: Option<String>,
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

impl Item {
    pub fn series_poster(&self) -> Option<ImageRef> {
        Some(ImageRef {
            item_id: self.series_id.clone()?,
            kind: "Primary",
            tag: self.series_primary_image_tag.clone()?,
        })
    }

    pub fn image(&self, landscape: bool, inherit_episode: bool) -> Option<ImageRef> {
        let image = |id: &str, kind, tag: &str| ImageRef {
            item_id: id.to_owned(),
            kind,
            tag: tag.to_owned(),
        };
        let own = |kind| {
            self.image_tags
                .as_ref()?
                .get(kind)
                .map(|tag| image(&self.id, kind, tag))
        };
        let backdrop = || {
            self.backdrop_image_tags
                .as_ref()?
                .first()
                .map(|tag| image(&self.id, "Backdrop", tag))
        };
        let inherited = || {
            self.parent_thumb_item_id
                .as_deref()
                .zip(self.parent_thumb_image_tag.as_deref())
                .map(|(id, tag)| image(id, "Thumb", tag))
                .or_else(|| {
                    self.parent_backdrop_item_id
                        .as_deref()
                        .zip(self.parent_backdrop_image_tags.as_ref()?.first())
                        .map(|(id, tag)| image(id, "Backdrop", tag))
                })
        };
        let series = || self.series_poster();
        let album = || {
            self.album_id
                .as_deref()
                .zip(self.album_primary_image_tag.as_deref())
                .map(|(id, tag)| image(id, "Primary", tag))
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
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaybackInfo {
    #[serde(default)]
    media_sources: Vec<MediaSource>,
    play_session_id: Option<String>,
    error_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MediaSource {
    id: String,
    supports_direct_play: bool,
    supports_direct_stream: bool,
    transcoding_url: Option<String>,
    live_stream_id: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum PlayMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

pub struct Stream {
    pub url: Url,
    pub source: PlaybackSource,
    #[cfg(not(target_os = "android"))]
    pub audio_only: bool,
    #[cfg(target_os = "android")]
    pub clock: Option<(i64, std::time::Instant)>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PlaybackSource {
    pub media_source_id: String,
    pub play_session_id: String,
    pub method: PlayMethod,
    pub live_stream_id: Option<String>,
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
        })
    }

    pub fn sign_in(server: &str, username: &str, password: &str, device_id: Uuid) -> Result<Self> {
        let mut client = Self::new(server, device_id)?;
        let response = client.post(
            &["Users", "AuthenticateByName"],
            &json!({"Username": username, "Pw": password}),
        );
        let auth: Authentication = read(response).context("Sign-in failed")?;
        client.set_token(auth.access_token)?;
        client.user_id = auth.user.id;
        Ok(client)
    }

    pub fn restore(server: &str, token: String, device_id: Uuid) -> Result<Option<Self>> {
        let mut client = Self::new(server, device_id)?;
        client.set_token(token)?;
        match read::<User>(client.get(&["Users", "Me"])) {
            Ok(user) => {
                client.user_id = user.id;
                Ok(Some(client))
            }
            Err(error) if error.is::<Unauthorized>() => Ok(None),
            Err(error) => Err(error).context("Could not restore your Jellyfin session"),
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

    pub fn children(&self, parent: &str, start: usize) -> Result<ItemPage> {
        self.items(
            self.get(&["Items"])
                .query(&[("parentId", parent), ("sortBy", "SortName")]),
            start,
        )
    }

    pub fn search(&self, term: &str, start: usize) -> Result<ItemPage> {
        self.items(
            self.get(&["Items"]).query(&[
                ("searchTerm", term),
                ("recursive", "true"),
                ("includeItemTypes", "Movie,Series,Episode,Video"),
            ]),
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
            .query(&[("fields", "Overview,CanDelete")]);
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

    pub fn stream(&self, item: &Item, position_ms: i64, force_transcode: bool) -> Result<Stream> {
        let item_id = if item.kind == ItemKind::Program {
            item.channel_id
                .as_deref()
                .context("Jellyfin did not return the channel for this program")?
        } else {
            &item.id
        };
        let audio_only = item.kind.audio();
        let choices = &item.playback_options;
        let customized_tracks = choices.audio.is_some() || choices.subtitle.is_some();
        let needs_stream_selection = force_transcode || customized_tracks;
        let response = send(self.post(
            &["Items", item_id, "PlaybackInfo"],
            &json!({
                "UserId": self.user_id,
                "IsPlayback": true,
                "StartTimeTicks": position_ms.saturating_mul(TICKS_PER_MS),
                "AutoOpenLiveStream": item.kind.live(),
                "MediaSourceId": choices.source,
                "AudioStreamIndex": choices.audio,
                "SubtitleStreamIndex": choices.subtitle,
                "EnableDirectPlay": !needs_stream_selection,
                "EnableDirectStream": !needs_stream_selection,
                "EnableTranscoding": true,
                "AlwaysBurnInSubtitleWhenTranscoding": choices.subtitle.is_some_and(|index| index >= 0),
                "AllowVideoStreamCopy": !force_transcode,
                "AllowAudioStreamCopy": !force_transcode,
                "DeviceProfile": device_profile(),
            }),
        ))?;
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
        let info: PlaybackInfo = read_json(response)?;
        if let Some(code) = info.error_code {
            bail!("Jellyfin could not play this item ({code})");
        }
        let play_session_id = info
            .play_session_id
            .context("The server did not create a playback session")?;
        let sources = info.media_sources.iter().filter(|source| {
            choices
                .source
                .as_ref()
                .is_none_or(|requested| requested == &source.id)
        });
        let source = sources
            .clone()
            .find(|source| !needs_stream_selection && source.supports_direct_play)
            .or_else(|| {
                sources
                    .into_iter()
                    .find(|source| source.transcoding_url.is_some())
            })
            .context("The server did not offer a compatible video stream")?;
        let (url, method) = if !needs_stream_selection && source.supports_direct_play {
            let mut url = self.url(&[
                if audio_only { "Audio" } else { "Videos" },
                item_id,
                "stream",
            ]);
            url.query_pairs_mut()
                .append_pair("static", "true")
                .append_pair("mediaSourceId", &source.id)
                .append_pair("deviceId", &self.device_id.to_string())
                .append_pair("playSessionId", &play_session_id)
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
        Ok(Stream {
            url,
            source: PlaybackSource {
                media_source_id: source.id.clone(),
                play_session_id,
                method,
                live_stream_id: source.live_stream_id.clone(),
            },
            #[cfg(not(target_os = "android"))]
            audio_only,
            #[cfg(target_os = "android")]
            clock,
        })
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
                &json!({
                    "ItemId": item_id,
                    "MediaSourceId": source.media_source_id,
                    "PlaySessionId": source.play_session_id,
                    "LiveStreamId": source.live_stream_id,
                    "PositionTicks": position.millis.saturating_mul(TICKS_PER_MS),
                    "IsPaused": position.paused,
                    "CanSeek": true,
                    "PlayMethod": source.method,
                }),
            )
            .timeout(Duration::from_secs(3)),
        )?;
        Ok(())
    }

    #[cfg(target_os = "android")]
    pub fn recovery_items(&self, ids: &[&str]) -> Result<Vec<Item>> {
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

    fn post(&self, path: &[&str], body: &Value) -> http::RequestBuilder {
        self.http
            .post(self.url(path))
            .header(reqwest::header::AUTHORIZATION, &self.authorization)
            .json(body)
    }
}

fn server_url(server: &str) -> Result<Url> {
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

fn device_profile() -> Value {
    let direct = if cfg!(target_os = "android") {
        json!({"Type": "Video", "Container": "mp4,m4v", "VideoCodec": "h264", "AudioCodec": "aac"})
    } else {
        json!({"Type": "Video", "Container": "mkv,mp4,m4v,avi,mov,webm,mpeg,mpg,mpegts,ts,m2ts,wmv,flv,ogv,asf"})
    };
    json!({
        "Name": "Jellyfin Rust",
        "MaxStreamingBitrate": 120_000_000,
        "MaxStaticBitrate": 200_000_000,
        "DirectPlayProfiles": [direct, {"Type": "Audio", "Container": "mp3,aac,m4a,mp4,flac,ogg,wav,opus", "AudioCodec": "mp3,aac,flac,vorbis,pcm_s16le,opus"}],
        "TranscodingProfiles": [{
            "Type": "Video", "Context": "Streaming", "Protocol": "hls", "Container": "ts",
            "VideoCodec": "h264", "AudioCodec": "aac", "MaxAudioChannels": "2"
        }, {"Type": "Audio", "Context": "Streaming", "Protocol": "http", "Container": "mp3", "AudioCodec": "mp3", "MaxAudioChannels": "2"}],
        "SubtitleProfiles": [
            {"Format": "srt", "Method": "Encode"},
            {"Format": "ass", "Method": "Encode"},
            {"Format": "pgs", "Method": "Encode"}
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
