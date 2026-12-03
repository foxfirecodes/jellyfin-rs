use crate::{
    catalog::{Artwork, CatalogState, MANAGED_SUBTITLE_DIR, MAX_SUBTITLE_BYTES, ManagedSubtitle},
    files::Source,
    store::{LAST_BACKUP_SCHEMA, SCHEMA_VERSION, migrate_download_policy, migrate_lists},
};
use anyhow::{Context, Result, ensure};
use flate2::{Compression, bufread::GzDecoder, write::GzEncoder};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek},
    path::{Component, Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};
use uuid::Uuid;

const FORMAT: &str = "jellyfin-rust-server";
const ENGINE_VERSION: &str = "1.0";
const DB_APPLICATION_ID: u32 = u32::from_be_bytes(*b"JFRS");
const PREFIX: &str = "jellyfin-rust-backup-";
const SUFFIX: &str = ".tar.gz";
const MANIFEST: &str = "manifest.json";
const DATABASE: &str = "server.db";
const ARTWORK: &str = "artwork";
const MAX_MANIFEST_BYTES: u64 = 16 * 1024;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub(crate) struct BackupOptions {
    database: bool,
    metadata: bool,
    subtitles: bool,
    trickplay: bool,
}

impl Default for BackupOptions {
    fn default() -> Self {
        Self {
            database: true,
            metadata: false,
            subtitles: false,
            trickplay: false,
        }
    }
}

impl BackupOptions {
    pub(crate) fn supported(self) -> bool {
        self.database && !self.metadata && !self.subtitles && !self.trickplay
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    format: String,
    backup_engine_version: String,
    server_version: String,
    database_schema: u32,
    date_created: jiff::Timestamp,
    options: BackupOptions,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct ManagedBackup {
    #[serde(flatten)]
    manifest: Manifest,
    path: String,
}

impl ManagedBackup {
    fn new(manifest: Manifest, path: &Path) -> Self {
        Self {
            manifest,
            path: path.to_string_lossy().into_owned(),
        }
    }
}

fn directory(data: &Path) -> Result<PathBuf> {
    let dir = data.join("backups");
    if let Ok(metadata) = dir.symlink_metadata() {
        ensure!(
            metadata.is_dir() && dir.canonicalize()? == dir,
            "invalid backup directory"
        );
    }
    Ok(dir)
}

pub(crate) fn create(catalog: &CatalogState, data: &Path, version: &str) -> Result<ManagedBackup> {
    let directory = directory(data)?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&directory) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error.into()),
    }
    let directory = self::directory(data)?;
    let staging = TempDir::new_in(&directory)?;
    let database = staging.path().join(DATABASE);
    let date_created = jiff::Timestamp::now();
    catalog.stage_backup(&database, staging.path())?;
    let connection = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let database_schema = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        database_schema == SCHEMA_VERSION,
        "unsupported database schema"
    );
    connection.pragma_update(None, "journal_mode", "DELETE")?;
    connection.pragma_update(None, "application_id", DB_APPLICATION_ID)?;
    drop(connection);

    let manifest = Manifest {
        format: FORMAT.into(),
        backup_engine_version: ENGINE_VERSION.into(),
        server_version: version.into(),
        database_schema,
        date_created,
        options: BackupOptions::default(),
    };
    let mut pending = NamedTempFile::new_in(&directory)?;
    let mut archive = tar::Builder::new(GzEncoder::new(pending.as_file_mut(), Compression::fast()));
    let manifest_bytes = serde_json::to_vec(&manifest)?;
    append(
        &mut archive,
        Path::new(MANIFEST),
        manifest_bytes.len() as u64,
        &manifest_bytes[..],
    )?;
    let snapshot = File::open(&database)?;
    append(
        &mut archive,
        Path::new(DATABASE),
        snapshot.metadata()?.len(),
        snapshot,
    )?;
    for directory in [ARTWORK, MANAGED_SUBTITLE_DIR] {
        for entry in fs::read_dir(staging.path().join(directory))? {
            let entry = entry?;
            let asset = File::open(entry.path())?;
            append(
                &mut archive,
                &Path::new(directory).join(entry.file_name()),
                asset.metadata()?.len(),
                asset,
            )?;
        }
    }
    archive.into_inner()?.finish()?.sync_all()?;
    let path = directory.join(format!("{PREFIX}{}{SUFFIX}", Uuid::new_v4().simple()));
    pending.persist_noclobber(&path)?;
    sync_directory(&directory)?;
    Ok(ManagedBackup::new(manifest, &path))
}

fn append<W: io::Write>(
    archive: &mut tar::Builder<W>,
    path: &Path,
    size: u64,
    data: impl Read,
) -> Result<()> {
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size);
    header.set_mode(0o600);
    archive.append_data(&mut header, path, data)?;
    Ok(())
}

fn valid_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|name| name.strip_suffix(SUFFIX))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub(crate) fn list(data: &Path) -> Result<Vec<ManagedBackup>> {
    let directory = directory(data)?;
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut backups = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(name) = name.to_str()
            && let Some((path, file)) = open_managed(&directory, name)?
            && let Ok(backup) = inspect(&path, &file)
        {
            backups.push(backup);
        }
    }
    backups.sort_by_key(|backup| std::cmp::Reverse(backup.manifest.date_created));
    Ok(backups)
}

pub(crate) fn open(data: &Path, requested: &Path) -> Result<Option<(PathBuf, File)>> {
    let directory = directory(data)?;
    let Some(name) = requested.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    if requested != Path::new(name) && requested != directory.join(name) {
        return Ok(None);
    }
    open_managed(&directory, name)
}

fn open_managed(directory: &Path, name: &str) -> Result<Option<(PathBuf, File)>> {
    if !valid_name(name) {
        return Ok(None);
    }
    let path = directory.join(name);
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => (),
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let file = Source::open(&path)?.open_file()?;
    Ok(Some((path, file)))
}

pub(crate) fn inspect(path: &Path, mut file: &File) -> Result<ManagedBackup> {
    let manifest = read_manifest(&mut archive(file).entries()?.raw(true))?;
    file.rewind()?;
    Ok(ManagedBackup::new(manifest, path))
}

fn archive<R: Read>(input: R) -> tar::Archive<GzDecoder<BufReader<R>>> {
    tar::Archive::new(GzDecoder::new(BufReader::new(input)))
}

fn read_manifest<R: Read>(entries: &mut tar::Entries<'_, R>) -> Result<Manifest> {
    let entry = entries.next().context("backup has no manifest")??;
    ensure!(
        entry.header().entry_type().is_file()
            && entry.path_bytes().as_ref() == MANIFEST.as_bytes()
            && entry.size() <= MAX_MANIFEST_BYTES,
        "invalid backup manifest entry"
    );
    let manifest: Manifest = serde_json::from_reader(entry)?;
    ensure!(
        manifest.format == FORMAT
            && manifest.backup_engine_version == ENGINE_VERSION
            && (LAST_BACKUP_SCHEMA..=SCHEMA_VERSION).contains(&manifest.database_schema)
            && manifest.options.supported(),
        "incompatible Jellyfin Rust backup"
    );
    Ok(manifest)
}

fn uploaded_filenames(connection: &Connection) -> Result<BTreeSet<String>> {
    // As with normal catalogue recovery, unreadable historical records are not loaded.
    let mut query = connection.prepare(
        "SELECT json_extract(CAST(payload AS TEXT), '$.uploaded_primary'),
                json_extract(CAST(payload AS TEXT), '$.uploaded_backdrop')
         FROM catalogue_v1 WHERE json_valid(CAST(payload AS TEXT))",
    )?;
    let mut rows = query.query([])?;
    let mut filenames = BTreeSet::new();
    while let Some(row) = rows.next()? {
        for column in 0..2 {
            if let Some(payload) = row.get::<_, Option<String>>(column)? {
                let artwork: Artwork = serde_json::from_str(&payload)?;
                let filename = artwork
                    .uploaded_filename()
                    .context("invalid uploaded artwork reference")?;
                filenames.insert(filename.to_owned());
            }
        }
    }
    Ok(filenames)
}

fn subtitle_filenames(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut query = connection.prepare(
        "SELECT value FROM catalogue_v1, json_each(
             CASE WHEN json_valid(CAST(payload AS TEXT)) THEN CAST(payload AS TEXT) END,
             '$.managed_subtitles')",
    )?;
    let mut rows = query.query([])?;
    let mut filenames = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let subtitle: ManagedSubtitle = serde_json::from_str(&row.get::<_, String>(0)?)?;
        filenames.insert(
            subtitle
                .filename()
                .context("invalid managed subtitle reference")?
                .to_owned(),
        );
    }
    Ok(filenames)
}

pub(crate) fn stage_managed_files(database: &Path, source: &Path, target: &Path) -> Result<()> {
    let snapshot = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    for (directory, files) in [
        (ARTWORK, uploaded_filenames(&snapshot)?),
        (MANAGED_SUBTITLE_DIR, subtitle_filenames(&snapshot)?),
    ] {
        let destination = target.join(directory);
        fs::create_dir(&destination)?;
        for filename in files {
            let mut input = Source::open(&source.join(directory).join(&filename))?.open_file()?;
            io::copy(&mut input, &mut private_file(&destination.join(filename))?)?;
        }
    }
    Ok(())
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut file = OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        file.mode(0o600);
    }
    file.open(path)
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(crate) fn restore(input: &Path, data: &Path) -> Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    let absolute = std::path::absolute(data)?;
    let parent = absolute
        .parent()
        .context("restore destination has no parent")?
        .canonicalize()?;
    let destination = parent.join(
        absolute
            .file_name()
            .context("missing restore directory name")?,
    );
    match destination.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
        Ok(_) => anyhow::bail!("restore destination already exists"),
    }
    ensure!(
        fs::metadata(input)?.is_file(),
        "backup must be a regular archive file"
    );
    let staging = TempDir::new_in(&parent)?;
    let artwork = staging.path().join(ARTWORK);
    fs::create_dir(&artwork)?;
    let subtitle_directory = staging.path().join(MANAGED_SUBTITLE_DIR);
    fs::create_dir(&subtitle_directory)?;
    let mut archive = archive(File::open(input)?);
    let mut entries = archive.entries()?.raw(true);
    let manifest = read_manifest(&mut entries)?;
    let mut has_database = false;
    let mut posters = BTreeSet::new();
    let mut subtitles = BTreeSet::new();
    for entry in entries {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        ensure!(
            entry.header().entry_type().is_file(),
            "backup entries must be regular files"
        );
        if path == Path::new(DATABASE) {
            ensure!(!has_database, "duplicate database in backup");
            has_database = true;
        } else {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .context("invalid backup entry")?;
            let in_directory = |directory: &str| {
                path.components().eq([
                    Component::Normal(directory.as_ref()),
                    Component::Normal(name.as_ref()),
                ])
            };
            let extracted = if in_directory(ARTWORK) && Artwork::is_uploaded_filename(name) {
                &mut posters
            } else if in_directory(MANAGED_SUBTITLE_DIR)
                && ManagedSubtitle::valid_filename(name)
                && entry.size() <= MAX_SUBTITLE_BYTES
            {
                &mut subtitles
            } else {
                anyhow::bail!("unexpected backup entry");
            };
            ensure!(
                extracted.insert(name.to_owned()),
                "duplicate managed file in backup"
            );
        }
        let mut output = private_file(&staging.path().join(&path))?;
        let bytes = io::copy(&mut entry, &mut output)?;
        ensure!(bytes == entry.size(), "truncated backup entry");
        output.sync_all()?;
    }
    ensure!(has_database, "backup has no database");
    let mut decoder = archive.into_inner();
    // The entries iterator consumed the first end block. Read the second and the
    // gzip trailer so truncation and payload corruption are detected before publish.
    let mut end = [0_u8; 512];
    decoder.read_exact(&mut end)?;
    ensure!(
        end == [0; 512]
            && decoder.read(&mut [0])? == 0
            && decoder.into_inner().fill_buf()?.is_empty(),
        "unexpected data at end of backup"
    );
    restore_database(
        &staging.path().join(DATABASE),
        &posters,
        &subtitles,
        manifest.database_schema,
    )?;
    sync_directory(&artwork)?;
    sync_directory(&subtitle_directory)?;
    sync_directory(staging.path())?;
    renameat_with(
        CWD,
        staging.path(),
        CWD,
        &destination,
        RenameFlags::NOREPLACE,
    )
    .context("publish restored directory to a fresh destination")?;
    let _ = staging.keep();
    sync_directory(&parent)?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
pub(crate) fn restore(_input: &Path, _data: &Path) -> Result<()> {
    anyhow::bail!("atomic fresh-directory restore is supported on Linux and macOS")
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn restore_database(
    database: &Path,
    artwork: &BTreeSet<String>,
    subtitles: &BTreeSet<String>,
    manifest_schema: u32,
) -> Result<()> {
    let mut connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    connection.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA foreign_keys = ON;")?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let app: u32 = connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    ensure!(
        version == manifest_schema && app == DB_APPLICATION_ID,
        "incompatible backup database schema"
    );
    let check: String = connection.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    ensure!(check == "ok", "backup database failed integrity check");
    let invalid_refs = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    ensure!(!invalid_refs, "backup database has invalid foreign keys");
    let unexpected_schema = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type IN ('trigger', 'view'))",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    ensure!(
        !unexpected_schema,
        "backup database has unexpected schema objects"
    );
    ensure!(
        uploaded_filenames(&connection)? == *artwork
            && subtitle_filenames(&connection)? == *subtitles,
        "backup managed files do not match database references"
    );
    let write = connection.transaction()?;
    write.execute_batch(
        "DELETE FROM tokens;
        UPDATE watch SET playback = NULL, stopped = 0, playback_owner = NULL
        WHERE playback IS NOT NULL OR stopped <> 0 OR playback_owner IS NOT NULL;",
    )?;
    if version == LAST_BACKUP_SCHEMA {
        migrate_lists(&write)?;
    }
    if version < SCHEMA_VERSION {
        migrate_download_policy(&write)?;
    }
    write.commit()?;
    connection.pragma_update(None, "journal_mode", "DELETE")?;
    drop(connection);
    File::open(database)?.sync_all()?;
    Ok(())
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
