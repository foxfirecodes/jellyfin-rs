use crate::{
    catalog::Library,
    store::{self, Watch},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const STOCK_SCHEMA: &str = "20261002210711_MakeOwnerIdIndexesPartial";
const COLLECTION: &str = "MediaBrowser.Controller.Entities.CollectionFolder";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Collection {
    collection_type: Library,
    physical_locations_list: Vec<PathBuf>,
}

pub(super) struct StockRoot {
    pub name: String,
    pub kind: Library,
    pub path: PathBuf,
}

pub(super) struct StockVideo {
    pub kind: Library,
    pub path: Option<PathBuf>,
    pub size: Option<u64>,
    pub versioned: bool,
    pub virtual_or_extra: bool,
}

pub(super) struct StockWatch {
    ticks: i64,
    count: i64,
    played: bool,
    favorite: bool,
    last_played: Option<String>,
    pub retained: bool,
}

impl StockWatch {
    pub fn meaningful(&self) -> bool {
        self.ticks != 0
            || self.count != 0
            || self.played
            || self.favorite
            || self.last_played.is_some()
    }

    pub fn watch(&self) -> Result<Watch> {
        ensure!(self.ticks >= 0, "negative stock resume position");
        let last_played_ms = self
            .last_played
            .as_deref()
            .map(|date| -> Result<i64> {
                // Stock SQLite stores UTC DateTime as a space-separated value without an offset.
                let timestamp = match date.parse::<jiff::Timestamp>() {
                    Ok(timestamp) => timestamp,
                    Err(_) => date
                        .parse::<jiff::civil::DateTime>()?
                        .to_zoned(jiff::tz::TimeZone::UTC)?
                        .timestamp(),
                };
                Ok(timestamp.as_millisecond())
            })
            .transpose()?;
        Ok(Watch {
            ticks: self.ticks,
            play_count: self.count.try_into()?,
            played: self.played,
            favorite: self.favorite,
            last_played_ms,
        })
    }
}

pub(super) struct Stock {
    db: Connection,
    pub roots: Vec<StockRoot>,
    pub videos: BTreeMap<String, StockVideo>,
    pub path_counts: BTreeMap<PathBuf, usize>,
}

impl Stock {
    pub fn open(path: &Path) -> Result<Self> {
        let db = store::read_snapshot(path).context("read private stock SQLite snapshot")?;
        let version: Option<String> = db
            .query_row(
                "SELECT max(MigrationId) FROM __EFMigrationsHistory",
                [],
                |row| row.get(0),
            )
            .context("expected the pinned stock Jellyfin 12.4 SQLite migration history")?;
        ensure!(
            version.as_deref() == Some(STOCK_SCHEMA),
            "unsupported stock SQLite schema {version:?}; expected {STOCK_SCHEMA} from pinned Jellyfin 12.4"
        );
        let integrity: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        ensure!(
            integrity == "ok",
            "stock snapshot failed SQLite quick_check"
        );
        let roots = stock_roots(&db)?;
        let videos = stock_videos(&db)?;
        let mut path_counts = BTreeMap::new();
        for video in videos.values() {
            if let Some(path) = &video.path {
                *path_counts.entry(path.clone()).or_insert(0) += 1;
            }
        }
        Ok(Self {
            db,
            roots,
            videos,
            path_counts,
        })
    }

    pub fn user_id(&self, username: &str) -> Result<String> {
        self.db
            .query_row(
                "SELECT Id FROM Users WHERE Username = ? COLLATE BINARY",
                [username],
                |row| row.get(0),
            )
            .optional()?
            .with_context(|| format!("stock user {username:?} does not exist"))
    }

    pub fn user_data(&self, id: &str) -> Result<BTreeMap<String, Vec<StockWatch>>> {
        let mut query = self.db.prepare(
            "SELECT ItemId, PlaybackPositionTicks, PlayCount,
            Played, IsFavorite, LastPlayedDate, RetentionDate IS NOT NULL
            FROM UserData WHERE UserId = ? ORDER BY ItemId, CustomDataKey",
        )?;
        let rows = query.query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                StockWatch {
                    ticks: row.get(1)?,
                    count: row.get(2)?,
                    played: row.get(3)?,
                    favorite: row.get(4)?,
                    last_played: row.get(5)?,
                    retained: row.get(6)?,
                },
            ))
        })?;
        let mut items: BTreeMap<String, Vec<StockWatch>> = BTreeMap::new();
        for row in rows {
            let (item, watch) = row?;
            items.entry(item).or_default().push(watch);
        }
        Ok(items)
    }

    pub fn other_item(&self, id: &str) -> Result<Option<(String, Option<PathBuf>)>> {
        let row = self
            .db
            .query_row(
                "SELECT Type, Path FROM BaseItems WHERE Id = ?",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        Ok(row.map(|(kind, path)| (kind, path.map(PathBuf::from))))
    }
}

fn stock_roots(db: &Connection) -> Result<Vec<StockRoot>> {
    let mut query = db.prepare(
        "SELECT Name, Path, Data FROM BaseItems WHERE Type = ? AND Data IS NOT NULL ORDER BY Id",
    )?;
    let rows = query.query_map([COLLECTION], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut roots = Vec::new();
    for row in rows {
        let (name, collection_path, data) = row?;
        let Ok(collection) = serde_json::from_str::<Collection>(&data) else {
            continue;
        };
        for path in collection.physical_locations_list {
            // Stock also lists the synthetic CollectionFolder under the config root.
            if collection_path
                .as_deref()
                .is_some_and(|own| Path::new(own) == path)
            {
                continue;
            }
            roots.push(StockRoot {
                path,
                name: name.clone(),
                kind: collection.collection_type,
            });
        }
    }
    Ok(roots)
}

fn stock_videos(db: &Connection) -> Result<BTreeMap<String, StockVideo>> {
    let mut query = db.prepare("SELECT item.Id, item.Type, item.Path, item.Size,
        item.IsVirtualItem OR item.IsFolder OR item.ExtraType IS NOT NULL,
        item.PrimaryVersionId IS NOT NULL
           OR EXISTS(SELECT 1 FROM BaseItems AS sibling WHERE sibling.PrimaryVersionId = item.Id)
           OR EXISTS(SELECT 1 FROM LinkedChildren AS link WHERE link.ChildType IN (2,3)
                         AND (link.ParentId = item.Id OR link.ChildId = item.Id))
           OR COALESCE(json_array_length(CASE WHEN json_valid(item.Data) THEN item.Data END, '$.AdditionalParts'), 0) > 0
        FROM BaseItems AS item
        WHERE item.Type IN ('MediaBrowser.Controller.Entities.Movies.Movie','MediaBrowser.Controller.Entities.TV.Episode')")?;
    let rows = query.query_map([], |row| {
        let kind: String = row.get(1)?;
        let path: Option<String> = row.get(2)?;
        let size: Option<i64> = row.get(3)?;
        Ok((
            row.get(0)?,
            StockVideo {
                kind: if kind.ends_with(".Movie") {
                    Library::Movies
                } else {
                    Library::Shows
                },
                path: path.map(PathBuf::from),
                size: size
                    .and_then(|size| size.try_into().ok())
                    .filter(|&size| size != 0),
                virtual_or_extra: row.get(4)?,
                versioned: row.get(5)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
