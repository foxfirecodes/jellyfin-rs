use super::{Artwork, Item, Kind, title_from_filename};
use crate::store::stable_id;
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, Url, header::HeaderValue, redirect};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

const METADATA_BYTES: usize = 2 * 1024 * 1024;
const IMAGE_BYTES: usize = 8 * 1024 * 1024;
const POSITIVE_TTL: Duration = Duration::from_secs(7 * 86_400);
const NO_MATCH_TTL: Duration = Duration::from_secs(86_400);

pub struct Tmdb {
    cache: PathBuf,
    api: Url,
    images: Url,
    authorization: HeaderValue,
    client: Client,
    pub(super) refresh: tokio::sync::Mutex<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lookup {
    Cached,
    Due,
    Refresh,
}

pub(super) struct Pass<'a> {
    provider: &'a Tmdb,
    lookup: Lookup,
    cancel: &'a CancellationToken,
    unavailable: AtomicBool,
}

/// Provider fields are independent of local fields and media descriptors.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Online {
    pub id: Option<u32>,
    pub name: Option<String>,
    pub year: Option<u16>,
    pub overview: Option<String>,
    pub primary: Option<Artwork>,
    pub backdrops: Vec<Artwork>,
}

#[derive(Deserialize)]
struct Search {
    results: Vec<Title>,
}

#[derive(Deserialize, Serialize)]
struct Title {
    id: u32,
    title: Option<String>,
    original_title: Option<String>,
    release_date: Option<String>,
    name: Option<String>,
    original_name: Option<String>,
    first_air_date: Option<String>,
    overview: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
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

    fn new(data: &Path, token: &str, api: Url, images: Url) -> Result<Self> {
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
            refresh: tokio::sync::Mutex::new(()),
        })
    }

    pub(super) fn pass<'a>(&'a self, lookup: Lookup, cancel: &'a CancellationToken) -> Pass<'a> {
        Pass {
            provider: self,
            lookup,
            cancel,
            unavailable: AtomicBool::new(false),
        }
    }
}

impl Pass<'_> {
    async fn fetch(
        &self,
        request: reqwest::RequestBuilder,
        limit: usize,
    ) -> Result<Option<Vec<u8>>> {
        let fetch = async {
            let mut response = request.send().await.map_err(reqwest::Error::without_url)?;
            if response.status() == StatusCode::NOT_FOUND {
                return Ok(None);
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

    fn network_allowed(&self) -> bool {
        self.lookup != Lookup::Cached
            && !self.cancel.is_cancelled()
            && !self.unavailable.load(Ordering::Relaxed)
    }

    fn failure(&self, error: anyhow::Error) {
        if !self.unavailable.swap(true, Ordering::Relaxed) {
            eprintln!("TMDb lookup stopped for this refresh: {error:#}");
        }
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.provider.cache)?;
        file.write_all(bytes)?;
        file.persist(path)?;
        Ok(())
    }

    async fn metadata<T, R>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
        key: &str,
        select: impl FnOnce(R) -> Option<T>,
    ) -> Option<T>
    where
        T: Serialize + DeserializeOwned,
        R: DeserializeOwned,
    {
        let path = self.provider.cache.join(format!("{key}.json"));
        let cached = fs::File::open(&path).ok().and_then(|file| {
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
        });
        let fresh = cached.as_ref().is_some_and(|(value, age)| {
            let ttl = if value.is_some() {
                POSITIVE_TTL
            } else {
                NO_MATCH_TTL
            };
            age.is_some_and(|age| age < ttl)
        });
        if !self.network_allowed() || (self.lookup == Lookup::Due && fresh) {
            return cached.and_then(|(value, _)| value);
        }
        let query = self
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
        let result = async {
            let value = self
                .fetch(query, METADATA_BYTES)
                .await?
                .map(|bytes| serde_json::from_slice::<R>(&bytes).map(select))
                .transpose()?
                .flatten();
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

    pub(super) async fn title(&self, item: &Item, source_name: &str) -> Online {
        let (title, year) = title_from_filename(source_name);
        let year = item.year.or(year);
        if title.is_empty() || title.len() > 512 {
            return Online::default();
        }
        let (kind, year_field) = match item.kind {
            Kind::Movie(_) => ("movie", "primary_release_year"),
            Kind::Series => ("tv", "first_air_date_year"),
            _ => unreachable!("TMDb title lookup requires a movie or series"),
        };
        let key = stable_id(kind, format!("{}\0{year:?}", normalized(title)).as_bytes());
        let year_value = year.map(|year| year.to_string());
        let mut query = vec![
            ("query", title),
            ("include_adult", "false"),
            ("language", "en-US"),
        ];
        if let Some(year) = &year_value {
            query.push((year_field, year));
        }
        let Some(found) = self
            .metadata(
                &format!("search/{kind}"),
                &query,
                &key,
                |response: Search| unique_match(response, title, year),
            )
            .await
        else {
            return Online::default();
        };
        let year = found.year();
        let primary = self
            .art(item, item.primary.is_none(), "w500", found.poster_path)
            .await;
        let backdrop = self
            .art(item, item.backdrops.is_empty(), "w780", found.backdrop_path)
            .await;
        Online {
            id: Some(found.id),
            name: nonempty(found.title.or(found.name)),
            year,
            overview: nonempty(found.overview),
            primary,
            backdrops: backdrop.into_iter().collect(),
        }
    }

    pub(super) async fn season(&self, series: u32, number: u16) -> Option<Season> {
        let endpoint = format!("tv/{series}/season/{number}");
        let key = stable_id("tmdb-season", endpoint.as_bytes());
        self.metadata(&endpoint, &[("language", "en-US")], &key, Some)
            .await
    }

    pub(super) async fn season_fields(&self, item: &Item, season: &Season) -> Online {
        Online {
            id: Some(season.id),
            name: nonempty(season.name.clone()),
            overview: nonempty(season.overview.clone()),
            primary: self
                .art(
                    item,
                    item.primary.is_none(),
                    "w500",
                    season.poster_path.clone(),
                )
                .await,
            ..Online::default()
        }
    }

    pub(super) async fn episode(&self, item: &Item, season: &Season) -> Online {
        let Kind::Episode(number, _) = item.kind else {
            unreachable!("TMDb episode lookup requires an episode");
        };
        let Some(episode) = season
            .episodes
            .iter()
            .find(|episode| episode.episode_number == number)
        else {
            return Online::default();
        };
        Online {
            id: Some(episode.id),
            name: nonempty(episode.name.clone()),
            overview: nonempty(episode.overview.clone()),
            primary: self
                .art(
                    item,
                    item.primary.is_none(),
                    "w300",
                    episode.still_path.clone(),
                )
                .await,
            ..Online::default()
        }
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
        let target = self.provider.cache.join(format!("{key}.{ext}"));
        if let Ok(Some(art)) = Artwork::read_cached(&item.id, &target, &self.provider.cache) {
            return Some(art);
        }
        if !self.network_allowed() {
            return None;
        }
        let url = self
            .provider
            .images
            .join(&format!("{size}/{filename}"))
            .ok()?;
        let request = self.provider.client.get(url);
        let result = async {
            let Some(bytes) = self.fetch(request, IMAGE_BYTES).await? else {
                return Ok(None);
            };
            ensure!(
                image::guess_format(&bytes)? == image::ImageFormat::from_extension(ext).unwrap(),
                "unexpected TMDb image type"
            );
            let (width, height) = image::ImageReader::new(Cursor::new(&bytes))
                .with_guessed_format()?
                .into_dimensions()?;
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
            self.write(&target, &bytes)?;
            Artwork::read_cached(&item.id, &target, &self.provider.cache)
        }
        .await;
        match result {
            Ok(art) => art,
            Err(error) => {
                self.failure(error);
                None
            }
        }
    }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn normalized(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn unique_match(response: Search, title: &str, year: Option<u16>) -> Option<Title> {
    let title = normalized(title);
    let mut exact = response.results.into_iter().filter(|found| {
        year.is_none_or(|year| found.year() == Some(year))
            && [
                &found.title,
                &found.original_title,
                &found.name,
                &found.original_name,
            ]
            .into_iter()
            .flatten()
            .any(|name| normalized(name) == title)
    });
    let first = exact.next()?;
    exact.next().is_none().then_some(first)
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
