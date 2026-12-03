use super::{
    Account, ApiError, ApiResult, BAD_REQUEST, Catalog, ExtractState, FORBIDDEN, Item, Json, Kind,
    Method, NOT_FOUND, Path, Scope, Server, State, StatusCode, key, new_id, stable_id,
};
use crate::store::{Entry, ListKind, ListRole, ListWrite, MediaList};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

mod browse;

pub(super) use browse::{children, collections_of, detail, list_views, listings, playlist_items};

const MAX_ENTRIES: usize = 10_000;
const CONFLICT: ApiError = ApiError(StatusCode::CONFLICT);

pub(super) fn manage_collections(account: &Account) -> bool {
    account.administrator || account.collection_management
}

fn list_role(list: &MediaList, account: &Account) -> ApiResult<ListRole> {
    list.role(account).ok_or(NOT_FOUND)
}

fn writable(list: &MediaList, account: &Account) -> ApiResult<ListRole> {
    let role = list_role(list, account)?;
    let allowed = match list.kind {
        ListKind::Playlist => role.can_edit(),
        ListKind::Collection => manage_collections(account),
    };
    allowed.then_some(role).ok_or(FORBIDDEN)
}

fn record(db: &ListWrite<'_>, id: &str, kind: ListKind) -> ApiResult<MediaList> {
    let id = key(id).ok_or(NOT_FOUND)?;
    db.get(&id)?
        .filter(|list| list.kind == kind)
        .ok_or(NOT_FOUND)
}

fn title(value: &str) -> ApiResult<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
        .ok_or(BAD_REQUEST)
}

fn check_user_id(value: Option<&str>, account: &Account) -> ApiResult<()> {
    if let Some(id) = value
        && key(id).as_deref() != Some("00000000000000000000000000000000")
    {
        super::check_user(id, account)?;
    }
    Ok(())
}

fn visible_item<'a>(catalog: &'a Catalog, account: &Account, id: &str) -> Option<&'a Item> {
    let item = catalog.item(id).ok()?;
    account
        .libraries
        .allows(&catalog.library_of(item).id)
        .then_some(item)
}

fn members_to_add(
    catalog: &Catalog,
    account: &Account,
    kind: ListKind,
    ids: &[String],
) -> ApiResult<Vec<Entry>> {
    if ids.len() > MAX_ENTRIES {
        return Err(BAD_REQUEST);
    }
    let mut added = Vec::new();
    for id in ids {
        let item = visible_item(catalog, account, id).ok_or(NOT_FOUND)?;
        match (kind, &item.kind) {
            (_, Kind::Movie(_) | Kind::Episode(..))
            | (ListKind::Collection, Kind::Series | Kind::Season(_)) => {
                added.push(Entry::new(item.id.clone()));
            }
            (ListKind::Playlist, Kind::Series | Kind::Season(_)) => {
                let mut episodes: Vec<_> = if matches!(item.kind, Kind::Series) {
                    catalog.episodes(item).collect()
                } else {
                    catalog
                        .children(&item.id)
                        .filter(|item| matches!(item.kind, Kind::Episode(..)))
                        .collect()
                };
                episodes.sort_by_key(|item| {
                    (
                        catalog.parent(item).and_then(|parent| parent.kind.index()),
                        item.kind.index(),
                        &item.id,
                    )
                });
                added.extend(
                    episodes
                        .into_iter()
                        .filter(|item| account.libraries.allows(&catalog.library_of(item).id))
                        .map(|item| Entry::new(item.id.clone())),
                );
            }
            _ => return Err(BAD_REQUEST),
        }
        if added.len() > MAX_ENTRIES {
            return Err(BAD_REQUEST);
        }
    }
    if kind == ListKind::Collection {
        let mut seen = HashSet::new();
        added.retain(|entry| seen.insert(entry.item_id.clone()));
    }
    Ok(added)
}

fn visible_entries<'a>(
    catalog: &'a Catalog,
    account: &Account,
    list: &'a MediaList,
) -> impl Iterator<Item = (&'a Entry, &'a Item)> {
    list.entries
        .iter()
        .filter_map(|entry| Some((entry, visible_item(catalog, account, &entry.item_id)?)))
}

fn visible_order(catalog: &Catalog, account: &Account, list: &MediaList) -> String {
    let order: String = visible_entries(catalog, account, list)
        .map(|(entry, _)| entry.id.as_str())
        .collect();
    stable_id(&list.id, order.as_bytes())
}

fn check_order(scope: &Scope, account: &Account, list: &MediaList) -> ApiResult<()> {
    if let Some(order) = scope.query.get("expectedorder")
        && order != visible_order(&scope.catalog, account, list)
    {
        return Err(CONFLICT);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ItemIds {
    Array(Vec<String>),
    CommaDelimited(String),
}

impl ItemIds {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::Array(ids) => ids,
            Self::CommaDelimited(ids) => ids
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub(super) struct PlaylistEdit {
    name: Option<String>,
    ids: Option<ItemIds>,
    user_id: Option<String>,
    users: Option<Vec<Share>>,
    is_public: Option<bool>,
    media_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Share {
    user_id: String,
    #[serde(default)]
    can_edit: bool,
}

fn validate_shares(
    db: &ListWrite<'_>,
    owner: &str,
    shares: Vec<Share>,
) -> ApiResult<BTreeMap<String, bool>> {
    if shares.len() > 512 {
        return Err(BAD_REQUEST);
    }
    let mut result = BTreeMap::new();
    for share in shares {
        let id = key(&share.user_id).ok_or(BAD_REQUEST)?;
        if id == owner || !db.active_user(&id)? || result.insert(id, share.can_edit).is_some() {
            return Err(BAD_REQUEST);
        }
    }
    Ok(result)
}

fn query_ids(scope: &Scope, key: &str) -> Vec<String> {
    scope.query.list(key).map(str::to_string).collect()
}

pub(super) async fn create_playlist(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    body: Option<Json<PlaylistEdit>>,
) -> ApiResult<Json<Value>> {
    let Json(body) = body.unwrap_or_default();
    let media_type = scope.query.get("mediatype").or(body.media_type.as_deref());
    if media_type.is_some_and(|value| {
        !value.eq_ignore_ascii_case("Video") && !value.eq_ignore_ascii_case("Unknown")
    }) {
        return Err(BAD_REQUEST);
    }
    let name = title(
        scope
            .query
            .get("name")
            .or(body.name.as_deref())
            .ok_or(BAD_REQUEST)?,
    )?;
    let mut ids = query_ids(&scope, "ids");
    if ids.is_empty() {
        ids = body.ids.map(ItemIds::into_vec).unwrap_or_default();
    }
    state.0.store.write_lists(&scope.session, |db, account| {
        check_user_id(
            scope.query.get("userid").or(body.user_id.as_deref()),
            account,
        )?;
        let shares = validate_shares(db, &account.id, body.users.unwrap_or_default())?;
        let list = MediaList {
            id: new_id(),
            kind: ListKind::Playlist,
            name,
            owner: Some(account.id.clone()),
            public: body.is_public.unwrap_or(false),
            locked: false,
            created_ms: jiff::Timestamp::now().as_millisecond(),
            entries: members_to_add(&scope.catalog, account, ListKind::Playlist, &ids)?,
            shares,
        };
        db.insert(&list)?;
        Ok(Json(json!({"Id": list.id})))
    })
}

pub(super) async fn create_collection(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    if let Some(parent) = scope.query.get("parentid")
        && key(parent).as_deref() != Some(&browse::view_id(&state.0, ListKind::Collection))
    {
        return Err(BAD_REQUEST);
    }
    let name = title(scope.query.get("name").ok_or(BAD_REQUEST)?)?;
    let ids = query_ids(&scope, "ids");
    state.0.store.write_lists(&scope.session, |db, account| {
        if !manage_collections(account) {
            return Err(FORBIDDEN);
        }
        let list = MediaList {
            id: new_id(),
            kind: ListKind::Collection,
            name,
            owner: None,
            public: false,
            locked: scope.query.flag("islocked") == Some(true),
            created_ms: jiff::Timestamp::now().as_millisecond(),
            entries: members_to_add(&scope.catalog, account, ListKind::Collection, &ids)?,
            shares: BTreeMap::new(),
        };
        db.insert(&list)?;
        Ok(Json(json!({"Id": list.id})))
    })
}

fn read_playlist(server: &Server, scope: &Scope, id: &str) -> ApiResult<(MediaList, ListRole)> {
    let id = key(id).ok_or(NOT_FOUND)?;
    let list = server
        .store
        .media_list(&id)?
        .filter(|list| list.kind == ListKind::Playlist)
        .ok_or(NOT_FOUND)?;
    let role = list_role(&list, &scope.session.account)?;
    Ok((list, role))
}

pub(super) async fn get_playlist(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let (list, role) = read_playlist(&state.0, &scope, &id)?;
    Ok(Json(json!({
        "OpenAccess": list.public,
        "ItemIds": visible_entries(&scope.catalog, &scope.session.account, &list)
            .map(|(_, item)| &item.id).collect::<Vec<_>>(),
        "Shares": (role == ListRole::Owner).then(|| list.shares.iter().map(|(user, &edit)|
            json!({"UserId":user, "CanEdit":edit})).collect::<Vec<_>>()).unwrap_or_default(),
        "JellyfinRustCanShare": role == ListRole::Owner,
    })))
}

pub(super) async fn update_playlist(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(body): Json<PlaylistEdit>,
) -> ApiResult<StatusCode> {
    state.0.store.write_lists(&scope.session, |db, account| {
        let mut list = record(db, &id, ListKind::Playlist)?;
        let role = writable(&list, account)?;
        if let Some(users) = body.users {
            if role != ListRole::Owner {
                return Err(FORBIDDEN);
            }
            list.shares = validate_shares(db, &account.id, users)?;
            db.replace_shares(&list)?;
        }
        if let Some(name) = body.name {
            list.name = title(&name)?;
        }
        if let Some(public) = body.is_public {
            list.public = public;
        }
        if let Some(ids) = body.ids {
            let ids = ids.into_vec();
            check_order(&scope, account, &list)?;
            if visible_entries(&scope.catalog, account, &list).count() != list.entries.len() {
                return Err(FORBIDDEN);
            }
            let mut replacement =
                members_to_add(&scope.catalog, account, ListKind::Playlist, &ids)?;
            // Preserve occurrence IDs on a retried replacement and across order changes.
            let mut prior = std::collections::HashMap::<_, std::collections::VecDeque<_>>::new();
            for entry in &list.entries {
                prior
                    .entry(&entry.item_id)
                    .or_default()
                    .push_back(&entry.id);
            }
            for entry in &mut replacement {
                if let Some(id) = prior
                    .get_mut(&entry.item_id)
                    .and_then(|ids| ids.pop_front())
                {
                    entry.id.clone_from(id);
                }
            }
            list.entries = replacement;
        }
        db.save(&list)?;
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn playlist_users(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let (list, role) = read_playlist(&state.0, &scope, &id)?;
    if role != ListRole::Owner {
        return Err(FORBIDDEN);
    }
    let shares = list
        .shares
        .into_iter()
        .map(|(user, edit)| -> ApiResult<Value> {
            let name = state.0.store.account(&user)?.map(|account| account.name);
            Ok(json!({"UserId": user, "CanEdit": edit, "Name": name}))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(Json(json!(shares)))
}

pub(super) async fn playlist_user(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, user)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let (list, role) = read_playlist(&state.0, &scope, &id)?;
    let user = key(&user).ok_or(NOT_FOUND)?;
    let account = &scope.session.account;
    if role == ListRole::Viewer && user != account.id {
        return Err(FORBIDDEN);
    }
    let can_edit = if list.owner.as_deref() == Some(&user) {
        true
    } else if let Some(&edit) = list.shares.get(&user) {
        edit
    } else {
        return Err(NOT_FOUND);
    };
    Ok(Json(json!({"UserId": user, "CanEdit": can_edit})))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ShareEdit {
    #[serde(default)]
    can_edit: bool,
}

pub(super) async fn set_playlist_user(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, user)): Path<(String, String)>,
    Json(edit): Json<ShareEdit>,
) -> ApiResult<StatusCode> {
    change_share(&state.0, &scope, &id, Some(edit.can_edit), |_| {
        key(&user).ok_or(NOT_FOUND)
    })
}

pub(super) async fn remove_playlist_user(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, user)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    change_share(&state.0, &scope, &id, None, |_| key(&user).ok_or(NOT_FOUND))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Invite {
    username: String,
    #[serde(default)]
    can_edit: bool,
}

pub(super) async fn invite(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(invite): Json<Invite>,
) -> ApiResult<StatusCode> {
    change_share(&state.0, &scope, &id, Some(invite.can_edit), |db| {
        db.find_active_user(invite.username.trim())?
            .ok_or(NOT_FOUND)
    })
}

fn change_share(
    server: &Server,
    scope: &Scope,
    id: &str,
    edit: Option<bool>,
    user: impl FnOnce(&ListWrite<'_>) -> ApiResult<String>,
) -> ApiResult<StatusCode> {
    server.store.write_lists(&scope.session, |db, account| {
        let mut list = record(db, id, ListKind::Playlist)?;
        if list_role(&list, account)? != ListRole::Owner {
            return Err(FORBIDDEN);
        }
        let user = user(db)?;
        if user == account.id {
            return Err(BAD_REQUEST);
        }
        if let Some(edit) = edit {
            if !db.active_user(&user)? {
                return Err(NOT_FOUND);
            }
            if list.shares.len() >= 512 && !list.shares.contains_key(&user) {
                return Err(BAD_REQUEST);
            }
            list.shares.insert(user, edit);
        } else {
            list.shares.remove(&user).ok_or(NOT_FOUND)?;
        }
        db.replace_shares(&list)?;
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn playlist_members(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    method: Method,
) -> ApiResult<StatusCode> {
    edit_members(&state.0, &scope, &id, ListKind::Playlist, method)
}

pub(super) async fn collection_members(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    method: Method,
) -> ApiResult<StatusCode> {
    edit_members(&state.0, &scope, &id, ListKind::Collection, method)
}

fn edit_members(
    server: &Server,
    scope: &Scope,
    id: &str,
    kind: ListKind,
    method: Method,
) -> ApiResult<StatusCode> {
    server.store.write_lists(&scope.session, |db, account| {
        check_user_id(scope.query.get("userid"), account)?;
        let mut list = record(db, id, kind)?;
        writable(&list, account)?;
        check_order(scope, account, &list)?;
        if method == Method::POST {
            let ids = query_ids(scope, "ids");
            let mut added = members_to_add(&scope.catalog, account, kind, &ids)?;
            if kind == ListKind::Collection {
                let exists: HashSet<_> = list
                    .entries
                    .iter()
                    .map(|entry| entry.item_id.as_str())
                    .collect();
                added.retain(|entry| !exists.contains(entry.item_id.as_str()));
            }
            if list.entries.len() + added.len() > MAX_ENTRIES {
                return Err(BAD_REQUEST);
            }
            let position = scope
                .query
                .get("position")
                .map(|raw| {
                    raw.parse::<i32>()
                        .map(|position| position.max(0) as usize)
                        .map_err(|_| BAD_REQUEST)
                })
                .transpose()?;
            let index = if kind == ListKind::Playlist {
                visible_insertion_index(&scope.catalog, account, &list, position)
            } else {
                list.entries.len()
            };
            list.entries.splice(index..index, added);
        } else {
            let field = if kind == ListKind::Playlist {
                "entryids"
            } else {
                "ids"
            };
            let ids = scope
                .query
                .list(field)
                .map(|id| key(id).ok_or(BAD_REQUEST))
                .collect::<ApiResult<HashSet<_>>>()?;
            let entry_key = |entry: &Entry| {
                if kind == ListKind::Playlist {
                    entry.id.clone()
                } else {
                    entry.item_id.clone()
                }
            };
            if list.entries.iter().any(|entry| {
                ids.contains(&entry_key(entry))
                    && visible_item(&scope.catalog, account, &entry.item_id).is_none()
            }) {
                return Err(NOT_FOUND);
            }
            list.entries
                .retain(|entry| !ids.contains(&entry_key(entry)));
        }
        db.save(&list)?;
        Ok(StatusCode::NO_CONTENT)
    })
}

fn visible_insertion_index(
    catalog: &Catalog,
    account: &Account,
    list: &MediaList,
    position: Option<usize>,
) -> usize {
    position
        .and_then(|position| {
            list.entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| visible_item(catalog, account, &entry.item_id).is_some())
                .nth(position)
                .map(|(index, _)| index)
        })
        .unwrap_or(list.entries.len())
}

pub(super) async fn move_entry(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, entry_id, position)): Path<(String, String, usize)>,
) -> ApiResult<StatusCode> {
    state.0.store.write_lists(&scope.session, |db, account| {
        let mut list = record(db, &id, ListKind::Playlist)?;
        writable(&list, account)?;
        check_order(&scope, account, &list)?;
        let entry_id = key(&entry_id).ok_or(NOT_FOUND)?;
        let visible: Vec<_> = list
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                visible_item(&scope.catalog, account, &entry.item_id).map(|_| (index, &entry.id))
            })
            .collect();
        let current = visible
            .iter()
            .position(|(_, id)| **id == entry_id)
            .ok_or(NOT_FOUND)?;
        if position >= visible.len() {
            return Err(BAD_REQUEST);
        }
        if current != position {
            let from = visible[current].0;
            let anchor = visible[position].0;
            let entry = list.entries.remove(from);
            // Removing an entry before the anchor shifts it left by one. A forward
            // move inserts after the anchor, so the original anchor index still works.
            list.entries.insert(anchor, entry);
            db.save(&list)?;
        }
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn delete_list(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    state.0.store.write_lists(&scope.session, |db, account| {
        let id = key(&id).ok_or(NOT_FOUND)?;
        let list = db.get(&id)?.ok_or(NOT_FOUND)?;
        let role = list_role(&list, account)?;
        if !browse::can_delete(&list, account, role) {
            return Err(FORBIDDEN);
        }
        db.remove(&id)?;
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) fn edit_collection(
    server: &Server,
    scope: &Scope,
    id: &str,
    fields: &mut Map<String, Value>,
) -> ApiResult<Option<StatusCode>> {
    let id = key(id).ok_or(NOT_FOUND)?;
    if !server
        .store
        .media_list(&id)?
        .is_some_and(|list| list.kind == ListKind::Collection)
    {
        return Ok(None);
    }
    server.store.write_lists(&scope.session, |db, account| {
        let mut list = record(db, &id, ListKind::Collection)?;
        writable(&list, account)?;
        let current = browse::dto(
            server,
            &scope.catalog,
            account,
            &list,
            ListRole::Viewer,
            None,
        );
        if let Some(value) = fields.remove("Name") {
            list.name = title(value.as_str().ok_or(BAD_REQUEST)?)?;
        }
        if let Some(value) = fields.remove("LockData") {
            list.locked = value.as_bool().ok_or(BAD_REQUEST)?;
        }
        for (field, value) in fields.iter() {
            if !super::library::unchanged_editor_field(value, &current[field]) {
                return Err(ApiError(StatusCode::NOT_IMPLEMENTED));
            }
        }
        db.save(&list)?;
        Ok(Some(StatusCode::NO_CONTENT))
    })
}
