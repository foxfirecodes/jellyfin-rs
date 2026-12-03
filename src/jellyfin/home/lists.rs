use super::{Client, Item, ItemKind, Page, read, send};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::json;

mod manage;
pub use manage::{Edit, EditableList, Invitations, OrderChanged};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    Playlist,
    Collection,
}

impl ListKind {
    pub fn from_item(item: &Item) -> Option<Self> {
        match item.kind {
            ItemKind::Playlist => Some(Self::Playlist),
            ItemKind::BoxSet => Some(Self::Collection),
            _ => None,
        }
    }

    pub fn create_label(self) -> &'static str {
        match self {
            Self::Playlist => "New playlist",
            Self::Collection => "New collection",
        }
    }

    pub fn manage_label(self) -> &'static str {
        match self {
            Self::Playlist => "Manage playlist",
            Self::Collection => "Manage collection",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Playlist => "Add to playlist",
            Self::Collection => "Add to collection",
        }
    }

    pub fn accepts(self, item: &Item) -> bool {
        use ItemKind::*;
        if item.kind == Recording && item.status.as_deref() != Some("Completed") {
            return false;
        }
        match self {
            Self::Playlist => {
                !matches!(item.kind, Program | TvChannel | Timer | SeriesTimer | Photo)
                    && item.collection_type.as_deref() != Some("livetv")
                    && (item.folder()
                        || item
                            .media_type
                            .as_deref()
                            .is_some_and(|kind| kind != "Unknown")
                        || matches!(item.kind, Genre | MusicGenre | MusicArtist))
            }
            Self::Collection => {
                item.collection_type.is_none()
                    && !matches!(
                        item.kind,
                        Genre
                            | MusicGenre
                            | Studio
                            | CollectionFolder
                            | Audio
                            | Program
                            | Timer
                            | SeriesTimer
                            | Photo
                    )
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaylistAccess {
    can_edit: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CreatedList {
    id: String,
}

impl Client {
    pub fn editable_lists(&self, kind: ListKind) -> Result<Vec<Item>> {
        let item_type = match kind {
            ListKind::Playlist => "Playlist",
            ListKind::Collection => "BoxSet",
        };
        let page: Page = read(self.get(&["Items"]).query(&[
            ("userId", self.user_id.as_str()),
            ("recursive", "true"),
            ("includeItemTypes", item_type),
            ("sortBy", "SortName"),
            ("enableUserData", "false"),
        ]))?;
        if kind == ListKind::Collection {
            return Ok(page.items);
        }
        let mut editable = Vec::new();
        for item in page.items {
            let response = self
                .get(&["Playlists", &item.id, "Users", &self.user_id])
                .send()?;
            if response.status() == reqwest::StatusCode::NOT_FOUND
                || response.status() == reqwest::StatusCode::FORBIDDEN
            {
                continue;
            }
            if response
                .error_for_status()?
                .json::<PlaylistAccess>()?
                .can_edit
            {
                editable.push(item);
            }
        }
        Ok(editable)
    }

    pub fn create_list(
        &self,
        kind: ListKind,
        name: &str,
        option: bool,
        item_ids: &[String],
    ) -> Result<String> {
        ensure!(!name.is_empty(), "Enter a name");
        let created: CreatedList = match kind {
            ListKind::Playlist => read(self.post(
                &["Playlists"],
                &json!({
                    "Name": name,
                    "IsPublic": option,
                    "Ids": item_ids,
                    "MediaType": item_ids.is_empty().then_some("Video"),
                    "UserId": self.user_id,
                }),
            ))?,
            ListKind::Collection => read(self.post(&["Collections"], &json!({})).query(&[
                ("name", name),
                ("ids", &item_ids.join(",")),
                ("isLocked", if option { "false" } else { "true" }),
            ]))?,
        };
        Ok(created.id)
    }

    pub fn add_to_list(&self, kind: ListKind, list_id: &str, item_ids: &[String]) -> Result<()> {
        let route = match kind {
            ListKind::Playlist => "Playlists",
            ListKind::Collection => "Collections",
        };
        let mut request = self
            .post(&[route, list_id, "Items"], &json!({}))
            .query(&[("ids", item_ids.join(","))]);
        if kind == ListKind::Playlist {
            request = request.query(&[("userId", &self.user_id)]);
        }
        send(request)?;
        Ok(())
    }
}
