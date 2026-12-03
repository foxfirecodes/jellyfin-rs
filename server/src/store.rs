mod lists;
pub(crate) use lists::{Entry, ListKind, ListRole, ListWrite, MediaList};

use crate::catalog::{
    LibraryMetadata, LibraryOptions, LibraryRoot, LibrarySpec, ScanExecution, ScanTrigger,
};
use anyhow::{Context, Result, anyhow, ensure};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use jellyfin_protocol::PlaybackReport;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, params, types::Type,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};
use uuid::Uuid;

pub struct Store {
    db: Mutex<Connection>,
    pub server_id: String,
    pub artwork: PathBuf,
}

pub(crate) const SCHEMA_VERSION: u32 = 11;
pub(crate) const LAST_BACKUP_SCHEMA: u32 = 9;
pub(crate) fn migrate_lists(db: &Connection) -> Result<()> {
    lists::migrate_v10(db)
}
pub(crate) fn migrate_download_policy(db: &Connection) -> Result<()> {
    db.execute_batch(
        "ALTER TABLE users ADD COLUMN download INTEGER NOT NULL DEFAULT 0;
         PRAGMA user_version = 11;",
    )?;
    Ok(())
}
const SERVICE_LOCK: &str = ".server.lock";

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct ClientDevice {
    pub id: String,
    pub name: String,
    pub app: String,
    pub version: String,
}

pub struct DeviceSignIn {
    pub key: String,
    pub client: ClientDevice,
    pub user_id: String,
    pub user_name: String,
    pub activity_ms: Option<i64>,
}

const PACKET_INDEX_BYTES: usize = 4 * 1024 * 1024;
const PACKET_INDEX_ENTRIES: u32 = 16;
const CATALOGUE_ITEM_BYTES: usize = 4 * 1024 * 1024;
const SAVE_CATALOGUE_ITEM: &str = "INSERT INTO catalogue_v1 VALUES (?, ?, ?)
    ON CONFLICT (library_id, item_id) DO UPDATE SET payload = excluded.payload
    WHERE payload != excluded.payload";

pub type CatalogueRows = BTreeMap<String, BTreeMap<String, Vec<u8>>>;

#[derive(Clone)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub administrator: bool,
    pub disabled: bool,
    pub has_password: bool,
    pub libraries: LibraryAccess,
    pub playback: PlaybackPreferences,
    pub sync_play: SyncPlayAccess,
    pub transcode: TranscodePolicy,
    pub collection_management: bool,
    pub download: bool,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub struct TranscodePolicy {
    #[serde(
        rename = "EnableAudioPlaybackTranscoding",
        skip_serializing_if = "Option::is_none"
    )]
    audio: Option<bool>,
    #[serde(
        rename = "EnableVideoPlaybackTranscoding",
        skip_serializing_if = "Option::is_none"
    )]
    video: Option<bool>,
    #[serde(
        rename = "EnablePlaybackRemuxing",
        skip_serializing_if = "Option::is_none"
    )]
    remux: Option<bool>,
}

impl TranscodePolicy {
    pub fn audio(self) -> bool {
        self.audio.unwrap_or(true)
    }

    pub fn video(self) -> bool {
        self.video.unwrap_or(true)
    }

    pub fn remux(self) -> bool {
        self.remux.unwrap_or(true)
    }

    pub fn allows(self, encodes_video: bool, encodes_audio: bool) -> bool {
        if encodes_video || encodes_audio {
            (!encodes_video || self.video()) && (!encodes_audio || self.audio())
        } else {
            self.remux()
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum SyncPlayAccess {
    None,
    JoinGroups,
    #[default]
    CreateAndJoinGroups,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PlaybackPreferences {
    pub audio_language_preference: Option<String>,
    pub subtitle_language_preference: Option<String>,
    pub play_default_audio_track: bool,
    pub subtitle_mode: SubtitleMode,
    pub remember_subtitle_selections: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_next_episode_auto_play: Option<bool>,
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            audio_language_preference: None,
            subtitle_language_preference: None,
            play_default_audio_track: true,
            subtitle_mode: SubtitleMode::None,
            remember_subtitle_selections: true,
            enable_next_episode_auto_play: None,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum SubtitleMode {
    None,
    Default,
    OnlyForced,
    Smart,
    Always,
}

#[derive(Clone)]
pub enum LibraryAccess {
    All,
    Only(BTreeSet<String>),
}

impl LibraryAccess {
    pub fn allows(&self, id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(folders) => folders.contains(id),
        }
    }
}

pub struct Session {
    pub account: Account,
    pub token_hash: Vec<u8>,
}

#[derive(Debug)]
pub enum UserError {
    Invalid,
    Missing,
    Forbidden,
    Unauthorized,
}

impl std::fmt::Display for UserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?} account operation")
    }
}

impl std::error::Error for UserError {}

#[derive(Default)]
pub struct UserPolicyUpdate {
    pub libraries: Option<LibraryAccess>,
    pub sync_play: Option<SyncPlayAccess>,
    pub administrator: Option<bool>,
    pub disabled: Option<bool>,
    pub transcode: TranscodePolicy,
    pub collection_management: Option<bool>,
    pub download: Option<bool>,
}

const ACCOUNT_FIELDS: &str = "id, name, administrator, library_folders, playback_preferences, sync_play, disabled, password <> '', transcode_policy, collection_management, download";

#[derive(Default, PartialEq, Eq)]
pub struct Watch {
    pub ticks: i64,
    pub played: bool,
    pub play_count: u32,
    pub last_played_ms: Option<i64>,
    pub favorite: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackEvent {
    Start,
    Progress,
    Stop,
}

fn create_data_directory(directory: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    Ok(())
}

pub(crate) fn lock_service(directory: &Path) -> Result<File> {
    create_data_directory(directory)?;
    let lock = open_service_lock(directory, true)?;
    lock.try_lock_shared()
        .context("data directory is locked for offline import")?;
    Ok(lock)
}

pub(crate) fn lock_import(directory: &Path, apply: bool) -> Result<Option<File>> {
    let lock = match open_service_lock(directory, apply) {
        Ok(lock) => lock,
        Err(error) if !apply && error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    lock.try_lock()
        .context("data directory is in use; stop the Rust server before importing")?;
    Ok(Some(lock))
}

fn open_service_lock(directory: &Path, create: bool) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .truncate(false)
        .open(directory.join(SERVICE_LOCK))
}

pub(crate) fn read_snapshot(path: &Path) -> Result<Connection> {
    let path = path.canonicalize().context("open SQLite snapshot")?;
    ensure!(
        fs::metadata(&path)?.is_file(),
        "SQLite snapshot must be a regular file"
    );
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        ensure!(
            !Path::new(&sidecar).try_exists()?,
            "{} has an SQLite sidecar; use a standalone snapshot or stop the target cleanly",
            path.display()
        );
    }
    let mut url =
        url::Url::from_file_path(&path).map_err(|_| anyhow!("invalid SQLite snapshot path"))?;
    url.query_pairs_mut().append_pair("immutable", "1");
    let db = Connection::open_with_flags(
        url.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch("PRAGMA trusted_schema = OFF;")?;
    Ok(db)
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        create_data_directory(directory)?;
        let mut db = Connection::open(directory.join("server.db"))?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS server (slot INTEGER PRIMARY KEY CHECK (slot = 1), id TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY, name TEXT NOT NULL COLLATE NOCASE UNIQUE, password TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS tokens (
                hash BLOB PRIMARY KEY, user_id TEXT NOT NULL REFERENCES users(id)
             );
             CREATE TABLE IF NOT EXISTS watch (
                user_id TEXT NOT NULL REFERENCES users(id), item_id TEXT NOT NULL,
                ticks INTEGER NOT NULL DEFAULT 0, played INTEGER NOT NULL DEFAULT 0,
                play_count INTEGER NOT NULL DEFAULT 0, last_played_ms INTEGER,
                favorite INTEGER NOT NULL DEFAULT 0, playback TEXT, stopped INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (user_id, item_id)
             );
             CREATE TABLE IF NOT EXISTS preferences (
                user_id TEXT NOT NULL REFERENCES users(id), preference_id TEXT NOT NULL,
                client TEXT NOT NULL, data TEXT NOT NULL, PRIMARY KEY (user_id, preference_id, client)
             );
             CREATE TABLE IF NOT EXISTS library_scan (
                slot INTEGER PRIMARY KEY CHECK (slot = 1), result TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS library_scan_schedule (
                slot INTEGER PRIMARY KEY CHECK (slot = 1), triggers TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS managed_libraries (
                name TEXT PRIMARY KEY COLLATE NOCASE, spec TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS library_locations (
                library_id TEXT PRIMARY KEY, locations TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS library_metadata (
                library_id TEXT PRIMARY KEY, settings TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS library_monitoring (
                library_id TEXT PRIMARY KEY, enabled INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS packet_indexes (
                key TEXT NOT NULL UNIQUE, payload BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS catalogue_v1 (
                library_id TEXT NOT NULL, item_id TEXT NOT NULL, payload BLOB NOT NULL,
                PRIMARY KEY (library_id, item_id)
             );",
        )?;
        let schema = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = schema.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version == 0 {
            schema.execute_batch(
                "ALTER TABLE users ADD COLUMN administrator INTEGER NOT NULL DEFAULT 0;
                 PRAGMA user_version = 1;",
            )?;
        }
        if version < 2 {
            schema.execute_batch(
                "ALTER TABLE users ADD COLUMN library_folders TEXT;
                 PRAGMA user_version = 2;",
            )?;
        }
        if version < 3 {
            schema.execute_batch(
                "ALTER TABLE users ADD COLUMN playback_preferences TEXT;
                 PRAGMA user_version = 3;",
            )?;
        }
        if version < 4 {
            schema.execute_batch(
                "ALTER TABLE watch ADD COLUMN playback_owner BLOB;
                 PRAGMA user_version = 4;",
            )?;
        }
        if version < 5 {
            schema.execute_batch(
                "ALTER TABLE users ADD COLUMN sync_play TEXT NOT NULL DEFAULT '\"CreateAndJoinGroups\"';
                 PRAGMA user_version = 5;",
            )?;
        }
        if version < 6 {
            schema.execute_batch(
                "ALTER TABLE users ADD COLUMN disabled INTEGER NOT NULL DEFAULT 0;
                 PRAGMA user_version = 6;",
            )?;
        }
        if version < 7 {
            schema.execute_batch("PRAGMA user_version = 7;")?;
        }
        if version < 8 {
            schema.execute_batch(
                "ALTER TABLE users ADD COLUMN transcode_policy TEXT NOT NULL DEFAULT '{}';
                                  PRAGMA user_version = 8;",
            )?;
        }
        if version < 9 {
            schema.execute_batch(
                "ALTER TABLE tokens ADD COLUMN device_key TEXT;
                 ALTER TABLE tokens ADD COLUMN device_client TEXT;
                 ALTER TABLE tokens ADD COLUMN activity_ms INTEGER;
                 UPDATE tokens SET device_key = lower(hex(randomblob(16)));
                 CREATE INDEX tokens_device ON tokens(device_key);
                 PRAGMA user_version = 9;",
            )?;
        }
        if version < 10 {
            migrate_lists(&schema)?;
        }
        if version < 11 {
            migrate_download_policy(&schema)?;
        }
        schema.commit()?;
        db.execute("INSERT OR IGNORE INTO server VALUES (1, ?)", [new_id()])?;
        let server_id = db.query_row("SELECT id FROM server", [], |row| row.get(0))?;
        Ok(Self {
            db: Mutex::new(db),
            server_id,
            artwork: directory.canonicalize()?.join("artwork"),
        })
    }

    fn db(&self) -> Result<MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| anyhow!("server database lock was poisoned"))
    }

    pub(crate) fn has_accounts(&self) -> Result<bool> {
        Ok(self
            .db()?
            .query_row("SELECT EXISTS (SELECT 1 FROM users)", [], |row| row.get(0))?)
    }

    pub(crate) fn probe(&self) -> Result<bool> {
        Ok(self.db()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM users WHERE NOT disabled) FROM server WHERE slot = 1",
            [],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn snapshot_database(&self, path: &Path) -> Result<()> {
        self.db()?.backup(rusqlite::MAIN_DB, path, None)?;
        Ok(())
    }

    pub(crate) fn data_directory(&self) -> &Path {
        self.artwork.parent().expect("data directory")
    }

    pub(crate) fn import_target(directory: &Path) -> Result<Self> {
        let database = directory.join("server.db");
        ensure!(
            database.symlink_metadata()?.is_file(),
            "target server.db must be a regular file"
        );
        let db = read_snapshot(&database)?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            version == SCHEMA_VERSION,
            "unsupported Rust database schema {version}; start the current Rust server and scan before importing"
        );
        let server_id =
            db.query_row("SELECT id FROM server WHERE slot = 1", [], |row| row.get(0))?;
        Ok(Self {
            db: Mutex::new(db),
            server_id,
            artwork: directory.join("artwork"),
        })
    }

    pub(crate) fn insert_imported_watch<'a>(
        self,
        rows: impl IntoIterator<Item = (&'a str, &'a str, &'a Watch)>,
    ) -> Result<usize> {
        let path = self.data_directory().join("server.db");
        drop(self);
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = {
            let mut insert = write.prepare("INSERT INTO watch(user_id, item_id, ticks, played, play_count, last_played_ms, favorite)
                VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT(user_id, item_id) DO NOTHING")?;
            let mut inserted = 0;
            for (user, item, row) in rows {
                inserted += insert.execute(params![
                    user,
                    item,
                    row.ticks,
                    row.played,
                    row.play_count,
                    row.last_played_ms,
                    row.favorite
                ])?;
            }
            inserted
        };
        write.commit()?;
        Ok(inserted)
    }

    pub fn libraries(&self) -> Result<Vec<LibrarySpec>> {
        let db = self.db()?;
        let mut query = db.prepare("SELECT spec FROM managed_libraries ORDER BY name")?;
        query
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect()
    }

    pub fn add_library(
        &self,
        spec: &LibrarySpec,
        options: Option<(&str, &LibraryOptions)>,
    ) -> Result<()> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        write.execute(
            "INSERT INTO managed_libraries (name, spec) VALUES (?, ?)",
            params![spec.name, serde_json::to_string(spec)?],
        )?;
        if let Some((id, options)) = options {
            Self::write_library_options(&write, id, options)?;
        }
        write.commit()?;
        Ok(())
    }

    pub fn remove_library(&self, name: &str, library: &str) -> Result<bool> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = write.execute("DELETE FROM managed_libraries WHERE name = ?", [name])? != 0;
        if removed {
            write.execute("DELETE FROM catalogue_v1 WHERE library_id = ?", [library])?;
            write.execute(
                "DELETE FROM library_locations WHERE library_id = ?",
                [library],
            )?;
            write.execute(
                "DELETE FROM library_metadata WHERE library_id = ?",
                [library],
            )?;
            write.execute(
                "DELETE FROM library_monitoring WHERE library_id = ?",
                [library],
            )?;
        }
        write.commit()?;
        Ok(removed)
    }

    pub fn catalogue(&self) -> Result<CatalogueRows> {
        let db = self.db()?;
        let mut query = db.prepare(
            "SELECT library_id, item_id, payload FROM catalogue_v1 WHERE length(payload) <= ?",
        )?;
        let rows = query.query_map([CATALOGUE_ITEM_BYTES], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut libraries = CatalogueRows::new();
        for row in rows {
            let (library, item, payload) = row?;
            libraries.entry(library).or_default().insert(item, payload);
        }
        Ok(libraries)
    }

    pub fn library_locations(&self, library: &str) -> Result<Option<Vec<LibraryRoot>>> {
        let settings: Option<String> = self
            .db()?
            .query_row(
                "SELECT locations FROM library_locations WHERE library_id = ?",
                [library],
                |row| row.get(0),
            )
            .optional()?;
        settings
            .map(|settings| serde_json::from_str(&settings).map_err(Into::into))
            .transpose()
    }

    pub fn library_metadata(&self, library: &str) -> Result<LibraryMetadata> {
        let json: Option<String> = self
            .db()?
            .query_row(
                "SELECT settings FROM library_metadata WHERE library_id = ?",
                [library],
                |row| row.get(0),
            )
            .optional()?;
        Ok(json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default())
    }

    pub fn library_monitor_enabled(&self, library: &str) -> Result<Option<bool>> {
        Ok(self
            .db()?
            .query_row(
                "SELECT enabled FROM library_monitoring WHERE library_id = ?",
                [library],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn save_library_metadata(
        db: &Connection,
        library: &str,
        edits: &LibraryMetadata,
    ) -> Result<()> {
        if !edits.0.is_empty() {
            // A library editor request may only include some of the supported item types.
            let current: Option<String> = db
                .query_row(
                    "SELECT settings FROM library_metadata WHERE library_id = ?",
                    [library],
                    |row| row.get(0),
                )
                .optional()?;
            let mut settings: LibraryMetadata = current
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?
                .unwrap_or_default();
            settings.0.extend(edits.0.clone());
            db.execute(
                "INSERT INTO library_metadata VALUES (?, ?) ON CONFLICT (library_id) DO UPDATE SET settings = excluded.settings",
                params![library, serde_json::to_string(&settings)?],
            )?;
        }
        Ok(())
    }

    fn write_library_options(
        db: &Connection,
        library: &str,
        options: &LibraryOptions,
    ) -> Result<()> {
        Self::save_library_metadata(db, library, &options.metadata)?;
        if let Some(enabled) = options.enable_realtime_monitor {
            db.execute(
                "INSERT INTO library_monitoring VALUES (?, ?) ON CONFLICT (library_id) DO UPDATE SET enabled = excluded.enabled",
                params![library, enabled],
            )?;
        }
        Ok(())
    }

    pub fn save_library_options(
        &self,
        library: &str,
        locations: Option<&[LibraryRoot]>,
        removed: &BTreeSet<String>,
        options: &LibraryOptions,
    ) -> Result<()> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(locations) = locations {
            write.execute(
                "INSERT INTO library_locations VALUES (?, ?) ON CONFLICT (library_id) DO UPDATE SET locations = excluded.locations",
                params![library, serde_json::to_string(locations)?],
            )?;
        }
        Self::write_library_options(&write, library, options)?;
        for id in removed {
            write.execute(
                "DELETE FROM catalogue_v1 WHERE library_id = ? AND item_id = ?",
                params![library, id],
            )?;
        }
        write.commit()?;
        Ok(())
    }

    pub fn checkpoint_catalogue(&self, library: &str, items: &[(&str, Vec<u8>)]) -> Result<()> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (id, payload) in items {
            ensure!(
                payload.len() <= CATALOGUE_ITEM_BYTES,
                "catalogue record exceeds the storage limit"
            );
            write.execute(SAVE_CATALOGUE_ITEM, params![library, id, payload])?;
        }
        write.commit()?;
        Ok(())
    }

    pub fn replace_catalogue(
        &self,
        libraries: &CatalogueRows,
        aliases: &[(&str, &str)],
    ) -> Result<()> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut ids = write.prepare("SELECT item_id FROM catalogue_v1 WHERE library_id = ?")?;
            let mut upsert = write.prepare(SAVE_CATALOGUE_ITEM)?;
            let mut delete =
                write.prepare("DELETE FROM catalogue_v1 WHERE library_id = ? AND item_id = ?")?;
            for (library, items) in libraries {
                let old = ids
                    .query_map([library], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for id in old {
                    if !items.contains_key(&id) {
                        delete.execute(params![library, id])?;
                    }
                }
                for (id, payload) in items {
                    ensure!(
                        payload.len() <= CATALOGUE_ITEM_BYTES,
                        "catalogue record exceeds the storage limit"
                    );
                    upsert.execute(params![library, id, payload])?;
                }
            }
        }
        for (alias, owner) in aliases {
            write.execute(
                "INSERT INTO watch(user_id, item_id, ticks, played, play_count, last_played_ms, favorite, playback, stopped, playback_owner)
                 SELECT user_id, ?1, ticks, played, play_count, last_played_ms, favorite, playback, stopped, playback_owner
                   FROM watch WHERE item_id = ?2
                 ON CONFLICT(user_id, item_id) DO UPDATE SET
                   ticks = CASE WHEN COALESCE(excluded.last_played_ms, -1) > COALESCE(watch.last_played_ms, -1)
                       THEN excluded.ticks ELSE watch.ticks END,
                   last_played_ms = CASE WHEN COALESCE(excluded.last_played_ms, -1) > COALESCE(watch.last_played_ms, -1)
                       THEN excluded.last_played_ms ELSE watch.last_played_ms END,
                   played = watch.played OR excluded.played,
                   play_count = MAX(watch.play_count, excluded.play_count),
                   favorite = watch.favorite OR excluded.favorite",
                params![owner, alias],
            )?;
            write.execute("DELETE FROM watch WHERE item_id = ?", [alias])?;
        }
        write.commit()?;
        Ok(())
    }

    pub fn forget_catalogue(&self, libraries: &[String]) -> Result<()> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in libraries {
            write.execute("DELETE FROM catalogue_v1 WHERE library_id = ?", [id])?;
        }
        write.commit()?;
        Ok(())
    }

    pub fn last_library_scan(&self) -> Result<Option<ScanExecution>> {
        let result: Option<String> = self
            .db()?
            .query_row("SELECT result FROM library_scan", [], |row| row.get(0))
            .optional()?;
        result
            .map(|result| serde_json::from_str(&result).context("read last library scan"))
            .transpose()
    }

    pub fn save_library_scan(&self, result: &ScanExecution) -> Result<()> {
        self.db()?.execute(
            "INSERT INTO library_scan VALUES (1, ?) ON CONFLICT (slot) DO UPDATE SET result = excluded.result",
            [serde_json::to_string(result)?],
        )?;
        Ok(())
    }

    pub fn library_scan_triggers(&self) -> Result<Vec<ScanTrigger>> {
        let payload: Option<String> = self
            .db()?
            .query_row(
                "SELECT triggers FROM library_scan_schedule WHERE slot = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else {
            return Ok(Vec::new());
        };
        let triggers: Vec<ScanTrigger> = serde_json::from_str(&payload)?;
        ensure!(
            triggers.len() <= 16 && triggers.iter().all(ScanTrigger::valid),
            "invalid scan schedule"
        );
        Ok(triggers)
    }

    pub fn save_library_scan_triggers(&self, triggers: &[ScanTrigger]) -> Result<()> {
        self.db()?.execute(
            "INSERT INTO library_scan_schedule VALUES (1, ?) ON CONFLICT (slot) DO UPDATE SET triggers = excluded.triggers",
            [serde_json::to_string(triggers)?],
        )?;
        Ok(())
    }

    pub fn packet_index(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db()?
            .query_row(
                "SELECT payload FROM packet_indexes WHERE key = ? AND length(payload) <= ?",
                params![key, PACKET_INDEX_BYTES],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn save_packet_index(&self, key: &str, payload: &[u8]) -> Result<()> {
        if payload.len() > PACKET_INDEX_BYTES {
            return Ok(());
        }
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        write.execute(
            "INSERT OR REPLACE INTO packet_indexes (key, payload) VALUES (?, ?)",
            params![key, payload],
        )?;
        // The newest completed distinct indexes survive restart. In-process hits
        // still use the separate access-ordered memory cache.
        write.execute(
            "DELETE FROM packet_indexes WHERE rowid IN (
            SELECT rowid FROM packet_indexes ORDER BY rowid DESC LIMIT -1 OFFSET ?)",
            [PACKET_INDEX_ENTRIES],
        )?;
        write.commit()?;
        Ok(())
    }

    pub fn add_user(&self, name: &str, password: &str, administrator: bool) -> Result<()> {
        ensure!(
            !password.trim().is_empty(),
            "CLI accounts require a password"
        );
        self.create_user(name, password, administrator, None)?;
        Ok(())
    }

    pub fn create_user(
        &self,
        name: &str,
        password: &str,
        administrator: bool,
        actor: Option<&Session>,
    ) -> Result<Account> {
        validate_name(name)?;
        let password = hash_password(password)?;
        let db = self.db()?;
        if let Some(actor) = actor {
            authorize_user_write(&db, actor, None)?;
        }
        Self::insert_user(&db, name, &password, administrator)
    }

    pub(crate) fn create_first_admin(&self, name: &str, password: &str) -> Result<Option<Account>> {
        validate_name(name)?;
        if password.trim().is_empty() {
            return Err(UserError::Invalid.into());
        }
        let password = hash_password(password)?;
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if write.query_row("SELECT EXISTS (SELECT 1 FROM users)", [], |row| {
            row.get::<_, bool>(0)
        })? {
            return Ok(None);
        }
        let account = Self::insert_user(&write, name, &password, true)?;
        write.commit()?;
        Ok(Some(account))
    }

    fn insert_user(
        db: &Connection,
        name: &str,
        password: &str,
        administrator: bool,
    ) -> Result<Account> {
        let id = new_id();
        db.execute(
            "INSERT INTO users (id, name, password, administrator, download) VALUES (?, ?, ?, ?, 1)",
            params![id, name, password, administrator],
        )
        .map_err(user_write_error)?;
        read_account_by_id(db, &id)
    }

    pub fn sign_in(
        &self,
        name: &str,
        password: &str,
        device: &ClientDevice,
    ) -> Result<Option<(Account, String)>> {
        if name.len() > 128 || password.len() > 1024 {
            return Ok(None);
        }
        let user: Option<(String, String, bool)> = self
            .db()?
            .query_row(
                "SELECT id, password, disabled FROM users WHERE name = ?",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let hash = user.as_ref().map_or(DUMMY_HASH, |(_, hash, _)| hash);
        if !verify_password(password, hash)? {
            return Ok(None);
        }
        let Some((id, hash, disabled)) = user else {
            return Ok(None);
        };
        if disabled {
            return Err(UserError::Forbidden.into());
        }
        let token = new_access_token()?;
        let db = self.db()?;
        // Password verification runs outside the DB lock. Recheck before issuing a token.
        if db.execute(
            "INSERT INTO tokens (hash, user_id, device_key, device_client, activity_ms)
             SELECT ?, id, ?, ?, ? FROM users WHERE id = ? AND NOT disabled AND password = ?",
            params![
                token_hash(&token),
                device_key(&id, device),
                serde_json::to_string(device)?,
                jiff::Timestamp::now().as_millisecond(),
                id,
                hash
            ],
        )? == 0
        {
            return Ok(None);
        }
        Ok(Some((read_account_by_id(&db, &id)?, token)))
    }

    pub fn quick_connect_sign_in(
        &self,
        approver: &[u8],
        device: &ClientDevice,
    ) -> Result<Option<(Account, String)>> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let account = write
            .query_row(
                &format!(
                    "SELECT {ACCOUNT_FIELDS} FROM users WHERE NOT disabled AND id =
                       (SELECT user_id FROM tokens WHERE hash = ?)"
                ),
                [approver],
                read_account,
            )
            .optional()?;
        let Some(account) = account else {
            return Ok(None);
        };
        let token = new_access_token()?;
        write.execute(
            "INSERT INTO tokens (hash, user_id, device_key, device_client, activity_ms) VALUES (?, ?, ?, ?, ?)",
            params![token_hash(&token), account.id, device_key(&account.id, device),
                serde_json::to_string(device)?, jiff::Timestamp::now().as_millisecond()],
        )?;
        write.commit()?;
        Ok(Some((account, token)))
    }

    pub fn authorize(&self, token: &str) -> Result<Option<Session>> {
        let session = self.session_by_hash(&token_hash(token))?;
        if let Some(session) = &session {
            let now = jiff::Timestamp::now().as_millisecond();
            self.db()?.execute(
                "UPDATE tokens SET activity_ms = ? WHERE hash = ? AND (activity_ms IS NULL OR activity_ms <= ?)",
                params![now, session.token_hash, now - 60_000],
            )?;
        }
        Ok(session)
    }

    pub fn devices(&self, user: Option<&str>) -> Result<Vec<DeviceSignIn>> {
        let db = self.db()?;
        let mut query = db.prepare(
            "SELECT device_key, device_client, id, name, activity_ms FROM (
                SELECT device_key, device_client, users.id, users.name, activity_ms,
                    ROW_NUMBER() OVER (PARTITION BY device_key ORDER BY activity_ms DESC, hash) AS rank
                FROM tokens JOIN users ON tokens.user_id = users.id
                WHERE NOT disabled AND (?1 IS NULL OR user_id = ?1)
             ) WHERE rank = 1 ORDER BY activity_ms DESC, device_key",
        )?;
        let rows = query.query_map([user], |row| {
            let details = row.get::<_, Option<String>>(1)?;
            let client = details
                .as_deref()
                .and_then(|details| serde_json::from_str(details).ok())
                .unwrap_or_default();
            Ok(DeviceSignIn {
                key: row.get(0)?,
                client,
                user_id: row.get(2)?,
                user_name: row.get(3)?,
                activity_ms: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn revoke_devices(&self, actor: &Session, keys: &[String]) -> Result<Option<Vec<Vec<u8>>>> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_user_write(&write, actor, None)?;
        let mut revoked = Vec::new();
        for key in keys {
            let mut query =
                write.prepare("DELETE FROM tokens WHERE device_key = ? RETURNING hash")?;
            let hashes = query
                .query_map([key], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if hashes.is_empty() {
                return Ok(None);
            }
            revoked.extend(hashes);
        }
        write.commit()?;
        Ok(Some(revoked))
    }

    pub fn session_by_hash(&self, token_hash: &[u8]) -> Result<Option<Session>> {
        let account = self.db()?.query_row(
            &format!("SELECT {ACCOUNT_FIELDS} FROM users WHERE NOT disabled AND id = (SELECT user_id FROM tokens WHERE hash = ?)"),
            [token_hash], read_account,
        ).optional()?;
        Ok(account.map(|account| Session {
            account,
            token_hash: token_hash.to_vec(),
        }))
    }

    pub fn account(&self, id: &str) -> Result<Option<Account>> {
        let db = self.db()?;
        Ok(db
            .query_row(
                &format!("SELECT {ACCOUNT_FIELDS} FROM users WHERE id = ?"),
                [id],
                read_account,
            )
            .optional()?)
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let db = self.db()?;
        let mut query = db.prepare(&format!("SELECT {ACCOUNT_FIELDS} FROM users ORDER BY name"))?;
        Ok(query
            .query_map([], read_account)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_user(
        &self,
        actor: &Session,
        id: &str,
        name: &str,
        preferences: Option<&PlaybackPreferences>,
    ) -> Result<()> {
        validate_name(name)?;
        let preferences = preferences.map(serde_json::to_string).transpose()?;
        let db = self.db()?;
        authorize_user_write(&db, actor, Some(id))?;
        if db.execute(
            "UPDATE users SET name = ?, playback_preferences = CASE WHEN ?2 IS NULL THEN playback_preferences
             ELSE json_patch(CASE WHEN json_valid(playback_preferences) THEN playback_preferences ELSE '{}' END, ?2) END WHERE id = ?3",
            params![name, preferences, id],
        ).map_err(user_write_error)? == 0 {
            return Err(UserError::Missing.into());
        }
        Ok(())
    }

    pub fn set_user_policy(
        &self,
        actor: &Session,
        id: &str,
        policy: &UserPolicyUpdate,
    ) -> Result<Vec<Vec<u8>>> {
        let folders = match &policy.libraries {
            Some(LibraryAccess::Only(folders)) => Some(serde_json::to_string(folders)?),
            _ => None,
        };
        let sync_play = policy
            .sync_play
            .map(|access| serde_json::to_string(&access))
            .transpose()?;
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_user_write(&write, actor, None)?;
        let user = read_account_by_id(&write, id)?;
        let disabled = policy.disabled.unwrap_or(user.disabled);
        let administrator = policy.administrator.unwrap_or(user.administrator);
        if (disabled && (administrator || user.administrator))
            || (administrator && !user.has_password)
        {
            return Err(UserError::Forbidden.into());
        }
        if user.administrator && !administrator && !has_another_admin(&write, id)? {
            return Err(UserError::Forbidden.into());
        }
        write.execute(
            "UPDATE users SET library_folders = CASE WHEN ? THEN ? ELSE library_folders END,
                sync_play = COALESCE(?, sync_play), administrator = ?, disabled = ?,
                transcode_policy = json_patch(transcode_policy, ?),
                collection_management = COALESCE(?, collection_management),
                download = COALESCE(?, download) WHERE id = ?",
            params![
                policy.libraries.is_some(),
                folders,
                sync_play,
                administrator,
                disabled,
                serde_json::to_string(&policy.transcode)?,
                policy.collection_management,
                policy.download,
                id
            ],
        )?;
        let revoked = if disabled {
            revoke_tokens(&write, id, None)?
        } else {
            Vec::new()
        };
        write.commit()?;
        Ok(revoked)
    }

    pub fn set_password(
        &self,
        actor: &Session,
        id: &str,
        current: &str,
        replacement: &str,
        reset: bool,
    ) -> Result<Vec<Vec<u8>>> {
        let self_change = actor.account.id == id;
        let old = {
            let db = self.db()?;
            authorize_user_write(&db, actor, Some(id))?;
            read_password(&db, id)?
        };
        if self_change && !reset && !verify_password(current, &old)? {
            return Err(UserError::Forbidden.into());
        }
        let password = hash_password(replacement)?;
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_user_write(&write, actor, Some(id))?;
        let target = read_account_by_id(&write, id)?;
        if (target.administrator && replacement.trim().is_empty())
            || (self_change && !reset && read_password(&write, id)? != old)
        {
            return Err(UserError::Forbidden.into());
        }
        write.execute(
            "UPDATE users SET password = ? WHERE id = ?",
            params![password, id],
        )?;
        let revoked = if reset {
            Vec::new()
        } else {
            revoke_tokens(
                &write,
                id,
                self_change.then_some(actor.token_hash.as_slice()),
            )?
        };
        write.commit()?;
        Ok(revoked)
    }

    pub fn delete_user(&self, actor: &Session, id: &str) -> Result<Vec<Vec<u8>>> {
        let mut db = self.db()?;
        let write = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_user_write(&write, actor, None)?;
        let user = read_account_by_id(&write, id)?;
        if user.administrator && !has_another_admin(&write, id)? {
            return Err(UserError::Invalid.into());
        }
        let revoked = revoke_tokens(&write, id, None)?;
        write.execute("DELETE FROM watch WHERE user_id = ?", [id])?;
        write.execute("DELETE FROM preferences WHERE user_id = ?", [id])?;
        lists::remove_user_lists(&write, id)?;
        write.execute("DELETE FROM users WHERE id = ?", [id])?;
        write.commit()?;
        Ok(revoked)
    }

    pub fn set_playback_preferences(&self, id: &str, prefs: &PlaybackPreferences) -> Result<bool> {
        Ok(self.db()?.execute(
            "UPDATE users SET playback_preferences = json_patch(
                CASE WHEN json_valid(playback_preferences) THEN playback_preferences ELSE '{}' END, ?) WHERE id = ?",
            params![serde_json::to_string(prefs)?, id],
        )? != 0)
    }

    pub fn logout(&self, session: &Session) -> Result<()> {
        self.db()?
            .execute("DELETE FROM tokens WHERE hash = ?", [&session.token_hash])?;
        Ok(())
    }

    pub fn watch(&self, user: &str) -> Result<HashMap<String, Watch>> {
        let db = self.db()?;
        let mut query = db.prepare(
            "SELECT item_id, ticks, played, play_count, last_played_ms, favorite FROM watch WHERE user_id = ?"
        )?;
        let rows = query.query_map([user], |row| {
            Ok((
                row.get(0)?,
                Watch {
                    ticks: row.get(1)?,
                    played: row.get(2)?,
                    play_count: row.get(3)?,
                    last_played_ms: row.get(4)?,
                    favorite: row.get(5)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_favorite(&self, user: &str, item: &str, favorite: bool) -> Result<()> {
        self.db()?.execute(
            "INSERT INTO watch(user_id, item_id, favorite) VALUES (?, ?, ?)
             ON CONFLICT(user_id, item_id) DO UPDATE SET favorite = excluded.favorite",
            params![user, item, favorite],
        )?;
        Ok(())
    }

    pub fn set_played<'a>(
        &self,
        user: &str,
        items: impl IntoIterator<Item = &'a str>,
        played: bool,
        date_played: Option<i64>,
    ) -> Result<()> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let now = jiff::Timestamp::now().as_millisecond();
        {
            let mut update = tx.prepare(
                "INSERT INTO watch(user_id, item_id, played, play_count, last_played_ms)
                 VALUES (?1, ?2, ?3, ?3, CASE WHEN ?3 THEN COALESCE(?4, ?5) END)
                 ON CONFLICT(user_id, item_id) DO UPDATE SET ticks = 0, played = excluded.played,
                     play_count = CASE WHEN ?3 THEN MAX(watch.play_count + (?4 IS NOT NULL), 1) ELSE 0 END,
                     last_played_ms = CASE WHEN ?3 THEN COALESCE(?4, watch.last_played_ms, ?5) END",
            )?;
            for item in items {
                update.execute(params![user, item, played, date_played, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn playback(
        &self,
        session: &Session,
        item: &str,
        duration: Option<i64>,
        report: &PlaybackReport,
        event: PlaybackEvent,
        continues: impl FnOnce(&str) -> bool,
    ) -> Result<bool> {
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let user = &session.account.id;
        let key = report
            .play_session_id
            .as_deref()
            .filter(|key| !key.is_empty())
            .map(|key| format!("id:{key}"))
            .unwrap_or_else(|| format!("token:{:x?}", session.token_hash));
        let previous: Option<(Option<String>, bool, Option<Vec<u8>>)> = tx
            .query_row(
                "SELECT playback, stopped, playback_owner FROM watch WHERE user_id = ? AND item_id = ?",
                params![user, item],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((Some(previous), stopped, owner)) = &previous {
            if previous == &key && *stopped {
                return Ok(false);
            }
            if previous != &key
                && event != PlaybackEvent::Start
                && (*stopped
                    || owner.as_deref() != Some(&session.token_hash)
                    || !continues(previous))
            {
                return Ok(false);
            }
        }
        let new_playback = previous
            .as_ref()
            .and_then(|(playback, _, _)| playback.as_deref())
            != Some(&key);
        tx.execute(
            "INSERT INTO watch(user_id, item_id, playback, playback_owner) VALUES (?, ?, ?, ?)
             ON CONFLICT(user_id, item_id) DO UPDATE SET playback = excluded.playback,
                playback_owner = excluded.playback_owner, stopped = 0",
            params![user, item, key, &session.token_hash],
        )?;
        if event == PlaybackEvent::Start && new_playback {
            tx.execute(
                "UPDATE watch SET play_count = play_count + 1, last_played_ms = ?
                 WHERE user_id = ? AND item_id = ?",
                params![jiff::Timestamp::now().as_millisecond(), user, item],
            )?;
        }
        if event != PlaybackEvent::Start {
            let stopping = event == PlaybackEvent::Stop;
            let position = report.position_ticks.filter(|position| *position >= 0);
            if let Some(duration) = duration
                && let Some(position) = position.filter(|_| report.failed != Some(true))
            {
                let position = position.min(duration);
                let percent = i128::from(position) * 100 / i128::from(duration);
                let short = duration < 300_000 * jellyfin_protocol::TICKS_PER_MS;
                let completed = percent >= 90 || (short && percent >= 5);
                let ticks = if completed || percent < 5 {
                    0
                } else {
                    position
                };
                tx.execute(
                    "UPDATE watch SET ticks = ?, last_played_ms = ?,
                        played = played OR ?
                     WHERE user_id = ? AND item_id = ?",
                    params![
                        ticks,
                        jiff::Timestamp::now().as_millisecond(),
                        completed,
                        user,
                        item
                    ],
                )?;
            }
            if stopping
                && report
                    .play_session_id
                    .as_deref()
                    .is_some_and(|key| !key.is_empty())
            {
                tx.execute(
                    "UPDATE watch SET stopped = 1 WHERE user_id = ? AND item_id = ?",
                    params![user, item],
                )?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn preference(&self, user: &str, id: &str, client: &str) -> Result<Option<Value>> {
        let data: Option<String> = self.db()?.query_row(
            "SELECT data FROM preferences WHERE user_id = ? AND preference_id = ? AND client = ?",
            params![user, id, client], |row| row.get(0),
        ).optional()?;
        data.map(|data| serde_json::from_str(&data).map_err(Into::into))
            .transpose()
    }

    pub fn save_preference(&self, user: &str, id: &str, client: &str, data: &Value) -> Result<()> {
        self.db()?.execute(
            "INSERT INTO preferences VALUES (?, ?, ?, ?)
             ON CONFLICT(user_id, preference_id, client) DO UPDATE SET data = excluded.data",
            params![user, id, client, serde_json::to_string(data)?],
        )?;
        Ok(())
    }
}

const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$cGxhY2Vob2xkZXJzYWx0MA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(UserError::Invalid.into());
    }
    Ok(())
}

fn hash_password(password: &str) -> Result<String> {
    if password.len() > 1024 {
        return Err(UserError::Invalid.into());
    }
    if password.is_empty() {
        return Ok(String::new()); // A viewer deliberately configured without a password.
    }
    let mut salt = [0; 16];
    SystemRandom::new()
        .fill(&mut salt)
        .map_err(|_| anyhow!("generate password salt"))?;
    let salt =
        SaltString::encode_b64(&salt).map_err(|error| anyhow!("encode password salt: {error}"))?;
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|error| anyhow!("hash password: {error}"))?
        .to_string())
}

fn device_key(user: &str, client: &ClientDevice) -> String {
    if client.id.is_empty() {
        new_id()
    } else {
        stable_id(user, client.id.as_bytes())
    }
}

pub(crate) fn new_access_token() -> Result<String> {
    let mut secret = [0; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| anyhow!("generate access token"))?;
    Ok(secret.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn verify_password(password: &str, hash: &str) -> Result<bool> {
    if password.len() > 1024 {
        return Ok(false);
    }
    if hash.is_empty() {
        return Ok(password.is_empty());
    }
    let hash = PasswordHash::new(hash).map_err(|error| anyhow!("read password hash: {error}"))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok())
}

fn authorize_user_write(db: &Connection, actor: &Session, own_target: Option<&str>) -> Result<()> {
    let admin: Option<bool> = db
        .query_row(
            "SELECT administrator FROM users JOIN tokens ON tokens.user_id = users.id
             WHERE users.id = ? AND tokens.hash = ? AND NOT disabled",
            params![actor.account.id, actor.token_hash],
            |row| row.get(0),
        )
        .optional()?;
    if !admin.ok_or(UserError::Unauthorized)? && own_target != Some(actor.account.id.as_str()) {
        return Err(UserError::Forbidden.into());
    }
    Ok(())
}

fn read_account_by_id(db: &Connection, id: &str) -> Result<Account> {
    Ok(db
        .query_row(
            &format!("SELECT {ACCOUNT_FIELDS} FROM users WHERE id = ?"),
            [id],
            read_account,
        )
        .optional()?
        .ok_or(UserError::Missing)?)
}

fn read_password(db: &Connection, id: &str) -> Result<String> {
    Ok(db
        .query_row("SELECT password FROM users WHERE id = ?", [id], |row| {
            row.get(0)
        })
        .optional()?
        .ok_or(UserError::Missing)?)
}

fn user_write_error(error: rusqlite::Error) -> anyhow::Error {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
        UserError::Invalid.into()
    } else {
        error.into()
    }
}

fn has_another_admin(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM users WHERE id <> ? AND administrator AND NOT disabled AND password <> '')",
        [id],
        |row| row.get::<_, bool>(0),
    )?)
}

fn revoke_tokens(db: &Connection, id: &str, keep: Option<&[u8]>) -> Result<Vec<Vec<u8>>> {
    let mut delete = db.prepare(
        "DELETE FROM tokens WHERE user_id = ? AND (? IS NULL OR hash <> ?) RETURNING hash",
    )?;
    Ok(delete
        .query_map(params![id, keep, keep], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn read_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<Account> {
    let libraries = match row.get::<_, Option<String>>(3)? {
        None => LibraryAccess::All,
        Some(folders) => LibraryAccess::Only(serde_json::from_str(&folders).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
        })?),
    };
    let playback = match row.get::<_, Option<String>>(4)? {
        None => PlaybackPreferences::default(),
        Some(prefs) => serde_json::from_str(&prefs).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(4, Type::Text, Box::new(error))
        })?,
    };
    Ok(Account {
        id: row.get(0)?,
        name: row.get(1)?,
        transcode: serde_json::from_str(&row.get::<_, String>(8)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(8, Type::Text, Box::new(error))
        })?,
        administrator: row.get(2)?,
        collection_management: row.get(9)?,
        download: row.get(10)?,
        disabled: row.get(6)?,
        has_password: row.get(7)?,
        libraries,
        playback,
        sync_play: serde_json::from_str(&row.get::<_, String>(5)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(5, Type::Text, Box::new(error))
        })?,
    })
}

fn token_hash(token: &str) -> [u8; 32] {
    digest::digest(&digest::SHA256, token.as_bytes())
        .as_ref()
        .try_into()
        .expect("SHA-256 length")
}

pub fn new_id() -> String {
    Uuid::new_v4().simple().to_string()
}

pub fn stable_id(namespace: &str, key: &[u8]) -> String {
    let mut hash = digest::Context::new(&digest::SHA256);
    hash.update(namespace.as_bytes());
    hash.update(&[0]);
    hash.update(key);
    let bytes = hash.finish().as_ref()[..16]
        .try_into()
        .expect("128-bit identifier");
    Uuid::from_bytes(bytes).simple().to_string()
}
