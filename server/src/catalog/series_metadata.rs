use super::{
    Artwork, Item,
    anime_episodes::{self, TvdbEpisodePosition},
    tmdb::{Lookup, Online, record_retry, retry_remaining},
};
use crate::store::stable_id;
use anyhow::{Context, Result, ensure};
use icu_normalizer::ComposingNormalizer;
use reqwest::{Client, RequestBuilder, StatusCode, Url, header, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env, fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

const MAX_JSON: usize = 1024 * 1024;
const MAX_IMAGE: usize = 8 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(6 * 60 * 60);
const TMDB_ONLY: &[Provider] = &[Provider::Tmdb];
// TheTVDB v4 project identifier issued for Jellyfin Rust. Subscriber PINs and login tokens are private.
const TVDB_PROJECT_KEY: &str = "97912059-db09-4ef7-b6ce-e625ed9ff1af";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Tmdb,
    Tvdb,
    AniList,
}

impl Provider {
    pub fn key(self) -> &'static str {
        match self {
            Self::Tmdb => "Tmdb",
            Self::Tvdb => "Tvdb",
            Self::AniList => "AniList",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Tmdb => "TheMovieDb",
            Self::Tvdb => "TheTVDB",
            Self::AniList => "AniList",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProviderId {
    pub provider: Provider,
    pub id: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LibraryOptions {
    providers: Vec<Provider>,
    #[serde(default)]
    absolute_episodes: bool,
}

#[derive(Default)]
pub struct SeriesMetadata {
    libraries: BTreeMap<String, LibraryOptions>,
    tvdb: Option<Remote>,
    anilist: Option<Remote>,
    #[cfg(test)]
    episode_mappings: Option<anime_episodes::AnimeEpisodes>,
}

impl SeriesMetadata {
    pub fn configured(data: &Path) -> Result<Self> {
        let libraries = Self::read_options(data)?;
        let enabled: BTreeSet<_> = libraries
            .values()
            .flat_map(|options| options.providers.iter().copied())
            .collect();
        let tvdb = if enabled.contains(&Provider::Tvdb) {
            Some(Remote::new(
                data,
                "https://api4.thetvdb.com/v4/".parse()?,
                Some(Credentials {
                    key: secret_file("JELLYFIN_RS_TVDB_KEY_FILE")?
                        .unwrap_or_else(|| TVDB_PROJECT_KEY.into()),
                    pin: secret_file("JELLYFIN_RS_TVDB_PIN_FILE")?,
                    token: Mutex::default(),
                }),
            )?)
        } else {
            None
        };
        let anilist = if enabled.contains(&Provider::AniList) {
            Some(Remote::new(
                data,
                "https://graphql.anilist.co/".parse()?,
                None,
            )?)
        } else {
            None
        };
        Ok(Self {
            libraries,
            tvdb,
            anilist,
            #[cfg(test)]
            episode_mappings: None,
        })
    }

    fn read_options(data: &Path) -> Result<BTreeMap<String, LibraryOptions>> {
        let file = match fs::File::open(data.join("series-metadata.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new());
            }
            Err(error) => return Err(error).context("open series-metadata.json"),
        };
        let mut bytes = Vec::new();
        file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 64 * 1024,
            "series-metadata.json exceeds 64 KiB"
        );
        let options: BTreeMap<String, LibraryOptions> =
            serde_json::from_slice(&bytes).context("decode series-metadata.json")?;
        let mut libraries = BTreeMap::new();
        for (name, options) in options {
            ensure!(
                !name.trim().is_empty(),
                "empty series metadata library name"
            );
            let unique: BTreeSet<_> = options.providers.iter().copied().collect();
            ensure!(
                unique.len() == options.providers.len(),
                "duplicate series metadata provider"
            );
            ensure!(
                libraries.insert(name.to_lowercase(), options).is_none(),
                "duplicate series metadata library name"
            );
        }
        Ok(libraries)
    }

    pub fn cache_root(data: &Path) -> PathBuf {
        data.join("series-metadata-v1")
    }

    pub fn available(&self) -> bool {
        self.tvdb.is_some() || self.anilist.is_some()
    }

    pub(super) fn mapped_episode(
        &self,
        anilist: u32,
        season: u16,
        number: u16,
        absolute_filename: bool,
    ) -> Option<TvdbEpisodePosition> {
        let mappings = &*anime_episodes::BUNDLED;
        #[cfg(test)]
        let mappings = self.episode_mappings.as_ref().unwrap_or(mappings);
        mappings.find(anilist, season, number, absolute_filename)
    }

    pub(super) fn request_count(&self) -> usize {
        [&self.tvdb, &self.anilist]
            .into_iter()
            .flatten()
            .map(|remote| remote.requests.load(Ordering::Relaxed))
            .sum()
    }

    pub fn order(&self, name: &str) -> &[Provider] {
        self.libraries
            .get(&name.to_lowercase())
            .map_or(TMDB_ONLY, |options| &options.providers)
    }

    pub fn absolute_episodes(&self, name: &str) -> bool {
        self.libraries
            .get(&name.to_lowercase())
            .is_some_and(|options| options.absolute_episodes)
    }

    pub(super) fn remote(&self, provider: Provider) -> Option<&Remote> {
        match provider {
            Provider::Tmdb => None,
            Provider::Tvdb => self.tvdb.as_ref(),
            Provider::AniList => self.anilist.as_ref(),
        }
    }
}

fn secret_file(variable: &str) -> Result<Option<String>> {
    let Some(path) = env::var_os(variable) else {
        return Ok(None);
    };
    let read = || -> Result<_> {
        let mut text = String::new();
        fs::File::open(path)?.take(4097).read_to_string(&mut text)?;
        ensure!(
            text.len() <= 4096 && !text.trim().is_empty(),
            "secret must be 1–4096 bytes"
        );
        Ok(text.trim().to_owned())
    };
    read().with_context(|| format!("read {variable}")).map(Some)
}

fn http_status(error: &anyhow::Error) -> Option<StatusCode> {
    error.downcast_ref::<reqwest::Error>()?.status()
}

struct Credentials {
    key: String,
    pin: Option<String>,
    token: Mutex<Option<(String, Instant)>>,
}

pub(super) struct Remote {
    client: Client,
    api: Url,
    cache: PathBuf,
    auth: Option<Credentials>,
    retry_file: PathBuf,
    requests: AtomicUsize,
    next_request: Mutex<Instant>,
    responses: Mutex<VecDeque<(String, Option<Value>, Instant)>>,
    #[cfg(test)]
    images: Option<Url>,
}

impl Remote {
    fn new(data: &Path, api: Url, auth: Option<Credentials>) -> Result<Self> {
        let cache = SeriesMetadata::cache_root(data);
        fs::create_dir_all(&cache)?;
        ensure!(
            cache.canonicalize()? == cache,
            "series image cache must be inside the data directory"
        );
        let retry_file = cache.join(if auth.is_some() {
            "tvdb-retry-after"
        } else {
            "anilist-retry-after"
        });
        let retry = retry_remaining(&retry_file);
        Ok(Self {
            client: Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(4))
                .redirect(redirect::Policy::none())
                .build()?,
            api,
            cache,
            auth,
            retry_file,
            requests: AtomicUsize::new(0),
            next_request: Mutex::new(Instant::now() + retry),
            responses: Mutex::default(),
            #[cfg(test)]
            images: None,
        })
    }

    fn provider(&self) -> Provider {
        if self.auth.is_some() {
            Provider::Tvdb
        } else {
            Provider::AniList
        }
    }

    async fn send(
        &self,
        request: RequestBuilder,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>> {
        let send = async {
            let mut next = self.next_request.lock().await;
            let delay = next.saturating_duration_since(Instant::now());
            ensure!(delay <= Duration::from_secs(3), "provider is in backoff");
            tokio::time::sleep(delay).await;
            let spacing = if self.auth.is_none() { 2200 } else { 250 };
            *next = Instant::now() + Duration::from_millis(spacing);
            self.requests.fetch_add(1, Ordering::Relaxed);
            let mut response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    let retry = Duration::from_secs(30);
                    *next = Instant::now() + retry;
                    record_retry(&self.retry_file, retry);
                    return Err(error.without_url().into());
                }
            };
            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                let retry = response
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(60)
                    .clamp(30, 3600);
                let retry = Duration::from_secs(retry);
                *next = Instant::now() + retry;
                record_retry(&self.retry_file, retry);
            }
            if status == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            response
                .error_for_status_ref()
                .map_err(reqwest::Error::without_url)?;
            ensure!(
                status.is_success(),
                "{} HTTP {status}",
                self.provider().name()
            );
            ensure!(
                response
                    .content_length()
                    .is_none_or(|length| length <= limit as u64),
                "provider response exceeds the byte limit"
            );
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(reqwest::Error::without_url)?
            {
                ensure!(
                    chunk.len() <= limit - bytes.len(),
                    "provider response exceeds the byte limit"
                );
                bytes.extend_from_slice(&chunk);
            }
            Ok(Some(bytes))
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => anyhow::bail!("provider lookup cancelled"),
            result = send => result,
        }
    }

    async fn token(&self, cancel: &CancellationToken) -> Result<String> {
        let auth = self.auth.as_ref().expect("TheTVDB credentials");
        let mut state = auth.token.lock().await;
        if let Some((token, _)) = state
            .as_ref()
            .filter(|(_, issued)| issued.elapsed() < Duration::from_secs(21 * 86_400))
        {
            return Ok(token.clone());
        }
        let mut body = json!({"apikey": &auth.key});
        if let Some(pin) = &auth.pin {
            body["pin"] = json!(pin);
        }
        let url = self.api.join("login")?;
        let data = self
            .send(
                self.client
                    .post(url)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
                MAX_JSON,
                cancel,
            )
            .await;
        if data.as_ref().err().and_then(http_status) == Some(StatusCode::UNAUTHORIZED) {
            let retry = Duration::from_secs(60);
            *self.next_request.lock().await = Instant::now() + retry;
            record_retry(&self.retry_file, retry);
        }
        let data = data?.context("TheTVDB login returned no token")?;
        let envelope: Envelope<Token> = serde_json::from_slice(&data)
            .map_err(|_| anyhow::anyhow!("invalid TheTVDB login response"))?;
        let token = envelope
            .data
            .context("TheTVDB login returned no token")?
            .token;
        ensure!(!token.is_empty(), "TheTVDB login returned an empty token");
        *state = Some((token.clone(), Instant::now()));
        Ok(token)
    }

    async fn tvdb<R: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<R>> {
        let mut url = self.api.join(path)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        self.cached(url.to_string(), cache, cancel, || async {
            let token = self.token(cancel).await?;
            let request = self.client.get(url.clone()).bearer_auth(&token);
            let result = self.send(request, MAX_JSON, cancel).await;
            if result.as_ref().err().and_then(http_status) != Some(StatusCode::UNAUTHORIZED) {
                return result;
            }
            let mut saved = self
                .auth
                .as_ref()
                .expect("TheTVDB credentials")
                .token
                .lock()
                .await;
            if saved.as_ref().is_some_and(|(current, _)| current == &token) {
                *saved = None;
            }
            drop(saved);
            let token = self.token(cancel).await?;
            self.send(self.client.get(url).bearer_auth(token), MAX_JSON, cancel)
                .await
        })
        .await
    }

    async fn anilist<R: DeserializeOwned>(
        &self,
        query: &str,
        variables: Value,
        cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<R>> {
        let body = json!({"query": query, "variables": variables});
        self.cached(body.to_string(), cache, cancel, || async {
            self.send(
                self.client
                    .post(self.api.clone())
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
                MAX_JSON,
                cancel,
            )
            .await
        })
        .await
    }

    async fn cached<R: DeserializeOwned>(
        &self,
        key: String,
        allow_cached: bool,
        cancel: &CancellationToken,
        fetch: impl AsyncFnOnce() -> Result<Option<Vec<u8>>>,
    ) -> Result<Option<R>> {
        if allow_cached {
            let responses = self.responses.lock().await;
            if let Some((_, value, _)) = responses
                .iter()
                .rev()
                .find(|(saved, _, time)| saved == &key && time.elapsed() < TTL)
            {
                return value
                    .clone()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(Into::into);
            }
        }
        ensure!(!cancel.is_cancelled(), "provider lookup cancelled");
        let value: Option<Value> = fetch()
            .await?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()?;
        if value.as_ref().is_some_and(|value| {
            value["errors"]
                .as_array()
                .is_some_and(|errors| !errors.is_empty())
                || value["status"]
                    .as_str()
                    .is_some_and(|status| status != "success")
        }) {
            let retry = Duration::from_secs(60);
            *self.next_request.lock().await = Instant::now() + retry;
            record_retry(&self.retry_file, retry);
            anyhow::bail!(
                "{} returned an unsuccessful metadata response",
                self.provider().name()
            );
        }
        let result = value.clone().map(serde_json::from_value).transpose()?;
        let mut responses = self.responses.lock().await;
        responses.retain(|(saved, _, time)| saved != &key && time.elapsed() < TTL);
        if responses.len() >= 32 {
            responses.pop_front();
        }
        responses.push_back((key, value, Instant::now()));
        Ok(result)
    }

    fn image_url(&self, source: &str) -> Option<Url> {
        let url: Url = if self.provider() == Provider::Tvdb && source.starts_with("/banners/") {
            let base: Url = "https://artworks.thetvdb.com/".parse().ok()?;
            #[cfg(test)]
            let base = self.images.as_ref().unwrap_or(&base);
            base.join(source).ok()?
        } else {
            source.parse().ok()?
        };
        #[cfg(test)]
        if self
            .images
            .as_ref()
            .is_some_and(|base| url.origin() == base.origin())
        {
            return Some(url);
        }
        let host = url.host_str()?;
        let allowed = match self.provider() {
            Provider::Tvdb => host == "artworks.thetvdb.com",
            Provider::AniList => matches!(host, "s4.anilist.co" | "s3.anilist.co" | "s.anilist.co"),
            Provider::Tmdb => unreachable!(),
        };
        (allowed
            && url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }

    async fn art(
        &self,
        item: &Item,
        source: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Artwork>> {
        let Some(url) = self.image_url(source) else {
            return Ok(None);
        };
        let hash = stable_id(self.provider().key(), url.as_str().as_bytes());
        for ext in ["jpg", "png", "webp"] {
            let path = self.cache.join(format!("{hash}.{ext}"));
            if let Some(art) = Artwork::read_cached(&item.id, &path, &self.cache)? {
                return Ok(Some(art));
            }
        }
        let Some(bytes) = self.send(self.client.get(url), MAX_IMAGE, cancel).await? else {
            return Ok(None);
        };
        let ext = match image::guess_format(&bytes)? {
            image::ImageFormat::Jpeg => "jpg",
            image::ImageFormat::Png => "png",
            image::ImageFormat::WebP => "webp",
            _ => anyhow::bail!("unsupported provider image format"),
        };
        let (width, height) = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()?
            .into_dimensions()?;
        ensure!(
            width <= 8192
                && height <= 8192
                && u64::from(width) * u64::from(height) <= 16 * 1024 * 1024,
            "provider image exceeds dimension limit"
        );
        ensure!(!cancel.is_cancelled(), "provider artwork cancelled");
        let target = self.cache.join(format!("{hash}.{ext}"));
        let mut file = tempfile::NamedTempFile::new_in(&self.cache)?;
        file.write_all(&bytes)?;
        file.persist(&target)?;
        Artwork::read_cached(&item.id, &target, &self.cache)
    }

    pub(super) async fn search(
        &self,
        name: &str,
        cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Title>> {
        if self.auth.is_some() {
            let response: Option<Envelope<Vec<TvdbSearch>>> = self
                .tvdb(
                    "search",
                    &[("query", name), ("type", "series"), ("limit", "16")],
                    cache,
                    cancel,
                )
                .await?;
            return Ok(response
                .and_then(|response| response.data)
                .unwrap_or_default()
                .into_iter()
                .filter_map(TvdbSearch::title)
                .collect());
        }
        let query = format!(
            "query($name:String!) {{ Page(page:1,perPage:16) {{ media(type:ANIME,search:$name) {{ {ANIME_FIELDS} }} }} }}"
        );
        let response: Option<GraphQl<AnimeResults>> = self
            .anilist(&query, json!({"name": name}), cache, cancel)
            .await?;
        Ok(response
            .map(GraphQl::data)
            .transpose()?
            .and_then(|data| data.page)
            .into_iter()
            .flat_map(|page| page.media)
            .filter_map(Anime::title)
            .collect())
    }

    pub(super) async fn by_id(
        &self,
        id: u32,
        cache: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Title>> {
        let title = if self.auth.is_some() {
            let response: Option<Envelope<TvdbSeries>> = self
                .tvdb(
                    &format!("series/{id}/extended"),
                    &[("meta", "translations"), ("short", "true")],
                    cache,
                    cancel,
                )
                .await?;
            response
                .and_then(|response| response.data)
                .and_then(TvdbSeries::title)
        } else {
            let query =
                format!("query($id:Int!) {{ Media(type:ANIME,id:$id) {{ {ANIME_FIELDS} }} }}");
            let response: Option<GraphQl<AnimeResult>> = self
                .anilist(&query, json!({"id": id}), cache, cancel)
                .await?;
            response
                .map(GraphQl::data)
                .transpose()?
                .and_then(|data| data.media)
                .and_then(Anime::title)
        };
        Ok(title.filter(|title| title.id == id))
    }

    pub(super) async fn episode(
        &self,
        item: &Item,
        position: TvdbEpisodePosition,
        absolute: bool,
        lookup: Lookup,
        shared_season: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Online>> {
        let TvdbEpisodePosition {
            series,
            season,
            number,
        } = position;
        if self.provider() != Provider::Tvdb
            || lookup == Lookup::Cached
            || lookup == Lookup::Missing && complete(item)
            || lookup == Lookup::Due && recent(item)
        {
            return Ok(None);
        }
        let order = if absolute { "absolute" } else { "official" };
        let season_text = season.to_string();
        for page in 0..4 {
            let query = [("page", page.to_string()), ("season", season_text.clone())];
            let query = query.each_ref().map(|(key, value)| (*key, value.as_str()));
            let response: Option<Envelope<TvdbEpisodes>> = self
                .tvdb(
                    &format!("series/{series}/episodes/{order}/eng"),
                    &query,
                    shared_season,
                    cancel,
                )
                .await?;
            let Some(response) = response else { break };
            let Some(data) = response.data else { break };
            if data
                .series
                .as_ref()
                .is_some_and(|record| record.id != series)
            {
                anyhow::bail!("TheTVDB episode response belongs to a different series");
            }
            let mut matches = data.episodes.into_iter().filter(|episode| {
                episode.number == number
                    && episode.season_number == season
                    && episode.series_id.is_none_or(|id| id == series)
            });
            if let Some(episode) = matches.next() {
                if matches.any(|other| other.id != episode.id) {
                    return Ok(None);
                }
                let title = Title {
                    id: episode.id,
                    name: episode.name.unwrap_or_default(),
                    aliases: Vec::new(),
                    overview: episode.overview,
                    poster: episode.image,
                    backdrop: None,
                    air_date: episode.aired.and_then(|value| value.parse().ok()),
                    year: None,
                    rating: None,
                };
                return Ok(Some(self.fields(item, title, lookup, cancel).await));
            }
            if response.links.and_then(|links| links.next).is_none() {
                break;
            }
        }
        let mut previous = item.online.clone();
        previous.checked_at = Some(jiff::Timestamp::now());
        Ok(Some(previous))
    }

    pub(super) async fn fields(
        &self,
        item: &Item,
        title: Title,
        lookup: Lookup,
        cancel: &CancellationToken,
    ) -> Online {
        let identity = ProviderId {
            provider: self.provider(),
            id: title.id,
        };
        let previous = &item.online;
        let same = previous.external == Some(identity);
        let (replace_metadata, replace_images) = match lookup {
            Lookup::Replace { metadata, images } => (metadata, images),
            Lookup::Missing => (false, false),
            _ => (true, true),
        };
        let local = item.primary.is_some() || item.uploaded_primary.is_some();
        let use_previous_image = (!replace_images || lookup == Lookup::Missing)
            && previous
                .primary
                .as_ref()
                .is_some_and(super::tmdb::art_available);
        let primary = if local || use_previous_image {
            None
        } else {
            self.image_field(item, title.poster.as_deref(), cancel)
                .await
        };
        let backdrops =
            if !item.backdrops.is_empty() || !replace_images && !previous.backdrops.is_empty() {
                Vec::new()
            } else {
                self.image_field(item, title.backdrop.as_deref(), cancel)
                    .await
                    .into_iter()
                    .collect()
            };
        let mut incoming = Online {
            external: Some(identity),
            name: clean_text(Some(title.name)),
            year: title.year,
            overview: clean_text(title.overview),
            premiere_date: title.air_date,
            rating: title.rating,
            primary,
            backdrops,
            checked_at: Some(jiff::Timestamp::now()),
            ..Online::default()
        };
        if same {
            if !replace_metadata {
                incoming.name = previous.name.clone().or(incoming.name);
                incoming.year = previous.year.or(incoming.year);
                incoming.overview = previous.overview.clone().or(incoming.overview);
                incoming.premiere_date = previous.premiere_date.or(incoming.premiere_date);
                incoming.rating = previous.rating.or(incoming.rating);
            } else {
                incoming.name = incoming.name.or_else(|| previous.name.clone());
                incoming.year = incoming.year.or(previous.year);
                incoming.overview = incoming.overview.or_else(|| previous.overview.clone());
                incoming.premiere_date = incoming.premiere_date.or(previous.premiere_date);
                incoming.rating = incoming.rating.or(previous.rating);
            }
        }
        if use_previous_image || same && incoming.primary.is_none() {
            incoming.primary.clone_from(&previous.primary);
        }
        if (!replace_images || same) && incoming.backdrops.is_empty() {
            incoming.backdrops.clone_from(&previous.backdrops);
        }
        incoming
    }

    async fn image_field(
        &self,
        item: &Item,
        source: Option<&str>,
        cancel: &CancellationToken,
    ) -> Option<Artwork> {
        match self.art(item, source?, cancel).await {
            Ok(art) => art,
            Err(error) => {
                if !cancel.is_cancelled() {
                    eprintln!(
                        "WARN {} image lookup failed: {error:#}",
                        self.provider().name()
                    );
                }
                None
            }
        }
    }
}

pub(super) fn complete(item: &Item) -> bool {
    item.online.external.is_some()
        && (item.local_title || item.online.name.is_some())
        && item.overview().is_some_and(|text| !text.trim().is_empty())
        && item.primary().is_some_and(super::tmdb::art_available)
}

pub(super) fn recent(item: &Item) -> bool {
    item.online.checked_at.is_some_and(|time| {
        (0..TTL.as_secs() as i64).contains(&(jiff::Timestamp::now().as_second() - time.as_second()))
    })
}

pub(super) struct Title {
    pub id: u32,
    name: String,
    aliases: Vec<String>,
    year: Option<u16>,
    air_date: Option<jiff::civil::Date>,
    overview: Option<String>,
    poster: Option<String>,
    backdrop: Option<String>,
    rating: Option<f64>,
}

impl Title {
    pub fn preview(&self, remote: &Remote) -> Value {
        let mut providers = BTreeMap::new();
        providers.insert(remote.provider().key(), self.id.to_string());
        json!({"Name": self.name, "ProductionYear": self.year, "SearchProviderName": remote.provider().name(),
            "ProviderIds": providers, "ImageUrl": self.poster.as_deref().and_then(|url| remote.image_url(url)).map(|url| url.to_string()),
            "Overview": clean_text(self.overview.clone())})
    }
}

fn clean_text(value: Option<String>) -> Option<String> {
    let value = value?.replace("<br>", "\n").replace("<br />", "\n");
    let decoded = quick_xml::escape::unescape(&value).unwrap_or_else(|_| value.as_str().into());
    let mut tag = false;
    let text = decoded
        .chars()
        .filter(|&ch| match ch {
            '<' => {
                tag = true;
                false
            }
            '>' if tag => {
                tag = false;
                false
            }
            _ => !tag,
        })
        .collect::<String>();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: Option<T>,
    links: Option<Links>,
}

#[derive(Deserialize)]
struct Links {
    next: Option<Value>,
}

#[derive(Deserialize)]
struct Token {
    token: String,
}

#[derive(Deserialize)]
struct TvdbSearch {
    tvdb_id: Option<String>,
    name: Option<String>,
    year: Option<String>,
    first_air_time: Option<String>,
    aliases: Option<Vec<String>>,
    translations: Option<BTreeMap<String, String>>,
    overviews: Option<BTreeMap<String, String>>,
    overview: Option<String>,
    image_url: Option<String>,
}

impl TvdbSearch {
    fn title(self) -> Option<Title> {
        let id = self.tvdb_id?.parse().ok().filter(|id| *id > 0)?;
        let mut names = self.aliases.unwrap_or_default();
        names.extend(self.name.iter().cloned());
        let translations = self.translations.unwrap_or_default();
        names.extend(translations.values().cloned());
        let air_date: Option<jiff::civil::Date> = self
            .first_air_time
            .as_deref()
            .and_then(|date| date.get(..10))
            .and_then(|date| date.parse().ok());
        Some(Title {
            id,
            name: translations.get("eng").cloned().or(self.name)?,
            aliases: names,
            year: self
                .year
                .and_then(|year| year.parse().ok())
                .or_else(|| air_date?.year().try_into().ok()),
            air_date,
            overview: self
                .overviews
                .and_then(|mut overviews| overviews.remove("eng"))
                .or(self.overview),
            poster: self.image_url,
            backdrop: None,
            rating: None,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbSeries {
    id: u32,
    name: Option<String>,
    overview: Option<String>,
    year: Option<String>,
    first_aired: Option<String>,
    image: Option<String>,
    translations: Option<Translations>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Translations {
    name_translations: Option<Vec<Translation>>,
    overview_translations: Option<Vec<Translation>>,
}

#[derive(Deserialize)]
struct Translation {
    language: String,
    name: Option<String>,
    overview: Option<String>,
}

impl TvdbSeries {
    fn title(self) -> Option<Title> {
        let (name, overview) = self.translations.map_or((None, None), |translations| {
            (
                translations
                    .name_translations
                    .unwrap_or_default()
                    .into_iter()
                    .find(|row| row.language == "eng")
                    .and_then(|row| row.name),
                translations
                    .overview_translations
                    .unwrap_or_default()
                    .into_iter()
                    .find(|row| row.language == "eng")
                    .and_then(|row| row.overview),
            )
        });
        Some(Title {
            id: self.id,
            name: name.or(self.name)?,
            aliases: vec![],
            overview: overview.or(self.overview),
            poster: self.image,
            backdrop: None,
            year: self.year.and_then(|year| year.parse().ok()),
            air_date: self.first_aired.and_then(|date| date.parse().ok()),
            rating: None,
        })
    }
}

#[derive(Deserialize)]
struct TvdbEpisodes {
    series: Option<TvdbSeries>,
    episodes: Vec<TvdbEpisode>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbEpisode {
    id: u32,
    series_id: Option<u32>,
    number: u16,
    season_number: u16,
    name: Option<String>,
    overview: Option<String>,
    image: Option<String>,
    aired: Option<String>,
}

const ANIME_FIELDS: &str = "id format title { english romaji native } synonyms seasonYear startDate { year month day } description(asHtml: false) coverImage { large } bannerImage averageScore";
#[derive(Deserialize)]
struct GraphQl<T> {
    data: Option<T>,
    errors: Option<Vec<Value>>,
}
impl<T> GraphQl<T> {
    fn data(self) -> Result<T> {
        ensure!(
            self.errors.is_none_or(|errors| errors.is_empty()),
            "AniList returned a GraphQL error"
        );
        self.data.context("AniList returned no GraphQL data")
    }
}
#[derive(Deserialize)]
struct AnimeResults {
    #[serde(rename = "Page")]
    page: Option<AnimePage>,
}
#[derive(Deserialize)]
struct AnimePage {
    media: Vec<Anime>,
}
#[derive(Deserialize)]
struct AnimeResult {
    #[serde(rename = "Media")]
    media: Option<Anime>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Anime {
    id: u32,
    format: Option<String>,
    title: AnimeTitles,
    synonyms: Option<Vec<String>>,
    season_year: Option<u16>,
    start_date: Option<AnimeDate>,
    description: Option<String>,
    cover_image: Option<AnimeCover>,
    banner_image: Option<String>,
    average_score: Option<u8>,
}
#[derive(Deserialize)]
struct AnimeTitles {
    english: Option<String>,
    romaji: Option<String>,
    native: Option<String>,
}
#[derive(Deserialize)]
struct AnimeDate {
    year: Option<i16>,
    month: Option<i8>,
    day: Option<i8>,
}
#[derive(Deserialize)]
struct AnimeCover {
    large: Option<String>,
}

impl Anime {
    fn title(self) -> Option<Title> {
        if self.id == 0
            || !matches!(
                self.format.as_deref(),
                Some("TV" | "TV_SHORT" | "ONA" | "OVA" | "SPECIAL")
            )
        {
            return None;
        }
        let mut aliases = self.synonyms.unwrap_or_default();
        aliases.extend(
            [&self.title.english, &self.title.romaji, &self.title.native]
                .into_iter()
                .flatten()
                .cloned(),
        );
        let air_date = self
            .start_date
            .and_then(|date| jiff::civil::Date::new(date.year?, date.month?, date.day?).ok());
        Some(Title {
            id: self.id,
            name: self
                .title
                .english
                .or(self.title.romaji)
                .or(self.title.native)?,
            aliases,
            year: self
                .season_year
                .or_else(|| air_date?.year().try_into().ok()),
            air_date,
            overview: self.description,
            poster: self.cover_image.and_then(|cover| cover.large),
            backdrop: self.banner_image,
            rating: self
                .average_score
                .filter(|rating| *rating <= 100)
                .map(|rating| f64::from(rating) / 10.0),
        })
    }
}

pub(super) fn match_title(mut titles: Vec<Title>, query: &str, year: Option<u16>) -> Option<Title> {
    let key = title_key(query);
    if key.is_empty() {
        return None;
    }
    titles.retain(|title| {
        year.is_none_or(|year| title.year == Some(year))
            && std::iter::once(&title.name)
                .chain(&title.aliases)
                .any(|name| title_key(name) == key)
    });
    let chosen = titles.pop()?;
    titles
        .iter()
        .all(|title| title.id == chosen.id)
        .then_some(chosen)
}

fn title_key(name: &str) -> String {
    ComposingNormalizer::new_nfc()
        .normalize(name)
        .chars()
        .filter(|&ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn known_tag(text: &str) -> bool {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|token| {
            matches!(
                token.to_ascii_lowercase().as_str(),
                "480p"
                    | "720p"
                    | "1080p"
                    | "2160p"
                    | "webdl"
                    | "webrip"
                    | "bluray"
                    | "remux"
                    | "x264"
                    | "x265"
                    | "h264"
                    | "h265"
                    | "hevc"
                    | "av1"
                    | "10bit"
                    | "flac"
            )
        })
        || text.len() == 8 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn series_name(mut name: &str) -> (String, Option<u16>) {
    name = name.trim();
    if let Some(group) = name.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        if group.1.starts_with(' ') {
            name = group.1.trim_start();
        }
    }
    loop {
        let stem = if let Some((start, tag)) = name
            .strip_suffix(']')
            .and_then(|text| text.rsplit_once('['))
        {
            known_tag(tag).then_some(start)
        } else if let Some((start, tag)) = name
            .strip_suffix(')')
            .and_then(|text| text.rsplit_once('('))
        {
            known_tag(tag).then_some(start)
        } else {
            None
        };
        let Some(stem) = stem else { break };
        name = stem.trim_end();
    }
    let (title, year) = super::title_from_filename(name);
    let title = if !title.contains(' ') && (title.matches('.').count() > 1 || title.contains('_')) {
        title.replace(['.', '_'], " ")
    } else {
        title.to_owned()
    };
    (title, year)
}

pub(super) fn absolute_number(raw: &str, series: &str) -> Option<u16> {
    let (stem, _) = series_name(raw);
    let (title, number) = stem.rsplit_once(" - ")?;
    let digits = number
        .strip_prefix('E')
        .or_else(|| number.strip_prefix('e'))
        .unwrap_or(number);
    let digits = if let Some((digits, version)) = digits.split_once('v') {
        if version.is_empty() || !version.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits
    } else {
        digits
    };
    let key = title_key(title);
    let matched = key == title_key(series) || key == title_key(&series_name(series).0);
    (matched
        && !digits.is_empty()
        && digits.len() <= 4
        && digits.bytes().all(|byte| byte.is_ascii_digit()))
    .then(|| digits.parse::<u16>().ok().filter(|number| *number > 0))
    .flatten()
}
