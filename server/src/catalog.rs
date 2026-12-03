mod anime_episodes;
mod changes;
mod durable;
mod extras;
pub use extras::ExtraType;
mod episode_name;
mod monitor;
mod movie_name;
mod nfo;
mod segments;
mod series_metadata;
mod subtitle_management;
mod subtitles;
mod tmdb;

use crate::{
    files::Source,
    remux::Remux,
    report,
    store::{PlaybackPreferences, Store, stable_id},
};
use anyhow::{Context, Result, anyhow, ensure};
pub use changes::LibraryBatch;
use changes::{LibraryNotifications, Published};
use jellyfin_protocol::TICKS_PER_MS;
use movie_name::MovieName;
use nfo::MovieNfo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use series_metadata::{
    LibraryMetadata, MetadataKind, Provider, ProviderId, ProviderSelection, SeriesMetadata,
};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, Mutex, RwLock, RwLockWriteGuard},
    time::{Duration, Instant},
};
use subtitles::MANAGED_SUBTITLE_START;
pub(crate) use subtitles::{
    MANAGED_SUBTITLE_DIR, MAX_SUBTITLE_BYTES, ManagedSubtitle, language_codes,
};
pub use subtitles::{Subtitle, SubtitleFormat, SubtitleUpload, cultures};
pub use tmdb::Tmdb;
use tmdb::{Lookup, Online, Pass};
use tokio_util::sync::CancellationToken;
use walkdir::WalkDir;

const METADATA_WORKERS: u32 = 4;
const MAX_PENDING_ITEM_REFRESHES: usize = 128;
pub const MONITOR_SETTLE: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
pub struct Catalog {
    pub items: BTreeMap<String, Arc<Item>>,
    children: BTreeMap<String, Vec<String>>,
    live_ts: Option<SocketAddr>,
}

pub struct CatalogState {
    current: RwLock<Arc<Catalog>>,
    changes: Arc<LibraryNotifications>,
    refreshes: Arc<tokio::sync::Semaphore>,
    item_refreshes: tokio::sync::watch::Sender<ItemRefreshes>,
    store: Arc<Store>,
    remux: Option<Arc<Remux>>,
    tmdb: Option<Tmdb>,
    series_metadata: SeriesMetadata,
    scan: tokio::sync::watch::Sender<ScanState>,
    monitor: monitor::LibraryMonitor,
    shutdown: CancellationToken,
    scan_issues: Mutex<BTreeMap<PathBuf, ScanIssue>>,
}

struct ScanIssue {
    library: String,
    item: Option<String>,
    root: PathBuf,
    reason: &'static str,
}

#[derive(Clone, Default)]
pub struct ScanState {
    request: Option<ScanRequest>,
    pub last: Option<ScanExecution>,
    pub triggers: Vec<ScanTrigger>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "Type")]
pub enum ScanTrigger {
    IntervalTrigger {
        #[serde(rename = "IntervalTicks")]
        ticks: u64,
    },
    DailyTrigger {
        #[serde(rename = "TimeOfDayTicks")]
        ticks: u64,
    },
    WeeklyTrigger {
        #[serde(rename = "DayOfWeek")]
        weekday: ScanWeekday,
        #[serde(rename = "TimeOfDayTicks")]
        ticks: u64,
    },
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum ScanWeekday {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl ScanTrigger {
    pub fn valid(&self) -> bool {
        match self {
            Self::IntervalTrigger { ticks } => (10_000_000..=6_048_000_000_000).contains(ticks),
            Self::DailyTrigger { ticks } | Self::WeeklyTrigger { ticks, .. } => {
                *ticks < 864_000_000_000
            }
        }
    }

    fn delay(&self, now: &jiff::Zoned) -> Option<Duration> {
        use jiff::civil::Time;
        let (ticks, weekday) = match self {
            Self::IntervalTrigger { ticks } => return Some(Duration::from_nanos(ticks * 100)),
            Self::DailyTrigger { ticks } => (*ticks, None),
            Self::WeeklyTrigger { ticks, weekday } => (*ticks, Some(*weekday as i8)),
        };
        let time = Time::MIN
            .checked_add(Duration::from_nanos(ticks * 100))
            .ok()?;
        for days in 0..=7 {
            let date = now.date().checked_add(jiff::Span::new().days(days)).ok()?;
            if weekday.is_none_or(|day| date.weekday().to_sunday_zero_offset() == day) {
                let due = date
                    .to_datetime(time)
                    .to_zoned(now.time_zone().clone())
                    .ok()?;
                if due > *now {
                    return Duration::try_from(due.timestamp().duration_since(now.timestamp()))
                        .ok();
                }
            }
        }
        None
    }
}

impl ScanState {
    pub fn running(&self) -> bool {
        self.request.is_some()
    }

    pub fn cancelling(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|request| request.stop.is_some())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ScanExecution {
    pub start: jiff::Timestamp,
    pub end: jiff::Timestamp,
    pub outcome: ScanOutcome,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum ScanOutcome {
    Completed,
    Failed(Vec<String>),
    Cancelled,
    Aborted,
}

impl ScanOutcome {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::Failed(_) => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Aborted => "Aborted",
        }
    }
}

#[derive(Default)]
struct ScanProgress {
    checked: Cell<usize>,
    ready: Cell<usize>,
}

#[derive(Clone, Copy)]
enum ScanStop {
    User,
    Shutdown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScanStart {
    Startup,
    Scheduled,
    Automatic,
    Refresh,
    LibraryAdded,
}

#[derive(Clone)]
struct ScanRequest {
    mode: ScanStart,
    cancel: CancellationToken,
    stop: Option<ScanStop>,
    follow_up: bool,
}

impl ScanRequest {
    fn new(mode: ScanStart) -> Self {
        Self {
            mode,
            cancel: CancellationToken::new(),
            stop: None,
            follow_up: false,
        }
    }
}

impl ScanState {
    fn request_start(&mut self, mode: ScanStart) -> bool {
        match (&mut self.request, mode) {
            (None, _) => {
                self.request = Some(ScanRequest::new(mode));
                true
            }
            (Some(request), ScanStart::Scheduled) if request.mode == ScanStart::Startup => {
                !std::mem::replace(&mut request.follow_up, true)
            }
            (Some(_), ScanStart::Startup | ScanStart::Scheduled | ScanStart::Automatic) => false,
            (Some(request), ScanStart::Refresh) => {
                let queued = !std::mem::replace(&mut request.follow_up, true);
                self.request_stop(ScanStop::User) || queued
            }
            (Some(request), ScanStart::LibraryAdded) => {
                !std::mem::replace(&mut request.follow_up, true)
            }
        }
    }

    fn request_stop(&mut self, reason: ScanStop) -> bool {
        let Some(request) = self
            .request
            .as_mut()
            .filter(|request| request.stop.is_none())
        else {
            return false;
        };
        request.stop = Some(reason);
        request.cancel.cancel();
        true
    }
}

pub enum RefreshError {
    Busy,
    Missing,
}

#[derive(Debug)]
pub enum IdentifyError {
    Disabled,
    Missing,
    UnknownId,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for IdentifyError {
    fn from(value: anyhow::Error) -> Self {
        Self::Failed(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ItemRefreshMode {
    Scan,
    Missing,
    Replace { metadata: bool, images: bool },
}

impl ItemRefreshMode {
    fn lookup(self) -> Lookup {
        match self {
            Self::Scan => Lookup::Refresh,
            Self::Missing => Lookup::Missing,
            Self::Replace { metadata, images } => Lookup::Replace { metadata, images },
        }
    }

    fn library_lookup(self) -> Lookup {
        match self {
            Self::Scan => Lookup::Due,
            other => other.lookup(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ItemRefreshJob {
    Video(String, ItemRefreshMode),
    Series(String, ItemRefreshMode),
    Library(String, ItemRefreshMode),
}

#[derive(Default)]
struct ItemRefreshes {
    pending: BTreeSet<ItemRefreshJob>,
    active_library: bool,
}

enum LibraryEdit {
    SettingsSaved { providers_changed: bool },
    PathsChanged,
}

impl CatalogState {
    pub fn new(
        catalog: Catalog,
        store: Arc<Store>,
        remux: Option<Arc<Remux>>,
        tmdb: Option<Tmdb>,
        series_metadata: SeriesMetadata,
    ) -> Self {
        let last = store.last_library_scan().unwrap_or_else(|error| {
            report::warn(
                format_args!("Could not load library scan result"),
                format_args!("{error:#}"),
            );
            None
        });
        let triggers = store.library_scan_triggers().unwrap_or_else(|error| {
            report::warn(
                format_args!("Could not load library scan triggers"),
                format_args!("{error:#}"),
            );
            Vec::new()
        });
        Self {
            current: RwLock::new(Arc::new(catalog)),
            changes: LibraryNotifications::new(),
            refreshes: Arc::new(tokio::sync::Semaphore::new(METADATA_WORKERS as usize)),
            item_refreshes: tokio::sync::watch::Sender::new(ItemRefreshes::default()),
            store,
            remux,
            tmdb,
            series_metadata,
            scan: tokio::sync::watch::Sender::new(ScanState {
                request: None,
                last,
                triggers,
            }),
            monitor: monitor::LibraryMonitor::default(),
            shutdown: CancellationToken::new(),
            scan_issues: Mutex::default(),
        }
    }

    pub fn snapshot(&self) -> Arc<Catalog> {
        self.current.read().expect("published catalogue").clone()
    }

    pub(crate) fn stage_backup(&self, database: &Path, staging: &Path) -> Result<()> {
        // Owned asset changes hold the write lock through publication and cleanup.
        let _catalogue = self.current.read().expect("published catalogue");
        self.store.snapshot_database(database)?;
        crate::backup::stage_managed_files(database, self.store.data_directory(), staging)
    }

    pub fn attention(&self, access: &crate::store::LibraryAccess) -> Vec<Value> {
        let catalog = self.snapshot();
        let scan = self.scan_issues.lock().expect("scan issues");
        let mut issues: Vec<_> = scan
            .iter()
            .filter_map(|(path, issue)| {
                let library = catalog.items.get(&issue.library)?;
                if !access.allows(&issue.library)
                    || !library
                        .locations()
                        .iter()
                        .any(|root| root.path == issue.root)
                {
                    return None;
                }
                let item = issue.item.as_ref().and_then(|id| catalog.items.get(id));
                Some(json!({
                    "Name": item.map(|item| Cow::Borrowed(item.display_name()))
                        .or_else(|| path.file_name().map(|name| name.to_string_lossy())),
                    "Library": library.display_name(),
                    "RetryId": item.map_or(&issue.library, |item| &item.id),
                    "IdentifyId": item.filter(|item| item.can_identify()).map(|item| &item.id),
                    "Reason": issue.reason,
                }))
            })
            .take(128)
            .collect();
        drop(scan);
        issues.extend(
            catalog
                .items
                .values()
                .filter_map(|item| {
                    let library = catalog.library_of(item);
                    if !access.allows(&library.id) {
                        return None;
                    }
                    let reason = item.online.match_note?.reason();
                    Some(json!({
                        "Name": item.display_name(), "Library": library.display_name(), "RetryId":
                            if matches!(item.kind, Kind::Series) { &library.id } else { &item.id },
                        "IdentifyId": item.can_identify().then_some(&item.id), "Reason": reason,
                    }))
                })
                .take(256),
        );
        issues
    }

    fn record_scan_issue(
        &self,
        path: &Path,
        root: &Path,
        library: &str,
        id: Option<&str>,
        reason: &'static str,
    ) {
        let mut issues = self.scan_issues.lock().expect("scan issues");
        if issues.len() < 512 || issues.contains_key(path) {
            issues.insert(
                path.to_owned(),
                ScanIssue {
                    library: library.to_owned(),
                    item: id.map(str::to_owned),
                    root: root.to_owned(),
                    reason,
                },
            );
        }
    }

    fn clear_scan_issue(&self, path: &Path) {
        self.scan_issues.lock().expect("scan issues").remove(path);
    }

    pub async fn set_uploaded_art(
        &self,
        id: &str,
        kind: UploadedImageKind,
        upload: Option<(Vec<u8>, &str)>,
    ) -> Result<bool> {
        let _slot = self
            .refreshes
            .acquire()
            .await
            .context("artwork service stopped")?;
        let mut current = self.current.write().expect("published catalogue");
        ensure!(!self.shutdown.is_cancelled(), "artwork editing stopped");
        let Some(previous) = current.items.get(id).filter(|item| item.can_identify()) else {
            return Ok(false);
        };
        current.library_root(previous).verify()?;
        let root = &self.store.artwork;
        if root.exists() {
            ensure!(
                root.canonicalize()? == *root,
                "artwork directory points outside the data directory"
            );
        }
        let staged = if let Some((bytes, ext)) = upload {
            fs::create_dir_all(root)?;
            ensure!(
                root.canonicalize()? == *root,
                "artwork directory points outside the data directory"
            );
            let mut temporary = tempfile::Builder::new()
                .prefix(kind.filename_prefix())
                .suffix(ext)
                .tempfile_in(root)?;
            temporary.write_all(&bytes)?;
            let prepared =
                Artwork::read_cached(id, temporary.path(), root)?.context("read uploaded image")?;
            Some((temporary, prepared))
        } else {
            None
        };
        let old = previous
            .uploaded_art(kind)
            .filter(|art| art.path.parent() == Some(root))
            .map(|art| art.path.clone());
        if staged.is_none() && old.is_none() {
            return Ok(false);
        }
        let mut next = previous.as_ref().clone();
        *next.uploaded_art_slot(kind) = staged.as_ref().map(|(_, art)| art.clone());
        let library = current.library_of(previous);
        let payload = serde_json::to_vec(&next)?;
        if let Some((temporary, _)) = staged {
            let (file, path) = temporary.keep()?;
            drop(file);
            if let Err(error) = self
                .store
                .checkpoint_catalogue(&library.id, &[(id, payload)])
            {
                let _ = fs::remove_file(path);
                return Err(error);
            }
        } else {
            self.store
                .checkpoint_catalogue(&library.id, &[(id, payload)])?;
        }
        let next = Arc::new(next);
        Arc::make_mut(&mut current)
            .items
            .insert(id.to_owned(), next.clone());
        self.changes.record(&current, [Published::Updated(&next)]);
        if let Some(old) = old
            && let Err(error) = fs::remove_file(old)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            report::warn(
                format_args!("Could not remove replaced artwork item={id}"),
                format_args!("{error:#}"),
            );
        }
        Ok(true)
    }

    pub fn provider_available(&self, provider: Provider) -> bool {
        match provider {
            Provider::Tmdb => self.tmdb.is_some(),
            _ => self.series_metadata.remote(provider).is_some(),
        }
    }

    async fn series_fields(
        &self,
        item: &Item,
        folder_name: &str,
        order: &[Provider],
        metadata: Option<&Pass<'_>>,
        lookup: Lookup,
        cancel: &CancellationToken,
    ) -> Online {
        let saved = item.online_identity();
        if lookup.defer_automatic(item)
            || lookup == Lookup::Cached && item.online.external.is_some()
        {
            return item.online.clone();
        }
        let pinned = item.identified_series.or_else(|| {
            item.identified_tmdb.map(|id| ProviderId {
                provider: Provider::Tmdb,
                id,
            })
        });
        let keep_identity = matches!(
            lookup,
            Lookup::Missing
                | Lookup::Replace {
                    metadata: false,
                    ..
                }
        );
        let fixed =
            pinned.or_else(|| saved.filter(|id| keep_identity && order.contains(&id.provider)));
        let mut previous = item.online.clone();
        let (name, year) = series_metadata::series_name(folder_name);
        let year = item.year.or(year);
        let mut checked = false;
        let mut provider_failed = false;
        for &provider in order
            .iter()
            .filter(|&&provider| fixed.is_none_or(|id| id.provider == provider))
        {
            if provider == Provider::Tmdb {
                if let Some(metadata) = metadata {
                    let query = if order == [Provider::Tmdb] {
                        folder_name.to_owned()
                    } else if let Some(year) = year {
                        format!("{name} ({year})")
                    } else {
                        name.clone()
                    };
                    let catalog = self.snapshot();
                    let incoming = metadata
                        .series(
                            item,
                            tmdb::SeriesSource {
                                folder: &query,
                                episode_ends: catalog.numbered_season_ends(&item.id),
                                episode_label: catalog.series_episode_label(&item.id),
                            },
                        )
                        .await;
                    if incoming.id.is_some() || order == [Provider::Tmdb] && saved.is_none() {
                        return incoming;
                    }
                    provider_failed |= lookup != Lookup::Cached && !metadata.network_allowed();
                    previous.match_note = incoming.match_note.or(previous.match_note);
                    if !provider_failed {
                        previous.checked_at = incoming.checked_at.or(previous.checked_at);
                    }
                }
                continue;
            }
            if lookup == Lookup::Cached || cancel.is_cancelled() {
                continue;
            }
            let Some(remote) = self.series_metadata.remote(provider) else {
                continue;
            };
            let known = fixed.or(saved).filter(|id| id.provider == provider);
            if known == saved
                && saved.is_some_and(|id| id.provider == provider)
                && (lookup == Lookup::Missing && series_metadata::complete(item)
                    || lookup == Lookup::Due && series_metadata::recent(item))
            {
                return previous;
            }
            let use_cache = lookup == Lookup::Due || lookup.automatic();
            let result = if let Some(id) = known {
                remote.by_id(id.id, use_cache, cancel).await
            } else {
                remote
                    .search(&name, use_cache, cancel)
                    .await
                    .map(|titles| series_metadata::match_title(titles, &name, year))
            };
            match result {
                Ok(Some(title)) => return remote.fields(item, title, lookup, cancel).await,
                Ok(None) => checked = true,
                Err(error) if !cancel.is_cancelled() => {
                    provider_failed = true;
                    eprintln!(
                        "WARN {} lookup failed item={}: {error:#}",
                        provider.name(),
                        item.id
                    );
                    // Keep a verified match when its provider is temporarily unavailable.
                    if known == saved && known.is_some() {
                        return previous;
                    }
                }
                Err(_) => return previous,
            }
        }
        if lookup != Lookup::Cached && checked && !provider_failed {
            previous.checked_at = Some(jiff::Timestamp::now());
        }
        previous
    }

    async fn external_episode(
        &self,
        series: &Item,
        settings: &LibraryMetadata,
        item: &Item,
        season: u16,
        lookup: Lookup,
        shared_season: bool,
        cancel: &CancellationToken,
    ) -> Option<Online> {
        let number = item.kind.index()?;
        let identity = series
            .online
            .external
            .filter(|_| settings.enabled(MetadataKind::Episode, Provider::Tvdb));
        let joined = identity
            .filter(|identity| {
                identity.provider == Provider::AniList
                    && settings.enabled(MetadataKind::Series, Provider::AniList)
            })
            .and_then(|identity| {
                self.series_metadata.mapped_episode(
                    identity.id,
                    season,
                    number,
                    item.absolute_episode,
                )
            });
        let direct = identity
            .filter(|identity| identity.provider == Provider::Tvdb)
            .map(|identity| anime_episodes::TvdbEpisodePosition {
                series: identity.id,
                season,
                number,
            });
        let changed = item.online.joined_episode != joined;
        let item = if changed {
            let mut reset = item.clone();
            reset.online = Online::default();
            Cow::Owned(reset)
        } else {
            Cow::Borrowed(item)
        };
        let reset = || changed.then(Online::default);
        let Some(position) = direct.or(joined) else {
            return reset();
        };
        let Some(remote) = self.series_metadata.remote(Provider::Tvdb) else {
            return reset();
        };
        if lookup.defer_automatic(&item) {
            return reset();
        }
        match remote
            .episode(
                &item,
                position,
                direct.is_some() && item.absolute_episode,
                lookup,
                shared_season,
                cancel,
            )
            .await
        {
            Ok(Some(mut fields)) => {
                fields.joined_episode = joined;
                Some(fields)
            }
            Ok(None) => reset(),
            Err(error) => {
                if !cancel.is_cancelled() {
                    eprintln!(
                        "WARN TheTVDB episode lookup failed item={}: {error:#}",
                        item.id
                    );
                }
                reset()
            }
        }
    }

    pub fn identification_providers(&self, item: &Item) -> Result<Vec<Provider>> {
        let catalog = self.snapshot();
        let settings = self.store.library_metadata(&catalog.library_of(item).id)?;
        let providers = if matches!(item.kind, Kind::Series) {
            settings.series_order()
        } else {
            [Provider::Tmdb]
                .into_iter()
                .filter(|&provider| settings.enabled(MetadataKind::Movie, provider))
                .collect()
        };
        Ok(providers
            .into_iter()
            .filter(|&provider| self.provider_available(provider))
            .collect())
    }

    pub async fn search_identification(
        &self,
        kind: Library,
        item: Option<&Item>,
        name: &str,
        year: Option<u16>,
        identity: Option<ProviderId>,
    ) -> Result<Vec<Value>, IdentifyError> {
        let _slot = self
            .refreshes
            .acquire()
            .await
            .context("lookup service stopped")?;
        let order = match item {
            Some(item) => self.identification_providers(item)?,
            None => vec![Provider::Tmdb],
        };
        let mut previews = Vec::new();
        let mut available = false;
        for provider in order
            .into_iter()
            .filter(|&provider| identity.is_none_or(|id| id.provider == provider))
        {
            let id = identity.map(|id| id.id);
            if provider == Provider::Tmdb {
                if let Some(tmdb) = &self.tmdb {
                    available = true;
                    previews.extend(
                        tmdb.pass(Lookup::Refresh, &self.shutdown)
                            .preview(kind, name, year, id)
                            .await?,
                    );
                }
            } else if kind == Library::Shows
                && let Some(remote) = self.series_metadata.remote(provider)
            {
                available = true;
                let titles = match id {
                    Some(id) => remote
                        .by_id(id, false, &self.shutdown)
                        .await?
                        .into_iter()
                        .collect(),
                    None => remote.search(name, true, &self.shutdown).await?,
                };
                previews.extend(titles.iter().map(|title| title.preview(remote)));
            }
        }
        if !available {
            return Err(IdentifyError::Disabled);
        }
        Ok(previews)
    }

    pub async fn apply_identification(
        &self,
        id: &str,
        identity: ProviderId,
        replace_images: bool,
    ) -> Result<(), IdentifyError> {
        let snapshot = self.snapshot();
        let item = snapshot.items.get(id).ok_or(IdentifyError::Missing)?;
        let slots = if matches!(item.kind, Kind::Series) {
            METADATA_WORKERS
        } else {
            1
        };
        let _slot = self
            .refreshes
            .acquire_many(slots)
            .await
            .context("lookup service stopped")?;
        let catalog = self.snapshot();
        let item = catalog
            .items
            .get(id)
            .filter(|item| item.can_identify())
            .ok_or(IdentifyError::Missing)?;
        if !self
            .identification_providers(item)?
            .contains(&identity.provider)
        {
            return Err(IdentifyError::Disabled);
        }
        let lookup = Lookup::Replace {
            metadata: true,
            images: replace_images,
        };
        let _provider = if identity.provider == Provider::Tmdb {
            Some(
                self.tmdb
                    .as_ref()
                    .ok_or(IdentifyError::Disabled)?
                    .refresh
                    .lock()
                    .await,
            )
        } else {
            None
        };
        let incoming = if identity.provider == Provider::Tmdb {
            let provider = self.tmdb.as_ref().ok_or(IdentifyError::Disabled)?;
            let kind = if matches!(item.kind, Kind::Series) {
                "tv"
            } else {
                "movie"
            };
            provider
                .pass(lookup, &self.shutdown)
                .identify(item, kind, identity.id)
                .await?
                .ok_or(IdentifyError::UnknownId)?
        } else {
            if !matches!(item.kind, Kind::Series) {
                return Err(IdentifyError::Missing);
            }
            let remote = self
                .series_metadata
                .remote(identity.provider)
                .ok_or(IdentifyError::Disabled)?;
            let title = remote
                .by_id(identity.id, false, &self.shutdown)
                .await?
                .ok_or(IdentifyError::UnknownId)?;
            remote.fields(item, title, lookup, &self.shutdown).await
        };
        let mut updated = item.as_ref().clone();
        updated.identified_tmdb = (identity.provider == Provider::Tmdb).then_some(identity.id);
        updated.identified_series = (identity.provider != Provider::Tmdb).then_some(identity);
        updated.online = incoming;
        self.publish_metadata(updated)?;
        Ok(())
    }

    fn publish_metadata(&self, mut updated: Item) -> Result<bool> {
        let mut current = self.current.write().expect("published catalogue");
        ensure!(!self.shutdown.is_cancelled(), "metadata refresh cancelled");
        let previous = current.items.get(&updated.id).context("item was removed")?;
        let library = current.library_of(previous).id.clone();
        current.library_root(previous).verify()?;
        // A concurrent manual edit is independent of a provider lookup.
        updated.manual_text.clone_from(&previous.manual_text);
        updated
            .uploaded_primary
            .clone_from(&previous.uploaded_primary);
        updated
            .uploaded_backdrop
            .clone_from(&previous.uploaded_backdrop);
        updated
            .managed_subtitles
            .clone_from(&previous.managed_subtitles);
        updated.next_managed_subtitle = previous.next_managed_subtitle;
        let changed = !previous.same_metadata(&updated);
        let replaced_series = matches!(updated.kind, Kind::Series)
            && previous.online_identity() != updated.online_identity();
        let series = updated.id.clone();
        let mut updates = vec![Arc::new(updated)];
        if replaced_series {
            for child in current.children(&series).chain(current.episodes(previous)) {
                if child.online_identity().is_some() || child.online.joined_episode.is_some() {
                    let mut child = child.clone();
                    child.online = Online::default();
                    updates.push(Arc::new(child));
                }
            }
        }
        let rows = updates
            .iter()
            .map(|item| Ok((item.id.as_str(), serde_json::to_vec(item)?)))
            .collect::<Result<Vec<_>>>()?;
        self.store.checkpoint_catalogue(&library, &rows)?;
        let published = Arc::make_mut(&mut current);
        for item in &updates {
            published.items.insert(item.id.clone(), item.clone());
        }
        if changed || updates.len() > 1 {
            self.changes.record(
                &current,
                updates.iter().map(|item| Published::Updated(item)),
            );
        }
        Ok(changed)
    }

    pub async fn edit_item_text(
        &self,
        id: &str,
        title: Option<String>,
        overview: Option<String>,
    ) -> Result<bool> {
        let _slot = self
            .refreshes
            .acquire()
            .await
            .context("metadata editing stopped")?;
        let mut current = self.current.write().expect("published catalogue");
        ensure!(!self.shutdown.is_cancelled(), "metadata editing stopped");
        let Some(previous) = current.items.get(id).filter(|item| item.can_identify()) else {
            return Ok(false);
        };
        current.library_root(previous).verify()?;
        let mut updated = (**previous).clone();
        if let Some(title) = title.filter(|title| title != previous.display_name()) {
            updated.manual_text.title = Some(title);
        }
        if let Some(overview) =
            overview.filter(|text| text.is_empty() || Some(text.as_str()) != previous.overview())
        {
            updated.manual_text.overview = Some(overview);
        }
        if updated.manual_text != previous.manual_text {
            let library = current.library_of(previous);
            self.store
                .checkpoint_catalogue(&library.id, &[(id, serde_json::to_vec(&updated)?)])?;
            let updated = Arc::new(updated);
            Arc::make_mut(&mut current)
                .items
                .insert(id.to_owned(), updated.clone());
            self.changes
                .record(&current, [Published::Updated(&updated)]);
        }
        Ok(true)
    }

    fn publish_verified(
        &self,
        library: &str,
        root: &LibraryRoot,
        cancel: &CancellationToken,
        branch: &[Arc<Item>],
    ) -> Result<bool> {
        let leaf = branch.last().expect("publish a verified item");
        let video = leaf.video().expect("item has media descriptors");
        let file = video.source.file().expect("scan a file");
        // A new entry can become visible once its descriptors are ready. Stop and
        // publication use the same gate, including the final file version check.
        let _scan = self.scan.borrow();
        ensure!(!cancel.is_cancelled(), "library scan cancelled");
        root.verify()?;
        if !Source::open(&file.path).is_ok_and(|source| video.accepts_snapshot(&source)) {
            report::warn(
                format_args!("Skipping new item changed during indexing item={}", leaf.id),
                format_args!("{}", file.path.display()),
            );
            return Ok(false);
        }
        let mut current = self.current.write().expect("published catalogue");
        let parent_changed = branch.first().is_some_and(|parent| {
            matches!(parent.kind, Kind::Series)
                && current.items.get(&parent.id).is_some_and(|published| {
                    published.online_identity() != parent.online_identity()
                })
        });
        let additions: Vec<_> = branch
            .iter()
            .filter(|item| !current.items.contains_key(&item.id))
            .map(|item| {
                if parent_changed && item.online_identity().is_some() {
                    // The full scan will publish the new parent and provider fields together.
                    let mut item = item.as_ref().clone();
                    item.online = Online::default();
                    Arc::new(item)
                } else {
                    item.clone()
                }
            })
            .collect();
        durable::checkpoint(
            &self.store,
            library,
            std::iter::once(current.items[library].as_ref())
                .chain(additions.iter().map(|item| item.as_ref())),
        );
        for item in &additions {
            Arc::make_mut(&mut current).insert(item.clone());
        }
        self.changes.record(
            &current,
            additions.iter().map(|item| Published::Added(item)),
        );
        Ok(true)
    }

    fn publish_catalogue(&self, next: Catalog, mut current: RwLockWriteGuard<'_, Arc<Catalog>>) {
        let next = Arc::new(next);
        let previous = std::mem::replace(&mut *current, next.clone());
        let updates = next
            .items
            .values()
            .filter_map(|item| match previous.items.get(&item.id) {
                None => Some(Published::Added(item)),
                Some(old) if !Arc::ptr_eq(old, item) && !item.same_metadata(old) => {
                    Some(Published::Updated(item))
                }
                _ => None,
            });
        let removals = previous.items.values().filter_map(|item| {
            (!next.items.contains_key(&item.id)).then_some(Published::Removed(item))
        });
        self.changes.record(&next, updates);
        self.changes.record(&previous, removals);
    }

    pub fn add_library(
        &self,
        spec: LibrarySpec,
        options: &LibraryOptions,
    ) -> Result<(), LibraryError> {
        let mut current = self.current.write().expect("published catalogue");
        let mut view = current.library_view(&spec, &self.store.server_id, true, None)?;
        view.enable_realtime_monitor = options.enable_realtime_monitor.unwrap_or_default();
        self.store.add_library(&spec, Some((&view.id, options)))?;
        self.monitor
            .set_library(&view.id, view.monitored_locations());
        let view = Arc::new(view);
        Arc::make_mut(&mut current).insert(view.clone());
        self.changes.record(&current, [Published::Added(&view)]);
        Ok(())
    }

    pub fn change_library_options(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Vec<PathBuf>) -> Result<(), LibraryError>,
        options: &LibraryOptions,
    ) -> Result<bool, LibraryError> {
        let mut result = Ok(LibraryEdit::SettingsSaved {
            providers_changed: false,
        });
        // Use the same lock as scan publication, so a superseded startup pass
        // cannot publish after the new policy has been saved.
        self.scan.send_if_modified(|scan| {
            let startup = scan.request.as_ref().is_some_and(|job| job.mode == ScanStart::Startup);
            result = self.edit_library_options(id, edit, options, startup);
            if startup
                && matches!(result, Ok(LibraryEdit::SettingsSaved { providers_changed: true }))
                && scan.request_stop(ScanStop::User)
            {
                eprintln!("INFO Startup library scan cancelled after provider settings changed library_id={id}");
                return true;
            }
            false
        });
        Ok(matches!(result?, LibraryEdit::PathsChanged))
    }

    fn edit_library_options(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Vec<PathBuf>) -> Result<(), LibraryError>,
        options: &LibraryOptions,
        startup: bool,
    ) -> Result<LibraryEdit, LibraryError> {
        let mut current = self.current.write().expect("published catalogue");
        let view = current
            .items
            .get(id)
            .filter(|item| matches!(item.kind, Kind::Library(..)))
            .ok_or(LibraryError::Missing)?;
        let mut paths: Vec<_> = view
            .locations()
            .iter()
            .map(|root| root.path.clone())
            .collect();
        edit(&mut paths)?;
        let paths_changed = !view.locations().iter().map(|root| &root.path).eq(&paths);
        let monitor_enabled = options
            .enable_realtime_monitor
            .unwrap_or(view.enable_realtime_monitor);
        let monitor_changed = monitor_enabled != view.enable_realtime_monitor;
        let _slots = if !paths_changed && !monitor_changed && startup {
            None
        } else {
            Some(
                self.refreshes
                    .try_acquire_many(METADATA_WORKERS)
                    .map_err(|_| LibraryError::Busy)?,
            )
        };
        if !paths_changed {
            let metadata = &options.metadata;
            let providers_changed = if startup && !metadata.0.is_empty() {
                let previous = self.store.library_metadata(id)?;
                let mut updated = previous.clone();
                updated.0.extend(metadata.0.clone());
                metadata.0.keys().any(|&kind| {
                    let available = |&provider: &Provider| self.provider_available(provider);
                    !previous
                        .provider_order(kind)
                        .filter(available)
                        .eq(updated.provider_order(kind).filter(available))
                })
            } else {
                false
            };
            self.store
                .save_library_options(id, None, &BTreeSet::new(), options)?;
            if monitor_changed {
                let mut updated = (**view).clone();
                updated.enable_realtime_monitor = monitor_enabled;
                self.monitor.set_library(id, updated.monitored_locations());
                Arc::make_mut(&mut current)
                    .items
                    .insert(id.to_owned(), Arc::new(updated));
            }
            return Ok(LibraryEdit::SettingsSaved { providers_changed });
        }
        if paths.is_empty() || paths.len() > 32 {
            return Err(LibraryError::InvalidPath);
        }
        let mut locations = Vec::<LibraryRoot>::new();
        for requested in paths {
            let existing = view.locations().iter().find(|root| root.path == requested);
            let root = match existing {
                Some(root) => root.clone(),
                None => LibraryRoot::open(requested).map_err(|_| LibraryError::InvalidPath)?,
            };
            let other_roots = current
                .libraries()
                .filter(|library| library.id != id)
                .flat_map(|library| library.locations());
            if locations.iter().chain(other_roots).any(|other| {
                root.path.starts_with(&other.path) || other.path.starts_with(&root.path)
            }) {
                return Err(LibraryError::Duplicate);
            }
            locations.push(root);
        }
        let mut next = Catalog {
            live_ts: current.live_ts,
            ..Catalog::default()
        };
        let mut updated = view.as_ref().clone();
        updated.library_locations = Some(locations.clone());
        updated.enable_realtime_monitor = monitor_enabled;
        updated.primary = Artwork::find(&view.id, &locations[0].path, &["folder", "poster"]);
        let updated = Arc::new(updated);
        next.insert(updated.clone());
        for library in current.libraries().filter(|library| library.id != id) {
            current.copy_subtree(library, &mut next);
        }
        for child in current.children(id) {
            if locations
                .iter()
                .any(|root| root.path == current.root(child))
            {
                current.copy_subtree(&current.items[&child.id], &mut next);
            }
        }
        let removed = current
            .items
            .keys()
            .filter(|id| !next.items.contains_key(*id))
            .cloned()
            .collect();
        self.store
            .save_library_options(id, Some(&locations), &removed, options)?;
        self.monitor.set_library(id, updated.monitored_locations());
        if let Some(remux) = &self.remux {
            remux.stop_items(&removed);
        }
        self.publish_catalogue(next, current);
        Ok(LibraryEdit::PathsChanged)
    }

    pub fn remove_library(&self, name: &str) -> Result<(), LibraryError> {
        let _slots = self
            .refreshes
            .try_acquire_many(METADATA_WORKERS)
            .map_err(|_| LibraryError::Busy)?;
        let current = self.current.write().expect("published catalogue");
        let view = current
            .libraries()
            .find(|view| view.name.eq_ignore_ascii_case(name))
            .ok_or(LibraryError::Missing)?;
        let mut next = Catalog {
            live_ts: current.live_ts,
            ..Catalog::default()
        };
        for library in current.libraries().filter(|library| library.id != view.id) {
            current.copy_subtree(library, &mut next);
        }
        if !self.store.remove_library(&view.name, &view.id)? {
            return Err(LibraryError::StartupRoot);
        }
        self.monitor.set_library(&view.id, &[]);
        if let Some(remux) = &self.remux {
            remux.stop_library(&view.id);
        }
        self.publish_catalogue(next, current);
        Ok(())
    }

    pub fn queue_item_refresh(
        self: &Arc<Self>,
        id: &str,
        mode: ItemRefreshMode,
    ) -> Result<(), RefreshError> {
        let item = self
            .snapshot()
            .items
            .get(id)
            .cloned()
            .ok_or(RefreshError::Missing)?;
        if item
            .video()
            .is_some_and(|video| video.source.file().is_none())
        {
            return Ok(());
        }
        let id = item.id.clone();
        let library = matches!(item.kind, Kind::Library(..));
        let series = matches!(item.kind, Kind::Series);
        let job = match item.kind {
            Kind::Library(..) => ItemRefreshJob::Library(id.clone(), mode),
            Kind::Series => ItemRefreshJob::Series(id.clone(), mode),
            _ => ItemRefreshJob::Video(id.clone(), mode),
        };
        let mut outcome = Ok(());
        if !self.item_refreshes.send_if_modified(|jobs| {
            if jobs.pending.contains(&job) {
                return false;
            }
            if self.shutdown.is_cancelled()
                || jobs.pending.len() + usize::from(jobs.active_library)
                    >= MAX_PENDING_ITEM_REFRESHES
            {
                outcome = Err(RefreshError::Busy);
                return false;
            }
            jobs.pending.insert(job.clone())
        }) {
            if outcome.is_ok() {
                eprintln!("INFO Item refresh coalesced item={id} mode={mode:?}");
            } else {
                eprintln!(
                    "WARN Item refresh rejected item={id} mode={mode:?} reason=queue-unavailable"
                );
            }
            return outcome;
        }
        eprintln!("INFO Item refresh queued item={id} mode={mode:?}");
        let owner = self.clone();
        tokio::spawn(async move {
            let slots = if library || series {
                METADATA_WORKERS
            } else {
                1
            };
            let started = if let Ok(_slots) = owner.refreshes.acquire_many(slots).await {
                if library {
                    // Keep a later request able to cover changes since this pass started.
                    owner.item_refreshes.send_modify(|jobs| {
                        jobs.pending.remove(&job);
                        jobs.active_library = true;
                    });
                }
                let catalog = owner.snapshot();
                if let Some(item) = catalog.items.get(&id) {
                    let provider = if owner.tmdb.is_some() || owner.series_metadata.available() {
                        "online"
                    } else {
                        "disabled"
                    };
                    eprintln!(
                        "INFO Item refresh started item={id} mode={mode:?} provider={provider}"
                    );
                    let result = if library {
                        owner
                            .refresh_library(catalog.clone(), &id, mode.library_lookup())
                            .await
                            .map(|_| "completed")
                    } else if series {
                        owner
                            .refresh_series(&catalog, item, mode)
                            .await
                            .map(|changed| if changed { "updated" } else { "unchanged" })
                    } else {
                        owner
                            .refresh_item(item, catalog.library_root(item), mode)
                            .await
                            .map(|changed| if changed { "updated" } else { "unchanged" })
                    };
                    match result {
                        Ok(status) => {
                            eprintln!("INFO Item refresh finished item={id} result={status}")
                        }
                        Err(error) if !owner.shutdown.is_cancelled() => report::warn(
                            format_args!("Media refresh failed item={id}"),
                            format_args!("{error:#}"),
                        ),
                        Err(_) => eprintln!("INFO Item refresh cancelled item={id}"),
                    }
                } else {
                    eprintln!("INFO Item refresh skipped item={id} reason=removed");
                }
                if library {
                    owner
                        .item_refreshes
                        .send_modify(|jobs| jobs.active_library = false);
                }
                true
            } else {
                eprintln!("INFO Item refresh cancelled item={id}");
                false
            };
            // A started library job may already have an identical follow-up queued.
            if !library || !started {
                owner.item_refreshes.send_modify(|jobs| {
                    jobs.pending.remove(&job);
                });
            }
        });
        Ok(())
    }

    async fn refresh_series(
        &self,
        catalog: &Catalog,
        item: &Item,
        mode: ItemRefreshMode,
    ) -> Result<bool> {
        let root = catalog.library_root(item);
        root.verify()?;
        let media = catalog
            .episodes(item)
            .find_map(|episode| episode.video()?.source.file().cloned())
            .context("series has no indexed media")?;
        let folder = media
            .path
            .strip_prefix(&root.path)?
            .components()
            .next()
            .context("series has no directory")?
            .as_os_str();
        let directory = root.path.join(folder);
        ensure!(
            directory.canonicalize()? == directory && directory.is_dir(),
            "series directory changed"
        );
        let lookup = mode.lookup();
        let settings = self.store.library_metadata(&catalog.library_of(item).id)?;
        let tmdb = self
            .tmdb
            .as_ref()
            .map(|provider| provider.pass(lookup, &self.shutdown));
        let fields = self
            .series_fields(
                item,
                &folder.to_string_lossy(),
                &settings.series_order(),
                tmdb.as_ref(),
                lookup,
                &self.shutdown,
            )
            .await;
        let mut updated = item.clone();
        updated.online = fields;
        self.publish_metadata(updated)
    }

    async fn refresh_library(
        self: &Arc<Self>,
        previous: Arc<Catalog>,
        id: &str,
        lookup: Lookup,
    ) -> Result<()> {
        let owner = self.clone();
        let target = id.to_owned();
        let runtime = tokio::runtime::Handle::current();
        let (mut next, rows) = tokio::task::spawn_blocking(move || {
            let next = runtime.block_on(previous.rescan(
                &owner,
                &owner.shutdown,
                lookup,
                Some(&target),
            ))?;
            let rows = next.encode_catalogue();
            Ok::<_, anyhow::Error>((next, rows))
        })
        .await??;
        // Stop shares this lock with progressive and final publication.
        let _scan = self.scan.borrow();
        ensure!(!self.shutdown.is_cancelled(), "library refresh cancelled");
        let current = self.current.write().expect("published catalogue");
        if let Err(error) =
            rows.and_then(|rows| self.store.replace_catalogue(&rows, &next.version_aliases()))
        {
            report::warn(
                format_args!("Could not save reconciled catalogue library_id={id}"),
                format_args!("{error:#}"),
            );
        }
        next.live_ts = current.live_ts;
        for view in current.libraries().filter(|view| view.id != id) {
            current.copy_subtree(view, &mut next);
        }
        self.publish_catalogue(next, current);
        Ok(())
    }

    async fn refresh_item(
        &self,
        item: &Item,
        location: &LibraryRoot,
        mode: ItemRefreshMode,
    ) -> Result<bool> {
        location.verify()?;
        let root = &location.path;
        let last = item.video().context("item has no video")?;
        let source = Source::open(&last.source.file().context("refresh a local file")?.path)?;
        let video = if let Some(video) = last.reuse(&source, &self.shutdown).await? {
            video
        } else {
            Arc::new(
                Video::probe(
                    source,
                    &last.container,
                    &self.shutdown,
                    self.remux.as_deref(),
                )
                .await?,
            )
        };
        let path = &video.source.file().expect("refresh a local file").path;
        let name = matches!(item.kind, Kind::Movie(_)).then(|| MovieName::read(root, path));
        let sidecar = name
            .as_ref()
            .and_then(|_| MovieNfo::read(root, path, &item.id));
        let year = sidecar
            .as_ref()
            .and_then(|sidecar| sidecar.metadata.year)
            .or_else(|| name.as_ref().and_then(|name| name.year))
            .or(item.year);
        // Explicit item refreshes can share one remote season record. Keep
        // their cache writes and catalogue publication in lookup order.
        let _provider_refresh = if let Some(provider) = &self.tmdb {
            tokio::select! {
                _ = self.shutdown.cancelled() => anyhow::bail!("media refresh cancelled"),
                lock = provider.refresh.lock() => Some(lock),
            }
        } else {
            None
        };
        let lookup = mode.lookup();
        let catalog = self.snapshot();
        let settings = self.store.library_metadata(&catalog.library_of(item).id)?;
        let pass = self
            .tmdb
            .as_ref()
            .map(|provider| provider.pass(lookup, &self.shutdown));
        let online = match item.kind {
            Kind::Movie(_) => {
                if let Some(pass) = &pass
                    && settings.enabled(MetadataKind::Movie, Provider::Tmdb)
                {
                    let mut current_artwork = item.clone();
                    if let Ok(primary) = Artwork::movie_primary(&item.id, path) {
                        current_artwork.primary = primary;
                    }
                    if let Ok(backdrops) =
                        Artwork::movie_backdrops(&item.id, root, path, &item.backdrops)
                    {
                        current_artwork.backdrops = backdrops;
                    }
                    current_artwork.year = year;
                    current_artwork.kind = Kind::Movie(video.clone());
                    Some(
                        pass.movie(&current_artwork, name.as_ref().expect("indexed movie name"))
                            .await,
                    )
                } else {
                    None
                }
            }
            Kind::Episode(..) => {
                let season = catalog.parent(item).context("episode has no season")?;
                let series = catalog.parent(season).context("episode has no series")?;
                let number = season.kind.index().context("episode season has no index")?;
                if series.online.external.is_some() {
                    self.external_episode(
                        series,
                        &settings,
                        item,
                        number,
                        lookup,
                        false,
                        &self.shutdown,
                    )
                    .await
                } else if let (Some(pass), Some(series_id)) = (&pass, series.online.id)
                    && settings.enabled(MetadataKind::Episode, Provider::Tmdb)
                    && !item.absolute_episode
                    && item.kind.index().is_some()
                    && !pass.complete(item)
                    && let Some(season) = pass.season(series_id, number).await
                {
                    Some(pass.episode(item, &season).await)
                } else {
                    None
                }
            }
            _ => unreachable!("refresh an indexed video"),
        };

        let media_segments = segments::read(&video, &item.id);
        let mut current = self.current.write().expect("published catalogue");
        // A scan waits for this refresh. Other refreshes can finish first, so
        // recheck the inputs and apply the patch to the latest published item.
        ensure!(
            video.accepts_snapshot(&Source::open(path)?),
            "{} changed during media refresh",
            path.display()
        );
        ensure!(!self.shutdown.is_cancelled(), "media refresh cancelled");
        location.verify()?;
        let previous = current.items.get(&item.id).context("item was removed")?;
        let mut updated = (**previous).clone();
        match &mut updated.kind {
            Kind::Movie(current) | Kind::Episode(_, current) => *current = video.clone(),
            _ => unreachable!("refresh an indexed video"),
        }
        updated.segments = media_segments;
        if let Some(error) = sidecar
            .as_ref()
            .and_then(|sidecar| sidecar.verify(root, path).err())
        {
            report::warn(
                format_args!("Movie NFO for item={} was rejected", item.id),
                format_args!("{error:#}"),
            );
        } else {
            if let Some(online) = online.filter(|online| {
                online.id.is_some()
                    || online.external.is_some()
                    || online.match_note.is_some()
                    || online.joined_episode.is_some()
                    || updated.online.joined_episode.is_some()
            }) {
                updated.online = online;
            }
            if let Some(name) = name {
                if !updated.local_title {
                    updated.name = name.file_title;
                }
                updated.year = year;
            }
            if let Some(sidecar) = sidecar {
                updated.browse.include(&sidecar.metadata.browse());
                if let Some(title) = sidecar.metadata.title {
                    updated.name = title;
                    updated.local_title = true;
                }
                if let Some(plot) = sidecar.metadata.plot {
                    updated.overview = Some(plot);
                }
            }
        }
        updated.discover_subtitles(path, Some(previous));
        let mut notify = !updated.same_metadata(previous);
        if matches!(updated.kind, Kind::Movie(_)) {
            match Artwork::movie_primary(&item.id, path) {
                Ok(primary) => {
                    // An updated tag for the same local image path is visible
                    // on fresh item reads. Registration changes notify viewers.
                    notify |= updated.uploaded_primary.is_none()
                        && primary.as_ref().map(|artwork| &artwork.path)
                            != previous.primary.as_ref().map(|artwork| &artwork.path);
                    updated.primary = primary;
                }
                Err(error) => report::warn(
                    format_args!("Movie poster for item={} was rejected", item.id),
                    format_args!("{error:#}"),
                ),
            }
            match Artwork::movie_backdrops(&item.id, root, path, &previous.backdrops) {
                Ok(backdrops) => {
                    // New backdrop paths notify. Retagging and pruning existing
                    // paths change the list returned by fresh item reads.
                    notify |= updated.uploaded_backdrop.is_none()
                        && backdrops.iter().any(|image| {
                            !previous.backdrops.iter().any(|old| old.path == image.path)
                        });
                    updated.backdrops = backdrops;
                }
                Err(error) => report::warn(
                    format_args!("Movie backdrops for item={} were rejected", item.id),
                    format_args!("{error:#}"),
                ),
            }
        }
        let changed = !updated.same_metadata(previous);
        // Keep indexed artwork current while an upload covers it.
        if changed || updated.primary != previous.primary || updated.backdrops != previous.backdrops
        {
            let library = current.library_of(previous);
            durable::checkpoint(&self.store, &library.id, [library, &updated]);
            let updated = Arc::new(updated);
            Arc::make_mut(&mut current)
                .items
                .insert(updated.id.clone(), updated.clone());
            if notify {
                self.changes
                    .record(&current, [Published::Updated(&updated)]);
            }
        }
        Ok(changed)
    }

    pub fn queue_scan(self: &Arc<Self>, mode: ScanStart) {
        let mut start = false;
        self.scan.send_if_modified(|state| {
            if self.shutdown.is_cancelled() {
                return false;
            }
            let idle = !state.running();
            let changed = state.request_start(mode);
            if changed && !idle && mode == ScanStart::Scheduled {
                eprintln!("INFO Scheduled library scan queued after startup reconciliation");
            }
            start = idle && changed;
            changed
        });
        if start {
            tokio::spawn(self.clone().run_scans());
        }
    }

    pub fn cancel_scan(&self) -> bool {
        self.scan
            .send_if_modified(|state| state.request_stop(ScanStop::User))
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    pub fn scan_state(&self) -> ScanState {
        self.scan.borrow().clone()
    }

    pub fn set_scan_triggers(&self, triggers: Vec<ScanTrigger>) -> Result<()> {
        let mut result = Ok(());
        self.scan.send_if_modified(|state| {
            result = self.store.save_library_scan_triggers(&triggers);
            if result.is_err() {
                return false;
            }
            state.triggers = triggers;
            true
        });
        result
    }

    async fn run_schedule(self: Arc<Self>) {
        let mut scan = self.subscribe_scan();
        loop {
            let next = {
                let state = scan.borrow_and_update();
                let now = jiff::Zoned::now();
                (!state.running())
                    .then(|| {
                        state
                            .triggers
                            .iter()
                            .filter_map(|trigger| trigger.delay(&now))
                            .min()
                    })
                    .flatten()
            };
            let elapsed = async {
                match next {
                    Some(delay) => tokio::time::sleep(delay).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => break,
                _ = scan.changed() => continue,
                _ = elapsed => self.queue_scan(ScanStart::Automatic),
            }
        }
    }

    pub fn start_background_tasks(self: &Arc<Self>, settle: Duration) {
        self.monitor.start(self, settle);
        tokio::spawn(self.clone().run_schedule());
    }

    pub fn subscribe_scan(&self) -> tokio::sync::watch::Receiver<ScanState> {
        self.scan.subscribe()
    }

    pub fn subscribe_library(&self) -> tokio::sync::broadcast::Receiver<Arc<LibraryBatch>> {
        self.changes.subscribe()
    }

    pub fn stop(&self) {
        self.scan.send_if_modified(|state| {
            self.shutdown.cancel();
            state.request_stop(ScanStop::Shutdown)
        });
        self.refreshes.close();
    }

    pub async fn drained(&self) {
        let _ = self
            .scan
            .subscribe()
            .wait_for(|state| !state.running())
            .await;
        if self.shutdown.is_cancelled() {
            self.monitor.drain().await;
            let _ = self
                .item_refreshes
                .subscribe()
                .wait_for(|jobs| jobs.pending.is_empty() && !jobs.active_library)
                .await;
        }
    }

    pub async fn stopping(&self) {
        self.shutdown.cancelled().await;
    }

    fn provider_requests(&self) -> usize {
        self.tmdb.as_ref().map_or(0, Tmdb::request_count) + self.series_metadata.request_count()
    }

    fn automatic_lookup(&self) -> Lookup {
        // Spread retries across several daily runs without moving a configured time.
        let seed = self
            .store
            .server_id
            .get(..8)
            .and_then(|id| u64::from_str_radix(id, 16).ok())
            .unwrap_or_default();
        Lookup::Automatic {
            stagger: seed % (3 * 86_400),
        }
    }

    async fn run_scans(self: Arc<Self>) {
        loop {
            let (mode, cancel) = {
                let state = self.scan.borrow();
                let request = state.request.as_ref().expect("active scan");
                (request.mode, request.cancel.clone())
            };
            let initial = mode == ScanStart::Startup;
            if initial {
                let owner = self.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let current = owner.current.read().expect("published catalogue");
                    for view in current.libraries() {
                        if owner.shutdown.is_cancelled() {
                            break;
                        }
                        owner
                            .monitor
                            .set_library(&view.id, view.monitored_locations());
                    }
                })
                .await;
            }
            let lookup = match mode {
                ScanStart::Startup => Lookup::Cached,
                ScanStart::Automatic => self.automatic_lookup(),
                _ => Lookup::Due,
            };
            let requested = jiff::Timestamp::now();
            let elapsed = Instant::now();
            let slots = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                slots = self.refreshes.acquire_many(METADATA_WORKERS) => slots.ok(),
            };
            let before = self.provider_requests();
            let (start, built) = if slots.is_some() && !cancel.is_cancelled() {
                let start = jiff::Timestamp::now();
                let previous = self.snapshot();
                let runtime = tokio::runtime::Handle::current();
                let owner = self.clone();
                let built = tokio::task::spawn_blocking(move || {
                    let count = previous.libraries().count();
                    let provider = match (owner.tmdb.is_some() || owner.series_metadata.available(), mode) {
                        (false, _) => "disabled",
                        (true, ScanStart::Startup) => "cache-only",
                        (true, ScanStart::Automatic) => "automatic-gaps",
                        _ => "online-when-due",
                    };
                    if initial {
                        eprintln!("INFO Initial library scan started libraries={count} provider={provider}");
                    } else {
                        eprintln!("INFO Validating media library libraries={count} provider={provider}");
                    }
                    runtime.block_on(previous.rescan(&owner, &cancel, lookup, None)).map(|next| {
                        let rows = if cancel.is_cancelled() { None } else { Some(next.encode_catalogue()) };
                        (next, rows)
                    })
                })
                .await;
                (start, Some(built))
            } else {
                (requested, None)
            };
            let mut follow_up = false;
            self.scan.send_modify(|state| {
                let request = state.request.take().expect("active scan");
                // Decide publication under the same lock as Stop, so a late worker cannot
                // install the tree after a cancellation has been accepted.
                let outcome = match (request.stop, built) {
                    (Some(ScanStop::User), _) => ScanOutcome::Cancelled,
                    (Some(ScanStop::Shutdown), Some(_)) => ScanOutcome::Aborted,
                    (_, None) => return,
                    (None, Some(Ok(Ok((mut next, rows))))) => {
                        if let Some(rows) = rows
                            && let Err(error) = rows.and_then(|rows| self.store.replace_catalogue(&rows, &next.version_aliases()))
                        {
                            report::warn(format_args!("Could not save reconciled catalogue"), format_args!("{error:#}"));
                        }
                        let current = self.current.write().expect("published catalogue");
                        // The worker only saw the roots that existed when it obtained its snapshot.
                        for view in current.libraries() {
                            if !next.items.contains_key(&view.id) {
                                current.copy_subtree(view, &mut next);
                            }
                        }
                        let count = next.items.len();
                        self.publish_catalogue(next, current);
                        if initial {
                            eprintln!("INFO Initial catalogue published items={count}");
                        } else {
                            eprintln!("INFO Library scan complete: {count} item(s)");
                        }
                        ScanOutcome::Completed
                    }
                    (None, Some(Ok(Err(error)))) => {
                        report::warn(format_args!("Library scan failed: verify FFprobe is installed and responds on PATH"), format_args!("{error:#}"));
                        ScanOutcome::Failed(vec![
                            "FFprobe did not pass its startup check. Verify it is installed and on PATH. Previous catalogue retained.".into(),
                        ])
                    }
                    (None, Some(Err(error))) => {
                        report::warn(format_args!("Library scan failed: scan worker did not finish"), format_args!("{error}"));
                        ScanOutcome::Failed(vec![
                            "Scan worker did not finish. Previous catalogue retained.".into(),
                        ])
                    }
                };
                let result = ScanExecution {
                    start,
                    end: jiff::Timestamp::now().max(start),
                    outcome,
                };
                let phase = if initial { "Initial library scan" } else { "Library scan" };
                eprintln!(
                    "INFO {phase} finished status={} elapsed_ms={} provider_requests={}",
                    result.outcome.label(), elapsed.elapsed().as_millis(), self.provider_requests().saturating_sub(before)
                );
                // Healthy restarts preserve the dashboard's last requested task result.
                if !initial || !matches!(result.outcome, ScanOutcome::Completed) {
                    if let Err(error) = self.store.save_library_scan(&result) {
                        report::warn(format_args!("Could not save library scan result"), format_args!("{error:#}"));
                    }
                    state.last = Some(result);
                }
                drop(slots);
                follow_up = request.follow_up && !self.shutdown.is_cancelled();
                if follow_up {
                    state.request = Some(ScanRequest::new(ScanStart::Scheduled));
                }
            });
            if !follow_up {
                return;
            }
        }
    }
}

#[cfg(test)]
mod scan_tests {
    use super::{ScanStart, ScanState, ScanStop, ScanTrigger, ScanWeekday};
    use std::time::Duration;

    #[test]
    fn probe_failure_reports_the_error_class_without_the_path() {
        let invalid =
            anyhow::anyhow!("/library/test.mkv: Invalid data found when processing input");
        assert_eq!(
            super::media_probe_reason(&invalid),
            "Media probe failed: invalid media data"
        );
        let timeout = anyhow::anyhow!("media tool timed out").context("ffprobe /library/test.mkv");
        assert_eq!(
            super::media_probe_reason(&timeout),
            "Media probe failed: probe deadline exceeded"
        );
        let unknown =
            anyhow::anyhow!("/library/test.mkv: unexpected details").context("probe source");
        assert_eq!(super::media_probe_reason(&unknown), "Media probe failed");
    }

    #[test]
    fn daily_and_weekly_scans_use_the_next_local_time() {
        let local = "2026-03-07T12:00:00-05:00[America/New_York]"
            .parse()
            .unwrap();
        let eight_thirty = 8 * 36_000_000_000 + 30 * 600_000_000;
        let daily = ScanTrigger::DailyTrigger {
            ticks: eight_thirty,
        };
        let weekly = ScanTrigger::WeeklyTrigger {
            ticks: eight_thirty,
            weekday: ScanWeekday::Monday,
        };
        assert_eq!(
            daily.delay(&local),
            Some(Duration::from_secs(19 * 3600 + 1800))
        );
        assert_eq!(
            weekly.delay(&local),
            Some(Duration::from_secs(43 * 3600 + 1800))
        );
    }

    #[test]
    fn scheduled_starts_and_stop_do_not_change_the_queued_refresh() {
        let mut scan = ScanState::default();
        assert!(scan.request_start(ScanStart::Scheduled));
        assert!(!scan.request_start(ScanStart::Scheduled));
        assert!(!scan.request.as_ref().unwrap().follow_up);

        assert!(scan.request_start(ScanStart::Refresh));
        assert!(scan.cancelling());
        assert!(!scan.request_start(ScanStart::Refresh));
        assert!(!scan.request_start(ScanStart::Scheduled));
        assert!(!scan.request_stop(ScanStop::User));
        let request = scan.request.unwrap();
        assert!(request.follow_up);
        assert!(request.cancel.is_cancelled());
    }

    #[test]
    fn refresh_queues_once_after_a_user_stop() {
        let mut scan = ScanState::default();
        assert!(scan.request_start(ScanStart::Scheduled));
        assert!(scan.request_stop(ScanStop::User));
        assert!(!scan.request_start(ScanStart::Scheduled));
        assert!(scan.request_start(ScanStart::Refresh));
        assert!(!scan.request_start(ScanStart::Refresh));
        assert!(scan.request.unwrap().follow_up);
    }

    #[test]
    fn additions_share_a_follow_up_without_cancelling_the_active_scan() {
        let mut scan = ScanState::default();
        assert!(scan.request_start(ScanStart::Scheduled));
        assert!(scan.request_start(ScanStart::LibraryAdded));
        assert!(!scan.request_start(ScanStart::LibraryAdded));
        assert!(!scan.cancelling());
        assert!(scan.request_start(ScanStart::Refresh));
        assert!(scan.cancelling());
        assert!(!scan.request_start(ScanStart::Refresh));
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryRoot {
    #[cfg_attr(unix, serde(with = "crate::files::path_bytes"))]
    pub path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl LibraryRoot {
    fn open(path: PathBuf) -> Result<Self> {
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("open library root {}", path.display()))?;
        ensure!(
            metadata.is_dir() && path.canonicalize()? == path,
            "library root {} must be a canonical directory",
            path.display()
        );
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            path,
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    pub(crate) fn verify(&self) -> Result<()> {
        ensure!(
            *self == Self::open(self.path.clone())?,
            "library root {} was replaced",
            self.path.display()
        );
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum Library {
    #[serde(rename = "movies")]
    Movies,
    #[serde(rename = "tvshows")]
    Shows,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct LibrarySpec {
    pub name: String,
    pub kind: Library,
    pub path: PathBuf,
}

#[derive(Default)]
pub struct LibraryOptions {
    pub metadata: LibraryMetadata,
    pub enable_realtime_monitor: Option<bool>,
}

#[derive(Debug)]
pub enum LibraryError {
    Busy,
    Duplicate,
    InvalidPath,
    Missing,
    StartupRoot,
    Store(anyhow::Error),
}

impl From<anyhow::Error> for LibraryError {
    fn from(error: anyhow::Error) -> Self {
        Self::Store(error)
    }
}

impl Library {
    pub fn name(self) -> &'static str {
        match self {
            Self::Movies => "Movies",
            Self::Shows => "Shows",
        }
    }

    pub fn collection_type(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Shows => "tvshows",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Kind {
    Library(Library, LibraryRoot),
    Movie(Arc<Video>),
    Series,
    Season(u16),
    Episode(Option<u16>, Arc<Video>),
    Extra(ExtraType, Arc<Video>),
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Library(..) => "CollectionFolder",
            Self::Movie(_) => "Movie",
            Self::Series => "Series",
            Self::Season(_) => "Season",
            Self::Episode(..) => "Episode",
            Self::Extra(ExtraType::Trailer, _) => "Trailer",
            Self::Extra(..) => "Video",
        }
    }

    pub fn index(&self) -> Option<u16> {
        match self {
            Self::Season(number) => Some(*number),
            Self::Episode(number, _) => *number,
            _ => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub parent_id: Option<String>,
    pub kind: Kind,
    name: String,
    year: Option<u16>,
    overview: Option<String>,
    #[serde(default)]
    manual_text: ManualText,
    #[serde(default)]
    browse: BrowseMetadata,
    pub added: jiff::Timestamp,
    primary: Option<Artwork>,
    backdrops: Vec<Artwork>,
    pub thumb: Option<Artwork>,
    pub subtitles: Vec<Subtitle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    managed_subtitles: Vec<ManagedSubtitle>,
    #[serde(default)]
    next_managed_subtitle: i32,
    local_title: bool,
    online: Online,
    #[serde(default)]
    identified_tmdb: Option<u32>,
    #[serde(default)]
    identified_series: Option<ProviderId>,
    #[serde(default)]
    absolute_episode: bool,
    #[serde(default)]
    pub episode_end: Option<u16>,
    #[serde(default)]
    uploaded_primary: Option<Artwork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uploaded_backdrop: Option<Artwork>,
    #[serde(default)]
    library_locations: Option<Vec<LibraryRoot>>,
    #[serde(skip)]
    pub enable_realtime_monitor: bool,
    #[serde(default)]
    media_root: Option<LibraryRoot>,
    #[serde(default)]
    version_owner: Option<String>,
    #[serde(default)]
    version_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<segments::Segment>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ManualText {
    title: Option<String>,
    overview: Option<String>,
}

impl Item {
    pub fn watch_id(&self) -> &str {
        self.version_owner.as_deref().unwrap_or(&self.id)
    }

    pub fn alternate_version(&self) -> bool {
        self.version_owner.is_some()
    }

    pub fn locations(&self) -> &[LibraryRoot] {
        let Kind::Library(_, original) = &self.kind else {
            return &[];
        };
        self.library_locations
            .as_deref()
            .unwrap_or(std::slice::from_ref(original))
    }

    fn monitored_locations(&self) -> &[LibraryRoot] {
        if self.enable_realtime_monitor {
            self.locations()
        } else {
            &[]
        }
    }

    pub fn display_name(&self) -> &str {
        if let Some(title) = &self.manual_text.title {
            title
        } else if self.local_title {
            &self.name
        } else {
            self.online.name.as_deref().unwrap_or(&self.name)
        }
    }

    pub fn production_year(&self) -> Option<u16> {
        self.year
            .or(self.online.year)
            .or_else(|| self.premiere_date()?.year().try_into().ok())
    }

    pub fn sort_title(&self) -> &str {
        self.browse
            .sort_title
            .as_deref()
            .unwrap_or_else(|| self.display_name())
    }

    pub fn premiere_date(&self) -> Option<jiff::civil::Date> {
        self.browse.premiere_date.or(self.online.premiere_date)
    }

    pub fn community_rating(&self) -> Option<f64> {
        self.browse.rating.or(self.online.rating)
    }

    pub fn critic_rating(&self) -> Option<f64> {
        self.browse.critic_rating
    }

    pub fn official_rating(&self) -> Option<&str> {
        self.browse.official_rating.as_deref()
    }

    pub fn genres(&self) -> &[String] {
        &self.browse.genres
    }

    pub fn credits(&self) -> &[Credit] {
        &self.browse.credits
    }

    pub fn overview(&self) -> Option<&str> {
        if let Some(overview) = &self.manual_text.overview {
            return Some(overview);
        }
        let local = self.overview.as_deref();
        local
            .filter(|text| !text.trim().is_empty())
            .or(self.online.overview.as_deref())
            .or(local)
    }

    pub fn tmdb_id(&self) -> Option<u32> {
        self.identified_tmdb.or(self.online.id)
    }

    pub fn additional_provider_id(&self) -> Option<ProviderId> {
        self.online.external
    }

    pub fn local_provider_links(&self) -> &ProviderLinks {
        &self.browse.provider_links
    }

    fn online_identity(&self) -> Option<ProviderId> {
        self.online.external.or_else(|| {
            self.online.id.map(|id| ProviderId {
                provider: Provider::Tmdb,
                id,
            })
        })
    }

    pub fn can_identify(&self) -> bool {
        matches!(self.kind, Kind::Series)
            || matches!(&self.kind, Kind::Movie(video) if video.source.file().is_some())
    }

    pub fn primary(&self) -> Option<&Artwork> {
        self.uploaded_primary
            .as_ref()
            .or(self.primary.as_ref())
            .or(self.online.primary.as_ref())
    }

    pub fn backdrops(&self) -> &[Artwork] {
        if let Some(uploaded) = &self.uploaded_backdrop {
            std::slice::from_ref(uploaded)
        } else if self.backdrops.is_empty() {
            &self.online.backdrops
        } else {
            &self.backdrops
        }
    }

    pub fn uploaded_art(&self, kind: UploadedImageKind) -> Option<&Artwork> {
        match kind {
            UploadedImageKind::Primary => self.uploaded_primary.as_ref(),
            UploadedImageKind::Backdrop => self.uploaded_backdrop.as_ref(),
        }
    }

    fn uploaded_art_slot(&mut self, kind: UploadedImageKind) -> &mut Option<Artwork> {
        match kind {
            UploadedImageKind::Primary => &mut self.uploaded_primary,
            UploadedImageKind::Backdrop => &mut self.uploaded_backdrop,
        }
    }

    fn discover_subtitles(&mut self, path: &Path, previous: Option<&Self>) {
        if let Some(previous) = previous {
            self.managed_subtitles
                .clone_from(&previous.managed_subtitles);
            self.next_managed_subtitle = previous.next_managed_subtitle;
        }
        self.subtitles = match Subtitle::discover(path) {
            Ok(subtitles) => subtitles,
            Err(error) => {
                report::warn(
                    format_args!("Local subtitles for item={} were rejected", self.id),
                    format_args!("{error:#}"),
                );
                previous.map_or_else(Vec::new, |item| item.subtitles.clone())
            }
        };
    }

    fn same_metadata(&self, other: &Self) -> bool {
        self.parent_id == other.parent_id
            && self.library_locations == other.library_locations
            && self.version_owner == other.version_owner
            && self.version_label == other.version_label
            && self.kind.name() == other.kind.name()
            && self.kind.index() == other.kind.index()
            && self.episode_end == other.episode_end
            && self.display_name() == other.display_name()
            && self.production_year() == other.production_year()
            && self.overview() == other.overview()
            && self.browse == other.browse
            && self.community_rating() == other.community_rating()
            && self.premiere_date() == other.premiere_date()
            && self.tmdb_id() == other.tmdb_id()
            && self.online.external == other.online.external
            && self.online.match_note == other.online.match_note
            && self.added == other.added
            && self.primary() == other.primary()
            && self.backdrops() == other.backdrops()
            && self.thumb == other.thumb
            && self.subtitles == other.subtitles
            && self.managed_subtitles == other.managed_subtitles
            && self.segments == other.segments
            && self.video() == other.video()
    }

    pub fn is_video(&self) -> bool {
        matches!(self.kind, Kind::Movie(_) | Kind::Episode(..))
    }

    pub fn video(&self) -> Option<Arc<Video>> {
        match &self.kind {
            Kind::Movie(video) | Kind::Episode(_, video) | Kind::Extra(_, video) => {
                Some(video.clone())
            }
            _ => None,
        }
    }

    pub fn wire_stream_index(&self, index: i32) -> i32 {
        // Jellyfin lists sidecars first. Keep FFmpeg's source indices on Video.
        index + self.subtitles.len() as i32
    }

    pub(crate) fn external_subtitles(&self) -> impl Iterator<Item = (i32, &Subtitle)> {
        self.subtitles
            .iter()
            .enumerate()
            .map(|(index, track)| (index as i32, track))
            .chain(
                self.managed_subtitles
                    .iter()
                    .map(|managed| (managed.index, &managed.track)),
            )
    }

    pub fn external_subtitle(&self, index: i32) -> Option<&Subtitle> {
        if index >= MANAGED_SUBTITLE_START {
            self.managed_subtitles
                .iter()
                .find(|track| track.index == index)
                .map(|track| &track.track)
        } else {
            self.subtitles.get(usize::try_from(index).ok()?)
        }
    }

    pub fn embedded_subtitles<'a>(
        &self,
        video: &'a Video,
    ) -> impl Iterator<Item = (&'a Track, EmbeddedSubtitle)> {
        let movie = matches!(self.kind, Kind::Movie(_));
        video
            .tracks
            .iter()
            .filter(move |_| movie)
            .filter_map(|track| track.embedded_subtitle().map(|codec| (track, codec)))
    }

    fn select_subtitle(&self, video: &Video, selection: &subtitles::Selection) -> Option<i32> {
        let tracks: Vec<_> = self
            .external_subtitles()
            .map(|(index, track)| track.choice(index))
            .chain(
                self.embedded_subtitles(video)
                    .map(|(track, _)| track.subtitle_choice(self.wire_stream_index(track.index))),
            )
            .collect();
        selection.recommended(&tracks)
    }

    pub fn recommended_subtitle(&self, video: &Video, prefs: &PlaybackPreferences) -> Option<i32> {
        let selection =
            subtitles::Selection::new(prefs, video.default_audio(prefs).and_then(Track::language));
        self.select_subtitle(video, &selection)
    }

    fn media_streams(&self, video: &Video, selection: &subtitles::Selection) -> Vec<Value> {
        let mut streams: Vec<_> = self
            .subtitles
            .iter()
            .enumerate()
            .map(|(index, subtitle)| (index as i32, subtitle))
            .map(|(index, subtitle)| subtitle.dto(index, selection.score(&subtitle.choice(index))))
            .chain(video.tracks.iter().map(|track| {
                let index = self.wire_stream_index(track.index);
                let codec = matches!(self.kind, Kind::Movie(_))
                    .then(|| track.embedded_subtitle())
                    .flatten();
                let mut dto = track.dto(index, codec);
                if codec.is_some() {
                    dto["Score"] = json!(selection.score(&track.subtitle_choice(index)));
                }
                dto
            }))
            .collect();
        // Stock clients also use positions for some track lookups.
        streams.extend(self.managed_subtitles.iter().map(|managed| {
            let score = selection.score(&managed.track.choice(managed.index));
            managed.track.dto(managed.index, score)
        }));
        let mut subtitle_labels = BTreeMap::new();
        for track in streams.iter().filter(|track| track["Type"] == "Subtitle") {
            if let Some(label) = track["DisplayTitle"].as_str() {
                *subtitle_labels.entry(label.to_owned()).or_insert(0) += 1;
            }
        }
        for track in streams
            .iter_mut()
            .filter(|track| track["Type"] == "Subtitle")
        {
            if let Some(label) = track["DisplayTitle"].as_str()
                && subtitle_labels.get(label).is_some_and(|count| *count > 1)
                && let Some(index) = track["Index"].as_i64()
            {
                let managed_start = i64::from(MANAGED_SUBTITLE_START);
                track["DisplayTitle"] = if index >= managed_start {
                    json!(format!("{label} - Managed {}", index - managed_start + 1))
                } else {
                    json!(format!("{label} - Track {}", index + 1))
                };
            }
        }
        streams
    }

    pub fn media_source(&self, video: &Video, direct: bool, prefs: &PlaybackPreferences) -> Value {
        let audio = video.default_audio(prefs);
        let selection = subtitles::Selection::new(prefs, audio.and_then(Track::language));
        let subtitle = direct
            .then(|| self.select_subtitle(video, &selection))
            .flatten();
        let file = video.source.file();
        json!({
            "Id": self.id, "Name": self.version_label.as_deref().map_or_else(
                || file.and_then(|file| file.path.file_stem())
                    .map_or(Cow::Borrowed(self.name.as_str()), |name| name.to_string_lossy()),
                Cow::Borrowed,
            ),
            "Protocol": "File", "Type": "Default", "Container": video.container, "Size": file.map(Source::size),
            "RunTimeTicks": video.duration_ticks(), "Bitrate": video.bitrate,
            "SupportsDirectPlay": direct && file.is_some(), "SupportsDirectStream": false, "SupportsTranscoding": false,
            "IsInfiniteStream": file.is_none(),
            "HasSegments": !self.segments.is_empty(),
            "SupportsProbing": true, "RequiresOpening": false, "RequiresClosing": false, "IsRemote": false,
            "VideoType": "VideoFile", "MediaStreams": self.media_streams(video, &selection),
            "DefaultAudioStreamIndex": audio.map(|track| self.wire_stream_index(track.index)),
            "DefaultSubtitleStreamIndex": subtitle,
            "Formats": [], "MediaAttachments": [], "RequiredHttpHeaders": {}
        })
    }

    fn new(
        id: String,
        parent_id: Option<&str>,
        kind: Kind,
        path: &Path,
        name: &str,
        nfo: Nfo,
    ) -> Self {
        let (title, year) = if matches!(kind, Kind::Movie(_)) {
            (name, None)
        } else {
            title_from_filename(name)
        };
        let browse = nfo.browse();
        let segments = match &kind {
            Kind::Movie(video) | Kind::Episode(_, video) => segments::read(video, &id),
            _ => Vec::new(),
        };
        let title_from_nfo = nfo.title.filter(|title| !title.trim().is_empty());
        let local_title = title_from_nfo.is_some();
        let added = fs::metadata(path)
            .and_then(|metadata| metadata.created().or_else(|_| metadata.modified()))
            .ok()
            .and_then(|time| jiff::Timestamp::try_from(time).ok())
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        Self {
            id,
            parent_id: parent_id.map(str::to_owned),
            kind,
            added,
            name: title_from_nfo.unwrap_or_else(|| title.to_owned()),
            year: nfo.year.or(year),
            overview: nfo.plot,
            manual_text: ManualText::default(),
            browse,
            primary: None,
            backdrops: Vec::new(),
            thumb: None,
            subtitles: Vec::new(),
            managed_subtitles: Vec::new(),
            next_managed_subtitle: 0,
            local_title,
            online: Online::default(),
            identified_tmdb: None,
            identified_series: None,
            absolute_episode: false,
            episode_end: None,
            uploaded_primary: None,
            uploaded_backdrop: None,
            library_locations: None,
            enable_realtime_monitor: false,
            media_root: None,
            version_owner: None,
            version_label: None,
            segments,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Video {
    pub source: VideoSource,
    duration: Option<i64>,
    starts_at_zero: bool,
    pub container: String,
    clock: TransportClock,
    pub bitrate: Option<u64>,
    pub tracks: Vec<Track>,
    pub fonts: Vec<FontAttachment>,
    // None denotes a record written before chapter extraction was available.
    #[serde(default)]
    pub chapters: Option<Vec<Chapter>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoSource {
    File(Source),
    Tcp(SocketAddr),
}

impl VideoSource {
    pub fn file(&self) -> Option<&Source> {
        if let Self::File(file) = self {
            Some(file)
        } else {
            None
        }
    }

    fn label(&self) -> Cow<'_, str> {
        match self {
            Self::File(file) => file.path.to_string_lossy(),
            Self::Tcp(address) => Cow::Owned(format!("tcp://{address}")),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum TransportClock {
    Continuous,
    Growing,
    Spliced,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontAttachment {
    pub index: i32,
    pub size: u64,
    pub filename: String,
    pub mime: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Track {
    pub index: i32,
    pub codec_type: String,
    pub codec_name: Option<String>,
    codec_tag_string: Option<String>,
    profile: Option<String>,
    field_order: Option<String>,
    color_transfer: Option<String>,
    color_space: Option<String>,
    color_primaries: Option<String>,
    color_range: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    channels: Option<u32>,
    channel_layout: Option<String>,
    sample_rate: Option<String>,
    bit_rate: Option<String>,
    extradata_size: Option<u64>,
    level: Option<i32>,
    pix_fmt: Option<String>,
    avg_frame_rate: Option<String>,
    #[serde(default)]
    tags: BTreeMap<String, String>,
    #[serde(default)]
    disposition: Disposition,
    #[serde(default)]
    side_data_list: Vec<TrackSideData>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TrackSideData {
    side_data_type: String,
    dv_profile: Option<u8>,
    dv_bl_signal_compatibility_id: Option<u8>,
    rpu_present_flag: Option<u8>,
    bl_present_flag: Option<u8>,
    el_present_flag: Option<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EmbeddedSubtitle {
    Pgs,
    Ass,
}

impl EmbeddedSubtitle {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Pgs => "PGSSUB",
            Self::Ass => "ass",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Main10Color {
    Bt709,
    UnspecifiedSdr,
    Hdr10,
    Hlg,
    DolbyVision5,
}

impl Main10Color {
    pub fn needs_tonemap(self) -> bool {
        matches!(self, Self::Hdr10 | Self::Hlg | Self::DolbyVision5)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Main10Codec {
    Hevc,
    Av1,
    Vp9,
}

#[derive(Clone, Copy)]
pub enum ExplicitVideoDecoder {
    Av1,
    Vp9,
}

impl ExplicitVideoDecoder {
    pub fn name(self) -> &'static str {
        match self {
            Self::Av1 => "av1",
            Self::Vp9 => "vp9",
        }
    }
}

#[derive(Clone, Copy)]
pub enum H264Input {
    Sdr8 {
        decoder: Option<Sdr8Decoder>,
        color: Sdr8Color,
    },
    Interlaced,
    Profile0 {
        decoder: ExplicitVideoDecoder,
        color: Sdr8Color,
    },
    Main10 {
        codec: Main10Codec,
        color: Main10Color,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sdr8Color {
    Bt709,
    Unspecified,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sdr8Decoder {
    AvcBaseline,
    AvcMain,
    AvcHigh,
    HevcMain,
}

impl H264Input {
    pub fn explicit_decoder(self) -> Option<ExplicitVideoDecoder> {
        match self {
            Self::Profile0 { decoder, .. } => Some(decoder),
            Self::Main10 {
                codec: Main10Codec::Av1,
                ..
            } => Some(ExplicitVideoDecoder::Av1),
            Self::Main10 {
                codec: Main10Codec::Vp9,
                ..
            } => Some(ExplicitVideoDecoder::Vp9),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
}

impl FrameSize {
    pub fn downscale(self, max_width: Option<u32>, max_height: Option<u32>) -> Option<Self> {
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        let w = u64::from(max_width.unwrap_or(self.width).min(self.width));
        let h = u64::from(max_height.unwrap_or(self.height).min(self.height));
        if w < 2 || h < 2 {
            return None;
        }
        let (w, h) = if w * height <= h * width {
            (w, w * height / width)
        } else {
            (h * width / height, h)
        };
        let size = Self {
            width: w as u32 & !1,
            height: h as u32 & !1,
        };
        (size.width >= 2 && size.height >= 2).then_some(size)
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Disposition {
    #[serde(default)]
    default: u8,
    #[serde(default)]
    forced: u8,
    #[serde(default)]
    hearing_impaired: u8,
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Artwork {
    #[cfg_attr(unix, serde(with = "crate::files::path_bytes"))]
    pub path: PathBuf,
    pub tag: String,
    pub aspect_ratio: f64,
    cache_root: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
struct Nfo {
    title: Option<String>,
    year: Option<u16>,
    plot: Option<String>,
    season: Option<u16>,
    episode: Option<u16>,
    sorttitle: Option<String>,
    premiered: Option<String>,
    releasedate: Option<String>,
    rating: Option<String>,
    criticrating: Option<String>,
    mpaa: Option<String>,
    imdbid: Option<String>,
    tmdbid: Option<String>,
    tvdbid: Option<String>,
    #[serde(default, rename = "uniqueid")]
    provider_ids: Vec<NfoProviderId>,
    #[serde(default, rename = "genre")]
    genres: Vec<String>,
    #[serde(default, rename = "actor")]
    actors: Vec<NfoActor>,
    #[serde(default, rename = "director")]
    directors: Vec<String>,
    #[serde(default, rename = "writer")]
    writers: Vec<String>,
}

#[derive(Deserialize)]
struct NfoActor {
    name: Option<String>,
    role: Option<String>,
}

#[derive(Deserialize)]
struct NfoProviderId {
    #[serde(rename = "@type")]
    kind: Option<String>,
    #[serde(rename = "$text")]
    value: Option<String>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderLinks {
    pub imdb: Option<String>,
    pub tmdb: Option<u32>,
    pub tvdb: Option<u32>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credit {
    pub name: String,
    pub role: Option<String>,
    pub kind: CreditKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CreditKind {
    Actor,
    Director,
    Writer,
}

impl Nfo {
    fn provider_links(&self) -> ProviderLinks {
        let ids = |provider: &'static str| {
            self.provider_ids.iter().filter_map(move |id| {
                id.kind
                    .as_deref()
                    .filter(|kind| kind.eq_ignore_ascii_case(provider))
                    .and(id.value.as_deref())
            })
        };
        let numeric = |value: &str| value.trim().parse::<u32>().ok().filter(|id| *id != 0);
        let imdb = ids("imdb").chain(self.imdbid.as_deref()).find_map(|value| {
            let value = value.trim();
            let digits = value.strip_prefix("tt")?;
            ((7..=12).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| value.to_owned())
        });
        ProviderLinks {
            imdb,
            tmdb: ids("tmdb").chain(self.tmdbid.as_deref()).find_map(numeric),
            tvdb: ids("tvdb").chain(self.tvdbid.as_deref()).find_map(numeric),
        }
    }

    fn browse(&self) -> BrowseMetadata {
        let text = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let number = |value: Option<&str>, max| {
            value
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|n| (0.0..=max).contains(n))
        };
        let mut genre_names = BTreeSet::new();
        let genres = self
            .genres
            .iter()
            .filter_map(|name| text(Some(name)))
            .filter(|name| genre_names.insert(name.to_lowercase()))
            .collect();
        let credits = self
            .actors
            .iter()
            .filter_map(|actor| {
                Some(Credit {
                    name: text(actor.name.as_deref())?,
                    role: text(actor.role.as_deref()),
                    kind: CreditKind::Actor,
                })
            })
            .chain(
                [
                    (&self.directors, CreditKind::Director),
                    (&self.writers, CreditKind::Writer),
                ]
                .into_iter()
                .flat_map(|(names, kind)| {
                    names.iter().filter_map(move |name| {
                        Some(Credit {
                            name: text(Some(name))?,
                            role: None,
                            kind,
                        })
                    })
                }),
            )
            .collect();
        BrowseMetadata {
            sort_title: text(self.sorttitle.as_deref()),
            premiere_date: self
                .premiered
                .as_ref()
                .into_iter()
                .chain(&self.releasedate)
                .find_map(|date| date.trim().parse().ok()),
            rating: number(self.rating.as_deref(), 10.0),
            critic_rating: number(self.criticrating.as_deref(), 100.0),
            official_rating: text(self.mpaa.as_deref()),
            genres,
            credits,
            provider_links: self.provider_links(),
        }
    }

    fn load(paths: &[PathBuf]) -> Self {
        paths
            .iter()
            .filter(|path| {
                path.symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 1024 * 1024)
            })
            .find_map(|path| {
                quick_xml::de::from_reader(fs::File::open(path).ok().map(std::io::BufReader::new)?)
                    .ok()
            })
            .unwrap_or_default()
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct BrowseMetadata {
    sort_title: Option<String>,
    premiere_date: Option<jiff::civil::Date>,
    rating: Option<f64>,
    critic_rating: Option<f64>,
    official_rating: Option<String>,
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    credits: Vec<Credit>,
    #[serde(default)]
    provider_links: ProviderLinks,
}

impl BrowseMetadata {
    fn include(&mut self, incoming: &Self) {
        self.sort_title = incoming.sort_title.clone().or(self.sort_title.take());
        self.premiere_date = incoming.premiere_date.or(self.premiere_date);
        self.rating = incoming.rating.or(self.rating);
        self.critic_rating = incoming.critic_rating.or(self.critic_rating);
        self.official_rating = incoming
            .official_rating
            .clone()
            .or(self.official_rating.take());
        if !incoming.genres.is_empty() {
            self.genres.clone_from(&incoming.genres);
        }
        if !incoming.credits.is_empty() {
            self.credits.clone_from(&incoming.credits);
        }
        self.provider_links.clone_from(&incoming.provider_links);
    }
}

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Track>,
    format: Format,
    #[serde(default)]
    programs: Vec<serde::de::IgnoredAny>,
    #[serde(default, flatten)]
    chapters: ProbeChapters,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Chapter {
    name: String,
    start_position_ticks: i64,
}

#[derive(Default, Deserialize)]
struct ProbeChapters {
    #[serde(default)]
    chapters: Vec<ProbeChapter>,
}

#[derive(Deserialize)]
struct ProbeChapter {
    start_time: Option<String>,
    #[serde(default)]
    tags: BTreeMap<String, String>,
}

impl ProbeChapters {
    fn timeline(self, duration: Option<i64>) -> Vec<Chapter> {
        let mut starts = BTreeMap::new();
        for chapter in self.chapters {
            let Some(seconds) = chapter
                .start_time
                .as_deref()
                .and_then(|time| time.parse::<f64>().ok())
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            else {
                continue;
            };
            let ticks = (seconds * (1000 * TICKS_PER_MS) as f64).round() as i64;
            if duration.is_some_and(|duration| ticks < duration) {
                starts.entry(ticks).or_insert_with(|| {
                    chapter.tags.into_iter().find_map(|(key, title)| {
                        (key.eq_ignore_ascii_case("title") && !title.trim().is_empty())
                            .then_some(title)
                    })
                });
            }
        }
        starts
            .into_iter()
            .enumerate()
            .map(|(index, (start_position_ticks, title))| Chapter {
                name: title.unwrap_or_else(|| format!("Chapter {}", index + 1)),
                start_position_ticks,
            })
            .collect()
    }
}

#[derive(Deserialize)]
struct ProbeFrames {
    frames: Vec<FrameColor>,
}

#[derive(Deserialize)]
struct FrameColor {
    color_transfer: Option<String>,
    color_space: Option<String>,
    color_primaries: Option<String>,
}

#[derive(Deserialize)]
struct Format {
    duration: Option<String>,
    start_time: Option<String>,
    bit_rate: Option<String>,
}

impl Catalog {
    async fn add_live_feed(
        &mut self,
        address: SocketAddr,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let library = self
            .libraries()
            .find(|item| {
                matches!(item.kind, Kind::Library(Library::Movies, _)) && item.name == "Movies"
            })
            .context("--live-ts needs a Movies root")?;
        let id = stable_id(&library.id, format!("live-mpegts\0{address}").as_bytes());
        if self.items.contains_key(&id) {
            return Ok(());
        }
        let video = Video::probe_tcp(address, cancel).await?;
        let item = Item::new(
            id,
            Some(&library.id),
            Kind::Movie(Arc::new(video)),
            self.root(library),
            "Live MPEG-TS",
            Nfo::default(),
        );
        self.insert(Arc::new(item));
        Ok(())
    }

    fn library_view(
        &self,
        spec: &LibrarySpec,
        server_id: &str,
        managed: bool,
        saved: Option<&durable::SavedLibraries>,
    ) -> Result<Item, LibraryError> {
        // Managed paths were canonicalized by the admin API at registration.
        // During restore keep their original identity even if the mount is gone.
        let root = if managed && saved.is_some() {
            spec.path.clone()
        } else {
            spec.path
                .canonicalize()
                .or_else(|error| {
                    if saved.is_some() {
                        std::path::absolute(&spec.path)
                    } else {
                        Err(error)
                    }
                })
                .map_err(|_| LibraryError::InvalidPath)?
        };
        if self
            .libraries()
            .any(|view| view.name.eq_ignore_ascii_case(&spec.name))
            || self
                .roots()
                .any(|existing| existing.starts_with(&root) || root.starts_with(existing))
        {
            return Err(LibraryError::Duplicate);
        }
        let id = if managed {
            stable_id(
                server_id,
                format!("managed-library\0{}\0{}", spec.name, root.display()).as_bytes(),
            )
        } else {
            stable_id(server_id, root.as_os_str().as_encoded_bytes())
        };
        if let Some(saved_root) = saved.and_then(|saved| durable::root(saved.get(&id), &id, &root))
            && matches!(&saved_root.kind, Kind::Library(kind, _) if *kind == spec.kind)
        {
            let mut view = saved_root.clone();
            let (name, year) = title_from_filename(&spec.name);
            view.name = name.into();
            view.year = year;
            return Ok(view);
        }
        let location = LibraryRoot::open(root.clone()).map_err(|_| LibraryError::InvalidPath)?;
        Ok(Item::new(
            id.clone(),
            None,
            Kind::Library(spec.kind, location),
            &root,
            &spec.name,
            Nfo::default(),
        ))
    }

    pub fn configured(
        movies: Option<&Path>,
        shows: Option<&Path>,
        managed: Vec<LibrarySpec>,
        store: &Store,
        live_ts: Option<SocketAddr>,
        tmdb: Option<&Tmdb>,
    ) -> Result<Self> {
        let saved = durable::load(store).unwrap_or_else(|error| {
            report::warn(
                format_args!("Could not load durable catalogue; rebuilding from media"),
                format_args!("{error:#}"),
            );
            Default::default()
        });
        let (catalog, obsolete) =
            Self::load_configured(movies, shows, managed, store, live_ts, tmdb, saved)?;
        if !obsolete.is_empty()
            && let Err(error) = store.forget_catalogue(&obsolete)
        {
            report::warn(
                format_args!("Could not prune unconfigured catalogue roots"),
                format_args!("{error:#}"),
            );
        }
        Ok(catalog)
    }

    pub(crate) fn for_stock_import(
        movies: Option<&Path>,
        shows: Option<&Path>,
        store: &Store,
    ) -> Result<Self> {
        let saved = durable::load(store)?;
        let (catalog, _) =
            Self::load_configured(movies, shows, store.libraries()?, store, None, None, saved)?;
        Ok(catalog)
    }

    fn load_configured(
        movies: Option<&Path>,
        shows: Option<&Path>,
        managed: Vec<LibrarySpec>,
        store: &Store,
        live_ts: Option<SocketAddr>,
        tmdb: Option<&Tmdb>,
        mut saved: durable::SavedLibraries,
    ) -> Result<(Self, Vec<String>)> {
        let mut catalog = Self {
            live_ts,
            ..Self::default()
        };
        let mut restored = 0;
        let cli = [(Library::Movies, movies), (Library::Shows, shows)]
            .into_iter()
            .filter_map(|(kind, path)| {
                Some(LibrarySpec {
                    name: kind.name().into(),
                    kind,
                    path: path?.to_owned(),
                })
            });
        for (spec, managed) in cli
            .map(|spec| (spec, false))
            .chain(managed.into_iter().map(|spec| (spec, true)))
        {
            let mut view = catalog
                .library_view(&spec, &store.server_id, managed, Some(&saved))
                .map_err(|error| {
                    anyhow!(
                        "Invalid {} library {}: {error:?}",
                        spec.name,
                        spec.path.display()
                    )
                })?;
            let Kind::Library(_, anchor) = &view.kind else {
                unreachable!()
            };
            let anchor = anchor.path.clone();
            view.library_locations = store.library_locations(&view.id)?;
            view.enable_realtime_monitor =
                store.library_monitor_enabled(&view.id)?.unwrap_or(!managed);
            ensure!(
                !view.locations().is_empty() && view.locations().len() <= 32,
                "invalid library locations"
            );
            for location in view.locations() {
                ensure!(
                    catalog
                        .roots()
                        .all(|other| !other.starts_with(&location.path)
                            && !location.path.starts_with(other)),
                    "configured library locations overlap"
                );
            }
            let root = view.locations()[0].path.clone();
            let series_cache =
                SeriesMetadata::cache_root(store.artwork.parent().expect("data directory"));
            durable::validate_artwork(&mut view, &root, tmdb, &series_cache);
            let view = Arc::new(view);
            catalog.insert(view.clone());
            if let Some(items) = saved.remove(&view.id)
                && durable::root(Some(&items), &view.id, &anchor).is_some_and(
                    |saved| matches!(&saved.kind, Kind::Library(kind, _) if *kind == spec.kind),
                )
            {
                restored += catalog.restore_library(&view, items, tmdb, &store.artwork);
            }
        }
        eprintln!("INFO Loaded durable catalogue items={restored}");
        Ok((catalog, saved.into_keys().collect()))
    }

    async fn rescan(
        &self,
        owner: &CatalogState,
        cancel: &CancellationToken,
        lookup: Lookup,
        target: Option<&str>,
    ) -> Result<Self> {
        let mut next = Self {
            live_ts: if target.is_none() { self.live_ts } else { None },
            ..Self::default()
        };
        let mut libraries = self
            .libraries()
            .filter(|view| target.is_none_or(|id| id == view.id))
            .peekable();
        if libraries.peek().is_none() {
            return Ok(next);
        }
        let mut command = Command::new("ffprobe");
        command.arg("-version");
        let probe = crate::process::output(command, Duration::from_secs(3), cancel)
            .await
            .context("run ffprobe -version")?;
        ensure!(
            probe.status.success(),
            "ffprobe -version failed: {}",
            probe.status
        );
        let metadata = owner
            .tmdb
            .as_ref()
            .map(|provider| provider.pass(lookup, cancel));
        for view in libraries {
            if cancel.is_cancelled() {
                break;
            }
            let progress = ScanProgress::default();
            let started = Instant::now();
            let Kind::Library(kind, _) = &view.kind else {
                unreachable!("scan a library")
            };
            eprintln!(
                "INFO Library scan started library={:?} item_id={} type={}",
                view.name,
                view.id,
                kind.collection_type()
            );
            let scanning = self.scan_library(
                view.clone(),
                cancel,
                owner,
                owner.remux.as_deref(),
                metadata.as_ref(),
                lookup,
                &progress,
            );
            tokio::pin!(scanning);
            let period = Duration::from_secs(10);
            let mut interval =
                tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let scanned = loop {
                tokio::select! {
                    biased;
                    result = &mut scanning => break result,
                    _ = interval.tick() => eprintln!(
                        "INFO Library scan progress library={:?} checked={} ready={} elapsed_ms={}",
                        view.name, progress.checked.get(), progress.ready.get(), started.elapsed().as_millis()
                    ),
                }
            };
            let status = if cancel.is_cancelled() {
                "Cancelled"
            } else if scanned.is_ok() {
                "Completed"
            } else {
                "Retained"
            };
            eprintln!(
                "INFO Library scan finished library={:?} status={status} checked={} ready={} elapsed_ms={}",
                view.name,
                progress.checked.get(),
                progress.ready.get(),
                started.elapsed().as_millis()
            );
            if cancel.is_cancelled() {
                break;
            }
            match scanned {
                Ok(mut scanned) => {
                    next.items.append(&mut scanned.items);
                    next.children.append(&mut scanned.children);
                }
                Err(error) => {
                    report::warn(
                        format_args!("Library scan kept {}", view.name),
                        format_args!("{error:#}"),
                    );
                    owner.snapshot().copy_subtree(view, &mut next);
                }
            }
        }
        if !cancel.is_cancelled()
            && let Some(address) = next.live_ts
            && let Err(error) = next.add_live_feed(address, cancel).await
            && !cancel.is_cancelled()
        {
            report::warn(
                format_args!("Live MPEG-TS feed unavailable; a later library scan can retry"),
                format_args!("{error:#}"),
            );
        }
        Ok(next)
    }

    async fn scan_library(
        &self,
        view: Arc<Item>,
        cancel: &CancellationToken,
        owner: &CatalogState,
        remux: Option<&Remux>,
        metadata: Option<&Pass<'_>>,
        lookup: Lookup,
        progress: &ScanProgress,
    ) -> Result<Self> {
        let Kind::Library(library, anchor) = &view.kind else {
            unreachable!("scan a library view");
        };
        let settings = owner.store.library_metadata(&view.id)?;
        let movie_metadata =
            metadata.filter(|_| settings.enabled(MetadataKind::Movie, Provider::Tmdb));
        let mut scanned = Self::default();
        for root in view.locations() {
            let mut branch = Self::default();
            let namespace = if root.path == anchor.path {
                view.id.clone()
            } else {
                stable_id(&view.id, root.path.as_os_str().as_encoded_bytes())
            };
            let result = async {
                root.verify()?;
                match library {
                    Library::Movies => {
                        branch
                            .scan_movies(
                                &view.id,
                                &namespace,
                                root,
                                self,
                                cancel,
                                owner,
                                remux,
                                movie_metadata,
                                progress,
                            )
                            .await?
                    }
                    Library::Shows => {
                        branch
                            .scan_shows(
                                &view.id, &namespace, root, self, cancel, owner, remux, metadata,
                                &settings, lookup, progress,
                            )
                            .await?
                    }
                }
                root.verify()
            }
            .await;
            if let Err(error) = result {
                if !cancel.is_cancelled() {
                    owner.record_scan_issue(
                        &root.path,
                        &root.path,
                        &view.id,
                        None,
                        "Library folder unavailable or unreadable",
                    );
                }
                if cancel.is_cancelled() || view.locations().len() == 1 {
                    return Err(error);
                }
                report::warn(
                    format_args!(
                        "Library scan kept an unavailable location library_id={}",
                        view.id
                    ),
                    format_args!("{error:#}"),
                );
                let published = owner.snapshot();
                for child in published
                    .children(&view.id)
                    .filter(|item| published.root(item) == root.path)
                {
                    published.copy_subtree(&published.items[&child.id], &mut scanned);
                }
            } else {
                owner.clear_scan_issue(&root.path);
                owner
                    .scan_issues
                    .lock()
                    .expect("scan issues")
                    .retain(|path, issue| {
                        issue.root != root.path
                            || path.symlink_metadata().is_ok_and(|meta| meta.is_file())
                    });
                scanned.items.append(&mut branch.items);
                for (parent, ids) in branch.children {
                    scanned.children.entry(parent).or_default().extend(ids);
                }
            }
        }
        for id in self.children.get(&view.id).into_iter().flatten() {
            let item = &self.items[id];
            if item
                .video()
                .is_some_and(|video| video.source.file().is_none())
            {
                scanned.insert(item.clone());
            }
        }
        let mut view = (*view).clone();
        if let Some(root) = view
            .locations()
            .first()
            .filter(|root| root.verify().is_ok())
        {
            view.primary = Artwork::find(&view.id, &root.path, &["folder", "poster"]);
        }
        scanned.insert(Arc::new(view));
        Ok(scanned)
    }

    fn copy_subtree(&self, item: &Arc<Item>, next: &mut Self) {
        next.insert(item.clone());
        if let Some(children) = self.children.get(&item.id) {
            for id in children {
                self.copy_subtree(&self.items[id], next);
            }
        }
    }

    pub fn libraries(&self) -> impl Iterator<Item = &Arc<Item>> {
        self.items
            .values()
            .filter(|item| matches!(item.kind, Kind::Library(..)))
    }

    pub fn roots(&self) -> impl Iterator<Item = &Path> {
        self.libraries()
            .flat_map(|item| item.locations())
            .map(|root| root.path.as_path())
    }

    pub fn parent<'a>(&'a self, item: &Item) -> Option<&'a Item> {
        self.items.get(item.parent_id.as_deref()?).map(Arc::as_ref)
    }

    pub fn ancestors<'a>(&'a self, item: &Item) -> impl Iterator<Item = &'a Item> {
        std::iter::successors(self.parent(item), |parent| self.parent(parent))
    }

    pub fn root<'a>(&'a self, item: &'a Item) -> &'a Path {
        &self.library_root(item).path
    }

    fn library_root<'a>(&'a self, item: &'a Item) -> &'a LibraryRoot {
        let view = self.library_of(item);
        self.registered_root(view, item)
            .expect("catalog item belongs to an active registered root")
    }

    fn registered_root<'a>(&'a self, library: &'a Item, item: &'a Item) -> Option<&'a LibraryRoot> {
        let Kind::Library(_, anchor) = &library.kind else {
            unreachable!("every catalog item belongs to a library");
        };
        if matches!(item.kind, Kind::Library(..))
            || item
                .video()
                .is_some_and(|video| video.source.file().is_none())
        {
            return library.locations().first();
        }
        let original = std::iter::once(item)
            .chain(self.ancestors(item))
            .find_map(|parent| parent.media_root.as_ref())
            .unwrap_or(anchor);
        library
            .locations()
            .iter()
            .find(|root| root.path == original.path)
    }

    pub async fn verify_root(&self, item: &Item) -> bool {
        let root = self.library_root(item);
        let Ok(metadata) = tokio::fs::symlink_metadata(&root.path).await else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if root.identity != (metadata.dev(), metadata.ino()) {
                return false;
            }
        }
        metadata.is_dir()
            && tokio::fs::canonicalize(&root.path)
                .await
                .is_ok_and(|path| path == root.path)
    }

    pub fn library_of<'a>(&'a self, item: &'a Item) -> &'a Item {
        self.ancestors(item).last().unwrap_or(item)
    }

    pub fn children(&self, id: &str) -> impl Iterator<Item = &Item> {
        self.direct_children(id)
            .filter(|item| !matches!(item.kind, Kind::Extra(..)))
    }

    pub fn extras(&self, item: &Item) -> impl Iterator<Item = &Item> {
        self.direct_children(item.watch_id())
            .filter(|item| matches!(item.kind, Kind::Extra(..)))
    }

    fn direct_children(&self, id: &str) -> impl Iterator<Item = &Item> {
        self.children
            .get(id)
            .into_iter()
            .flatten()
            .map(|id| self.items[id].as_ref())
    }

    pub fn episodes(&self, series: &Item) -> impl Iterator<Item = &Item> {
        self.children(&series.id)
            .flat_map(|season| self.children(&season.id))
    }

    fn numbered_season_ends(&self, series: &str) -> BTreeMap<u16, u16> {
        self.children(series)
            .filter_map(|season| {
                let number = season.kind.index().filter(|&number| number > 0)?;
                let last = self
                    .children(&season.id)
                    .filter(|episode| !episode.absolute_episode)
                    .filter_map(|episode| episode.episode_end.or_else(|| episode.kind.index()))
                    .max()?;
                Some((number, last))
            })
            .collect()
    }

    fn series_episode_label(&self, series: &str) -> Option<(String, Option<u16>)> {
        let series = self.items.get(series)?;
        let mut labels = BTreeMap::new();
        let mut total = 0;
        for episode in self
            .episodes(series)
            .filter(|episode| !episode.absolute_episode)
        {
            let Some(video) = episode.video() else {
                continue;
            };
            let Some(stem) = video.source.file().and_then(|file| file.path.file_stem()) else {
                continue;
            };
            let name = stem.to_string_lossy();
            let Some((title, year)) = episode_name::series_label(&name) else {
                continue;
            };
            let (count, _) = labels
                .entry((series_metadata::title_key(title), year))
                .or_insert_with(|| (0, title.to_owned()));
            *count += 1;
            total += 1;
        }
        labels.into_iter().find_map(|((_, year), (count, name))| {
            (count >= 2 && count > total / 2).then_some((name, year))
        })
    }

    pub fn movie_versions<'a>(&'a self, item: &'a Item) -> impl Iterator<Item = &'a Item> {
        let owner = item.watch_id();
        std::iter::once(item).chain(
            item.parent_id
                .as_deref()
                .filter(|_| item.version_label.is_some())
                .into_iter()
                .flat_map(|parent| self.children(parent))
                .filter(move |sibling| sibling.id != item.id && sibling.watch_id() == owner),
        )
    }

    fn version_aliases(&self) -> Vec<(&str, &str)> {
        self.items
            .values()
            .filter_map(|item| {
                item.version_owner
                    .as_deref()
                    .map(|owner| (item.id.as_str(), owner))
            })
            .collect()
    }

    fn insert(&mut self, item: Arc<Item>) {
        if let Some(parent) = &item.parent_id {
            let siblings = self.children.entry(parent.clone()).or_default();
            if let Some(index) = item.kind.index() {
                let offset = siblings.partition_point(|id| {
                    self.items[id]
                        .kind
                        .index()
                        .is_some_and(|existing| (existing, id) < (index, &item.id))
                });
                siblings.insert(offset, item.id.clone());
            } else {
                siblings.push(item.id.clone());
            }
        }
        self.items.insert(item.id.clone(), item);
    }

    async fn scan_movies(
        &mut self,
        library: &str,
        namespace: &str,
        root: &LibraryRoot,
        previous: &Self,
        cancel: &CancellationToken,
        owner: &CatalogState,
        remux: Option<&Remux>,
        metadata: Option<&Pass<'_>>,
        progress: &ScanProgress,
    ) -> Result<()> {
        let mut variants = BTreeMap::<PathBuf, Vec<Item>>::new();
        for entry in WalkDir::new(&root.path)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !entry.file_type().is_dir()
                    || !extras::reserved_directory(entry.path())
            })
        {
            ensure!(!cancel.is_cancelled(), "library scan cancelled");
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if container(path).is_none() || extras::named(path).is_some() {
                continue;
            }
            progress.checked.set(progress.checked.get() + 1);
            let id = stable_id(
                namespace,
                path.strip_prefix(&root.path)?
                    .as_os_str()
                    .as_encoded_bytes(),
            );
            let Some(video) = previous
                .open_video(path, &id, cancel, remux, owner, library, &root.path)
                .await
            else {
                continue;
            };
            let name = MovieName::read(&root.path, path);
            let mut nfo = MovieNfo::read(&root.path, path, &id)
                .map(|sidecar| sidecar.metadata)
                .unwrap_or_default();
            nfo.year = nfo.year.or(name.year);
            if let Some(old) = previous.items.get(&id) {
                nfo.title = nfo
                    .title
                    .or_else(|| old.local_title.then(|| old.name.clone()));
                nfo.plot = nfo.plot.or_else(|| old.overview.clone());
            }
            let mut movie = Item::new(
                id.clone(),
                Some(library),
                Kind::Movie(video),
                path,
                &name.file_title,
                nfo,
            );
            movie.media_root = Some(root.clone());
            if let Some(old) = previous.items.get(&id) {
                let mut browse = old.browse.clone();
                browse.include(&movie.browse);
                movie.browse = browse;
                movie.identified_tmdb = old.identified_tmdb;
                movie.manual_text.clone_from(&old.manual_text);
                movie.uploaded_primary = old.uploaded_primary.clone();
                movie.uploaded_backdrop = old.uploaded_backdrop.clone();
            }
            movie.discover_subtitles(path, previous.items.get(&id).map(Arc::as_ref));
            movie.primary = match Artwork::movie_primary(&id, path) {
                Ok(primary) => primary,
                Err(error) => {
                    report::warn(
                        format_args!("Movie poster for item={id} was rejected"),
                        format_args!("{error:#}"),
                    );
                    previous.items.get(&id).and_then(|old| old.primary.clone())
                }
            };
            let previous_backdrops = previous
                .items
                .get(&id)
                .map_or(&[][..], |old| &old.backdrops);
            movie.backdrops =
                match Artwork::movie_backdrops(&id, &root.path, path, previous_backdrops) {
                    Ok(backdrops) => backdrops,
                    Err(error) => {
                        report::warn(
                            format_args!("Movie backdrops for item={id} were rejected"),
                            format_args!("{error:#}"),
                        );
                        previous_backdrops.to_vec()
                    }
                };
            if let Some(metadata) = metadata {
                if let Some(old) = previous.items.get(&id) {
                    movie.online = old.online.clone();
                }
                movie.online = metadata.movie(&movie, &name).await;
            } else if let Some(old) = previous.items.get(&id) {
                movie.online = old.online.clone();
            }
            if let Some(label) = movie_version_label(&root.path, path)
                && (previous
                    .items
                    .get(&id)
                    .is_some_and(|item| item.version_label.is_some())
                    || has_movie_versions(&root.path, path))
            {
                movie.version_label = Some(label);
                variants
                    .entry(path.parent().expect("video in its folder").to_owned())
                    .or_default()
                    .push(movie);
            } else {
                let movie = Arc::new(movie);
                if !previous.items.contains_key(&id)
                    && !owner.publish_verified(
                        library,
                        root,
                        cancel,
                        std::slice::from_ref(&movie),
                    )?
                {
                    continue;
                }
                self.insert(movie);
            }
            progress.ready.set(progress.ready.get() + 1);
        }
        for (folder, mut group) in variants {
            let primary = group
                .iter()
                .min_by_key(|item| {
                    let old = previous.items.get(&item.id);
                    (
                        old.is_none_or(|old| old.alternate_version()),
                        item.added,
                        &item.id,
                    )
                })
                .expect("version folder has a verified file")
                .id
                .clone();
            let multiple = group.len() > 1;
            let versioned = multiple
                || group.iter().any(|item| {
                    previous
                        .items
                        .get(&item.id)
                        .is_some_and(|old| old.version_label.is_some())
                });
            let name = folder
                .file_name()
                .expect("version directory")
                .to_string_lossy();
            let (title, year) = title_from_filename(&name);
            for mut item in group.drain(..) {
                if !versioned {
                    item.version_label = None;
                } else {
                    item.version_owner = (item.id != primary).then(|| primary.clone());
                    if !item.local_title {
                        item.name = title.to_owned();
                    }
                    item.year = item.year.or(year);
                }
                self.insert(Arc::new(item));
            }
        }
        let folders: Vec<_> = self
            .children(library)
            .filter(|item| !item.alternate_version())
            .filter_map(|item| {
                let video = item.video()?;
                let file = video.source.file()?;
                if !dedicated_movie_directory(&root.path, &file.path).unwrap_or(false) {
                    return None;
                }
                Some((item.id.clone(), file.path.parent()?.to_owned()))
            })
            .collect();
        let extras = extras::Scan {
            previous,
            root,
            library,
            namespace,
            cancel,
            owner,
            remux,
            progress,
        };
        for (parent, folder) in folders {
            extras.add(self, &parent, &folder).await?;
        }
        Ok(())
    }

    async fn scan_shows(
        &mut self,
        library: &str,
        namespace: &str,
        root: &LibraryRoot,
        previous: &Self,
        cancel: &CancellationToken,
        owner: &CatalogState,
        remux: Option<&Remux>,
        metadata: Option<&Pass<'_>>,
        settings: &LibraryMetadata,
        lookup: Lookup,
        progress: &ScanProgress,
    ) -> Result<()> {
        for entry in WalkDir::new(&root.path)
            .min_depth(1)
            .max_depth(1)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
        {
            ensure!(!cancel.is_cancelled(), "library scan cancelled");
            let entry = entry?;
            if entry.file_type().is_dir() {
                self.scan_series(
                    library,
                    namespace,
                    root,
                    entry.path(),
                    previous,
                    cancel,
                    owner,
                    remux,
                    metadata,
                    settings,
                    lookup,
                    progress,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn scan_series(
        &mut self,
        library: &str,
        namespace: &str,
        library_root: &LibraryRoot,
        root: &Path,
        previous: &Self,
        cancel: &CancellationToken,
        owner: &CatalogState,
        remux: Option<&Remux>,
        metadata: Option<&Pass<'_>>,
        settings: &LibraryMetadata,
        lookup: Lookup,
        progress: &ScanProgress,
    ) -> Result<()> {
        let name = root.file_name().context("series directory name")?;
        let series_id = stable_id(namespace, name.as_encoded_bytes());
        let order = settings.series_order();
        let absolute_names = settings.enabled(MetadataKind::Series, Provider::AniList);
        let tmdb_seasons = settings.enabled(MetadataKind::Season, Provider::Tmdb);
        let tmdb_episodes = settings.enabled(MetadataKind::Episode, Provider::Tmdb);
        let old_series = previous.items.get(&series_id);
        let mut series = None::<Arc<Item>>;
        let mut seasons = BTreeMap::<u16, (Arc<Item>, Option<Option<tmdb::Season>>)>::new();
        for entry in WalkDir::new(root)
            .min_depth(1)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                !entry.file_type().is_dir() || !extras::reserved_directory(entry.path())
            })
        {
            ensure!(!cancel.is_cancelled(), "library scan cancelled");
            let entry = entry?;
            if !entry.file_type().is_file()
                || container(entry.path()).is_none()
                || extras::named(entry.path()).is_some()
            {
                continue;
            }
            let path = entry.path();
            progress.checked.set(progress.checked.get() + 1);
            let stem = path
                .file_stem()
                .context("episode filename")?
                .to_string_lossy();
            let nfo = Nfo::load(&[path.with_extension("nfo")]);
            let numbers = episode_name::coordinates(&stem);
            let directory = path.parent().context("episode directory")?;
            let season_folder = directory
                .ancestors()
                .take_while(|directory| *directory != root)
                .find_map(|directory| {
                    Some((
                        directory,
                        season_number(&directory.file_name()?.to_string_lossy())?,
                    ))
                });
            let season = nfo
                .season
                .or(numbers.as_ref().map(|numbers| numbers.season))
                .or(season_folder.map(|(_, number)| number));
            let id = stable_id(
                &series_id,
                path.strip_prefix(root)?.as_os_str().as_encoded_bytes(),
            );
            let old = previous.items.get(&id);
            let inferred = if nfo.episode.is_some() || numbers.is_some() {
                None
            } else if season.is_some() {
                episode_name::number_in_season(&stem)
            } else if absolute_names || old.is_some_and(|item| item.absolute_episode) {
                episode_name::absolute_number(&stem, &name.to_string_lossy())
            } else {
                None
            };
            let episode = nfo
                .episode
                .or(numbers.as_ref().map(|numbers| numbers.first))
                .or(inferred);
            let absolute = season.is_none() && inferred.is_some();
            let season = season.or_else(|| absolute.then_some(1));
            let Some(season) = season.filter(|&season| season == 0 || episode.is_some()) else {
                continue;
            };
            let Some(video) = previous
                .open_video(path, &id, cancel, remux, owner, library, &library_root.path)
                .await
            else {
                continue;
            };
            if series.is_none() {
                let mut item = Item::new(
                    series_id.clone(),
                    Some(library),
                    Kind::Series,
                    root,
                    &name.to_string_lossy(),
                    Nfo::load(&[root.join("tvshow.nfo")]),
                );
                item.media_root = Some(library_root.clone());
                item.primary = Artwork::find(&series_id, root, &["poster", "folder"]);
                item.backdrops = Artwork::find(&series_id, root, &["backdrop", "fanart"])
                    .into_iter()
                    .collect();
                item.thumb = Artwork::find(&series_id, root, &["thumb", "landscape"]);
                if let Some(old) = old_series {
                    item.identified_tmdb = old.identified_tmdb;
                    item.manual_text.clone_from(&old.manual_text);
                    item.identified_series = old.identified_series;
                    item.uploaded_primary.clone_from(&old.uploaded_primary);
                    item.uploaded_backdrop.clone_from(&old.uploaded_backdrop);
                    item.online.clone_from(&old.online);
                }
                item.online = owner
                    .series_fields(
                        &item,
                        &name.to_string_lossy(),
                        &order,
                        metadata,
                        lookup,
                        cancel,
                    )
                    .await;
                series = Some(Arc::new(item));
            }
            let series = series
                .as_ref()
                .expect("initialize series for its first episode");
            let same_identity =
                old_series.is_some_and(|old| old.online_identity() == series.online_identity());
            let (season_item, record) = match seasons.entry(season) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let folder = season_folder
                        .filter(|(_, number)| *number == season)
                        .map(|(path, _)| path);
                    let mut item = make_season(&series_id, season, folder, root);
                    if same_identity && let Some(old) = previous.items.get(&item.id) {
                        item.online.clone_from(&old.online);
                    }
                    entry.insert((Arc::new(item), None))
                }
            };
            let mut item = Item::new(
                id.clone(),
                Some(&season_item.id),
                Kind::Episode(episode, video),
                path,
                &stem,
                nfo,
            );
            item.absolute_episode = absolute;
            item.episode_end = numbers
                .filter(|numbers| episode == Some(numbers.first))
                .and_then(|numbers| numbers.last);
            item.discover_subtitles(path, previous.items.get(&id).map(Arc::as_ref));
            item.primary = Artwork::find(
                &id,
                directory,
                &[&format!("{stem}-thumb"), &format!("{stem}-poster"), &stem],
            );
            if same_identity
                && let Some(old) = previous.items.get(&id)
                && old.absolute_episode == item.absolute_episode
                && old.kind.index() == item.kind.index()
                && old.parent_id == item.parent_id
            {
                item.online.clone_from(&old.online);
            }
            if let Some(metadata) = metadata
                && let Some(series_id) = series.online.id
                && (tmdb_seasons && !metadata.complete(season_item)
                    || tmdb_episodes && episode.is_some() && !absolute && !metadata.complete(&item))
            {
                if record.is_none() {
                    let fetched = metadata.season(series_id, season).await;
                    if tmdb_seasons && let Some(fetched) = &fetched {
                        let online = metadata.season_fields(season_item, fetched).await;
                        Arc::make_mut(season_item).online = online;
                        if let Some(published) = self.items.get_mut(&season_item.id) {
                            *published = season_item.clone();
                        }
                    } else if tmdb_seasons && lookup.automatic() && metadata.network_allowed() {
                        Arc::make_mut(season_item).online.checked_at = Some(jiff::Timestamp::now());
                        if let Some(published) = self.items.get_mut(&season_item.id) {
                            *published = season_item.clone();
                        }
                    }
                    *record = Some(fetched);
                }
                if tmdb_episodes
                    && episode.is_some()
                    && !absolute
                    && let Some(Some(record)) = record
                {
                    item.online = metadata.episode(&item, record).await;
                } else if tmdb_episodes
                    && episode.is_some()
                    && !absolute
                    && lookup.automatic()
                    && !metadata.complete(&item)
                    && metadata.network_allowed()
                {
                    item.online.checked_at = Some(jiff::Timestamp::now());
                }
            } else if let Some(fields) = owner
                .external_episode(series, settings, &item, season, lookup, true, cancel)
                .await
            {
                item.online = fields;
            }
            let branch = [series.clone(), season_item.clone(), Arc::new(item)];
            if !previous.items.contains_key(&id)
                && !owner.publish_verified(library, library_root, cancel, &branch)?
            {
                continue;
            }
            for item in branch {
                if !self.items.contains_key(&item.id) {
                    self.insert(item);
                }
            }
            progress.ready.set(progress.ready.get() + 1);
        }
        if let Some(series) = series {
            extras::Scan {
                previous,
                root: library_root,
                library,
                namespace,
                cancel,
                owner,
                remux,
                progress,
            }
            .add(self, &series.id, root)
            .await?;
        }
        Ok(())
    }

    async fn open_video(
        &self,
        path: &Path,
        id: &str,
        cancel: &CancellationToken,
        remux: Option<&Remux>,
        owner: &CatalogState,
        library: &str,
        root: &Path,
    ) -> Option<Arc<Video>> {
        let container = container(path)?;
        let previous = self.items.get(id).and_then(|item| item.video());
        let probe = async {
            let source = Source::open(path)?;
            if let Some(video) = &previous
                && let Some(reused) = video.reuse(&source, cancel).await?
            {
                return Ok(reused);
            }
            let video = Video::probe(source, container, cancel, remux).await?;
            ensure!(
                video.accepts_snapshot(&Source::open(path)?),
                "{} changed during indexing",
                path.display()
            );
            Ok::<_, anyhow::Error>(Arc::new(video))
        };
        match probe.await {
            Ok(video) => {
                owner.clear_scan_issue(path);
                Some(video)
            }
            Err(error) => {
                if !cancel.is_cancelled() {
                    let reason = media_probe_reason(&error);
                    owner.record_scan_issue(path, root, library, Some(id), reason);
                    let action = if previous.is_some() {
                        "kept previous descriptors"
                    } else {
                        "skipped new file"
                    };
                    report::warn(
                        format_args!("Could not read video item={id} ({action}): {reason}"),
                        format_args!("{error:#}"),
                    );
                }
                previous
            }
        }
    }
}

fn media_probe_reason(error: &anyhow::Error) -> &'static str {
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            match io.kind() {
                std::io::ErrorKind::PermissionDenied => {
                    return "Media probe failed: permission denied";
                }
                std::io::ErrorKind::NotFound => return "Media probe failed: file or tool missing",
                _ => {}
            }
        }
        if cause.is::<serde_json::Error>() {
            return "Media probe failed: invalid probe metadata";
        }
        // Only report known result classes. FFprobe can include filenames and
        // stream metadata before these errors in its stderr.
        let message = cause.to_string();
        if message.ends_with("Permission denied") {
            return "Media probe failed: permission denied";
        }
        if message.ends_with("Invalid data found when processing input") {
            return "Media probe failed: invalid media data";
        }
        if message.ends_with(" has no timed video") {
            return "Media probe failed: no timed video";
        }
        if message == "media tool timed out" || message.contains("packet scan timed out") {
            return "Media probe failed: probe deadline exceeded";
        }
    }
    "Media probe failed"
}

fn make_season(series: &str, number: u16, folder: Option<&Path>, show_root: &Path) -> Item {
    let id = stable_id(series, &number.to_be_bytes());
    let name = if number == 0 {
        "Specials".into()
    } else {
        format!("Season {number}")
    };
    let nfo = folder.map_or_else(Nfo::default, |folder| {
        Nfo::load(&[folder.join("season.nfo")])
    });
    let mut item = Item::new(
        id.clone(),
        Some(series),
        Kind::Season(number),
        folder.unwrap_or(show_root),
        &name,
        nfo,
    );
    item.primary = folder
        .and_then(|folder| Artwork::find(&id, folder, &["poster", "folder"]))
        .or_else(|| Artwork::find(&id, show_root, &[&format!("season{number:02}-poster")]));
    item
}

fn season_number(name: &str) -> Option<u16> {
    let name = name.to_ascii_lowercase();
    if name == "specials" {
        Some(0)
    } else {
        name.strip_prefix("season")?.trim().parse().ok()
    }
}

fn container(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => Some("mp4"),
        "mkv" => Some("mkv"),
        "webm" => Some("webm"),
        "mov" => Some("mov"),
        "flv" => Some("flv"),
        "avi" => Some("avi"),
        "ts" | "m2ts" => Some("ts"),
        _ => None,
    }
}

impl Video {
    fn accepts_snapshot(&self, current: &Source) -> bool {
        self.source
            .file()
            .is_some_and(|file| file == current || (self.growing() && file.accepts_append(current)))
    }

    async fn reuse(
        self: &Arc<Self>,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<Self>>> {
        if !cfg!(unix)
            || !self.accepts_snapshot(source)
            || (self.container == "ts" && source.recording_marker().await? != self.growing())
        {
            return Ok(None);
        }
        if self.chapters.is_some() {
            return Ok(Some(self.clone()));
        }
        // Backfill older catalogue records without rediscovering streams or packet indexes.
        let mut command = Self::ffprobe(&self.container);
        command.args([
            "-show_chapters",
            "-show_entries",
            "chapter=start_time:chapter_tags=title",
        ]);
        let output = Self::run_probe(command, &source.path, cancel, Duration::from_secs(8)).await?;
        ensure!(output.status.success(), "could not read chapter metadata");
        ensure!(
            *source == Source::open(&source.path)?,
            "media changed while reading chapters"
        );
        let probe: ProbeChapters = serde_json::from_slice(&output.stdout)?;
        let mut video = self.as_ref().clone();
        video.chapters = Some(probe.timeline(video.duration));
        Ok(Some(Arc::new(video)))
    }

    pub fn growing(&self) -> bool {
        self.clock == TransportClock::Growing
    }

    pub fn discontinuous(&self) -> bool {
        self.clock == TransportClock::Spliced
    }

    pub fn duration_ticks(&self) -> Option<i64> {
        self.duration
    }

    pub fn zero_based_matroska_duration(&self) -> Option<i64> {
        self.duration
            .filter(|_| self.container == "mkv" && self.starts_at_zero)
    }

    async fn probe_tcp(address: SocketAddr, cancel: &CancellationToken) -> Result<Self> {
        let source = VideoSource::Tcp(address);
        let mut command = Self::ffprobe("ts");
        command.args([
            "-protocol_whitelist",
            "tcp",
            "-timeout",
            "2000000",
            "-analyzeduration",
            "1000000",
            "-probesize",
            "262144",
            "-f",
            "mpegts",
            "-show_format",
            "-show_streams",
            "-show_programs",
        ]);
        let output = Self::run_probe(
            command,
            Path::new(source.label().as_ref()),
            cancel,
            Duration::from_secs(8),
        )
        .await?;
        Self::from_probe(source, "ts", output)
    }

    async fn probe(
        source: Source,
        container: &str,
        cancel: &CancellationToken,
        remux: Option<&Remux>,
    ) -> Result<Self> {
        let mut command = Self::ffprobe(container);
        let growing = cfg!(unix) && container == "ts" && source.recording_marker().await?;
        command.args(["-show_format", "-show_streams", "-show_chapters"]);
        if container == "ts" {
            command.arg("-show_programs");
        }
        let output =
            Self::run_probe(command, &source.path, cancel, Duration::from_secs(30)).await?;
        let mut video = Self::from_probe(VideoSource::File(source), container, output)?;
        let file = video.source.file().expect("probe a local file");
        if cfg!(unix) && container == "ts" {
            if growing {
                video.clock = TransportClock::Growing;
            } else if let Some(remux) = remux
                // Broadcast recordings can reset their clock. Blu-ray .m2ts
                // inputs use the descriptor runtime and the ordinary HLS index.
                && file.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
                && let Some(duration) = remux.transport_runtime(file, cancel).await?
            {
                video.duration = Some(duration);
                video.clock = TransportClock::Spliced;
            }
        }
        if container == "mkv"
            && let Some(track) = video
                .tracks
                .iter_mut()
                .find(|track| track.codec_type == "video")
                .filter(|track| track.needs_frame_color())
        {
            // Matroska may omit Colour fields that HEVC carries in its coded VUI.
            let frames = Self::probe_frame_color(&file.path, track.index, cancel).await;
            ensure!(!cancel.is_cancelled(), "media probe cancelled");
            match frames {
                Ok(Some(color)) => track.fill_frame_color(color),
                Ok(None) => {}
                Err(error) => report::warn(
                    format_args!("Could not read coded color metadata"),
                    format_args!("{error:#}"),
                ),
            }
        }
        Ok(video)
    }

    async fn probe_frame_color(
        path: &Path,
        index: i32,
        cancel: &CancellationToken,
    ) -> Result<Option<FrameColor>> {
        let mut command = Self::ffprobe("mkv");
        command.args([
            "-probesize",
            "2097152",
            "-analyzeduration",
            "1000000",
            "-threads",
            "2",
            "-select_streams",
            &index.to_string(),
            "-skip_frame",
            "nokey",
            "-read_intervals",
            "%+#16",
            "-show_frames",
            "-show_entries",
            "frame=color_transfer,color_space,color_primaries",
        ]);
        let output = Self::run_probe(command, path, cancel, Duration::from_secs(5)).await?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let frames: ProbeFrames = serde_json::from_slice(&output.stdout)?;
        Ok(frames.frames.into_iter().next())
    }

    async fn run_probe(
        mut command: Command,
        path: &Path,
        cancel: &CancellationToken,
        timeout: Duration,
    ) -> Result<Output> {
        ensure!(!cancel.is_cancelled(), "media probe cancelled");
        command.args(["-of", "json"]).arg(path);
        crate::process::output(command, timeout, cancel)
            .await
            .with_context(|| format!("ffprobe {}", path.display()))
    }

    fn ffprobe(container: &str) -> Command {
        let mut command = Command::new("ffprobe");
        command.args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            match container {
                "ts" => "mpegts",
                "avi" => "avi",
                _ => "mov,matroska,webm,flv",
            },
        ]);
        command
    }

    fn from_probe(source: VideoSource, container: &str, output: Output) -> Result<Self> {
        let label = source.label();
        ensure!(
            output.status.success(),
            "{}: {}",
            label,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let Probe {
            format,
            streams,
            programs,
            chapters,
        } = serde_json::from_slice(&output.stdout)
            .with_context(|| format!("read ffprobe metadata for {label}"))?;
        ensure!(
            container != "ts" || programs.len() == 1,
            "{} must contain one MPEG-TS program",
            label
        );
        let duration = format
            .duration
            .and_then(|s| s.parse::<f64>().ok())
            .map(|seconds| (seconds * (1000 * TICKS_PER_MS) as f64).round() as i64)
            .unwrap_or(0);
        let fonts = streams.iter().filter_map(Track::font_attachment).collect();
        let tracks: Vec<_> = streams
            .into_iter()
            .filter(|stream| {
                stream.disposition.attached_pic == 0
                    && (matches!(stream.codec_type.as_str(), "video" | "audio")
                        || (source.file().is_some() && stream.codec_type == "subtitle"))
            })
            .collect();
        ensure!(
            (duration > 0 || source.file().is_none())
                && tracks.iter().any(|track| track.codec_type == "video"),
            "{} has no timed video",
            label
        );
        let duration = source.file().map(|_| duration);
        Ok(Self {
            source,
            duration,
            starts_at_zero: format
                .start_time
                .and_then(|value| value.parse::<f64>().ok())
                == Some(0.0),
            container: container.into(),
            clock: TransportClock::Continuous,
            bitrate: format.bit_rate.and_then(|value| value.parse().ok()),
            tracks,
            fonts,
            chapters: Some(chapters.timeline(duration)),
        })
    }

    pub fn default_audio(&self, prefs: &PlaybackPreferences) -> Option<&Track> {
        self.tracks
            .iter()
            .filter(|track| track.codec_type == "audio")
            .max_by_key(|track| {
                (
                    prefs.play_default_audio_track && track.disposition.default != 0,
                    subtitles::language_matches(
                        track.language(),
                        prefs.audio_language_preference.as_deref(),
                    ),
                    std::cmp::Reverse(track.index),
                )
            })
    }
}

fn title_from_filename(stem: &str) -> (&str, Option<u16>) {
    if let Some((title, year)) = stem
        .strip_suffix(')')
        .and_then(|stem| stem.rsplit_once(" ("))
        && year.len() == 4
        && let Ok(year) = year.parse()
    {
        return (title, Some(year));
    }
    (stem, None)
}

impl Track {
    fn has_color_value(value: &Option<String>) -> bool {
        value
            .as_deref()
            .is_some_and(|value| !matches!(value, "" | "unknown" | "unspecified"))
    }

    fn needs_frame_color(&self) -> bool {
        self.codec_name.as_deref() == Some("hevc")
            && self.profile.as_deref() == Some("Main 10")
            && self.pix_fmt.as_deref() == Some("yuv420p10le")
            && self.progressive()
            && !self.dolby_vision()
            && [
                &self.color_transfer,
                &self.color_space,
                &self.color_primaries,
            ]
            .into_iter()
            .any(|value| !Self::has_color_value(value))
    }

    fn fill_frame_color(&mut self, frame: FrameColor) {
        for (stream, decoded) in [
            (&mut self.color_transfer, frame.color_transfer),
            (&mut self.color_space, frame.color_space),
            (&mut self.color_primaries, frame.color_primaries),
        ] {
            if !Self::has_color_value(stream) && Self::has_color_value(&decoded) {
                *stream = decoded;
            }
        }
    }

    fn embedded_subtitle(&self) -> Option<EmbeddedSubtitle> {
        match (self.codec_type.as_str(), self.codec_name.as_deref()) {
            ("subtitle", Some("hdmv_pgs_subtitle")) => Some(EmbeddedSubtitle::Pgs),
            ("subtitle", Some("ass")) => Some(EmbeddedSubtitle::Ass),
            _ => None,
        }
    }

    fn subtitle_choice(&self, index: i32) -> subtitles::Choice<'_> {
        subtitles::Choice {
            index,
            language: self.language(),
            default: self.disposition.default != 0,
            forced: self.disposition.forced != 0,
            external: false,
        }
    }

    fn subtitle_language(&self) -> &str {
        let Some(code) = self.language().filter(|code| !code.trim().is_empty()) else {
            return "Undefined";
        };
        subtitles::language(code).map_or(code, |(_, name)| name)
    }

    fn subtitle_display_title(&self, codec: Option<&str>) -> String {
        let mut parts = vec![self.subtitle_language()];
        if self.disposition.hearing_impaired != 0 {
            parts.push("Hearing Impaired");
        }
        if self.disposition.default != 0 {
            parts.push("Default");
        }
        if self.disposition.forced != 0 {
            parts.push("Forced");
        }
        let codec = codec.map(str::to_ascii_uppercase);
        parts.extend(codec.as_deref());
        if let Some(title) = self
            .tags
            .get("title")
            .map(|title| title.trim())
            .filter(|title| !title.is_empty())
        {
            let folded = title.to_lowercase();
            parts.retain(|label| !folded.contains(&label.to_lowercase()));
            parts.insert(0, title);
        }
        parts.join(" - ")
    }

    fn progressive(&self) -> bool {
        self.field_order
            .as_deref()
            .is_none_or(|order| matches!(order, "progressive" | "unknown"))
    }

    pub fn is_interlaced(&self) -> bool {
        matches!(self.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt"))
    }

    fn progressive_sdr_420(&self) -> bool {
        self.progressive() && self.sdr_420()
    }

    pub fn is_limited_bt709(&self) -> bool {
        self.color_range.as_deref() == Some("tv")
            && self.color_primaries.as_deref() == Some("bt709")
            && self.color_transfer.as_deref() == Some("bt709")
            && self.color_space.as_deref() == Some("bt709")
    }

    fn sdr8_color(&self) -> Sdr8Color {
        if self.is_limited_bt709() {
            Sdr8Color::Bt709
        } else if self.pix_fmt.as_deref() == Some("yuv420p")
            && self.color_range.as_deref() != Some("pc")
            && [
                &self.color_space,
                &self.color_transfer,
                &self.color_primaries,
            ]
            .into_iter()
            .all(|value| !Self::has_color_value(value))
        {
            Sdr8Color::Unspecified
        } else {
            Sdr8Color::Other
        }
    }

    fn sdr_420(&self) -> bool {
        matches!(self.pix_fmt.as_deref(), Some("yuv420p" | "yuvj420p"))
            && !matches!(
                self.color_transfer.as_deref(),
                Some("smpte2084" | "arib-std-b67")
            )
    }

    fn dolby_vision_configuration(&self) -> Option<&TrackSideData> {
        self.side_data_list
            .iter()
            .find(|data| data.side_data_type == "DOVI configuration record")
    }

    fn dolby_vision(&self) -> bool {
        matches!(
            self.codec_tag_string.as_deref(),
            Some("dvh1" | "dvhe" | "dav1" | "dovi")
        ) || self.dolby_vision_configuration().is_some()
    }

    fn dolby_vision_single_layer(&self, profile: u8, compatibility_id: u8) -> bool {
        self.dolby_vision_configuration().is_some_and(|data| {
            data.dv_profile == Some(profile)
                && data.dv_bl_signal_compatibility_id == Some(compatibility_id)
                && data.rpu_present_flag == Some(1)
                && data.bl_present_flag == Some(1)
                && data.el_present_flag == Some(0)
        })
    }

    fn main10_input(&self) -> Option<(Main10Codec, Main10Color)> {
        let codec = match (self.codec_name.as_deref(), self.profile.as_deref()) {
            (Some("hevc"), Some("Main 10")) => Main10Codec::Hevc,
            (Some("av1"), Some("Main")) => Main10Codec::Av1,
            (Some("vp9"), Some("Profile 2")) => Main10Codec::Vp9,
            _ => return None,
        };
        if self.pix_fmt.as_deref() != Some("yuv420p10le") || !self.progressive() {
            return None;
        }
        if codec == Main10Codec::Hevc
            && self.dolby_vision_single_layer(5, 0)
            && self
                .color_space
                .as_deref()
                .is_none_or(|space| matches!(space, "ipt-c2" | "unknown"))
        {
            return Some((codec, Main10Color::DolbyVision5));
        }
        if self.color_range.as_deref() != Some("tv") {
            return None;
        }
        let color = match (
            self.color_primaries.as_deref(),
            self.color_transfer.as_deref(),
            self.color_space.as_deref(),
        ) {
            (Some("bt709"), Some("bt709"), Some("bt709")) => Some(Main10Color::Bt709),
            (Some("bt2020"), Some("smpte2084"), Some("bt2020nc")) => Some(Main10Color::Hdr10),
            (Some("bt2020"), Some("arib-std-b67"), Some("bt2020nc")) => Some(Main10Color::Hlg),
            _ if codec == Main10Codec::Hevc
                && !self.dolby_vision()
                && [
                    &self.color_primaries,
                    &self.color_transfer,
                    &self.color_space,
                ]
                .into_iter()
                .all(|value| !Self::has_color_value(value))
                && !self.side_data_list.iter().any(|data| {
                    matches!(
                        data.side_data_type.as_str(),
                        "Mastering display metadata" | "Content light level metadata"
                    )
                }) =>
            {
                Some(Main10Color::UnspecifiedSdr)
            }
            _ => None,
        }?;
        if codec != Main10Codec::Hevc {
            return (color == Main10Color::Hdr10 && !self.dolby_vision()).then_some((codec, color));
        }
        // Profile 8.1 has an independently decodable HDR10 base layer.
        (!self.dolby_vision()
            || (color == Main10Color::Hdr10 && self.dolby_vision_single_layer(8, 1)))
        .then_some((codec, color))
    }

    fn video_range_type(&self) -> Option<&'static str> {
        if self.codec_type != "video" {
            return None;
        }
        if self.dolby_vision() {
            return Some(
                if self.dolby_vision_single_layer(8, 1)
                    && self.main10_input() == Some((Main10Codec::Hevc, Main10Color::Hdr10))
                {
                    "DOVIWithHDR10"
                } else {
                    "DOVI"
                },
            );
        }
        match self.color_transfer.as_deref() {
            Some("arib-std-b67") => Some("HLG"),
            Some("smpte2084") => {
                matches!(self.main10_input(), Some((_, Main10Color::Hdr10))).then_some("HDR10")
            }
            _ => Some("SDR"),
        }
    }

    pub fn h264_input(&self) -> Option<(H264Input, FrameSize)> {
        let size = self.frame_size()?;
        let input = if let Some((codec, color)) = self.main10_input() {
            H264Input::Main10 { codec, color }
        } else if matches!(self.codec_name.as_deref(), Some("mpeg2video" | "h264"))
            && self.is_interlaced()
            && self.sdr_420()
        {
            H264Input::Interlaced
        } else if self.progressive_sdr_420() {
            let color = self.sdr8_color();
            let decoder = match (self.codec_name.as_deref(), self.profile.as_deref()) {
                (Some("mpeg4" | "h264"), _) | (Some("hevc"), Some("Main")) => None,
                (Some("av1"), Some("Main")) => Some(ExplicitVideoDecoder::Av1),
                (Some("vp9"), Some("Profile 0")) => Some(ExplicitVideoDecoder::Vp9),
                _ => return None,
            };
            decoder.map_or_else(
                || {
                    let native = match (self.codec_name.as_deref(), self.profile.as_deref()) {
                        (Some("h264"), Some("Constrained Baseline" | "Baseline")) => {
                            Some(Sdr8Decoder::AvcBaseline)
                        }
                        (Some("h264"), Some("Main")) => Some(Sdr8Decoder::AvcMain),
                        (Some("h264"), Some("High")) => Some(Sdr8Decoder::AvcHigh),
                        (Some("hevc"), Some("Main")) => Some(Sdr8Decoder::HevcMain),
                        _ => None,
                    };
                    H264Input::Sdr8 {
                        decoder: native,
                        color,
                    }
                },
                |decoder| H264Input::Profile0 { decoder, color },
            )
        } else {
            return None;
        };
        let (max_width, max_height, max_rate) = match input {
            H264Input::Main10 {
                color: Main10Color::Bt709 | Main10Color::UnspecifiedSdr,
                ..
            } => (3840, 2160, 60.0),
            H264Input::Main10 { .. } => (3840, 2160, 30.0),
            H264Input::Interlaced => (1920, 1080, 30.0),
            H264Input::Sdr8 { .. } | H264Input::Profile0 { .. } => (1920, 1080, 60.0),
        };
        (size.width > 0
            && size.width <= max_width
            && size.width.is_multiple_of(2)
            && size.height > 0
            && size.height <= max_height
            && size.height.is_multiple_of(2)
            && self
                .frame_rate()
                .is_some_and(|rate| rate > 0.0 && rate <= max_rate))
        .then_some((input, size))
    }

    pub fn hls_copy_compatible(&self) -> bool {
        match self.codec_name.as_deref() {
            Some("h264") => {
                self.progressive_sdr_420()
                    && matches!(
                        self.profile.as_deref(),
                        Some("Constrained Baseline" | "Baseline" | "Main" | "High")
                    )
            }
            Some("aac") => self.profile.as_deref() == Some("LC"),
            Some("opus") => {
                self.sample_rate() == Some(48_000) && matches!(self.channels(), Some(1 | 2))
            }
            _ => false,
        }
    }

    pub fn hevc_hls_copy_compatible(&self) -> bool {
        self.codec_name.as_deref() == Some("hevc")
            && self.profile.as_deref() == Some("Main")
            && self.progressive_sdr_420()
            && !self.dolby_vision()
    }

    pub fn is_hevc_hdr10(&self) -> bool {
        self.main10_input() == Some((Main10Codec::Hevc, Main10Color::Hdr10)) && !self.dolby_vision()
    }

    pub fn channels(&self) -> Option<u32> {
        self.channels
    }

    pub fn frame_size(&self) -> Option<FrameSize> {
        Some(FrameSize {
            width: self.width?,
            height: self.height?,
        })
    }

    pub fn channel_layout(&self) -> Option<&str> {
        self.channel_layout.as_deref()
    }

    fn font_attachment(&self) -> Option<FontAttachment> {
        if self.codec_type != "attachment" {
            return None;
        }
        let mime = self.tags.get("mimetype")?;
        if !matches!(
            mime.as_str(),
            "application/x-truetype-font"
                | "application/x-font-ttf"
                | "application/vnd.ms-opentype"
                | "application/font-sfnt"
                | "font/ttf"
                | "font/otf"
        ) {
            return None;
        }
        let size = self
            .extradata_size
            .filter(|size| (1..=8 * 1024 * 1024).contains(size))?;
        Some(FontAttachment {
            index: self.index,
            size,
            filename: self.tags.get("filename")?.clone(),
            mime: mime.clone(),
        })
    }

    pub fn sample_rate(&self) -> Option<u32> {
        self.sample_rate.as_deref()?.parse().ok()
    }

    pub fn bitrate(&self) -> Option<u64> {
        self.bit_rate
            .as_ref()
            .into_iter()
            .chain(self.tags.get("BPS-eng").or_else(|| self.tags.get("BPS")))
            .filter_map(|value| value.parse().ok())
            .find(|rate| *rate > 0)
    }

    fn bit_depth(&self) -> Option<u32> {
        match self.pix_fmt.as_deref()? {
            "yuv420p" | "yuvj420p" => Some(8),
            "yuv420p10le" | "yuv420p10be" => Some(10),
            _ => None,
        }
    }

    pub fn frame_rate(&self) -> Option<f64> {
        let (numerator, denominator) = self.avg_frame_rate.as_deref()?.split_once('/')?;
        let rate = numerator.parse::<f64>().ok()? / denominator.parse::<f64>().ok()?;
        rate.is_finite().then_some(rate)
    }

    pub fn capability(&self, property: &str) -> Option<String> {
        match property {
            "VideoProfile" | "AudioProfile" => self.profile.clone(),
            "VideoLevel" => self.level.map(|n| n.to_string()),
            "Width" => self.width.map(|n| n.to_string()),
            "Height" => self.height.map(|n| n.to_string()),
            "VideoFramerate" => self.frame_rate().map(|rate| rate.to_string()),
            "AudioChannels" => self.channels.map(|n| n.to_string()),
            "AudioSampleRate" => self.sample_rate.clone(),
            "VideoBitrate" | "AudioBitrate" => self.bitrate().map(|rate| rate.to_string()),
            "VideoBitDepth" => self.bit_depth().map(|depth| depth.to_string()),
            "VideoRangeType" => self.video_range_type().map(str::to_owned),
            "IsInterlaced" => Some(self.is_interlaced().to_string()),
            _ => None,
        }
    }

    pub fn language(&self) -> Option<&str> {
        self.tags
            .get("language")
            .map(String::as_str)
            .filter(|value| *value != "und")
    }

    fn dto(&self, index: i32, embedded: Option<EmbeddedSubtitle>) -> Value {
        let frame_rate = self.frame_rate();
        let subtitle = self.codec_type == "subtitle";
        let codec = embedded
            .map(EmbeddedSubtitle::wire_name)
            .or(self.codec_name.as_deref());
        let display_title = if subtitle {
            Some(Cow::Owned(self.subtitle_display_title(codec)))
        } else {
            self.tags
                .get("title")
                .or(self.codec_name.as_ref())
                .map(|title| Cow::Borrowed(title.as_str()))
        };
        json!({
            "Index": index, "Type": match self.codec_type.as_str() {
                "audio" => "Audio", "video" => "Video", _ => "Subtitle",
            },
            "Codec": codec, "CodecTag": self.codec_tag_string, "Profile": self.profile,
            "Width": self.width, "Height": self.height, "Channels": self.channels, "Level": self.level,
            "BitRate": self.bitrate(), "BitDepth": self.bit_depth(),
            "SampleRate": self.sample_rate.as_deref().and_then(|value| value.parse::<u32>().ok()),
            "PixelFormat": self.pix_fmt, "AverageFrameRate": frame_rate, "RealFrameRate": frame_rate,
            "ColorSpace": self.color_space, "ColorTransfer": self.color_transfer, "ColorPrimaries": self.color_primaries,
            "VideoRangeType": self.video_range_type(),
            "IsInterlaced": self.is_interlaced(),
            "Language": self.tags.get("language"), "Title": self.tags.get("title"),
            "DisplayTitle": display_title,
            "LocalizedLanguage": subtitle.then(|| self.subtitle_language()),
            "IsDefault": self.disposition.default != 0, "IsForced": self.disposition.forced != 0,
            "IsHearingImpaired": self.disposition.hearing_impaired != 0,
            "IsExternal": false, "SupportsExternalStream": false,
            "IsTextSubtitleStream": self.codec_name.as_deref().is_some_and(|codec| matches!(codec, "ass" | "subrip" | "mov_text" | "webvtt"))
        })
    }
}

#[cfg(test)]
mod track_tests {
    use super::{ExplicitVideoDecoder, H264Input, Sdr8Color, Track};
    use serde_json::json;

    #[test]
    fn interlaced_video_reports_field_order_and_requires_deinterlacing() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "mpeg2video",
            "width": 1920, "height": 1080, "pix_fmt": "yuv420p", "avg_frame_rate": "30000/1001",
        });
        for codec in ["mpeg2video", "h264"] {
            stream["codec_name"] = json!(codec);
            stream["profile"] = json!(if codec == "h264" { "High" } else { "Main" });
            for order in ["tt", "bb", "tb", "bt"] {
                stream["field_order"] = json!(order);
                let track: Track = serde_json::from_value(stream.clone()).unwrap();
                assert_eq!(track.capability("IsInterlaced").as_deref(), Some("true"));
                assert!(matches!(
                    track.h264_input(),
                    Some((H264Input::Interlaced, _))
                ));
                assert!(!track.hls_copy_compatible());
            }
            stream["field_order"] = json!("progressive");
            let track: Track = serde_json::from_value(stream.clone()).unwrap();
            assert_eq!(track.capability("IsInterlaced").as_deref(), Some("false"));
            if codec == "h264" {
                assert!(track.hls_copy_compatible());
                assert!(matches!(
                    track.h264_input(),
                    Some((
                        H264Input::Sdr8 {
                            decoder: Some(_),
                            ..
                        },
                        _
                    ))
                ));
            } else {
                assert!(track.h264_input().is_none());
            }
        }
    }

    #[test]
    fn vp9_profile_zero_is_eligible_for_h264_conversion() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "vp9", "profile": "Profile 0",
            "width": 1920, "height": 1080, "avg_frame_rate": "24/1", "pix_fmt": "yuv420p",
            "color_range": "tv", "color_space": "bt709", "color_transfer": "bt709",
            "color_primaries": "bt709",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(matches!(
            track.h264_input(),
            Some((
                H264Input::Profile0 {
                    decoder: ExplicitVideoDecoder::Vp9,
                    color: Sdr8Color::Bt709,
                },
                _
            ))
        ));
        assert!(!track.hls_copy_compatible());
        stream["profile"] = json!("Profile 2");
        stream["pix_fmt"] = json!("yuv420p10le");
        let track: Track = serde_json::from_value(stream).unwrap();
        assert!(track.h264_input().is_none());
    }

    #[test]
    fn opus_copy_accepts_ordinary_mono_and_stereo() {
        let mut stream = json!({
            "index": 1, "codec_type": "audio", "codec_name": "opus",
            "channels": 2, "sample_rate": "48000"
        });
        for (channels, supported) in [(1, true), (2, true), (6, false)] {
            stream["channels"] = json!(channels);
            let track: Track = serde_json::from_value(stream.clone()).unwrap();
            assert_eq!(track.hls_copy_compatible(), supported);
        }
    }

    #[test]
    fn av1_h264_input_accepts_eight_bit_sdr_main_profile() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "av1", "profile": "Main",
            "width": 1920, "height": 1080, "avg_frame_rate": "24/1",
            "pix_fmt": "yuv420p", "color_range": "tv", "color_space": "bt709",
            "color_transfer": "bt709", "color_primaries": "bt709",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(matches!(
            track.h264_input(),
            Some((
                H264Input::Profile0 {
                    decoder: ExplicitVideoDecoder::Av1,
                    color: Sdr8Color::Bt709
                },
                _
            ))
        ));
        stream["color_primaries"] = json!(null);
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(matches!(
            track.h264_input(),
            Some((
                H264Input::Profile0 {
                    decoder: ExplicitVideoDecoder::Av1,
                    color: Sdr8Color::Other
                },
                _
            ))
        ));
        stream["color_transfer"] = json!("smpte2084");
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(track.h264_input().is_none());
        stream["color_transfer"] = json!("bt709");
        stream["pix_fmt"] = json!("yuv420p10le");
        let track: Track = serde_json::from_value(stream).unwrap();
        assert!(track.h264_input().is_none());
    }

    #[test]
    fn av1_hdr10_uses_the_av1_decoder_and_pq_tone_mapping() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "av1", "profile": "Main",
            "width": 3840, "height": 2160, "avg_frame_rate": "24/1",
            "pix_fmt": "yuv420p10le", "color_range": "tv", "color_space": "bt2020nc",
            "color_transfer": "smpte2084", "color_primaries": "bt2020",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert_eq!(track.video_range_type(), Some("HDR10"));
        let (input, _) = track.h264_input().unwrap();
        assert!(matches!(
            input,
            H264Input::Main10 {
                color: super::Main10Color::Hdr10,
                ..
            }
        ));
        assert!(matches!(
            input.explicit_decoder(),
            Some(ExplicitVideoDecoder::Av1)
        ));

        for (property, unsupported) in [
            ("profile", "Professional"),
            ("pix_fmt", "yuv420p"),
            ("color_range", "pc"),
            ("color_transfer", "arib-std-b67"),
            ("codec_tag_string", "dav1"),
            ("avg_frame_rate", "60000/1001"),
        ] {
            let mut other = stream.clone();
            other[property] = json!(unsupported);
            let other: Track = serde_json::from_value(other).unwrap();
            assert!(other.h264_input().is_none(), "{property}={unsupported}");
        }
        stream["side_data_list"] = json!([{ "side_data_type": "DOVI configuration record" }]);
        let dovi: Track = serde_json::from_value(stream).unwrap();
        assert_eq!(dovi.video_range_type(), Some("DOVI"));
        assert!(dovi.h264_input().is_none());
    }

    #[test]
    fn vp9_profile_two_requires_limited_pq_for_hdr10_conversion() {
        let stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "vp9", "profile": "Profile 2",
            "width": 3840, "height": 2160, "avg_frame_rate": "24/1",
            "pix_fmt": "yuv420p10le", "color_range": "tv", "color_space": "bt2020nc",
            "color_transfer": "smpte2084", "color_primaries": "bt2020",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert_eq!(track.video_range_type(), Some("HDR10"));
        let (input, _) = track.h264_input().unwrap();
        assert!(matches!(
            input,
            H264Input::Main10 {
                codec: super::Main10Codec::Vp9,
                color: super::Main10Color::Hdr10,
            }
        ));
        assert!(matches!(
            input.explicit_decoder(),
            Some(ExplicitVideoDecoder::Vp9)
        ));
        for (field, value) in [
            ("profile", "Profile 3"),
            ("pix_fmt", "yuv420p12le"),
            ("color_range", "pc"),
            ("color_transfer", "arib-std-b67"),
            ("color_transfer", "unknown"),
        ] {
            let mut other = stream.clone();
            other[field] = json!(value);
            let other: Track = serde_json::from_value(other).unwrap();
            assert!(other.h264_input().is_none(), "{field}={value}");
        }
    }

    #[test]
    fn untagged_hevc_main10_can_encode_without_reinterpreting_hdr() {
        let stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
            "width": 1920, "height": 804, "avg_frame_rate": "24000/1001",
            "pix_fmt": "yuv420p10le", "color_range": "tv", "color_space": "unknown",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(matches!(
            track.h264_input(),
            Some((
                H264Input::Main10 {
                    color: super::Main10Color::UnspecifiedSdr,
                    ..
                },
                _
            ))
        ));
        assert!(!track.is_hevc_hdr10());
        assert!(track.color_transfer.is_none());

        for (property, value) in [
            ("color_transfer", json!("smpte2084")),
            ("color_transfer", json!("arib-std-b67")),
            ("color_primaries", json!("bt2020")),
            ("codec_tag_string", json!("dvh1")),
            (
                "side_data_list",
                json!([{ "side_data_type": "Mastering display metadata" }]),
            ),
        ] {
            let mut other = stream.clone();
            other[property] = value;
            let other: Track = serde_json::from_value(other).unwrap();
            assert!(other.h264_input().is_none(), "{property}");
        }
    }

    #[test]
    fn hdr10_tone_mapping_distinguishes_dolby_vision_with_an_hdr10_base() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
            "width": 3840, "height": 2160, "avg_frame_rate": "24/1",
            "pix_fmt": "yuv420p10le", "color_range": "tv", "color_space": "bt2020nc",
            "color_transfer": "smpte2084", "color_primaries": "bt2020",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert_eq!(track.video_range_type(), Some("HDR10"));
        assert!(track.h264_input().is_some());
        assert!(track.is_hevc_hdr10());
        stream["avg_frame_rate"] = json!("60000/1001");
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(track.h264_input().is_none());

        stream["avg_frame_rate"] = json!("24/1");
        stream["side_data_list"] = json!([{ "side_data_type": "DOVI configuration record" }]);
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert_eq!(track.video_range_type(), Some("DOVI"));
        assert!(track.h264_input().is_none());

        let p81 = json!({
            "side_data_type": "DOVI configuration record",
            "dv_profile": 8, "dv_bl_signal_compatibility_id": 1,
            "rpu_present_flag": 1, "bl_present_flag": 1, "el_present_flag": 0,
        });
        stream["side_data_list"][0] = p81.clone();
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert_eq!(track.video_range_type(), Some("DOVIWithHDR10"));
        assert!(!track.is_hevc_hdr10());
        assert!(matches!(
            track.h264_input(),
            Some((
                H264Input::Main10 {
                    color: super::Main10Color::Hdr10,
                    ..
                },
                _
            ))
        ));

        for (property, alternate) in [
            ("dv_profile", 5),
            ("dv_profile", 7),
            ("dv_bl_signal_compatibility_id", 4),
            ("rpu_present_flag", 0),
            ("bl_present_flag", 0),
            ("el_present_flag", 1),
        ] {
            stream["side_data_list"][0] = p81.clone();
            stream["side_data_list"][0][property] = json!(alternate);
            let track: Track = serde_json::from_value(stream.clone()).unwrap();
            assert!(track.h264_input().is_none(), "{property}={alternate}");
        }
        stream["side_data_list"][0] = p81;
        stream["color_transfer"] = json!("arib-std-b67");
        let track: Track = serde_json::from_value(stream).unwrap();
        assert!(track.h264_input().is_none());
    }

    #[test]
    fn dolby_vision_five_accepts_ipt_and_requires_a_single_layer_rpu() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
            "width": 1920, "height": 1080, "avg_frame_rate": "24/1",
            "pix_fmt": "yuv420p10le", "color_range": "pc", "color_space": "ipt-c2",
            "side_data_list": [{
                "side_data_type": "DOVI configuration record", "dv_profile": 5,
                "dv_bl_signal_compatibility_id": 0, "rpu_present_flag": 1,
                "bl_present_flag": 1, "el_present_flag": 0,
            }],
        });
        for space in [json!("ipt-c2"), json!(null)] {
            stream["color_space"] = space;
            let track: Track = serde_json::from_value(stream.clone()).unwrap();
            assert_eq!(track.video_range_type(), Some("DOVI"));
            assert!(matches!(
                track.h264_input(),
                Some((
                    H264Input::Main10 {
                        color: super::Main10Color::DolbyVision5,
                        ..
                    },
                    _
                ))
            ));
        }
        stream["color_space"] = json!("bt2020nc");
        let mislabeled: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(mislabeled.h264_input().is_none());
        stream["color_space"] = json!("ipt-c2");
        stream["side_data_list"][0]["rpu_present_flag"] = json!(0);
        let unshaped: Track = serde_json::from_value(stream).unwrap();
        assert!(unshaped.h264_input().is_none());
    }

    #[test]
    fn hlg_tone_mapping_requires_limited_bt2020_main10_without_dolby_vision() {
        let mut stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
            "width": 3840, "height": 2160, "avg_frame_rate": "24/1",
            "pix_fmt": "yuv420p10le", "color_range": "tv", "color_space": "bt2020nc",
            "color_transfer": "arib-std-b67", "color_primaries": "bt2020",
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert_eq!(track.video_range_type(), Some("HLG"));
        assert!(!track.is_hevc_hdr10());
        assert!(matches!(
            track.h264_input(),
            Some((
                H264Input::Main10 {
                    color: super::Main10Color::Hlg,
                    ..
                },
                _
            ))
        ));
        stream["color_range"] = json!("pc");
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        assert!(track.h264_input().is_none());
        stream["color_range"] = json!("tv");
        stream["side_data_list"] = json!([{ "side_data_type": "DOVI configuration record" }]);
        let track: Track = serde_json::from_value(stream).unwrap();
        assert_eq!(track.video_range_type(), Some("DOVI"));
        assert!(track.h264_input().is_none());
    }
}

fn movie_version_label(root: &Path, movie: &Path) -> Option<String> {
    let folder = movie.parent().filter(|folder| *folder != root)?;
    let name = folder.file_name()?.to_str()?;
    let stem = movie.file_stem()?.to_str()?;
    let suffix = stem.strip_prefix(name)?;
    if suffix.is_empty() {
        Some("Original".into())
    } else {
        suffix
            .strip_prefix(" - ")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    }
}

fn has_movie_versions(root: &Path, movie: &Path) -> bool {
    movie
        .parent()
        .and_then(|parent| fs::read_dir(parent).ok())
        .is_some_and(|entries| {
            entries.flatten().any(|entry| {
                let other = entry.path();
                other != movie
                    && container(&other).is_some()
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                    && movie_version_label(root, &other).is_some()
            })
        })
}

fn dedicated_movie_directory(root: &Path, movie: &Path) -> Result<bool> {
    let parent = movie.parent().context("movie directory")?;
    if parent == root {
        return Ok(false);
    }
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let path = entry.path();
        if path != movie
            && container(&path).is_some()
            && extras::named(&path).is_none()
            && entry.file_type()?.is_file()
            && (movie_version_label(root, movie).is_none()
                || movie_version_label(root, &path).is_none())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy)]
pub enum UploadedImageKind {
    Primary,
    Backdrop,
}

impl UploadedImageKind {
    fn filename_prefix(self) -> &'static str {
        match self {
            Self::Primary => "poster-",
            Self::Backdrop => "backdrop-",
        }
    }
}

impl Artwork {
    pub fn storage_root<'a>(&'a self, library: &'a Path) -> &'a Path {
        self.cache_root.as_deref().unwrap_or(library)
    }

    pub(crate) fn is_uploaded_filename(name: &str) -> bool {
        name.strip_prefix("poster-")
            .or_else(|| name.strip_prefix("backdrop-"))
            .and_then(|name| name.rsplit_once('.'))
            .is_some_and(|(id, ext)| {
                id.len() == 6
                    && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    && matches!(ext, "jpg" | "png" | "webp")
            })
    }

    pub(crate) fn uploaded_filename(&self) -> Option<&str> {
        let root = self.cache_root.as_deref()?;
        let name = self.path.file_name()?.to_str()?;
        (root.is_absolute()
            && root.ends_with("artwork")
            && self.path.parent() == Some(root)
            && Self::is_uploaded_filename(name))
        .then_some(name)
    }

    fn rebase_uploaded(&mut self, root: &Path) -> bool {
        let Some(name) = self.uploaded_filename() else {
            return false;
        };
        self.path = root.join(name);
        self.cache_root = Some(root.to_owned());
        true
    }

    fn read_cached(id: &str, path: &Path, root: &Path) -> Result<Option<Self>> {
        ensure!(
            path.parent() == Some(root),
            "artwork path is outside its storage directory"
        );
        Ok(Self::read_local(id, path)?.map(|mut art| {
            art.cache_root = Some(root.to_owned());
            art
        }))
    }

    fn movie_primary(id: &str, video: &Path) -> Result<Option<Self>> {
        let directory = video.parent().context("movie directory")?;
        let stem = video
            .file_stem()
            .context("movie filename")?
            .to_string_lossy();
        let filename = format!("{stem}-poster");
        Self::find_local(id, directory, &[&filename, "poster", "folder"])
    }

    fn movie_backdrops(
        id: &str,
        root: &Path,
        video: &Path,
        previous: &[Self],
    ) -> Result<Vec<Self>> {
        let directory = video.parent().context("movie directory")?;
        let stem = video
            .file_stem()
            .context("movie filename")?
            .to_string_lossy();
        if !dedicated_movie_directory(root, video)? {
            let prefixed = format!("{stem}-backdrop");
            let old_names = [prefixed.as_str(), "backdrop", "fanart"];
            return Ok(Self::find_local(id, directory, &old_names)?
                .into_iter()
                .collect());
        }

        let mut backdrops = Vec::new();
        for (name, separator) in [("fanart", "-"), ("backdrop", "")] {
            let prefixed = format!("{stem}-{name}");
            for name in [prefixed.as_str(), name] {
                backdrops.extend(Self::find_local(id, directory, &[name])?);
                let mut missing = 0;
                for number in 1..=20 {
                    let numbered = format!("{name}{separator}{number}");
                    if let Some(art) = Self::find_local(id, directory, &[&numbered])? {
                        backdrops.push(art);
                    } else {
                        missing += 1;
                        if missing == 3 {
                            break;
                        }
                    }
                }
            }
        }
        // Gaps limit discovery of new images. Keep any surviving registered
        // files in their original order and append newly discovered paths.
        for old in previous {
            if !backdrops.iter().any(|art| art.path == old.path) {
                backdrops.extend(Self::read_local(id, &old.path)?);
            }
        }
        backdrops.sort_by_key(|art| {
            previous
                .iter()
                .position(|old| old.path == art.path)
                .unwrap_or(usize::MAX)
        });
        Ok(backdrops)
    }

    fn find_local(id: &str, directory: &Path, names: &[&str]) -> Result<Option<Self>> {
        for path in Self::candidates(directory, names) {
            if let Some(art) = Self::read_local(id, &path)? {
                return Ok(Some(art));
            }
        }
        Ok(None)
    }

    fn read_local(id: &str, path: &Path) -> Result<Option<Self>> {
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Ok(None),
            // Adding an artwork suffix to a valid media name can make the
            // generated filename too long. Keep looking for folder artwork.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
        }
        let source = Source::open(path)?;
        let (width, height) = image::image_dimensions(path)
            .with_context(|| format!("read dimensions of {}", path.display()))?;
        ensure!(width > 0 && height > 0, "image dimensions must be positive");
        ensure!(
            Source::open(path)? == source,
            "{} changed during artwork refresh",
            path.display()
        );
        Ok(Some(Self {
            path: path.to_owned(),
            tag: Self::source_tag(id, &source),
            aspect_ratio: f64::from(width) / f64::from(height),
            cache_root: None,
        }))
    }

    pub fn source_tag(id: &str, source: &Source) -> String {
        stable_id(id, format!("{source:?}").as_bytes())
    }

    fn candidates<'a>(
        directory: &'a Path,
        stems: &'a [&'a str],
    ) -> impl Iterator<Item = PathBuf> + 'a {
        stems.iter().flat_map(move |stem| {
            ["jpg", "jpeg", "png", "webp"]
                .into_iter()
                .map(move |extension| directory.join(format!("{stem}.{extension}")))
        })
    }

    fn find(id: &str, directory: &Path, stems: &[&str]) -> Option<Self> {
        for path in Self::candidates(directory, stems) {
            let Ok(metadata) = path.symlink_metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let Ok((width, height)) = image::image_dimensions(&path) else {
                continue;
            };
            let version = format!(
                "{}:{:?}:{}",
                path.file_name()
                    .expect("artwork filename")
                    .to_string_lossy(),
                metadata.modified().ok(),
                metadata.len()
            );
            return Some(Self {
                path,
                tag: stable_id(id, version.as_bytes()),
                aspect_ratio: f64::from(width) / f64::from(height),
                cache_root: None,
            });
        }
        None
    }
}
