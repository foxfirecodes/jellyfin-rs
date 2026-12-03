use crate::{
    catalog::{MAX_SUBTITLE_BYTES, SubtitleUpload},
    files::Source,
    store::new_id,
};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, Method, Response, StatusCode, Url, header::HeaderValue, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use std::{
    collections::VecDeque,
    env, fs,
    io::{Read, Seek, SeekFrom},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const API: &str = "https://api.opensubtitles.com/api/v1/";
const RESULT_LIMIT: usize = 40;
const OFFER_LIMIT: usize = 512;
const OFFER_LIFETIME: Duration = Duration::from_secs(15 * 60);
const LOGIN_LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);
const JSON_LIMIT: u64 = 1024 * 1024;

pub(crate) struct OpenSubtitles {
    http: Client,
    api: Url,
    key: HeaderValue,
    username: String,
    password: String,
    login: Mutex<Option<(Instant, HeaderValue)>>,
    offers: Mutex<VecDeque<Offer>>,
}

pub(crate) struct Search<'a> {
    pub title: &'a str,
    pub year: Option<u16>,
    pub tmdb: Option<u32>,
    pub episode: Option<(u16, u16)>,
    pub language: &'static str,
    pub short_language: &'static str,
    pub perfect: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Match {
    id: String,
    name: String,
    format: &'static str,
    provider_name: &'static str,
    three_letter_iso_language_name: &'static str,
    is_hash_match: bool,
    forced: bool,
    hearing_impaired: bool,
}

#[derive(Clone)]
struct Offer {
    id: String,
    item: String,
    source: Source,
    created: Instant,
    file: u32,
    language: &'static str,
    forced: bool,
    hearing_impaired: bool,
}

#[derive(Deserialize)]
struct SearchPage {
    data: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    attributes: Attributes,
}

#[derive(Deserialize)]
struct Attributes {
    release: Option<String>,
    files: Vec<SubtitleFile>,
    language: String,
    moviehash_match: Option<bool>,
    foreign_parts_only: Option<bool>,
    hearing_impaired: Option<bool>,
    feature_details: Option<Feature>,
}

#[derive(Deserialize)]
struct SubtitleFile {
    file_id: Option<u32>,
    file_name: Option<String>,
}

#[derive(Deserialize)]
struct Feature {
    feature_type: Option<String>,
    season_number: Option<u16>,
    episode_number: Option<u16>,
}

#[derive(Deserialize)]
struct Login {
    token: String,
}

#[derive(Deserialize)]
struct Download {
    link: String,
}

fn setting(key: &str) -> Result<Option<String>> {
    let path = env::var_os(format!("{key}_FILE"));
    let value = if let Some(path) = path {
        Some(fs::read_to_string(path).map_err(|_| anyhow::anyhow!("cannot read {key}_FILE"))?)
    } else {
        env::var(key).ok()
    };
    Ok(value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty()))
}

impl OpenSubtitles {
    pub(crate) fn configured() -> Result<Option<Self>> {
        let Some(key) = setting("JELLYFIN_RS_OPENSUBTITLES_API_KEY")? else {
            return Ok(None);
        };
        let user = setting("JELLYFIN_RS_OPENSUBTITLES_USERNAME")?
            .context("Open Subtitles requires JELLYFIN_RS_OPENSUBTITLES_USERNAME or its _FILE")?;
        let password = setting("JELLYFIN_RS_OPENSUBTITLES_PASSWORD")?
            .context("Open Subtitles requires JELLYFIN_RS_OPENSUBTITLES_PASSWORD or its _FILE")?;
        Self::new(API.parse()?, &key, user, password).map(Some)
    }

    pub(crate) fn new(api: Url, key: &str, username: String, password: String) -> Result<Self> {
        let mut key = HeaderValue::from_str(key).context("invalid Open Subtitles API key")?;
        key.set_sensitive(true);
        Ok(Self {
            http: Client::builder()
                .user_agent(concat!("Jellyfin Rust v", env!("CARGO_PKG_VERSION")))
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(7))
                .build()?,
            api,
            key,
            username,
            password,
            login: Mutex::new(None),
            offers: Mutex::new(VecDeque::new()),
        })
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(
                method,
                self.api.join(path).expect("Open Subtitles API endpoint"),
            )
            .header("Api-Key", self.key.clone())
    }

    fn post(&self, path: &str, body: serde_json::Value) -> reqwest::RequestBuilder {
        self.request(Method::POST, path)
            .header("Content-Type", "application/json")
            .body(body.to_string())
    }

    pub(crate) async fn search(
        &self,
        item: &str,
        source: Source,
        query: Search<'_>,
    ) -> Result<Vec<Match>> {
        let hash_source = source.clone();
        let hash = tokio::task::spawn_blocking(move || media_hash(&hash_source)).await??;
        if query.perfect && hash.is_none() {
            return Ok(Vec::new());
        }
        let kind = if query.episode.is_some() {
            "episode"
        } else {
            "movie"
        };
        let mut request = self
            .request(Method::GET, "subtitles")
            .query(&[("languages", query.short_language), ("type", kind)]);
        if let Some(hash) = hash {
            request = request.query(&[("moviehash", hash)]);
            if query.perfect {
                request = request.query(&[("moviehash_match", "only")]);
            }
        }
        if let Some((season, episode)) = query.episode {
            request = request
                .query(&[("query", query.title)])
                .query(&[("season_number", season), ("episode_number", episode)]);
        } else if let Some(tmdb) = query.tmdb {
            request = request.query(&[("tmdb_id", tmdb)]);
        } else {
            request = request.query(&[("query", query.title)]);
            if let Some(year) = query.year {
                request = request.query(&[("year", year)]);
            }
        }
        let mut page: SearchPage = response_json(send(request).await?).await?;
        page.data
            .sort_by_key(|row| !row.attributes.moviehash_match.unwrap_or(false));
        let rows = page
            .data
            .into_iter()
            .filter_map(|row| {
                let attrs = row.attributes;
                let feature = attrs.feature_details.as_ref()?;
                let kind_matches = feature.feature_type.as_ref()?.eq_ignore_ascii_case(kind);
                let episode_matches = query.episode.is_none_or(|(season, episode)| {
                    feature.season_number == Some(season) && feature.episode_number == Some(episode)
                });
                let hash_match = attrs.moviehash_match.unwrap_or(false);
                if !kind_matches
                    || !episode_matches
                    || (query.perfect && !hash_match)
                    || !attrs.language.eq_ignore_ascii_case(query.short_language)
                {
                    return None;
                }
                let file = attrs
                    .files
                    .into_iter()
                    .find(|file| file.file_id.is_some_and(|id| id > 0))?;
                let name: String = attrs
                    .release
                    .or(file.file_name)
                    .unwrap_or_else(|| "Subtitle".into())
                    .chars()
                    .take(256)
                    .collect();
                let id = new_id();
                let forced = attrs.foreign_parts_only.unwrap_or(false);
                let hearing_impaired = attrs.hearing_impaired.unwrap_or(false);
                Some((
                    Match {
                        id: id.clone(),
                        name,
                        format: "srt",
                        provider_name: "Open Subtitles",
                        three_letter_iso_language_name: query.language,
                        is_hash_match: hash_match,
                        forced,
                        hearing_impaired,
                    },
                    Offer {
                        id,
                        item: item.to_owned(),
                        source: source.clone(),
                        created: Instant::now(),
                        file: file.file_id?,
                        language: query.language,
                        forced,
                        hearing_impaired,
                    },
                ))
            })
            .take(RESULT_LIMIT);
        let mut matches = Vec::new();
        let mut offers = self.offers.lock().await;
        offers.retain(|offer| offer.created.elapsed() < OFFER_LIFETIME);
        for (choice, offer) in rows {
            if offers.len() >= OFFER_LIMIT {
                offers.pop_front();
            }
            offers.push_back(offer);
            matches.push(choice);
        }
        Ok(matches)
    }

    async fn authorization(&self, rejected: Option<&HeaderValue>) -> Result<HeaderValue> {
        let mut login = self.login.lock().await;
        if let Some((time, auth)) = &*login
            && time.elapsed() < LOGIN_LIFETIME
            && rejected != Some(auth)
        {
            return Ok(auth.clone());
        }
        *login = None;
        let body = json!({"username": &self.username, "password": &self.password});
        let response: Login = response_json(send(self.post("login", body)).await?).await?;
        ensure!(
            !response.token.is_empty(),
            "Open Subtitles returned no token"
        );
        let mut token = HeaderValue::from_str(&format!("Bearer {}", response.token))
            .context("invalid Open Subtitles token")?;
        token.set_sensitive(true);
        *login = Some((Instant::now(), token.clone()));
        Ok(token)
    }

    pub(crate) async fn download(
        &self,
        item: &str,
        source: &Source,
        id: &str,
    ) -> Result<Option<SubtitleUpload>> {
        let offer = self
            .offers
            .lock()
            .await
            .iter()
            .find(|offer| {
                offer.id == id
                    && offer.item == item
                    && &offer.source == source
                    && offer.created.elapsed() < OFFER_LIFETIME
            })
            .cloned();
        let Some(offer) = offer else {
            return Ok(None);
        };
        let download = |auth| {
            self.post(
                "download",
                json!({"file_id": offer.file, "sub_format": "srt"}),
            )
            .header("Authorization", auth)
        };
        let auth = self.authorization(None).await?;
        let mut response = send(download(auth.clone())).await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            response = send(download(self.authorization(Some(&auth)).await?)).await?;
        }
        let download: Download = response_json(response).await?;
        let url = Url::parse(&download.link).context("invalid Open Subtitles download URL")?;
        let allowed_domain = url.host_str().is_some_and(|host| {
            ["opensubtitles.com", "opensubtitles.org"]
                .iter()
                .any(|domain| {
                    host == *domain
                        || host
                            .strip_suffix(domain)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                })
        });
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && (url.scheme() == "https" && allowed_domain
                    || cfg!(test) && url.origin() == self.api.origin()),
            "unexpected Open Subtitles download host"
        );
        let bytes = body(send(self.http.get(url)).await?, MAX_SUBTITLE_BYTES).await?;
        SubtitleUpload::new(bytes, offer.language, offer.forced, offer.hearing_impaired).map(Some)
    }
}

async fn send(request: reqwest::RequestBuilder) -> Result<Response> {
    request
        .send()
        .await
        .map_err(|error| error.without_url().into())
}

async fn response_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    serde_json::from_slice(&body(response, JSON_LIMIT).await?)
        .map_err(|_| anyhow::anyhow!("invalid Open Subtitles response"))
}

async fn body(mut response: Response, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        response.status().is_success(),
        "Open Subtitles returned HTTP {}",
        response.status().as_u16()
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length <= limit),
        "Open Subtitles response is too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            bytes.len() as u64 + chunk.len() as u64 <= limit,
            "Open Subtitles response is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn media_hash(source: &Source) -> Result<Option<String>> {
    const BLOCK: usize = 64 * 1024;
    if source.size() < BLOCK as u64 {
        return Ok(None);
    }
    let mut file = source.open_file()?;
    let mut block = [0; BLOCK];
    let mut hash = source.size();
    for offset in [0, source.size() - BLOCK as u64] {
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut block)?;
        for bytes in block.chunks_exact(8) {
            hash = hash.wrapping_add(u64::from_le_bytes(bytes.try_into().expect("8 byte word")));
        }
    }
    ensure!(
        Source::open(&source.path)? == *source,
        "subtitle search source changed"
    );
    Ok(Some(format!("{hash:016x}")))
}
