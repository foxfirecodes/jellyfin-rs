use super::{Account, Session, Store, authorize_user_write, new_id, read_account_by_id};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListKind {
    Playlist,
    Collection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListRole {
    Owner,
    Editor,
    Viewer,
}

impl ListRole {
    pub fn can_edit(self) -> bool {
        matches!(self, Self::Owner | Self::Editor)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Entry {
    pub id: String,
    pub item_id: String,
}

impl Entry {
    pub fn new(item_id: String) -> Self {
        Self {
            id: new_id(),
            item_id,
        }
    }
}

pub(crate) struct MediaList {
    pub id: String,
    pub kind: ListKind,
    pub name: String,
    pub owner: Option<String>,
    pub public: bool,
    pub locked: bool,
    pub created_ms: i64,
    pub entries: Vec<Entry>,
    pub shares: BTreeMap<String, bool>,
}

impl MediaList {
    pub fn role(&self, account: &Account) -> Option<ListRole> {
        if self.owner.as_deref() == Some(account.id.as_str()) {
            Some(ListRole::Owner)
        } else if let Some(&edit) = self.shares.get(&account.id) {
            Some(if edit {
                ListRole::Editor
            } else {
                ListRole::Viewer
            })
        } else if self.public || self.kind == ListKind::Collection {
            Some(ListRole::Viewer)
        } else {
            None
        }
    }
}

pub(super) fn migrate_v10(db: &Connection) -> Result<()> {
    db.execute_batch(
        "ALTER TABLE users ADD COLUMN collection_management INTEGER NOT NULL DEFAULT 0;
         CREATE TABLE media_lists (
            id TEXT PRIMARY KEY NOT NULL,
            playlist INTEGER NOT NULL CHECK(playlist IN (0, 1)),
            name TEXT NOT NULL,
            owner_id TEXT REFERENCES users(id) ON DELETE SET NULL,
            public INTEGER NOT NULL CHECK(public IN (0, 1)),
            locked INTEGER NOT NULL CHECK(locked IN (0, 1)),
            created_ms INTEGER NOT NULL,
            entries TEXT NOT NULL CHECK(json_valid(entries) AND json_type(entries) = 'array')
         );
         CREATE TABLE media_list_shares (
            list_id TEXT NOT NULL REFERENCES media_lists(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            can_edit INTEGER NOT NULL CHECK(can_edit IN (0, 1)),
            PRIMARY KEY(list_id, user_id)
         );
         PRAGMA user_version = 10;",
    )?;
    Ok(())
}

const FIELDS: &str = "id, playlist, name, owner_id, public, locked, created_ms, entries,
     (SELECT json_group_object(user_id, json(CASE WHEN can_edit THEN 'true' ELSE 'false' END))
            FROM media_list_shares WHERE list_id = media_lists.id)";

fn read_list(row: &Row<'_>) -> rusqlite::Result<MediaList> {
    fn decode<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
        serde_json::from_str(&row.get::<_, String>(column)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
        })
    }
    Ok(MediaList {
        id: row.get(0)?,
        kind: if row.get::<_, bool>(1)? {
            ListKind::Playlist
        } else {
            ListKind::Collection
        },
        name: row.get(2)?,
        owner: row.get(3)?,
        public: row.get(4)?,
        locked: row.get(5)?,
        created_ms: row.get(6)?,
        entries: decode(row, 7)?,
        shares: decode(row, 8)?,
    })
}

pub(crate) struct ListWrite<'a>(&'a Connection);

impl Store {
    pub(crate) fn media_list(&self, id: &str) -> Result<Option<MediaList>> {
        let db = self.db()?;
        ListWrite(&db).get(id)
    }

    pub(crate) fn media_lists(&self, account: &Account) -> Result<Vec<MediaList>> {
        let db = self.db()?;
        let mut query = db.prepare(&format!(
            "SELECT {FIELDS} FROM media_lists
             WHERE NOT playlist OR public OR owner_id = ?1
                OR EXISTS (SELECT 1 FROM media_list_shares WHERE list_id = media_lists.id AND user_id = ?1)"
        ))?;
        Ok(query
            .query_map([&account.id], read_list)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn write_lists<T, E: From<anyhow::Error>>(
        &self,
        session: &Session,
        edit: impl FnOnce(&ListWrite<'_>, &Account) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(anyhow::Error::from)?;
        authorize_user_write(&tx, session, Some(&session.account.id))?;
        let account = read_account_by_id(&tx, &session.account.id)?;
        let result = edit(&ListWrite(&tx), &account)?;
        tx.commit().map_err(anyhow::Error::from)?;
        Ok(result)
    }
}

impl ListWrite<'_> {
    pub fn get(&self, id: &str) -> Result<Option<MediaList>> {
        Ok(self
            .0
            .query_row(
                &format!("SELECT {FIELDS} FROM media_lists WHERE id = ?"),
                [id],
                read_list,
            )
            .optional()?)
    }

    pub fn insert(&self, list: &MediaList) -> Result<()> {
        self.0.execute(
            "INSERT INTO media_lists (id, playlist, name, owner_id, public, locked, created_ms, entries)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                list.id, list.kind == ListKind::Playlist, list.name, list.owner, list.public,
                list.locked, list.created_ms, serde_json::to_string(&list.entries)?
            ],
        )?;
        self.replace_shares(list)
    }

    pub fn save(&self, list: &MediaList) -> Result<()> {
        self.0.execute(
            "UPDATE media_lists SET name = ?, public = ?, locked = ?, entries = ? WHERE id = ?",
            params![
                list.name,
                list.public,
                list.locked,
                serde_json::to_string(&list.entries)?,
                list.id
            ],
        )?;
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM media_lists WHERE id = ?", [id])?;
        // Item-specific watch rows can include a favorite for the list itself.
        self.0
            .execute("DELETE FROM watch WHERE item_id = ?", [id])?;
        Ok(())
    }

    pub fn find_active_user(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT id FROM users WHERE name = ? AND NOT disabled",
                [name],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn active_user(&self, id: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id = ? AND NOT disabled)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn replace_shares(&self, list: &MediaList) -> Result<()> {
        self.0.execute(
            "DELETE FROM media_list_shares WHERE list_id = ?",
            [&list.id],
        )?;
        let mut add = self.0.prepare(
            "INSERT INTO media_list_shares (list_id, user_id, can_edit) VALUES (?, ?, ?)",
        )?;
        for (id, can_edit) in &list.shares {
            add.execute(params![list.id, id, can_edit])?;
        }
        Ok(())
    }
}

pub(super) fn remove_user_lists(db: &Connection, id: &str) -> Result<()> {
    // Prefer an active editor and then an active viewer. Public lists without a
    // successor stay available and remain deletable by an administrator.
    db.execute(
        "UPDATE media_lists SET owner_id = (
                SELECT user_id FROM media_list_shares JOIN users ON users.id = user_id
                WHERE list_id = media_lists.id AND user_id <> ?1 AND NOT disabled
                ORDER BY can_edit DESC, user_id LIMIT 1
            )
         WHERE owner_id = ?1",
        [id],
    )?;
    db.execute(
        "DELETE FROM media_list_shares WHERE EXISTS (
            SELECT 1 FROM media_lists WHERE id = list_id AND owner_id = user_id
         )",
        [],
    )?;
    db.execute(
        "DELETE FROM watch WHERE item_id IN (SELECT id FROM media_lists WHERE playlist AND owner_id IS NULL AND NOT public)",
        [],
    )?;
    db.execute(
        "DELETE FROM media_lists WHERE playlist AND owner_id IS NULL AND NOT public",
        [],
    )?;
    Ok(())
}
