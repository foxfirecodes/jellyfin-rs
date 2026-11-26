use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, Url, blocking as http};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, io::Read, time::Duration};
use uuid::Uuid;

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

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(rename = "Type")]
    pub kind: ItemKind,
    pub collection_type: Option<String>,
    pub series_id: Option<String>,
    pub series_name: Option<String>,
    pub index_number: Option<u32>,
    pub parent_index_number: Option<u32>,
    pub production_year: Option<u32>,
    pub run_time_ticks: Option<i64>,
    pub image_tags: Option<HashMap<String, String>>,
    pub user_data: Option<UserData>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
pub enum ItemKind {
    Movie,
    Series,
    Season,
    Episode,
    Folder,
    CollectionFolder,
    BoxSet,
    Video,
    #[serde(other)]
    Other,
}

impl ItemKind {
    pub fn playable(self) -> bool {
        matches!(self, Self::Movie | Self::Episode | Self::Video)
    }

    fn browsable(self) -> bool {
        self.playable()
            || matches!(
                self,
                Self::Series | Self::Season | Self::Folder | Self::CollectionFolder | Self::BoxSet
            )
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserData {
    pub playback_position_ticks: Option<i64>,
}

impl Item {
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
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PlayMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

pub struct Stream {
    pub url: Url,
    pub media_source_id: String,
    pub play_session_id: String,
    pub method: PlayMethod,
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
    pub fn sign_in(server: &str, username: &str, password: &str, device_id: Uuid) -> Result<Self> {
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
        let mut client = Self {
            http,
            base,
            authorization,
            device_id,
            token: String::new(),
            user_id: String::new(),
        };
        let response = client.post(
            &["Users", "AuthenticateByName"],
            &json!({"Username": username, "Pw": password}),
        );
        let auth: Authentication = read(response).context("Sign-in failed")?;
        ensure!(
            !auth.access_token.is_empty() && !auth.access_token.contains(['"', '\\']),
            "The server returned an invalid access token"
        );
        client
            .authorization
            .push_str(&format!(r#", Token="{}""#, auth.access_token));
        client.token = auth.access_token;
        client.user_id = auth.user.id;
        Ok(client)
    }

    pub fn server(&self) -> &Url {
        &self.base
    }

    pub fn views(&self) -> Result<Vec<Item>> {
        let page: Page = read(self.get(&["UserViews"]).query(&[("userId", &self.user_id)]))?;
        Ok(page
            .items
            .into_iter()
            .filter(|item| {
                matches!(
                    item.collection_type.as_deref(),
                    None | Some("movies" | "tvshows" | "mixed" | "homevideos" | "boxsets")
                )
            })
            .collect())
    }

    pub fn resume(&self) -> Result<Vec<Item>> {
        let page: Page = read(self.get(&["UserItems", "Resume"]).query(&[
            ("userId", self.user_id.as_str()),
            ("mediaTypes", "Video"),
            ("limit", "16"),
        ]))?;
        Ok(page
            .items
            .into_iter()
            .filter(|item| item.kind.playable())
            .collect())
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
            .get(&["Shows", series, "Episodes"])
            .query(&[("isMissing", "false")]);
        if let Some(season) = season {
            request = request.query(&[("seasonId", season)]);
        }
        self.items(request, start)
    }

    fn items(&self, request: http::RequestBuilder, start: usize) -> Result<ItemPage> {
        let page: Page = read(
            request
                .query(&[("userId", &self.user_id)])
                .query(&[("startIndex", start), ("limit", PAGE_SIZE)]),
        )?;
        let end = start + page.items.len();
        let more = !page.items.is_empty()
            && page
                .total_record_count
                .map_or(page.items.len() == PAGE_SIZE, |count| end < count);
        Ok(ItemPage {
            items: page
                .items
                .into_iter()
                .filter(|item| item.kind.browsable())
                .collect(),
            next: more.then_some(end),
        })
    }

    pub fn artwork(&self, id: &str, tag: &str) -> Result<image::RgbaImage> {
        let response = send(self.get(&["Items", id, "Images", "Primary"]).query(&[
            ("tag", tag),
            ("maxWidth", "320"),
            ("maxHeight", "480"),
            ("format", "Jpg"),
        ]))?;
        let mut bytes = Vec::new();
        response.take(2 * 1024 * 1024).read_to_end(&mut bytes)?;
        let mut reader =
            image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        reader.limits(limits);
        Ok(reader.decode()?.into_rgba8())
    }

    pub fn stream(&self, item: &Item, position_ms: i64, force_transcode: bool) -> Result<Stream> {
        let info: PlaybackInfo = read(self.post(
            &["Items", &item.id, "PlaybackInfo"],
            &json!({
                "UserId": self.user_id,
                "IsPlayback": true,
                "StartTimeTicks": position_ms.saturating_mul(TICKS_PER_MS),
                "AutoOpenLiveStream": false,
                "EnableDirectPlay": !force_transcode,
                "EnableDirectStream": !force_transcode,
                "EnableTranscoding": true,
                "AllowVideoStreamCopy": !force_transcode,
                "AllowAudioStreamCopy": !force_transcode,
                "DeviceProfile": device_profile(),
            }),
        ))?;
        if let Some(code) = info.error_code {
            bail!("Jellyfin could not play this item ({code})");
        }
        let play_session_id = info
            .play_session_id
            .context("The server did not create a playback session")?;
        let source = info
            .media_sources
            .iter()
            .find(|source| !force_transcode && source.supports_direct_play)
            .or_else(|| {
                info.media_sources
                    .iter()
                    .find(|source| source.transcoding_url.is_some())
            })
            .context("The server did not offer a compatible video stream")?;
        let (url, method) = if !force_transcode && source.supports_direct_play {
            let mut url = self.url(&["Videos", &item.id, "stream"]);
            url.query_pairs_mut()
                .append_pair("static", "true")
                .append_pair("mediaSourceId", &source.id)
                .append_pair("deviceId", &self.device_id.to_string())
                .append_pair("playSessionId", &play_session_id)
                .append_pair("api_key", &self.token);
            (url, PlayMethod::DirectPlay)
        } else {
            let path = source
                .transcoding_url
                .as_deref()
                .context("The server did not offer a transcoded stream")?;
            let mut url = stream_url(&self.base, path)?;
            if !url
                .query_pairs()
                .any(|(key, _)| key.eq_ignore_ascii_case("api_key"))
            {
                url.query_pairs_mut().append_pair("api_key", &self.token);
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
            media_source_id: source.id.clone(),
            play_session_id,
            method,
        })
    }

    pub fn report(
        &self,
        item: &Item,
        stream: &Stream,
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
                    "ItemId": item.id,
                    "MediaSourceId": stream.media_source_id,
                    "PlaySessionId": stream.play_session_id,
                    "PositionTicks": position.millis.saturating_mul(TICKS_PER_MS),
                    "IsPaused": position.paused,
                    "CanSeek": true,
                    "PlayMethod": stream.method,
                }),
            )
            .timeout(Duration::from_secs(3)),
        )?;
        Ok(())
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

fn send(request: http::RequestBuilder) -> Result<http::Response> {
    let response = request
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Jellyfin request failed")?;
    let status = response.status();
    match status {
        StatusCode::UNAUTHORIZED => {
            bail!("Jellyfin rejected the credentials or the session has expired")
        }
        StatusCode::FORBIDDEN => bail!("This Jellyfin account does not have permission"),
        status if status.is_redirection() => bail!(
            "The server redirected the request. Use its final address, including HTTPS and any base path"
        ),
        status if !status.is_success() => bail!("Jellyfin returned HTTP {status}"),
        _ => Ok(response),
    }
}

fn read<T: DeserializeOwned>(request: http::RequestBuilder) -> Result<T> {
    send(request)?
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
        "DirectPlayProfiles": [direct],
        "TranscodingProfiles": [{
            "Type": "Video", "Context": "Streaming", "Protocol": "hls", "Container": "ts",
            "VideoCodec": "h264", "AudioCodec": "aac", "MaxAudioChannels": "2"
        }],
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
