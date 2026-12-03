use crate::store::new_access_token;
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::path::Path;
#[cfg(unix)]
use std::{
    fs::{self, Metadata, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
};
#[cfg(unix)]
use {anyhow::ensure, rusqlite::OpenFlags};

#[cfg(unix)]
const DIRECTORY: &str = "api-keys";
#[cfg(unix)]
const DATABASE: &str = "keys.sqlite";

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct ServiceKey {
    access_token: String,
    app_name: String,
    date_created: String,
}

pub(crate) fn list(data: &Path) -> Result<Vec<ServiceKey>> {
    let Some(db) = open(data, false)? else {
        return Ok(Vec::new());
    };
    let mut select =
        db.prepare("SELECT token, app, created FROM service_keys ORDER BY rowid DESC")?;
    let keys = select
        .query_map([], |row| {
            Ok(ServiceKey {
                access_token: row.get(0)?,
                app_name: row.get(1)?,
                date_created: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(keys)
}

pub(crate) fn create(data: &Path, app: &str) -> Result<()> {
    let db = open(data, true)?.context("API key store unavailable")?;
    let token = new_access_token()?;
    db.execute(
        "INSERT INTO service_keys (token, app, created) VALUES (?, ?, ?)",
        params![token, app, jiff::Timestamp::now().to_string()],
    )?;
    Ok(())
}

pub(crate) fn revoke(data: &Path, token: &str) -> Result<()> {
    if let Some(db) = open(data, false)? {
        db.execute("DELETE FROM service_keys WHERE token = ?", [token])?;
    }
    Ok(())
}

pub(crate) fn matches(data: &Path, token: &str) -> Result<bool> {
    let Some(db) = open(data, false)? else {
        return Ok(false);
    };
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM service_keys WHERE token = ?)",
        [token],
        |row| row.get(0),
    )?)
}

#[cfg(unix)]
fn open(data: &Path, create: bool) -> Result<Option<Connection>> {
    let directory = data.join(DIRECTORY);
    if create {
        create_once(fs::DirBuilder::new().mode(0o700).create(&directory))
            .context("create API key directory")?;
    }
    let Some(owner) = metadata(&directory)? else {
        return Ok(None);
    };
    ensure!(
        owner.is_dir() && directory.canonicalize()? == directory && private(&owner),
        "API key directory must be private and contain no links"
    );
    let database = directory.join(DATABASE);
    if create {
        create_once(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&database),
        )
        .context("create private API key database")?;
    }
    let Some(file) = metadata(&database)? else {
        return Ok(None);
    };
    ensure!(
        owned_file(&owner, &file),
        "API key database must be private and regular"
    );
    for suffix in ["-journal", "-wal", "-shm"] {
        if let Some(file) = metadata(&directory.join(format!("{DATABASE}{suffix}")))? {
            ensure!(
                owned_file(&owner, &file),
                "API key database has an unsafe SQLite sidecar"
            );
        }
    }
    let db = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let journal: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    ensure!(
        journal == "delete",
        "API key database must use a private rollback journal"
    );
    db.execute_batch(
        "PRAGMA trusted_schema = OFF;
         PRAGMA secure_delete = ON;
         CREATE TABLE IF NOT EXISTS service_keys (
             token TEXT PRIMARY KEY NOT NULL,
             app TEXT NOT NULL,
             created TEXT NOT NULL
         );",
    )?;
    Ok(Some(db))
}

#[cfg(not(unix))]
fn open(_data: &Path, _create: bool) -> Result<Option<Connection>> {
    Ok(None)
}

#[cfg(unix)]
fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn create_once<T>(result: std::io::Result<T>) -> std::io::Result<()> {
    match result {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn private(metadata: &Metadata) -> bool {
    metadata.mode() & 0o077 == 0
}

#[cfg(unix)]
fn owned_file(owner: &Metadata, file: &Metadata) -> bool {
    file.is_file() && private(file) && file.uid() == owner.uid() && file.nlink() == 1
}
