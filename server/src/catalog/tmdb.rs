use super::{Artwork, Item, Kind, MovieName};
use crate::{report, store::stable_id};
use anyhow::{Context, Result, ensure};
use icu_normalizer::ComposingNormalizer;
use jellyfin_protocol::TICKS_PER_MS;
use reqwest::{Client, StatusCode, Url, header::HeaderValue, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    env, fs,
    io::{Cursor, Read, Write},
    ops::AsyncFnOnce,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
pub(super) mod tests;

const METADATA_BYTES: usize = 2 * 1024 * 1024;
const IMAGE_BYTES: usize = 8 * 1024 * 1024;
const POSITIVE_TTL: Duration = Duration::from_secs(7 * 86_400);
const NO_MATCH_TTL: Duration = Duration::from_secs(86_400);
const MAX_TIED_MATCHES: usize = 6;
const MAX_MOVIE_SEARCH_PAGES: u32 = 15;
const MAX_SERIES_SEARCH_PAGES: u32 = 3;
const MAX_SERIES_ALIAS_CANDIDATES: usize = 4;
const TICKS_PER_SECOND: i64 = 1_000 * TICKS_PER_MS;

pub struct Tmdb {
    cache: PathBuf,
    api: Url,
    images: Url,
    authorization: HeaderValue,
    client: Client,
    requests: AtomicUsize,
    pub(super) refresh: tokio::sync::Mutex<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lookup {
    Cached,
    Due,
    Automatic { stagger: u64 },
    Refresh,
    Missing,
    Replace { metadata: bool, images: bool },
}

pub(super) struct Pass<'a> {
    provider: &'a Tmdb,
    lookup: Lookup,
    cancel: &'a CancellationToken,
    unavailable: AtomicBool,
}

impl Lookup {
    pub(super) fn automatic(self) -> bool {
        matches!(self, Self::Automatic { .. })
    }

    pub(super) fn defer_automatic(self, item: &Item) -> bool {
        let Self::Automatic { stagger } = self else {
            return false;
        };
        let matched = item.online_identity().is_some();
        let healthy = matched
            && (matches!(item.kind, Kind::Season(_))
                || (item.local_title || item.online.name.is_some())
                    && item.overview().is_some_and(|plot| !plot.trim().is_empty())
                    && (!matches!(item.kind, Kind::Movie(_) | Kind::Series)
                        || item.primary().is_some_and(art_available)));
        if healthy {
            return true;
        }
        let ttl = if matched { POSITIVE_TTL } else { NO_MATCH_TTL };
        item.online.checked_at.is_some_and(|previous| {
            let age = jiff::Timestamp::now().as_second() - previous.as_second();
            age >= 0 && age < (ttl.as_secs() + stagger) as i64
        })
    }
}

pub(super) fn retry_remaining(path: &Path) -> Duration {
    let Ok(file) = fs::File::open(path) else {
        return Duration::ZERO;
    };
    let mut value = String::new();
    if file.take(32).read_to_string(&mut value).is_err() {
        return Duration::ZERO;
    }
    let Ok(deadline) = value.parse::<i64>() else {
        return Duration::ZERO;
    };
    let left = deadline.saturating_sub(jiff::Timestamp::now().as_second());
    Duration::from_secs(left.clamp(0, 3600) as u64)
}

pub(super) fn record_retry(path: &Path, delay: Duration) {
    let result = (|| -> Result<()> {
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().expect("provider cache directory"))?;
        write!(
            file,
            "{}",
            jiff::Timestamp::now().as_second() + delay.as_secs() as i64
        )?;
        file.persist(path)?;
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("WARN Could not persist metadata provider backoff: {error}");
    }
}

/// Provider fields are independent of local fields and media descriptors.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Online {
    pub id: Option<u32>,
    #[serde(default)]
    pub external: Option<super::ProviderId>,
    #[serde(default)]
    pub joined_episode: Option<super::anime_episodes::TvdbEpisodePosition>,
    #[serde(default)]
    pub checked_at: Option<jiff::Timestamp>,
    pub name: Option<String>,
    pub year: Option<u16>,
    pub overview: Option<String>,
    pub premiere_date: Option<jiff::civil::Date>,
    pub rating: Option<f64>,
    pub primary: Option<Artwork>,
    pub backdrops: Vec<Artwork>,
    #[serde(default)]
    pub match_note: Option<MatchNote>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub(super) enum MatchNote {
    NoMatch,
    Ambiguous,
    ProviderOrder,
    Unavailable,
}

impl MatchNote {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::NoMatch => "TMDB found no eligible match",
            Self::Ambiguous => "TMDB returned ambiguous matches",
            Self::ProviderOrder => "TMDB match selected by provider order",
            Self::Unavailable => "TMDB lookup failed",
        }
    }
}

#[derive(Deserialize)]
struct Search {
    results: Vec<Title>,
    total_results: Option<usize>,
    total_pages: Option<u32>,
}

impl Search {
    fn complete(&self) -> bool {
        self.total_results.is_some_and(|total| {
            total == self.results.len()
                && total
                    == self
                        .results
                        .iter()
                        .map(|result| result.id)
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
        })
    }
}

#[derive(Deserialize)]
struct MovieFacts {
    id: u32,
    runtime: Option<u32>,
    release_dates: Option<ReleaseDates>,
}

#[derive(Deserialize)]
struct ReleaseDates {
    results: Vec<ReleaseRegion>,
}

#[derive(Deserialize)]
struct ReleaseRegion {
    release_dates: Vec<ReleaseDate>,
}

#[derive(Deserialize)]
struct ReleaseDate {
    #[serde(rename = "type")]
    kind: u8,
    release_date: String,
}

impl MovieFacts {
    fn runtime_difference(&self, duration: i64) -> Option<i64> {
        let minutes = self.runtime.filter(|minutes| *minutes > 0)?;
        Some((i64::from(minutes) * 60 * TICKS_PER_SECOND - duration).abs())
    }

    fn released_in(&self, year: u16) -> bool {
        self.release_dates
            .iter()
            .flat_map(|dates| &dates.results)
            .flat_map(|region| &region.release_dates)
            .any(|date| {
                (1..=5).contains(&date.kind)
                    && date
                        .release_date
                        .get(..4)
                        .and_then(|year| year.parse().ok())
                        == Some(year)
            })
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Title {
    id: u32,
    title: Option<String>,
    original_title: Option<String>,
    release_date: Option<String>,
    name: Option<String>,
    original_name: Option<String>,
    first_air_date: Option<String>,
    vote_average: Option<f64>,
    overview: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    origin_country: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    provider_order_tie: bool,
}

pub(super) struct SeriesSource<'a> {
    pub folder: &'a str,
    pub episode_ends: BTreeMap<u16, u16>,
    pub episode_label: Option<(String, Option<u16>)>,
}

#[derive(Clone, Copy)]
struct SeriesSearch<'a> {
    country: Option<&'static str>,
    episode_ends: &'a BTreeMap<u16, u16>,
}

#[derive(Deserialize)]
struct SeriesFacts {
    id: u32,
    number_of_seasons: usize,
    seasons: Vec<SeasonFacts>,
}

#[derive(Deserialize)]
struct SeasonFacts {
    season_number: u16,
    episode_count: u16,
}

#[derive(Deserialize)]
struct SeriesAliases {
    id: u32,
    results: Vec<SeriesAlias>,
}

#[derive(Deserialize)]
struct SeriesAlias {
    title: String,
}

impl SeriesFacts {
    fn covers(&self, episode_ends: &BTreeMap<u16, u16>) -> Option<bool> {
        let seasons = self
            .seasons
            .iter()
            .filter(|season| season.season_number != 0)
            .map(|season| (season.season_number, season.episode_count))
            .collect::<BTreeMap<_, _>>();
        (seasons.len() == self.number_of_seasons && seasons.values().all(|&count| count > 0)).then(
            || {
                episode_ends
                    .iter()
                    .all(|(season, &end)| seasons.get(season).is_some_and(|&count| count >= end))
            },
        )
    }
}

impl Title {
    fn year(&self) -> Option<u16> {
        self.release_date
            .as_deref()
            .or(self.first_air_date.as_deref())?
            .get(..4)?
            .parse()
            .ok()
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Season {
    id: u32,
    name: Option<String>,
    overview: Option<String>,
    poster_path: Option<String>,
    episodes: Vec<Episode>,
}

#[derive(Deserialize, Serialize)]
struct Episode {
    id: u32,
    episode_number: u16,
    name: Option<String>,
    overview: Option<String>,
    still_path: Option<String>,
}

pub(super) fn art_available(art: &Artwork) -> bool {
    art.path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
}

impl Tmdb {
    pub(super) fn cache_root(&self) -> &Path {
        &self.cache
    }
    pub fn configured(data: &Path) -> Result<Option<Self>> {
        let token = match env::var_os("JELLYFIN_RS_TMDB_TOKEN_FILE") {
            Some(path) => fs::read_to_string(path).context("read TMDb token file")?,
            None => match env::var("JELLYFIN_RS_TMDB_TOKEN") {
                Ok(token) => token,
                Err(env::VarError::NotPresent) => return Ok(None),
                Err(_) => anyhow::bail!("TMDb token must be valid UTF-8"),
            },
        };
        Self::new(
            data,
            token.trim(),
            "https://api.themoviedb.org/3/".parse()?,
            "https://image.tmdb.org/t/p/".parse()?,
        )
        .map(Some)
    }

    pub(super) fn new(data: &Path, token: &str, api: Url, images: Url) -> Result<Self> {
        ensure!(!token.is_empty(), "TMDb token is empty");
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .context("invalid characters in TMDb token")?;
        authorization.set_sensitive(true);
        let cache = data.join("tmdb-v1");
        fs::create_dir_all(&cache).context("create TMDb cache")?;
        ensure!(
            cache.canonicalize()? == cache,
            "TMDb cache must stay inside the data directory"
        );
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4))
            .redirect(redirect::Policy::none())
            .build()
            .context("configure TMDb HTTP client")?;
        Ok(Self {
            cache,
            api,
            images,
            authorization,
            client,
            requests: AtomicUsize::new(0),
            refresh: tokio::sync::Mutex::new(()),
        })
    }

    pub(super) fn pass<'a>(&'a self, lookup: Lookup, cancel: &'a CancellationToken) -> Pass<'a> {
        let cooling_down =
            lookup.automatic() && !retry_remaining(&self.cache.join("retry-after")).is_zero();
        Pass {
            provider: self,
            lookup,
            cancel,
            unavailable: AtomicBool::new(cooling_down),
        }
    }

    pub(super) fn request_count(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }
}

impl Pass<'_> {
    pub(super) fn preserve_previous(&self) -> bool {
        self.lookup == Lookup::Cached
            || self.lookup == Lookup::Missing
            || self.lookup.automatic()
            || matches!(self.lookup, Lookup::Replace { .. })
            || self.unavailable.load(Ordering::Relaxed)
    }

    pub(super) fn complete(&self, item: &Item) -> bool {
        (self.lookup == Lookup::Cached && item.online.id.is_some())
            || self.lookup.defer_automatic(item)
            || (self.lookup == Lookup::Missing
                && item.online.id.is_some()
                && (item.local_title || item.online.name.is_some())
                && item.overview().is_some_and(|text| !text.trim().is_empty())
                && item.primary().is_some_and(art_available)
                && (!matches!(item.kind, Kind::Movie(_) | Kind::Series)
                    || item.backdrops().iter().any(art_available)))
    }

    fn keep_art(&self) -> bool {
        self.lookup.automatic()
            || matches!(
                self.lookup,
                Lookup::Missing | Lookup::Replace { images: false, .. }
            )
    }

    fn reconcile(&self, item: &Item, mut incoming: Online) -> Online {
        let saved = &item.online;
        if self.network_allowed() {
            incoming.checked_at = Some(jiff::Timestamp::now());
        } else {
            incoming.checked_at = saved.checked_at;
        }
        if incoming.id.is_none() && self.preserve_previous() {
            let mut previous = saved.clone();
            previous.match_note = incoming.match_note.or(previous.match_note);
            previous.checked_at = incoming.checked_at;
            return previous;
        }
        if incoming.id == saved.id
            && (matches!(self.lookup, Lookup::Cached | Lookup::Missing) || self.lookup.automatic())
        {
            incoming.match_note = incoming.match_note.or(saved.match_note);
        }
        if (self.lookup.automatic()
            || matches!(
                self.lookup,
                Lookup::Missing
                    | Lookup::Replace {
                        metadata: false,
                        ..
                    }
            ))
            && saved.id.is_some()
        {
            incoming.id = saved.id;
            incoming.name = saved.name.clone().or(incoming.name);
            incoming.year = saved.year.or(incoming.year);
            incoming.premiere_date = saved.premiere_date.or(incoming.premiere_date);
            incoming.overview = saved.overview.clone().or(incoming.overview);
            incoming.rating = saved.rating.or(incoming.rating);
        }
        if self.keep_art() {
            incoming.primary = saved
                .primary
                .as_ref()
                .filter(|art| art_available(art))
                .cloned()
                .or(incoming.primary);
            let existing: Vec<_> = saved
                .backdrops
                .iter()
                .filter(|art| art_available(art))
                .cloned()
                .collect();
            if !existing.is_empty() {
                incoming.backdrops = existing;
            }
        }
        incoming
    }

    async fn fetch(
        &self,
        request: reqwest::RequestBuilder,
        limit: usize,
    ) -> Result<Option<Vec<u8>>> {
        let fetch = async {
            self.provider.requests.fetch_add(1, Ordering::Relaxed);
            let mut response = request.send().await.map_err(reqwest::Error::without_url)?;
            if response.status() == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            if response.status() == StatusCode::TOO_MANY_REQUESTS {
                let retry = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(60)
                    .clamp(30, 3600);
                record_retry(
                    &self.provider.cache.join("retry-after"),
                    Duration::from_secs(retry),
                );
            }
            response
                .error_for_status_ref()
                .map_err(reqwest::Error::without_url)?;
            ensure!(
                response.status().is_success(),
                "unexpected TMDb response status {}",
                response.status()
            );
            ensure!(
                response
                    .content_length()
                    .is_none_or(|length| length <= limit as u64),
                "TMDb response exceeds the byte limit"
            );
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(reqwest::Error::without_url)?
            {
                ensure!(
                    chunk.len() <= limit - bytes.len(),
                    "TMDb response exceeds the byte limit"
                );
                bytes.extend_from_slice(&chunk);
            }
            Ok(Some(bytes))
        };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(None),
            result = fetch => result,
        }
    }

    pub(super) fn network_allowed(&self) -> bool {
        self.lookup != Lookup::Cached
            && !self.cancel.is_cancelled()
            && !self.unavailable.load(Ordering::Relaxed)
    }

    fn failure(&self, error: anyhow::Error) {
        if !self.unavailable.swap(true, Ordering::Relaxed) {
            let path = self.provider.cache.join("retry-after");
            if retry_remaining(&path).is_zero() {
                record_retry(&path, Duration::from_secs(60));
            }
            // Request errors have their URL removed in fetch().
            eprintln!("WARN TMDb lookup stopped for this pass: {error:#}");
        }
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.provider.cache)?;
        file.write_all(bytes)?;
        file.persist(path)?;
        Ok(())
    }

    async fn json<R: DeserializeOwned>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
    ) -> Result<Option<R>> {
        let request = self
            .provider
            .client
            .get(
                self.provider
                    .api
                    .join(endpoint)
                    .expect("fixed TMDb endpoint"),
            )
            .header(
                reqwest::header::AUTHORIZATION,
                self.provider.authorization.clone(),
            )
            .query(query);
        Ok(self
            .fetch(request, METADATA_BYTES)
            .await?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()?)
    }

    async fn metadata<T, R>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
        key: &str,
        legacy_positives: &[&str],
        select: impl AsyncFnOnce(R) -> Result<Option<T>>,
    ) -> Option<T>
    where
        T: Serialize + DeserializeOwned,
        R: DeserializeOwned,
    {
        let path = self.provider.cache.join(format!("{key}.json"));
        let read = |path: &Path| {
            let file = fs::File::open(path).ok()?;
            let age = file.metadata().ok()?.modified().ok()?.elapsed().ok();
            let mut bytes = Vec::new();
            file.take(METADATA_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() > METADATA_BYTES {
                return None;
            }
            let value: Option<T> = serde_json::from_slice(&bytes).ok()?;
            Some((value, age))
        };
        let cached = read(&path).or_else(|| {
            legacy_positives.iter().find_map(|legacy| {
                read(&self.provider.cache.join(format!("{legacy}.json")))
                    .filter(|(value, _)| value.is_some())
            })
        });
        let fresh = cached.as_ref().is_some_and(|(value, age)| {
            let ttl = if value.is_some() {
                POSITIVE_TTL
            } else {
                NO_MATCH_TTL
            };
            let stagger = match self.lookup {
                Lookup::Automatic { stagger } => Duration::from_secs(stagger),
                _ => Duration::ZERO,
            };
            age.is_some_and(|age| age < ttl + stagger)
        });
        if !self.network_allowed()
            || ((self.lookup == Lookup::Due || self.lookup.automatic()) && fresh)
        {
            if report::debug_enabled() {
                let outcome = match &cached {
                    Some((Some(_), _)) => "hit",
                    Some((None, _)) => "cached-unmatched",
                    None => "miss",
                };
                eprintln!("DEBUG TMDb cache result={outcome}");
            }
            return cached.and_then(|(value, _)| value);
        }
        let result = async {
            let value = match self.json(endpoint, query).await? {
                Some(response) => select(response).await?,
                None => None,
            };
            if !self.cancel.is_cancelled() {
                self.write(&path, &serde_json::to_vec(&value)?)?;
            }
            Ok(value)
        }
        .await;
        match result {
            Ok(value) => value,
            Err(error) => {
                self.failure(error);
                cached.and_then(|(value, _)| value)
            }
        }
    }

    pub(super) async fn movie(&self, item: &Item, name: &MovieName) -> Online {
        if self.complete(item) {
            return item.online.clone();
        }
        if let Some(id) = item.identified_tmdb {
            return self.by_id(item, "movie", id).await;
        }
        if let Some(id) = self.saved_lookup(item) {
            return self.by_id(item, "movie", id).await;
        }
        let title = title_words(&name.file_title, TitleForm::MovieQuery);
        let folder = name
            .folder_title
            .as_deref()
            .map(|title| title_words(title, TitleForm::MovieQuery))
            .filter(|folder| !folder.is_empty() && folder.to_lowercase() != title.to_lowercase());
        let mut note = None;
        if let Some(folder) = folder.as_deref() {
            let online = self.title(item, folder, item.year, None).await;
            if online.id.is_some() {
                return self.reconcile(item, online);
            }
            note = online.match_note;
        }
        let mut online = self.title(item, &title, item.year, None).await;
        let found = match (online.id, item.year) {
            (None, Some(year)) => {
                let fallback = self
                    .provider_order_movie(item, folder.as_deref().unwrap_or(&title), year)
                    .await;
                if fallback.id.is_some() {
                    fallback
                } else {
                    online.match_note = online.match_note.max(note);
                    online
                }
            }
            _ => online,
        };
        self.reconcile(item, found)
    }

    pub(super) async fn series(&self, item: &Item, source: SeriesSource<'_>) -> Online {
        if self.complete(item) {
            return item.online.clone();
        }
        if let Some(id) = item.identified_tmdb {
            return self.by_id(item, "tv", id).await;
        }
        if let Some(id) = self.saved_lookup(item) {
            return self.by_id(item, "tv", id).await;
        }
        let (title, year) = super::movie_name::parse(source.folder);
        let (title, country) = split_series_country(title);
        let (title, inner_year) = super::movie_name::parse(title);
        let series = Some(SeriesSearch {
            country,
            episode_ends: &source.episode_ends,
        });
        let folder_key = super::series_metadata::title_key(title);
        let file_year = source.episode_label.as_ref().and_then(|(name, year)| {
            (super::series_metadata::title_key(name) == folder_key)
                .then_some(*year)
                .flatten()
        });
        let year = item.year.or(year).or(inner_year).or(file_year);
        let mut found = self.title(item, title, year, series).await;
        if found.id.is_none()
            && let Some((label, file_year)) = source.episode_label
            && super::series_metadata::title_key(&label) != folder_key
        {
            let fallback = self.title(item, &label, year.or(file_year), series).await;
            if fallback.id.is_some() {
                found = fallback;
            } else {
                found.match_note = found.match_note.max(fallback.match_note);
            }
        }
        self.reconcile(item, found)
    }

    fn saved_lookup(&self, item: &Item) -> Option<u32> {
        (self.lookup.automatic()
            || matches!(
                self.lookup,
                Lookup::Missing
                    | Lookup::Replace {
                        metadata: false,
                        ..
                    }
            ))
        .then_some(item.online.id)
        .flatten()
    }

    pub(super) async fn by_id(&self, item: &Item, kind: &str, id: u32) -> Online {
        let endpoint = format!("{kind}/{id}");
        let key = stable_id("tmdb-details", endpoint.as_bytes());
        let record = self
            .metadata(
                &endpoint,
                &[("language", "en-US")],
                &key,
                &[],
                async |record: Title| Ok((record.id == id).then_some(record)),
            )
            .await;
        let incoming = if let Some(record) = record {
            self.online(item, record).await
        } else {
            if item.identified_tmdb == Some(id) && item.online.id == Some(id) {
                return item.online.clone();
            }
            Online::default()
        };
        self.reconcile(item, incoming)
    }

    pub(super) async fn identify(
        &self,
        item: &Item,
        kind: &str,
        id: u32,
    ) -> Result<Option<Online>> {
        let endpoint = format!("{kind}/{id}");
        let title = self
            .json::<Title>(&endpoint, &[("language", "en-US")])
            .await?;
        let Some(title) = title.filter(|title| title.id == id) else {
            return Ok(None);
        };
        if !self.cancel.is_cancelled() {
            let key = stable_id("tmdb-details", endpoint.as_bytes());
            self.write(
                &self.provider.cache.join(format!("{key}.json")),
                &serde_json::to_vec(&title)?,
            )?;
        }
        Ok(Some(self.reconcile(item, self.online(item, title).await)))
    }

    pub(super) async fn preview(
        &self,
        library: super::Library,
        name: &str,
        year: Option<u16>,
        id: Option<u32>,
    ) -> Result<Vec<serde_json::Value>> {
        use serde_json::json;
        let (kind, year_key) = match library {
            super::Library::Movies => ("movie", "year"),
            super::Library::Shows => ("tv", "first_air_date_year"),
        };
        let matches = if let Some(id) = id {
            self.json::<Title>(&format!("{kind}/{id}"), &[("language", "en-US")])
                .await?
                .filter(|result| result.id == id)
                .into_iter()
                .collect()
        } else {
            let year_text = year.map(|year| year.to_string());
            let mut query = vec![
                ("query", name),
                ("include_adult", "false"),
                ("language", "en-US"),
            ];
            if let Some(year) = year_text.as_deref() {
                query.push((year_key, year));
            }
            self.json::<Search>(&format!("search/{kind}"), &query)
                .await?
                .map_or(Vec::new(), |result| result.results)
        };
        Ok(matches
            .into_iter()
            .take(20)
            .filter_map(|record| {
                let year = record.year();
                let poster = record
                    .poster_path
                    .as_deref()
                    .and_then(image_path)
                    .and_then(|(path, _)| self.provider.images.join(&format!("w500/{path}")).ok());
                Some(json!({
                    "Name": record.title.or(record.name)?,
                    "ProductionYear": year,
                    "ProviderIds": { "Tmdb": record.id.to_string() },
                    "SearchProviderName": "TheMovieDb",
                    "Overview": record.overview,
                    "ImageUrl": poster.map(|url| url.to_string()),
                }))
            })
            .collect())
    }

    async fn title(
        &self,
        item: &Item,
        title: &str,
        year: Option<u16>,
        series: Option<SeriesSearch<'_>>,
    ) -> Online {
        let title = title.trim();
        if title.is_empty() || title.len() > 512 {
            return Online::default();
        }
        let (kind, year_field) = if series.is_some() {
            ("tv", "first_air_date_year")
        } else {
            ("movie", "primary_release_year")
        };
        let legacy_title = title
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let v1 = stable_id(kind, format!("{legacy_title}\0{year:?}").as_bytes());
        let v2 = stable_id(
            "tmdb-title-v2",
            format!("{kind}\0{legacy_title}\0{year:?}").as_bytes(),
        );
        let v3 = stable_id(
            "tmdb-movie-title-v3",
            format!("{legacy_title}\0{year:?}").as_bytes(),
        );
        let series_v3 = stable_id(
            "tmdb-series-title-v3",
            format!("{legacy_title}\0{year:?}").as_bytes(),
        );
        let series_v4 = series.as_ref().map(|series| {
            stable_id(
                "tmdb-series-title-v4",
                format!(
                    "{legacy_title}\0{year:?}\0{:?}\0{:?}",
                    series.country, series.episode_ends
                )
                .as_bytes(),
            )
        });
        let duration = item
            .video()
            .and_then(|video| video.duration_ticks())
            .filter(|ticks| *ticks > 0);
        let movie_key = stable_id(
            "tmdb-movie-title-v4",
            format!("{legacy_title}\0{year:?}\0{duration:?}").as_bytes(),
        );
        let movie_legacy = [v3.as_str(), v2.as_str(), v1.as_str()];
        let series_legacy = [
            series_v4.as_deref().unwrap_or_default(),
            series_v3.as_str(),
            v2.as_str(),
            v1.as_str(),
        ];
        let series_key;
        let (key, legacy, query_title) = if let Some(series) = &series {
            series_key = stable_id(
                "tmdb-series-title-v5",
                format!(
                    "{legacy_title}\0{year:?}\0{:?}\0{:?}",
                    series.country, series.episode_ends
                )
                .as_bytes(),
            );
            (
                series_key.as_str(),
                if series.country.is_none() {
                    &series_legacy[..]
                } else {
                    &series_legacy[..1]
                },
                Cow::Owned(title_words(title, TitleForm::MovieQuery)),
            )
        } else {
            (movie_key.as_str(), &movie_legacy[..], Cow::Borrowed(title))
        };
        if query_title.is_empty() {
            return Online::default();
        }
        if self.network_allowed() && report::debug_enabled() {
            eprintln!(
                "DEBUG TMDb query item={} kind={kind} title={title:?} year={year:?}",
                item.id
            );
        }
        let year_value = year.map(|year| year.to_string());
        let mut query = vec![
            ("query", query_title.as_ref()),
            ("include_adult", "false"),
            ("language", "en-US"),
        ];
        if let Some(year) = &year_value {
            query.push((year_field, year));
        }
        let mut note = None;
        let Some(found) = self
            .metadata(
                &format!("search/{kind}"),
                &query,
                key,
                legacy,
                async |response: Search| {
                    let selected = if let Some(series) = series {
                        self.match_series(response, title, year, series, &query)
                            .await
                    } else if let (Some(year), Some(duration)) = (year, duration) {
                        self.match_movie(response, &query, title, year, duration)
                            .await?
                    } else {
                        best_match(response, title, year, TitleForm::MovieMatch)
                    };
                    Ok(match selected {
                        Ok(found) => {
                            if found.provider_order_tie {
                                eprintln!(
                                    "INFO TMDb series selected by provider order item={}",
                                    item.id
                                );
                            }
                            eprintln!(
                                "INFO TMDb match item={} kind={kind} provider_id={}",
                                item.id, found.id
                            );
                            Some(found)
                        }
                        Err(result) => {
                            note = Some(if result == "ambiguous" {
                                MatchNote::Ambiguous
                            } else {
                                MatchNote::NoMatch
                            });
                            eprintln!(
                                "INFO TMDb search item={} kind={kind} result={result}",
                                item.id
                            );
                            None
                        }
                    })
                },
            )
            .await
        else {
            return Online {
                match_note: note.or_else(|| {
                    self.unavailable
                        .load(Ordering::Relaxed)
                        .then_some(MatchNote::Unavailable)
                }),
                ..Online::default()
            };
        };
        self.online(item, found).await
    }

    async fn match_series(
        &self,
        mut response: Search,
        title: &str,
        year: Option<u16>,
        series: SeriesSearch<'_>,
        query: &[(&str, &str)],
    ) -> Result<Title, &'static str> {
        let allow = |record: &Title| {
            series
                .country
                .is_none_or(|country| record.origin_country.iter().any(|code| code == country))
        };
        response.results.retain(allow);
        let additional = async {
            for page in 2..=response
                .total_pages
                .unwrap_or(1)
                .min(MAX_SERIES_SEARCH_PAGES)
            {
                if !rank_matches(&response.results, title, year, TitleForm::SeriesMatch)
                    .1
                    .is_empty()
                {
                    break;
                }
                let number = page.to_string();
                let mut params = query.to_vec();
                params.push(("page", &number));
                let more = match self.json::<Search>("search/tv", &params).await {
                    Ok(Some(page)) => page,
                    Ok(None) => break,
                    Err(error) => {
                        self.failure(error);
                        break;
                    }
                };
                response
                    .results
                    .extend(more.results.into_iter().filter(allow));
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(8), additional).await;
        let (_, matches) = rank_matches(&response.results, title, year, TitleForm::SeriesMatch);
        if matches.is_empty() && self.network_allowed() {
            let key = title_words(title, TitleForm::SeriesMatch);
            let aliases = async {
                let mut candidates = Vec::new();
                for record in response
                    .results
                    .iter()
                    .filter(|record| {
                        year.is_none_or(|expected| {
                            record
                                .year()
                                .is_some_and(|actual| expected.abs_diff(actual) <= 1)
                        })
                    })
                    .take(MAX_SERIES_ALIAS_CANDIDATES)
                {
                    let path = format!("tv/{}/alternative_titles", record.id);
                    let names = match self.json::<SeriesAliases>(&path, &[]).await {
                        Ok(Some(names)) => names,
                        Ok(None) => continue,
                        Err(error) => {
                            self.failure(error);
                            break;
                        }
                    };
                    if names.id == record.id
                        && names
                            .results
                            .iter()
                            .any(|name| title_words(&name.title, TitleForm::SeriesMatch) == key)
                    {
                        if !candidates.iter().any(|row: &&Title| row.id == record.id) {
                            candidates.push(record);
                        }
                    }
                }
                candidates
            };
            let mut aliases = tokio::time::timeout(Duration::from_secs(8), aliases)
                .await
                .unwrap_or_default();
            if let Some(year) = year
                && aliases.iter().any(|record| record.year() == Some(year))
            {
                aliases.retain(|record| record.year() == Some(year));
            }
            return select_match(aliases, TitleForm::SeriesMatch);
        }
        if !series.episode_ends.is_empty() && (2..=MAX_TIED_MATCHES).contains(&matches.len()) {
            let choose = async {
                let mut winner = None;
                for record in &matches {
                    let facts = self
                        .json::<SeriesFacts>(&format!("tv/{}", record.id), &[])
                        .await
                        .ok()??;
                    if facts.id != record.id {
                        return None;
                    }
                    if facts.covers(series.episode_ends)? {
                        if winner.replace(*record).is_some() {
                            return None;
                        }
                    }
                }
                winner.cloned()
            };
            if let Ok(Some(winner)) = tokio::time::timeout(Duration::from_secs(10), choose).await {
                return Ok(winner);
            }
        }
        select_match(matches, TitleForm::SeriesMatch)
    }

    async fn provider_order_movie(&self, item: &Item, title: &str, year: u16) -> Online {
        if title.is_empty() || title.len() > 512 {
            return Online::default();
        }
        let key = stable_id(
            "tmdb-movie-provider-order-v1",
            format!("{}\0{year}", title.to_lowercase()).as_bytes(),
        );
        let year_text = year.to_string();
        let query = [
            ("query", title),
            ("include_adult", "false"),
            ("language", "en-US"),
            ("year", &year_text),
        ];
        match self
            .metadata(
                "search/movie",
                &query,
                &key,
                &[],
                async |response: Search| {
                    let found = provider_order_match(response, title, year);
                    if found.is_some() {
                        eprintln!(
                            "INFO TMDb movie selected by provider order item={}",
                            item.id
                        );
                    }
                    Ok(found)
                },
            )
            .await
        {
            Some(found) => {
                let mut online = self.online(item, found).await;
                online.match_note = Some(MatchNote::ProviderOrder);
                online
            }
            None => Online::default(),
        }
    }

    async fn online(&self, item: &Item, found: Title) -> Online {
        let year = found.year();
        let premiere_date = found
            .release_date
            .as_deref()
            .or(found.first_air_date.as_deref())
            .and_then(|date| date.parse().ok());
        let primary = self
            .art(
                item,
                item.primary.is_none()
                    && !(self.keep_art()
                        && item.online.primary.as_ref().is_some_and(art_available)),
                "w500",
                found.poster_path,
            )
            .await;
        let backdrop = self
            .art(
                item,
                item.backdrops.is_empty()
                    && !(self.keep_art() && item.online.backdrops.iter().any(art_available)),
                "w780",
                found.backdrop_path,
            )
            .await;
        Online {
            id: Some(found.id),
            name: nonempty(found.title.or(found.name)),
            year,
            premiere_date,
            rating: found
                .vote_average
                .filter(|rating| (0.0..=10.0).contains(rating)),
            overview: nonempty(found.overview),
            primary,
            backdrops: backdrop.into_iter().collect(),
            match_note: found.provider_order_tie.then_some(MatchNote::ProviderOrder),
            ..Online::default()
        }
    }

    async fn match_movie(
        &self,
        response: Search,
        query: &[(&str, &str)],
        title: &str,
        year: u16,
        duration: i64,
    ) -> Result<Result<Title, &'static str>> {
        let (rank, matches) =
            rank_matches(&response.results, title, Some(year), TitleForm::MovieMatch);
        if let [only] = matches.as_slice() {
            return Ok(Ok((*only).clone()));
        }
        let match_count = matches.len();
        let refined = async {
            if match_count == 0 && response.complete() {
                let mut no_year = query.to_vec();
                no_year.retain(|(key, _)| *key != "primary_release_year");
                if let Some(alternate) = self.json::<Search>("search/movie", &no_year).await?
                    && alternate.complete()
                {
                    let (rank, choices) =
                        rank_matches(&alternate.results, title, Some(year), TitleForm::MovieMatch);
                    if let (Some((2, date_rank)), [choice]) = (rank, choices.as_slice())
                        && (date_rank == 2
                            || self
                                .movie_facts(choice.id, true)
                                .await?
                                .is_some_and(|facts| {
                                    facts.released_in(year)
                                        || facts
                                            .runtime_difference(duration)
                                            .is_some_and(|delta| delta <= 120 * TICKS_PER_SECOND)
                                }))
                    {
                        return Ok(Some((*choice).clone()));
                    }
                }
            }
            if match_count > 1
                && rank == Some((2, 2))
                && match_count <= MAX_TIED_MATCHES
                && let Some(finished) = self.complete_movie_search(response, query).await?
            {
                let (rank, movies) =
                    rank_matches(&finished.results, title, Some(year), TitleForm::MovieMatch);
                if rank == Some((2, 2)) && movies.len() >= 2 && movies.len() <= MAX_TIED_MATCHES {
                    let mut closest = None;
                    for movie in movies {
                        let Some(distance) = self
                            .movie_facts(movie.id, false)
                            .await?
                            .and_then(|facts| facts.runtime_difference(duration))
                        else {
                            return Ok(None);
                        };
                        if distance <= 66 * TICKS_PER_SECOND && closest.is_none() {
                            closest = Some(movie);
                        } else if distance < 480 * TICKS_PER_SECOND {
                            return Ok(None);
                        }
                    }
                    return Ok(closest.cloned());
                }
            }
            Ok::<_, anyhow::Error>(None)
        };
        let miss = if match_count == 0 {
            "no-match"
        } else {
            "ambiguous"
        };
        match tokio::time::timeout(Duration::from_secs(24), refined).await {
            Ok(result) => Ok(result?.ok_or(miss)),
            Err(_) => anyhow::bail!("TMDb candidate verification exceeded its time limit"),
        }
    }

    async fn complete_movie_search(
        &self,
        mut response: Search,
        query: &[(&str, &str)],
    ) -> Result<Option<Search>> {
        if response.complete() {
            return Ok(Some(response));
        }
        let Some(pages) = response
            .total_pages
            .filter(|pages| (2..=MAX_MOVIE_SEARCH_PAGES).contains(pages))
        else {
            return Ok(None);
        };
        for page in 2..=pages {
            let page = page.to_string();
            let mut query = query.to_vec();
            query.push(("page", &page));
            let Some(next) = self.json::<Search>("search/movie", &query).await? else {
                return Ok(None);
            };
            if next.results.is_empty()
                || next.total_results != response.total_results
                || next.total_pages != Some(pages)
            {
                return Ok(None);
            }
            response.results.extend(next.results);
        }
        let distinct = response
            .results
            .iter()
            .map(|movie| movie.id)
            .collect::<std::collections::BTreeSet<_>>();
        Ok(response
            .total_results
            .is_some_and(|count| distinct.len() == count)
            .then_some(response))
    }

    async fn movie_facts(&self, id: u32, include_releases: bool) -> Result<Option<MovieFacts>> {
        let mut query = vec![("language", "en-US")];
        if include_releases {
            query.push(("append_to_response", "release_dates"));
        }
        Ok(self
            .json::<MovieFacts>(&format!("movie/{id}"), &query)
            .await?
            .filter(|facts| facts.id == id))
    }

    pub(super) async fn season(&self, series: u32, number: u16) -> Option<Season> {
        let endpoint = format!("tv/{series}/season/{number}");
        let key = stable_id("tmdb-season", endpoint.as_bytes());
        self.metadata(
            &endpoint,
            &[("language", "en-US")],
            &key,
            &[],
            async |season| Ok(Some(season)),
        )
        .await
    }

    pub(super) async fn season_fields(&self, item: &Item, season: &Season) -> Online {
        if self.complete(item) {
            return item.online.clone();
        }
        self.reconcile(
            item,
            Online {
                id: Some(season.id),
                name: nonempty(season.name.clone()),
                overview: nonempty(season.overview.clone()),
                primary: self
                    .art(
                        item,
                        item.primary.is_none()
                            && !(self.keep_art()
                                && item.online.primary.as_ref().is_some_and(art_available)),
                        "w500",
                        season.poster_path.clone(),
                    )
                    .await,
                ..Online::default()
            },
        )
    }

    pub(super) async fn episode(&self, item: &Item, season: &Season) -> Online {
        if self.complete(item) {
            return item.online.clone();
        }
        let Some(number) = item.kind.index() else {
            return item.online.clone();
        };
        let Some(episode) = season
            .episodes
            .iter()
            .find(|episode| episode.episode_number == number)
        else {
            return self.reconcile(item, Online::default());
        };
        self.reconcile(
            item,
            Online {
                id: Some(episode.id),
                name: nonempty(episode.name.clone()),
                overview: nonempty(episode.overview.clone()),
                primary: self
                    .art(
                        item,
                        item.primary.is_none()
                            && !(self.keep_art()
                                && item.online.primary.as_ref().is_some_and(art_available)),
                        "w300",
                        episode.still_path.clone(),
                    )
                    .await,
                ..Online::default()
            },
        )
    }

    async fn art(
        &self,
        item: &Item,
        needed: bool,
        size: &str,
        source: Option<String>,
    ) -> Option<Artwork> {
        let source = source?;
        if !needed {
            return None;
        }
        let (filename, ext) = image_path(&source)?;
        let key = stable_id(size, filename.as_bytes());
        let cache_path = |extension| self.provider.cache.join(format!("{key}.{extension}"));
        for extension in [ext, "jpg", "png", "webp"] {
            if let Ok(Some(art)) =
                Artwork::read_cached(&item.id, &cache_path(extension), &self.provider.cache)
            {
                return Some(art);
            }
        }
        if !self.network_allowed() {
            return None;
        }
        let url = self
            .provider
            .images
            .join(&format!("{size}/{filename}"))
            .ok()?;
        let bytes = match self.fetch(self.provider.client.get(url), IMAGE_BYTES).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return None,
            Err(error) => {
                self.failure(error);
                return None;
            }
        };
        let save = || {
            let format = image::guess_format(&bytes)?;
            let extension = match format {
                image::ImageFormat::Jpeg => "jpg",
                image::ImageFormat::Png => "png",
                image::ImageFormat::WebP => "webp",
                _ => anyhow::bail!("unsupported artwork format"),
            };
            let (width, height) =
                image::ImageReader::with_format(Cursor::new(&bytes), format).into_dimensions()?;
            ensure!(
                width > 0
                    && height > 0
                    && u64::from(width) * u64::from(height) <= 16 * 1024 * 1024
                    && width <= 8192
                    && height <= 8192,
                "TMDb image exceeds the dimension limit"
            );
            if self.cancel.is_cancelled() {
                return Ok(None);
            }
            let target = cache_path(extension);
            self.write(&target, &bytes)?;
            Artwork::read_cached(&item.id, &target, &self.provider.cache)
        };
        match save() {
            Ok(art) => art,
            Err(_) => {
                eprintln!(
                    "WARN TMDb artwork could not be validated or cached item={}",
                    item.id
                );
                None
            }
        }
    }
}

fn provider_order_match(response: Search, title: &str, year: u16) -> Option<Title> {
    let query = title_words(title, TitleForm::MovieMatch);
    // Reverse iteration lets max_by_key keep the earliest provider row for tied scores.
    response.results.into_iter().rev().max_by_key(|candidate| {
        let title = [&candidate.title, &candidate.original_title]
            .into_iter()
            .flatten()
            .map(|title| title_words(title, TitleForm::MovieMatch))
            .map(|name| {
                if name == query {
                    8
                } else if name
                    .strip_prefix(&query)
                    .is_some_and(|tail| tail.starts_with(' '))
                {
                    4
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0);
        title
            + if candidate
                .year()
                .is_some_and(|date| date.abs_diff(year) <= 1)
            {
                2
            } else {
                0
            }
    })
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TitleForm {
    MovieQuery,
    MovieMatch,
    SeriesMatch,
}

// The pinned query keeps the interpunct. Result comparison treats it as a separator.
fn title_words(value: &str, form: TitleForm) -> String {
    let value = if form == TitleForm::SeriesMatch {
        Cow::Borrowed(value)
    } else {
        ComposingNormalizer::new_nfc().normalize(value)
    };
    let mut result = String::new();
    let mut separated = false;
    for c in value.chars() {
        let word = match c {
            '·' => form == TitleForm::MovieQuery,
            '_' => false,
            c => c.is_alphanumeric() || unicode_ident::is_xid_continue(c),
        };
        if word {
            if separated && !result.is_empty() {
                result.push(' ');
            }
            if form == TitleForm::MovieQuery {
                result.push(c);
            } else {
                result.extend(c.to_lowercase());
            }
            separated = false;
        } else if form != TitleForm::SeriesMatch || !matches!(c, '\'' | '’') {
            separated = true;
        }
    }
    result
}

fn best_match(
    response: Search,
    title: &str,
    year: Option<u16>,
    comparison: TitleForm,
) -> Result<Title, &'static str> {
    select_match(
        rank_matches(&response.results, title, year, comparison).1,
        comparison,
    )
}

fn select_match(matches: Vec<&Title>, comparison: TitleForm) -> Result<Title, &'static str> {
    match matches.as_slice() {
        [first, remaining @ ..] if remaining.is_empty() || comparison == TitleForm::SeriesMatch => {
            let mut title = (*first).clone();
            title.provider_order_tie = !remaining.is_empty();
            Ok(title)
        }
        [] => Err("no-match"),
        _ => Err("ambiguous"),
    }
}

fn split_series_country(title: &str) -> (&str, Option<&'static str>) {
    if let Some((name, suffix)) = title
        .strip_suffix(')')
        .and_then(|text| text.rsplit_once(" ("))
    {
        let country = match suffix.to_ascii_uppercase().as_str() {
            "US" | "U.S." | "USA" => Some("US"),
            "UK" | "U.K." | "GB" => Some("GB"),
            "CA" => Some("CA"),
            "AU" => Some("AU"),
            "NZ" => Some("NZ"),
            _ => None,
        };
        if country.is_some() {
            return (name.trim_end(), country);
        }
    }
    (title, None)
}

fn rank_matches<'a>(
    results: &'a [Title],
    title: &str,
    year: Option<u16>,
    comparison: TitleForm,
) -> (Option<(u8, u8)>, Vec<&'a Title>) {
    let title = title_words(title, comparison);
    let mut best = None;
    let mut matches = Vec::new();
    for found in results {
        let date_rank = match (year, found.year()) {
            (Some(expected), Some(actual)) if expected == actual => 2,
            (Some(expected), Some(actual)) if expected.abs_diff(actual) == 1 => 1,
            (Some(_), _) => continue,
            (None, _) => 0,
        };
        if title.is_empty() {
            break;
        }
        let rank = [
            &found.title,
            &found.original_title,
            &found.name,
            &found.original_name,
        ]
        .into_iter()
        .flatten()
        .filter_map(|name| {
            let name = title_words(name, comparison);
            if name == title {
                return Some((2, date_rank));
            }
            // A shortened title is only useful with a matching release year.
            (date_rank == 2
                && title.contains(' ')
                && name
                    .strip_prefix(&title)
                    .is_some_and(|tail| tail.starts_with(' ')))
            .then_some((1, date_rank))
        })
        .max();
        let Some(rank) = rank else { continue };
        match best {
            Some(previous) if previous == rank => {
                if !matches.iter().any(|winner: &&Title| winner.id == found.id) {
                    matches.push(found);
                }
            }
            Some(previous) if previous > rank => {}
            _ => {
                best = Some(rank);
                matches.clear();
                matches.push(found);
            }
        }
    }
    (best, matches)
}

fn image_path(source: &str) -> Option<(&str, &str)> {
    let filename = source.strip_prefix('/')?;
    let (stem, extension) = filename.rsplit_once('.')?;
    (!stem.is_empty()
        && stem.len() <= 128
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && matches!(extension, "jpg" | "jpeg" | "png" | "webp"))
    .then_some((filename, extension))
}
