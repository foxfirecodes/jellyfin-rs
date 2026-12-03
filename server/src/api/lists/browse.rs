use super::{
    Account, ApiResult, Catalog, ExtractState, Item, Json, Kind, ListKind, ListRole, MediaList,
    NOT_FOUND, Path, Scope, Server, State, Value, check_user_id, json, key, list_role,
    manage_collections, read_playlist, stable_id, visible_entries, visible_order,
};
use crate::api::{Options, UNAUTHORIZED, library};
use crate::store::Watch;
use std::collections::{HashMap, HashSet};

fn item_type(kind: ListKind) -> &'static str {
    match kind {
        ListKind::Playlist => "Playlist",
        ListKind::Collection => "BoxSet",
    }
}

pub(super) fn view_id(server: &Server, kind: ListKind) -> String {
    stable_id(&server.store.server_id, item_type(kind).as_bytes())
}

fn view_kind(server: &Server, id: &str) -> Option<ListKind> {
    [ListKind::Playlist, ListKind::Collection]
        .into_iter()
        .find(|kind| view_id(server, *kind) == id)
}

fn view_dto(server: &Server, kind: ListKind) -> Value {
    let (name, ty, collection) = match kind {
        ListKind::Playlist => ("Playlists", "UserView", "playlists"),
        ListKind::Collection => ("Collections", "CollectionFolder", "boxsets"),
    };
    let id = view_id(server, kind);
    json!({
        "Id": id, "ServerId": server.store.server_id, "Name": name, "Type": ty,
        "CollectionType": collection, "IsFolder": true, "CanDelete": false,
        "DisplayPreferencesId": id, "ImageTags": {}, "BackdropImageTags": [],
    })
}

pub(in crate::api) fn list_views(server: &Server, scope: &Scope) -> ApiResult<Vec<Value>> {
    let lists = server.store.media_lists(&scope.session.account)?;
    Ok([ListKind::Playlist, ListKind::Collection]
        .into_iter()
        .filter(|kind| lists.iter().any(|list| list.kind == *kind))
        .map(|kind| view_dto(server, kind))
        .collect())
}

pub(super) fn can_delete(list: &MediaList, account: &Account, role: ListRole) -> bool {
    match list.kind {
        ListKind::Playlist => role == ListRole::Owner || account.administrator,
        ListKind::Collection => manage_collections(account),
    }
}

pub(super) fn dto(
    server: &Server,
    catalog: &Catalog,
    account: &Account,
    list: &MediaList,
    role: ListRole,
    watch: Option<&Watch>,
) -> Value {
    let dated = jiff::Timestamp::from_millisecond(list.created_ms).ok();
    json!({
        "Id": list.id, "ServerId": server.store.server_id, "Name": list.name,
        "SortName": library::browse_name(&list.name), "Type": item_type(list.kind),
        "MediaType": if list.kind == ListKind::Playlist { "Video" } else { "Unknown" },
        "DisplayPreferencesId": list.id, "IsFolder": true, "ParentId": view_id(server, list.kind),
        "PlayAccess": "Full", "CanDelete": can_delete(list, account, role), "CanDownload": false,
        "DateCreated": dated.map(|date| date.to_string()), "LockData": list.locked,
        "JellyfinRustManagedList": true,
        "JellyfinRustCanManageList": if list.kind == ListKind::Playlist {
            role.can_edit() || account.administrator
        } else {
            manage_collections(account)
        },
        "ImageTags": {}, "BackdropImageTags": [], "ProviderIds": {},
        "ChildCount": visible_entries(catalog, account, list).count(),
        "UserData": {"ItemId": list.id, "Key": list.id, "IsFavorite": watch.is_some_and(|row| row.favorite),
            "Played": false, "PlaybackPositionTicks": 0, "PlayCount": 0},
    })
}

pub(in crate::api) fn detail(server: &Server, scope: &Scope, id: &str) -> ApiResult<Option<Value>> {
    let id = key(id).ok_or(NOT_FOUND)?;
    let account = &scope.session.account;
    if let Some(kind) = view_kind(server, &id) {
        let visible = server
            .store
            .media_lists(account)?
            .iter()
            .any(|list| list.kind == kind);
        return visible
            .then(|| Some(view_dto(server, kind)))
            .ok_or(NOT_FOUND);
    }
    let Some(list) = server.store.media_list(&id)? else {
        return Ok(None);
    };
    let role = list_role(&list, account)?;
    let watch = server.store.watch(&account.id)?;
    Ok(Some(dto(
        server,
        &scope.catalog,
        account,
        &list,
        role,
        watch.get(&list.id),
    )))
}

pub(in crate::api) fn listings(
    server: &Server,
    scope: &Scope,
    history: &HashMap<String, Watch>,
    kind: Option<ListKind>,
) -> ApiResult<Vec<Value>> {
    let query = &scope.query;
    let account = &scope.session.account;
    let includes_lists = query.get("includeitemtypes").is_none()
        || query.list("includeitemtypes").any(|kind| {
            kind.eq_ignore_ascii_case("Playlist") || kind.eq_ignore_ascii_case("BoxSet")
        });
    if !includes_lists
        || query.flag("isfolder") == Some(false)
        || [
            "genreids",
            "genres",
            "personids",
            "person",
            "years",
            "audiolanguages",
            "subtitlelanguages",
        ]
        .iter()
        .any(|field| query.get(field).is_some())
    {
        return Ok(Vec::new());
    }
    let ids = query
        .get("ids")
        .map(|_| query.list("ids").filter_map(key).collect::<HashSet<_>>());
    let parent = if kind.is_none() {
        query
            .get("parentid")
            .map(|id| scope.item(id).map_err(|_| UNAUTHORIZED))
            .transpose()?
    } else {
        None
    };
    let search = query.get("searchterm").map(library::search_text);
    let favorite = query.flag("isfavorite").or_else(|| {
        query
            .list("filters")
            .any(|filter| filter.eq_ignore_ascii_case("IsFavorite"))
            .then_some(true)
    });
    let mut rows = Vec::new();
    for list in server.store.media_lists(account)? {
        let ty = item_type(list.kind);
        let name = library::browse_name(&list.name);
        if kind.is_some_and(|kind| list.kind != kind)
            || !is_type(
                query,
                ty,
                if list.kind == ListKind::Playlist {
                    "Video"
                } else {
                    "Unknown"
                },
            )
            || ids.as_ref().is_some_and(|ids| !ids.contains(&list.id))
            || favorite.is_some_and(|favorite| {
                favorite != history.get(&list.id).is_some_and(|watch| watch.favorite)
            })
            || query.flag("isplayed") == Some(true)
            || search.as_ref().is_some_and(|term| {
                term.is_empty() || !library::search_text(&list.name).contains(term)
            })
            || query
                .get("namestartswith")
                .is_some_and(|prefix| !name.starts_with(&library::browse_text(prefix)))
            || query
                .get("namestartswithorgreater")
                .is_some_and(|prefix| name < library::browse_text(prefix))
            || query
                .get("namelessthan")
                .is_some_and(|prefix| name >= library::browse_text(prefix))
        {
            continue;
        }
        let Some(role) = list.role(account) else {
            continue;
        };
        if let Some(parent) = parent
            && !visible_entries(&scope.catalog, account, &list)
                .any(|(_, item)| library::related(&scope.catalog, parent, item, true))
        {
            continue;
        }
        rows.push(dto(
            server,
            &scope.catalog,
            account,
            &list,
            role,
            history.get(&list.id),
        ));
    }
    rows.sort_by(|a, b| {
        let sort = query.get("sortby").unwrap_or_default();
        let field = if sort.eq_ignore_ascii_case("DateCreated") {
            "DateCreated"
        } else {
            "SortName"
        };
        let order = a[field]
            .as_str()
            .cmp(&b[field].as_str())
            .then_with(|| a["Id"].as_str().cmp(&b["Id"].as_str()));
        if query
            .get("sortorder")
            .is_some_and(|value| value.eq_ignore_ascii_case("Descending"))
        {
            order.reverse()
        } else {
            order
        }
    });
    Ok(rows)
}

fn is_type(query: &Options, ty: &str, media: &str) -> bool {
    let includes = |field, value: &str| {
        query.get(field).is_none()
            || query
                .list(field)
                .any(|kind| kind.eq_ignore_ascii_case(value))
    };
    includes("includeitemtypes", ty)
        && includes("mediatypes", media)
        && !query
            .list("excludeitemtypes")
            .any(|kind| kind.eq_ignore_ascii_case(ty))
}

fn value_page(scope: &Scope, rows: Vec<Value>) -> Json<Value> {
    let start = scope.query.number("startindex").unwrap_or(0);
    let count = rows.len();
    let limit = scope.query.number("limit").unwrap_or(count);
    library::page(rows.into_iter().skip(start).take(limit), count, start)
}

pub(in crate::api) fn children(server: &Server, scope: &Scope) -> ApiResult<Option<Json<Value>>> {
    let Some(parent) = scope.query.get("parentid") else {
        return Ok(None);
    };
    let id = key(parent).ok_or(UNAUTHORIZED)?;
    if scope.catalog.items.contains_key(&id) {
        return Ok(None);
    }
    let account = &scope.session.account;
    if let Some(kind) = view_kind(server, &id) {
        let history = server.store.watch(&account.id)?;
        return Ok(Some(value_page(
            scope,
            listings(server, scope, &history, Some(kind))?,
        )));
    }
    let Some(list) = server.store.media_list(&id)? else {
        return Ok(None);
    };
    if list.role(account).is_none() {
        return Err(UNAUTHORIZED);
    }
    Ok(Some(member_page(server, scope, &list, false)?))
}

fn member_page(
    server: &Server,
    scope: &Scope,
    list: &MediaList,
    playlist_route: bool,
) -> ApiResult<Json<Value>> {
    let account = &scope.session.account;
    let history = server.store.watch(&account.id)?;
    let query = &scope.query;
    let catalog = &scope.catalog;
    let mut rows: Vec<_> = visible_entries(catalog, account, list)
        .map(|(entry, item)| (Some(entry.id.as_str()), item))
        .collect();
    if list.kind == ListKind::Collection {
        if query.flag("recursive") == Some(true) {
            let mut seen = HashSet::new();
            let descendants: Vec<_> = rows
                .iter()
                .flat_map(|(_, item)| match item.kind {
                    Kind::Series => catalog.episodes(item).collect(),
                    Kind::Season(_) => catalog.children(&item.id).collect(),
                    _ => Vec::new(),
                })
                .filter(|item| scope.visible(item))
                .collect();
            rows.extend(descendants.into_iter().map(|item| (None, item)));
            rows.retain(|(_, item)| seen.insert(&item.id));
        }
        rows.sort_by(|(_, a), (_, b)| {
            let date = (a.production_year(), a.premiere_date())
                .cmp(&(b.production_year(), b.premiere_date()));
            date.then_with(|| a.sort_title().cmp(b.sort_title()))
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    let search = query.get("searchterm").map(library::search_text);
    rows.retain(|(_, item)| {
        is_type(
            query,
            item.kind.name(),
            if item.is_video() { "Video" } else { "Unknown" },
        ) && query
            .flag("isfolder")
            .is_none_or(|value| value != item.is_video())
            && search.as_ref().is_none_or(|term| {
                !term.is_empty() && library::search_text(item.display_name()).contains(term)
            })
    });
    let start = query.number("startindex").unwrap_or(0);
    let count = rows.len();
    let limit = query.number("limit").unwrap_or(count);
    let detailed = query.list("fields").any(|field| {
        field.eq_ignore_ascii_case("MediaStreams") || field.eq_ignore_ascii_case("MediaSources")
    });
    let mut response = library::page(
        rows.into_iter()
            .skip(start)
            .take(limit)
            .map(|(occurrence, item)| {
                let mut row = library::dto(
                    catalog,
                    &server.store.server_id,
                    item,
                    &history,
                    detailed.then_some(&account.playback),
                    account.download,
                );
                if list.kind == ListKind::Playlist {
                    row["PlaylistItemId"] = json!(occurrence);
                }
                if query.flag("enableuserdata") == Some(false) {
                    row.as_object_mut()
                        .expect("item DTO object")
                        .remove("UserData");
                }
                row
            }),
        count,
        start,
    );
    if playlist_route {
        response.0["JellyfinRustOrder"] = json!(visible_order(catalog, account, list));
    }
    Ok(response)
}

pub(in crate::api) async fn playlist_items(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    check_user_id(scope.query.get("userid"), &scope.session.account)?;
    let (list, _) = read_playlist(&state.0, &scope, &id)?;
    member_page(&state.0, &scope, &list, true)
}

pub(in crate::api) async fn collections_of(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let item: &Item = scope.item(&id)?;
    let account = &scope.session.account;
    let lists = state.0.store.media_lists(account)?;
    let history = state.0.store.watch(&account.id)?;
    let mut rows: Vec<_> = lists
        .iter()
        .filter(|list| {
            list.kind == ListKind::Collection
                && list.entries.iter().any(|entry| entry.item_id == item.id)
        })
        .map(|list| {
            dto(
                &state.0,
                &scope.catalog,
                account,
                list,
                ListRole::Viewer,
                history.get(&list.id),
            )
        })
        .collect();
    rows.sort_by(|a, b| {
        a["SortName"]
            .as_str()
            .cmp(&b["SortName"].as_str())
            .then_with(|| a["Id"].as_str().cmp(&b["Id"].as_str()))
    });
    Ok(value_page(&scope, rows))
}
