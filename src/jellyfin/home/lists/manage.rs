use super::{Client, Item, ListKind, read, send};
use crate::jellyfin::{read_json, send_response};
use anyhow::{Result, bail};
use reqwest::{StatusCode, blocking::RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Share {
    pub user_id: String,
    pub can_edit: bool,
    #[serde(default, skip_serializing)]
    pub name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Recipient {
    pub id: String,
    pub name: String,
}

pub enum Invitations {
    ByName,
    Accounts(Vec<Recipient>),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaylistSettings {
    open_access: bool,
    #[serde(rename = "JellyfinRustCanShare")]
    rust_sharing: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Members {
    items: Vec<Item>,
    #[serde(rename = "JellyfinRustOrder")]
    order: Option<String>,
}

pub struct EditableList {
    pub item: Item,
    pub members: Vec<Item>,
    pub expected_order: Option<String>,
    pub public: bool,
    pub can_edit: bool,
    pub collaborators: Option<(Vec<Share>, Invitations)>,
}

pub enum Edit {
    Settings {
        name: String,
        public: bool,
    },
    Move {
        entry: String,
        position: usize,
        order: Option<String>,
    },
    Remove {
        entry: String,
        order: Option<String>,
    },
    SetShare {
        user: String,
        can_edit: bool,
    },
    RemoveShare {
        user: String,
    },
    InviteAccount {
        user: String,
        can_edit: bool,
    },
    InviteName {
        username: String,
        can_edit: bool,
    },
    Delete,
}

#[derive(Debug)]
pub struct OrderChanged;
impl std::fmt::Display for OrderChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The playlist order changed. Review the refreshed list and try again.")
    }
}
impl std::error::Error for OrderChanged {}

fn send_ordered(request: RequestBuilder, order: Option<&str>) -> Result<()> {
    let request = match order {
        Some(order) => request.query(&[("expectedOrder", order)]),
        None => request,
    };
    let response = request.send().map_err(reqwest::Error::without_url)?;
    if response.status() == StatusCode::CONFLICT {
        return Err(OrderChanged.into());
    }
    send_response(response)?;
    Ok(())
}

impl Client {
    pub fn load_media_list(
        &self,
        id: &str,
        kind: ListKind,
        can_manage_collections: bool,
    ) -> Result<EditableList> {
        let item = self.item_details(id)?;
        if kind == ListKind::Collection {
            let mut members = Vec::new();
            let mut start = 0;
            loop {
                let page = self.children(id, start)?;
                members.extend(page.items);
                if let Some(next) = page.next {
                    start = next;
                } else {
                    break;
                }
            }
            return Ok(EditableList {
                item,
                members,
                expected_order: None,
                public: false,
                can_edit: can_manage_collections,
                collaborators: None,
            });
        }
        let settings: PlaylistSettings = read(self.get(&["Playlists", id]))?;
        let permission = self
            .get(&["Playlists", id, "Users", &self.user_id])
            .send()
            .map_err(reqwest::Error::without_url)?;
        let can_edit = match permission.status() {
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => false,
            _ => read_json::<super::PlaylistAccess>(send_response(permission)?)?.can_edit,
        };
        let members: Members = read(
            self.get(&["Playlists", id, "Items"])
                .query(&[("userId", &self.user_id)]),
        )?;
        let collaborators = if can_edit && settings.rust_sharing != Some(false) {
            self.load_collaborators(id, settings.rust_sharing.is_some())?
        } else {
            None
        };
        Ok(EditableList {
            item,
            members: members.items,
            expected_order: members.order,
            public: settings.open_access,
            can_edit,
            collaborators,
        })
    }

    fn load_collaborators(
        &self,
        id: &str,
        rust: bool,
    ) -> Result<Option<(Vec<Share>, Invitations)>> {
        let response = self
            .get(&["Playlists", id, "Users"])
            .send()
            .map_err(reqwest::Error::without_url)?;
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            return Ok(None);
        }
        let mut shares: Vec<Share> = read_json(send_response(response)?)?;
        let invitations = if rust {
            Invitations::ByName
        } else {
            let accounts: Vec<Recipient> =
                read(self.get(&["Users"]).query(&[("isDisabled", false)]))?;
            for share in &mut shares {
                share.name = accounts
                    .iter()
                    .find(|user| user.id == share.user_id)
                    .map(|user| user.name.clone());
            }
            Invitations::Accounts(
                accounts
                    .into_iter()
                    .filter(|user| {
                        user.id != self.user_id
                            && !shares.iter().any(|share| share.user_id == user.id)
                    })
                    .collect(),
            )
        };
        Ok(Some((shares, invitations)))
    }

    pub fn change_media_list(&self, id: &str, kind: ListKind, edit: Edit) -> Result<()> {
        match edit {
            Edit::Settings { name, public } if kind == ListKind::Playlist => {
                send(self.post(&["Playlists", id], &json!({"Name":name, "IsPublic":public})))?;
            }
            Edit::Settings { name, .. } => {
                // Stock expects a full DTO. Rust's partial editor also accepts unchanged fields.
                let mut item: serde_json::Value =
                    read(self.get(&["Items", id]).query(&[("userId", &self.user_id)]))?;
                if item["JellyfinRustManagedList"] == true {
                    item = json!({"Name": name});
                } else {
                    item["Name"] = json!(name);
                }
                send(self.post(&["Items", id], &item))?;
            }
            Edit::Move {
                entry,
                position,
                order,
            } => {
                send_ordered(
                    self.post_request(&[
                        "Playlists",
                        id,
                        "Items",
                        &entry,
                        "Move",
                        &position.to_string(),
                    ]),
                    order.as_deref(),
                )?;
            }
            Edit::Remove { entry, order } => {
                let (route, field) = match kind {
                    ListKind::Playlist => ("Playlists", "entryIds"),
                    ListKind::Collection => ("Collections", "ids"),
                };
                send_ordered(
                    self.delete_list_request(&[route, id, "Items"])
                        .query(&[(field, entry)]),
                    order.as_deref(),
                )?;
            }
            Edit::SetShare { user, can_edit } => {
                send(self.post(
                    &["Playlists", id, "Users", &user],
                    &json!({"CanEdit":can_edit}),
                ))?;
            }
            Edit::RemoveShare { user } => {
                send(self.delete_list_request(&["Playlists", id, "Users", &user]))?;
            }
            Edit::InviteName { username, can_edit } => {
                send(self.post(
                    &["Playlists", id, "Share"],
                    &json!({"Username":username, "CanEdit":can_edit}),
                ))?;
            }
            Edit::InviteAccount { user, can_edit } => {
                // Stock's single-user mutation resolves the playlist as the recipient.
                // The owner update can add an unshared recipient to a private list.
                let mut shares: Vec<Share> = read(self.get(&["Playlists", id, "Users"]))?;
                if shares.iter().any(|share| share.user_id == user) {
                    bail!("This account is already a collaborator");
                }
                shares.push(Share {
                    user_id: user,
                    can_edit,
                    name: None,
                });
                send(self.post(&["Playlists", id], &json!({"Users":shares})))?;
            }
            Edit::Delete => {
                send(self.delete_list_request(&["Items", id]))?;
            }
        }
        Ok(())
    }

    fn delete_list_request(&self, path: &[&str]) -> RequestBuilder {
        self.http
            .delete(self.url(path))
            .header(reqwest::header::AUTHORIZATION, &self.authorization)
    }
}
