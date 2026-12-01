use crate::catalog::{LibrarySpec, ScanExecution};
use anyhow::{Context, Result, anyhow, ensure};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use jellyfin_protocol::PlaybackReport;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::Path,
    sync::{Mutex, MutexGuard},
};
use uuid::Uuid;

pub struct Store {
    db: Mutex<Connection>,
    pub server_id: String,
}

const PACKET_INDEX_BYTES: usize = 4 * 1024 * 1024;
const PACKET_INDEX_ENTRIES: u32 = 16;

#[derive(Clone)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub administrator: bool,
    pub libraries: LibraryAccess,
    pub playback: PlaybackPreferences,
    pub sync_play: SyncPlayAccess,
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
}

impl Default for PlaybackPreferences {
    fn default() -> Self {
        Self {
            audio_language_preference: None,
            subtitle_language_preference: None,
            play_default_audio_track: true,
            subtitle_mode: SubtitleMode::None,
            remember_subtitle_selections: true,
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

#[derive(Default)]
pub struct Watch {
    pub ticks: i64,
    pub played: bool,
    pub play_count: u32,
    pub last_played_ms: Option<i64>,
    pub favorite: bool,
}

#[derive(PartialEq, Eq)]
pub enum PlaybackEvent {
    Start,
    Progress,
    Stop,
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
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
             CREATE TABLE IF NOT EXISTS managed_libraries (
                name TEXT PRIMARY KEY COLLATE NOCASE, spec TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS packet_indexes (
                key TEXT NOT NULL UNIQUE, payload BLOB NOT NULL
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
        schema.commit()?;
        db.execute("INSERT OR IGNORE INTO server VALUES (1, ?)", [new_id()])?;
        let server_id = db.query_row("SELECT id FROM server", [], |row| row.get(0))?;
        Ok(Self {
            db: Mutex::new(db),
            server_id,
        })
    }

    fn db(&self) -> Result<MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| anyhow!("server database lock was poisoned"))
    }

    pub fn libraries(&self) -> Result<Vec<LibrarySpec>> {
        let db = self.db()?;
        let mut query = db.prepare("SELECT spec FROM managed_libraries ORDER BY name")?;
        query
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect()
    }

    pub fn add_library(&self, spec: &LibrarySpec) -> Result<()> {
        self.db()?.execute(
            "INSERT INTO managed_libraries (name, spec) VALUES (?, ?)",
            params![spec.name, serde_json::to_string(spec)?],
        )?;
        Ok(())
    }

    pub fn remove_library(&self, name: &str) -> Result<bool> {
        Ok(self
            .db()?
            .execute("DELETE FROM managed_libraries WHERE name = ?", [name])?
            != 0)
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
            !name.trim().is_empty() && name.len() <= 128,
            "username must be 1–128 bytes"
        );
        ensure!(
            !password.is_empty() && password.len() <= 1024,
            "password must be 1–1024 bytes"
        );
        let mut salt = [0; 16];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| anyhow!("generate password salt"))?;
        let salt = SaltString::encode_b64(&salt)
            .map_err(|error| anyhow!("encode password salt: {error}"))?;
        let password = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|error| anyhow!("hash password: {error}"))?;
        self.db()?
            .execute(
                "INSERT INTO users (id, name, password, administrator) VALUES (?, ?, ?, ?)",
                params![new_id(), name, password.to_string(), administrator],
            )
            .context("create user")?;
        Ok(())
    }

    pub fn sign_in(&self, name: &str, password: &str) -> Result<Option<(Account, String)>> {
        if name.len() > 128 || password.len() > 1024 {
            return Ok(None);
        }
        let user: Option<(Account, String)> = self
            .db()?
            .query_row(
                "SELECT id, name, administrator, library_folders, playback_preferences, sync_play, password FROM users WHERE name = ?",
                [name],
                |row| Ok((read_account(row)?, row.get(6)?)),
            )
            .optional()?;
        // Do comparable work for an unknown username.
        const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$cGxhY2Vob2xkZXJzYWx0MA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let hash = user.as_ref().map_or(DUMMY_HASH, |(_, hash)| hash);
        let hash =
            PasswordHash::new(hash).map_err(|error| anyhow!("read password hash: {error}"))?;
        if Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_err()
        {
            return Ok(None);
        }
        let Some((account, _)) = user else {
            return Ok(None);
        };
        let mut secret = [0; 32];
        SystemRandom::new()
            .fill(&mut secret)
            .map_err(|_| anyhow!("generate access token"))?;
        let token: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        self.db()?.execute(
            "INSERT INTO tokens VALUES (?, ?)",
            params![token_hash(&token), account.id],
        )?;
        Ok(Some((account, token)))
    }

    pub fn authorize(&self, token: &str) -> Result<Option<Session>> {
        self.session_by_hash(&token_hash(token))
    }

    pub fn session_by_hash(&self, token_hash: &[u8]) -> Result<Option<Session>> {
        let account = self.db()?.query_row(
            "SELECT u.id, u.name, u.administrator, u.library_folders, u.playback_preferences, u.sync_play FROM users u JOIN tokens t ON t.user_id = u.id WHERE t.hash = ?",
            [token_hash], read_account,
        ).optional()?;
        Ok(account.map(|account| Session {
            account,
            token_hash: token_hash.to_vec(),
        }))
    }

    pub fn account(&self, id: &str) -> Result<Option<Account>> {
        Ok(self
            .db()?
            .query_row(
                "SELECT id, name, administrator, library_folders, playback_preferences, sync_play FROM users WHERE id = ?",
                [id],
                read_account,
            )
            .optional()?)
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let db = self.db()?;
        let mut query =
            db.prepare("SELECT id, name, administrator, library_folders, playback_preferences, sync_play FROM users ORDER BY name")?;
        Ok(query
            .query_map([], read_account)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_user_policy(
        &self,
        id: &str,
        access: Option<&LibraryAccess>,
        sync_play: Option<SyncPlayAccess>,
    ) -> Result<bool> {
        let folders = match access {
            Some(LibraryAccess::Only(folders)) => Some(serde_json::to_string(folders)?),
            _ => None,
        };
        Ok(self.db()?.execute(
            "UPDATE users SET library_folders = CASE WHEN ? THEN ? ELSE library_folders END,
                sync_play = COALESCE(?, sync_play) WHERE id = ?",
            params![
                access.is_some(),
                folders,
                sync_play
                    .map(|access| serde_json::to_string(&access))
                    .transpose()?,
                id
            ],
        )? != 0)
    }

    pub fn set_playback_preferences(&self, id: &str, prefs: &PlaybackPreferences) -> Result<bool> {
        Ok(self.db()?.execute(
            "UPDATE users SET playback_preferences = ? WHERE id = ?",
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
    ) -> Result<()> {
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
                return Ok(());
            }
            if previous != &key
                && event != PlaybackEvent::Start
                && (*stopped
                    || owner.as_deref() != Some(&session.token_hash)
                    || !continues(previous))
            {
                return Ok(());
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
        Ok(())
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
        administrator: row.get(2)?,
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
