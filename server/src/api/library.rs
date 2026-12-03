use super::{
    ApiError, ApiResult, BAD_REQUEST, NOT_FOUND, Scope, Server, State, UNAUTHORIZED, check_user,
    key,
};
use crate::{
    catalog::{Catalog, Credit, Item, ItemRefreshMode, Kind, RefreshError},
    store::{Account, PlaybackPreferences, Watch},
};
use axum::{
    Json,
    extract::{Path, State as ExtractState},
    http::{HeaderMap, Method, StatusCode},
};
use icu_normalizer::{DecomposingNormalizer, properties::CanonicalCombiningClassMapBorrowed};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

type WatchHistory = HashMap<String, Watch>;

mod details;
mod facets;
mod hints;
pub(super) use details::similar;
pub(super) use hints::search_hints;

fn person_id(name: &str) -> String {
    super::stable_id("person", name.to_lowercase().as_bytes())
}

fn genre_id(name: &str) -> String {
    super::stable_id("genre", name.to_lowercase().as_bytes())
}

fn credit_dto(credit: &Credit) -> Value {
    json!({"Id": person_id(&credit.name), "Name": credit.name, "Role": credit.role, "Type": credit.kind})
}

pub(super) struct WatchChange {
    user_id: String,
    item_ids: BTreeSet<String>,
}

impl WatchChange {
    pub(super) fn message(
        &self,
        server: &Server,
        account: &Account,
    ) -> anyhow::Result<Option<Value>> {
        if self.user_id != account.id {
            return Ok(None);
        }
        let catalog = server.catalog.snapshot();
        let visible: Vec<_> = self
            .item_ids
            .iter()
            .filter_map(|id| catalog.items.get(id))
            .filter(|item| account.libraries.allows(&catalog.library_of(item).id))
            .collect();
        if visible.is_empty() {
            return Ok(None);
        }
        let history = server.store.watch(&account.id)?;
        let updates: Vec<_> = visible
            .into_iter()
            .map(|item| {
                watch_dto(
                    &catalog,
                    item,
                    &history,
                    item.video().and_then(|video| video.duration_ticks()),
                )
            })
            .collect();
        Ok(Some(json!({
            "MessageType": "UserDataChanged", "MessageId": super::new_id(),
            "Data": { "UserId": account.id, "UserDataList": updates },
        })))
    }
}

pub(super) fn notify_watch<'a>(
    server: &Server,
    scope: &Scope,
    items: impl IntoIterator<Item = &'a String>,
    ancestors: bool,
) {
    if server.watch_changes.receiver_count() == 0 {
        return;
    }
    let mut item_ids = BTreeSet::new();
    for id in items {
        item_ids.insert(id.clone());
        if ancestors && let Ok(item) = scope.catalog.item(id) {
            let mut parent = scope.catalog.parent(item);
            while let Some(item) =
                parent.filter(|item| matches!(item.kind, Kind::Season(_) | Kind::Series))
            {
                item_ids.insert(item.id.clone());
                parent = scope.catalog.parent(item);
            }
        }
    }
    if !item_ids.is_empty() {
        let _ = server.watch_changes.send(Arc::new(WatchChange {
            user_id: scope.session.account.id.clone(),
            item_ids,
        }));
    }
}

impl Catalog {
    pub(super) fn item(&self, id: &str) -> ApiResult<&Item> {
        key(id)
            .and_then(|id| self.items.get(&id).map(Arc::as_ref))
            .ok_or(NOT_FOUND)
    }

    fn views(&self) -> Vec<&Item> {
        let mut views: Vec<_> = self.libraries().map(Arc::as_ref).collect();
        views.sort_by(|left, right| left.display_name().cmp(right.display_name()));
        views
    }
}

impl Scope {
    fn series(&self, id: &str) -> ApiResult<&Item> {
        let item = self.item(id)?;
        if matches!(item.kind, Kind::Series) {
            Ok(item)
        } else {
            Err(NOT_FOUND)
        }
    }

    fn views(&self) -> Vec<&Item> {
        self.catalog
            .views()
            .into_iter()
            .filter(|item| self.visible(item))
            .collect()
    }
}

fn episode_counts(
    catalog: &Catalog,
    item: &Item,
    history: &WatchHistory,
) -> Option<(usize, usize)> {
    let (mut total, mut played) = (0, 0);
    let mut count = |episode: &Item| {
        total += 1;
        played += usize::from(history.get(&episode.id).is_some_and(|row| row.played));
    };
    match item.kind {
        Kind::Series => catalog.episodes(item).for_each(&mut count),
        Kind::Season(_) => catalog.children(&item.id).for_each(&mut count),
        _ => return None,
    }
    Some((total, played))
}

fn watch_dto(
    catalog: &Catalog,
    item: &Item,
    history: &WatchHistory,
    duration: Option<i64>,
) -> Value {
    let empty = Watch::default();
    let watch = history.get(item.watch_id()).unwrap_or(&empty);
    let mut data = json!({
        "Key": item.watch_id(), "ItemId": item.id, "PlaybackPositionTicks": watch.ticks, "Played": watch.played,
        "PlayCount": watch.play_count, "IsFavorite": watch.favorite,
    });
    if let Some(stamp) = watch
        .last_played_ms
        .and_then(|value| jiff::Timestamp::from_millisecond(value).ok())
    {
        data["LastPlayedDate"] = json!(stamp.to_string());
    }
    if watch.ticks > 0
        && let Some(duration) = duration
    {
        data["PlayedPercentage"] = json!(100.0 * watch.ticks as f64 / duration as f64);
    }
    if let Some((total, played)) = episode_counts(catalog, item, history) {
        data["UnplayedItemCount"] = json!(total - played);
        data["Played"] = json!(total > 0 && total == played);
        if total > 0 {
            data["PlayedPercentage"] = json!(100.0 * played as f64 / total as f64);
        }
    }
    data
}

fn updated_watch(state: &State, scope: &Scope, item: &Item) -> ApiResult<Json<Value>> {
    let history = state.0.store.watch(&scope.session.account.id)?;
    let duration = item.video().and_then(|video| video.duration_ticks());
    Ok(Json(watch_dto(&scope.catalog, item, &history, duration)))
}

pub(super) async fn set_favorite(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    method: Method,
) -> ApiResult<Json<Value>> {
    let item = scope.item(&id)?;
    let item = scope.item(item.watch_id())?;
    state
        .0
        .store
        .set_favorite(&scope.session.account.id, &item.id, method == Method::POST)?;
    notify_watch(&state.0, &scope, [&item.id], false);
    updated_watch(&state, &scope, item)
}

pub(super) async fn set_played(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    method: Method,
) -> ApiResult<Json<Value>> {
    let item = scope.item(&id)?;
    let item = scope.item(item.watch_id())?;
    let catalog = &scope.catalog;
    let targets: Vec<_> = match item.kind {
        Kind::Movie(_) | Kind::Episode(..) | Kind::Extra(..) => vec![&item.id],
        Kind::Series => catalog.episodes(item).map(|episode| &episode.id).collect(),
        Kind::Season(_) => catalog
            .children(&item.id)
            .map(|episode| &episode.id)
            .collect(),
        Kind::Library(..) => return Err(NOT_FOUND),
    };
    let played = method == Method::POST;
    let date_played = if played {
        scope
            .query
            .get("dateplayed")
            .map(|date| cutoff_ms(date).ok_or(BAD_REQUEST))
            .transpose()?
    } else {
        None
    };
    state.0.store.set_played(
        &scope.session.account.id,
        targets.iter().map(|id| id.as_str()),
        played,
        date_played,
    )?;
    notify_watch(&state.0, &scope, targets, true);
    updated_watch(&state, &scope, item)
}

pub(super) async fn set_favorite_legacy(
    state: ExtractState<State>,
    scope: Scope,
    Path((user, id)): Path<(String, String)>,
    method: Method,
) -> ApiResult<Json<Value>> {
    check_user(&user, &scope.session.account)?;
    set_favorite(state, scope, Path(id), method).await
}

pub(super) async fn set_played_legacy(
    state: ExtractState<State>,
    scope: Scope,
    Path((user, id)): Path<(String, String)>,
    method: Method,
) -> ApiResult<Json<Value>> {
    check_user(&user, &scope.session.account)?;
    set_played(state, scope, Path(id), method).await
}

pub(super) fn dto(
    catalog: &Catalog,
    server_id: &str,
    item: &Item,
    history: &WatchHistory,
    prefs: Option<&PlaybackPreferences>,
    download: bool,
) -> Value {
    let video = item.video();
    let mut data = json!({
        "Id": item.id, "ServerId": server_id, "Name": item.display_name(),
        "SortName": numeric_sort_name(&browse_name(item.sort_title())), "Type": item.kind.name(),
        "MediaType": if video.is_some() { "Video" } else { "Unknown" },
        "IsFolder": video.is_none(), "ParentId": item.parent_id, "DisplayPreferencesId": item.id,
        "LocationType": "FileSystem", "ProductionYear": item.production_year(), "Overview": item.overview(),
        "PremiereDate": item.premiere_date().map(|date| format!("{date}T00:00:00Z")),
        "CommunityRating": item.community_rating(), "CriticRating": item.critic_rating(), "OfficialRating": item.official_rating(),
        "DateCreated": item.added.to_string(), "PlayAccess": "Full", "CanDelete": false,
        "CanDownload": download && super::downloadable(item),
        "SpecialFeatureCount": 0, "LocalTrailerCount": 0, "EnableMediaSourceDisplay": true,
        "ImageTags": {}, "BackdropImageTags": [], "ProviderIds": {},
        "People": item.credits().iter().map(credit_dto).collect::<Vec<_>>(),
        "Genres": item.genres(),
        "GenreItems": item.genres().iter().map(|name| json!({"Id": genre_id(name), "Name": name})).collect::<Vec<_>>(),
        "Studios": [], "Taglines": [], "Chapters": [], "Trickplay": {},
        "UserData": watch_dto(catalog, item, history, video.as_ref().and_then(|video| video.duration_ticks())),
    });
    if let Some(id) = item.tmdb_id() {
        data["ProviderIds"]["Tmdb"] = json!(id.to_string());
    }
    if let Some(identity) = item.additional_provider_id() {
        data["ProviderIds"][identity.provider.key()] = json!(identity.id.to_string());
    }
    details::provider_links(item, &mut data);
    super::extras::metadata(catalog, item, &mut data);
    if let Some(art) = item.primary() {
        data["ImageTags"]["Primary"] = json!(art.tag);
        data["PrimaryImageAspectRatio"] = json!(art.aspect_ratio);
    }
    if let Some(art) = &item.thumb {
        data["ImageTags"]["Thumb"] = json!(art.tag);
    }
    data["BackdropImageTags"] = json!(
        item.backdrops()
            .iter()
            .map(|art| &art.tag)
            .collect::<Vec<_>>()
    );
    if let Some(number) = item.kind.index() {
        data["IndexNumber"] = json!(number);
    }
    if let Some(last) = item.episode_end {
        data["IndexNumberEnd"] = json!(last);
    }
    if let Kind::Library(library, _) = item.kind {
        data["CollectionType"] = json!(library.collection_type());
    }
    if video.is_none() {
        data["ChildCount"] = json!(catalog.children(&item.id).count());
    }
    let series = match item.kind {
        Kind::Season(_) => catalog.parent(item),
        Kind::Episode(..) => {
            let season = catalog.parent(item).expect("episode has a season");
            data["SeasonId"] = json!(season.id);
            data["SeasonName"] = json!(season.display_name());
            data["ParentIndexNumber"] = json!(season.kind.index());
            catalog.parent(season)
        }
        _ => None,
    };
    if let Some(series) = series {
        data["SeriesId"] = json!(series.id);
        data["SeriesName"] = json!(series.display_name());
        if let Some(art) = series.primary() {
            data["SeriesPrimaryImageTag"] = json!(art.tag);
        }
        if !series.backdrops().is_empty() {
            data["ParentBackdropItemId"] = json!(series.id);
            data["ParentBackdropImageTags"] = json!(
                series
                    .backdrops()
                    .iter()
                    .map(|art| &art.tag)
                    .collect::<Vec<_>>()
            );
        }
        if let Some(art) = &series.thumb {
            data["ParentThumbItemId"] = json!(series.id);
            data["ParentThumbImageTag"] = json!(art.tag);
        }
    }
    if let Some(video) = video {
        data["VideoType"] = json!("VideoFile");
        data["Container"] = json!(video.container);
        data["RunTimeTicks"] = json!(video.duration_ticks());
        data["MediaSourceCount"] = json!(catalog.movie_versions(item).count());
        if let Some(prefs) = prefs {
            data["Chapters"] = json!(video.chapters.as_deref().unwrap_or_default());
            let versions: Vec<_> = catalog
                .movie_versions(item)
                .filter_map(|variant| {
                    variant
                        .video()
                        .map(|video| variant.media_source(&video, true, prefs))
                })
                .collect();
            data["MediaStreams"] = versions[0]["MediaStreams"].clone();
            data["MediaSources"] = json!(versions);
        }
    }
    data
}

pub(super) fn page(
    values: impl IntoIterator<Item = Value>,
    count: usize,
    start: usize,
) -> Json<Value> {
    Json(json!({
        "Items": values.into_iter().collect::<Vec<_>>(),
        "TotalRecordCount": count, "StartIndex": start,
    }))
}

fn item_page(
    scope: &Scope,
    server: &super::Server,
    history: &WatchHistory,
    items: &[&Item],
) -> Json<Value> {
    let query = &scope.query;
    let start = query.number("startindex").unwrap_or(0);
    let limit = query.number("limit").unwrap_or(items.len());
    let detailed = query.list("fields").any(|field| {
        field.eq_ignore_ascii_case("MediaSources") || field.eq_ignore_ascii_case("MediaStreams")
    });
    let trickplay = server.remux.is_some()
        && query
            .list("fields")
            .any(|field| field.eq_ignore_ascii_case("Trickplay"));
    page(
        items.iter().skip(start).take(limit).map(|item| {
            let mut data = dto(
                &scope.catalog,
                &server.store.server_id,
                item,
                history,
                detailed.then_some(&scope.session.account.playback),
                scope.session.account.download,
            );
            if trickplay {
                data["Trickplay"] = super::trickplay::layout(scope, item);
            }
            data
        }),
        items.len(),
        start,
    )
}

pub(super) async fn empty_page(scope: Scope) -> Json<Value> {
    page([], 0, scope.query.number("startindex").unwrap_or(0))
}

pub(super) async fn empty_admin_page(scope: Scope) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(empty_page(scope).await)
}

pub(super) async fn views(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    Ok((scope.artwork_cookie(), view_page(&state.0, &scope)?))
}

fn view_page(server: &super::Server, scope: &Scope) -> ApiResult<Json<Value>> {
    let mut rows = super::lists::list_views(server, scope)?;
    let history = HashMap::new();
    rows.extend(scope.views().into_iter().map(|item| {
        dto(
            &scope.catalog,
            &server.store.server_id,
            item,
            &history,
            None,
            scope.session.account.download,
        )
    }));
    rows.sort_by(|a, b| a["Name"].as_str().cmp(&b["Name"].as_str()));
    let count = rows.len();
    let start = scope.query.number("startindex").unwrap_or(0);
    let limit = scope.query.number("limit").unwrap_or(count);
    Ok(page(rows.into_iter().skip(start).take(limit), count, start))
}

pub(super) async fn media_folders(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(item_page(
        &scope,
        &state.0,
        &HashMap::new(),
        &scope.catalog.views(),
    ))
}

pub(super) async fn item(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let Ok(item) = scope.item(&id) else {
        if let Some(list) = super::lists::detail(&state.0, &scope, &id)? {
            return Ok(Json(list));
        }
        let id = key(&id).ok_or(NOT_FOUND)?;
        let server_id = &state.0.store.server_id;
        let mut credited = scope
            .visible_items()
            .filter_map(|item| {
                let person = item
                    .credits()
                    .iter()
                    .find(|credit| person_id(&credit.name) == id)?;
                Some((&person.name, &item.kind))
            })
            .peekable();
        if let Some((name, _)) = credited.peek() {
            let mut dto = named_dto(name, &id, "Person", server_id);
            let (mut movies, mut shows, mut episodes) = (0, 0, 0);
            for (_, kind) in credited {
                match kind {
                    Kind::Movie(_) => movies += 1,
                    Kind::Series => shows += 1,
                    Kind::Episode(..) => episodes += 1,
                    _ => {}
                }
            }
            dto["MovieCount"] = json!(movies);
            dto["SeriesCount"] = json!(shows);
            dto["EpisodeCount"] = json!(episodes);
            return Ok(Json(dto));
        }
        for item in scope.visible_items() {
            if let Some(genre) = item.genres().iter().find(|genre| genre_id(genre) == id) {
                return Ok(Json(named_dto(genre, &id, "Genre", server_id)));
            }
        }
        return Err(NOT_FOUND);
    };
    let history = state.0.store.watch(&scope.session.account.id)?;
    let mut data = dto(
        &scope.catalog,
        &state.0.store.server_id,
        item,
        &history,
        Some(&scope.session.account.playback),
        scope.session.account.download,
    );
    if state.0.remux.is_some() {
        data["Trickplay"] = super::trickplay::layout(&scope, item);
    }
    data["JellyfinRustMetadataFields"] = if item.can_identify() {
        json!(["Name", "Overview"])
    } else {
        json!([])
    };
    data["JellyfinRustImageUploadTypes"] = if item.can_identify() {
        json!(["Primary", "Backdrop"])
    } else {
        json!([])
    };
    let local_video = item
        .video()
        .is_some_and(|video| video.source.file().is_some());
    data["JellyfinRustSubtitleManagement"] = json!({
        "UploadFormats": if local_video { &["srt"][..] } else { &[][..] },
        "CanSearch": local_video && state.0.open_subtitles.is_some(),
    });
    Ok(Json(data))
}

pub(super) async fn metadata_editor(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    if let Ok(item) = scope.item(&id) {
        scope.require_admin()?;
        if !item.can_identify() {
            return Err(ApiError(StatusCode::NOT_IMPLEMENTED));
        }
    } else {
        let list = super::lists::detail(&state.0, &scope, &id)?.ok_or(NOT_FOUND)?;
        if list["Type"] != "BoxSet" || !super::lists::manage_collections(&scope.session.account) {
            return Err(super::FORBIDDEN);
        }
    }
    Ok(Json(json!({
        "ParentalRatingOptions": [], "ExternalIdInfos": [], "Countries": [],
        "Cultures": crate::catalog::cultures(), "ContentTypeOptions": [],
    })))
}

pub(super) async fn edit_metadata(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(mut fields): Json<serde_json::Map<String, Value>>,
) -> ApiResult<StatusCode> {
    if let Some(status) = super::lists::edit_collection(&state.0, &scope, &id, &mut fields)? {
        return Ok(status);
    }
    scope.require_admin()?;
    let item = scope.item(&id)?;
    if !item.can_identify() {
        return Err(ApiError(StatusCode::NOT_IMPLEMENTED));
    }
    let title = fields
        .remove("Name")
        .map(|value| {
            value
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty() && name.len() <= 512)
                .map(str::to_owned)
                .ok_or(BAD_REQUEST)
        })
        .transpose()?;
    let overview = fields
        .remove("Overview")
        .map(|value| match value {
            Value::Null => Ok(String::new()),
            Value::String(text) if text.len() <= 64 * 1024 => Ok(text),
            _ => Err(BAD_REQUEST),
        })
        .transpose()?;
    if !fields.is_empty() {
        // Stock Web posts its whole form, including empty controls and numbers as strings.
        let history = state.0.store.watch(&scope.session.account.id)?;
        let current = dto(
            &scope.catalog,
            &state.0.store.server_id,
            item,
            &history,
            Some(&scope.session.account.playback),
            scope.session.account.download,
        );
        for (field, value) in fields {
            if !unchanged_editor_field(&value, &current[&field]) {
                return Err(ApiError(StatusCode::NOT_IMPLEMENTED));
            }
        }
    }
    if !state
        .0
        .catalog
        .edit_item_text(&item.id, title, overview)
        .await?
    {
        return Err(NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn unchanged_editor_field(incoming: &Value, current: &Value) -> bool {
    if incoming == current {
        return true;
    }
    match (incoming, current) {
        (Value::String(text), Value::Number(number)) => text.parse::<f64>().ok() == number.as_f64(),
        (Value::String(left), Value::String(right)) => left
            .parse::<jiff::Timestamp>()
            .ok()
            .zip(right.parse::<jiff::Timestamp>().ok())
            .is_some_and(|(left, right)| left.as_millisecond() == right.as_millisecond()),
        (Value::Object(left), Value::Object(right)) => {
            left.iter().chain(right).all(|(field, _)| {
                unchanged_editor_field(
                    left.get(field).unwrap_or(&Value::Null),
                    right.get(field).unwrap_or(&Value::Null),
                )
            })
        }
        (Value::Null, value) | (value, Value::Null) => match value {
            Value::String(text) => text.is_empty(),
            Value::Bool(value) => !value,
            Value::Array(items) => items.is_empty(),
            Value::Object(values) => values
                .values()
                .all(|value| unchanged_editor_field(value, &Value::Null)),
            _ => false,
        },
        _ => false,
    }
}

fn named_dto(name: &str, id: &str, kind: &str, server: &str) -> Value {
    json!({
        "Name": name, "Id": id, "Type": kind, "ServerId": server, "IsFolder": false,
        "ImageTags": {}, "BackdropImageTags": [], "ProviderIds": {},
    })
}

fn named_values<'a>(items: impl IntoIterator<Item = &'a Item>, people: bool) -> BTreeSet<&'a str> {
    let mut names = BTreeSet::new();
    for item in items {
        if people {
            names.extend(item.credits().iter().map(|credit| credit.name.as_str()));
        } else {
            names.extend(item.genres().iter().map(String::as_str));
        }
    }
    names
}

fn named_page(state: State, mut scope: Scope, people: bool) -> ApiResult<Json<Value>> {
    let history = state.0.store.watch(&scope.session.account.id)?;
    let search = scope.query.get("searchterm").map(str::to_lowercase);
    scope.query.0.remove("searchterm");
    let query = &scope.query;
    let start = query.number("startindex").unwrap_or(0);
    let limit = query.number("limit").unwrap_or(usize::MAX);
    let mut seen = HashSet::new();
    let names: Vec<_> = named_values(matching(&scope, &history, true)?, people)
        .into_iter()
        .filter(|name| {
            let lower = name.to_lowercase();
            search.as_ref().is_none_or(|term| lower.contains(term)) && seen.insert(lower)
        })
        .collect();
    let kind = if people { "Person" } else { "Genre" };
    Ok(page(
        names.iter().skip(start).take(limit).map(|name| {
            let id = if people {
                person_id(name)
            } else {
                genre_id(name)
            };
            named_dto(name, &id, kind, &state.0.store.server_id)
        }),
        names.len(),
        start,
    ))
}

pub(super) async fn persons(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    named_page(state, scope, true)
}

pub(super) async fn genres(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    named_page(state, scope, false)
}

pub(super) async fn user_item(
    state: ExtractState<State>,
    scope: Scope,
    Path((user, id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    check_user(&user, &scope.session.account)?;
    item(state, scope, Path(id)).await
}

pub(super) async fn refresh_item(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let item = scope.item(&id)?;
    let non_destructive = |field| {
        scope.query.get(field).is_none_or(|mode| {
            ["Default", "FullRefresh"]
                .iter()
                .any(|allowed| mode.eq_ignore_ascii_case(allowed))
        })
    };
    if !(item.is_video() || matches!(item.kind, Kind::Library(..) | Kind::Series))
        || !non_destructive("metadatarefreshmode")
        || !non_destructive("imagerefreshmode")
        || scope.query.flag("regeneratetrickplay") == Some(true)
    {
        eprintln!(
            "INFO Item refresh rejected item={} reason=unsupported-options",
            item.id
        );
        return Err(ApiError(StatusCode::NOT_IMPLEMENTED));
    }
    let replace_metadata = scope.query.flag("replaceallmetadata") == Some(true);
    let replace_images = scope.query.flag("replaceallimages") == Some(true);
    let mode = if replace_metadata || replace_images {
        ItemRefreshMode::Replace {
            metadata: replace_metadata,
            images: replace_images,
        }
    } else if scope
        .query
        .get("metadatarefreshmode")
        .is_some_and(|mode| mode.eq_ignore_ascii_case("FullRefresh"))
    {
        ItemRefreshMode::Missing
    } else {
        ItemRefreshMode::Scan
    };
    state
        .0
        .catalog
        .queue_item_refresh(&item.id, mode)
        .map_err(|error| match error {
            RefreshError::Busy => ApiError(StatusCode::SERVICE_UNAVAILABLE),
            RefreshError::Missing => NOT_FOUND,
        })?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn virtual_folders(
    ExtractState(state): ExtractState<State>,
    access: super::library_admin::LibraryAccess,
) -> ApiResult<(HeaderMap, Json<Vec<Value>>)> {
    access.run(&state, |_, setup| {
        let mut folders = Vec::new();
        for view in state.0.catalog.snapshot().views() {
            let Kind::Library(library, _) = view.kind else {
                continue;
            };
            if let Some(setup) = setup
                && view
                    .locations()
                    .iter()
                    .any(|location| setup.directory(&location.path).is_err())
            {
                continue;
            }
            let locations: Vec<_> = view
                .locations()
                .iter()
                .map(|root| root.path.to_string_lossy())
                .collect();
            let path_infos: Vec<_> = locations.iter().map(|path| json!({"Path":path})).collect();
            let metadata = state.0.store.library_metadata(&view.id)?;
            let type_options =
                super::library_admin::saved_metadata_options(library, &metadata, &state);
            folders.push(json!({
                "Name": view.display_name(), "ItemId": view.id, "Locations": locations,
                "PrimaryImageItemId": view.primary().map(|_| &view.id),
                "CollectionType": library.collection_type(),
                "LibraryOptions": {
                    "Enabled": true, "EnableRealtimeMonitor": view.enable_realtime_monitor,
                    "PathInfos": path_infos, "TypeOptions": type_options,
                    // Stock Web reads both arrays before wiring up the provider controls.
                    "CustomTagDelimiters": ["/", "|", ";", "\\"], "DelimiterWhitelist": [],
                },
            }));
        }
        Ok((super::setup::no_store(), Json(folders)))
    })
}

pub(super) fn related(catalog: &Catalog, parent: &Item, item: &Item, recursive: bool) -> bool {
    if recursive {
        catalog
            .ancestors(item)
            .any(|ancestor| ancestor.id == parent.id)
    } else {
        item.parent_id.as_deref() == Some(&parent.id)
    }
}

pub(super) fn browse_text(value: &str) -> String {
    let folded = value.trim().to_lowercase();
    let marks = CanonicalCombiningClassMapBorrowed::new();
    DecomposingNormalizer::new_nfd()
        .normalize(&folded)
        .chars()
        .filter(|ch| marks.get_u8(*ch) == 0)
        .filter_map(|ch| match ch {
            ',' | '&' | '-' | '{' | '}' | '\'' => None,
            '.' | '+' | '%' => Some(' '),
            _ => Some(ch),
        })
        .collect()
}

pub(super) fn browse_name(value: &str) -> String {
    let normalized = browse_text(value);
    let name = normalized
        .split_whitespace()
        .filter(|word| !matches!(*word, "a" | "an" | "the"))
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() { normalized } else { name }
}

pub(super) fn search_text(value: &str) -> String {
    browse_text(value)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn numeric_sort_name(value: &str) -> String {
    let mut key = String::with_capacity(value.len());
    for group in value
        .as_bytes()
        .chunk_by(|left, right| left.is_ascii_digit() == right.is_ascii_digit())
    {
        if group[0].is_ascii_digit() {
            key.extend(std::iter::repeat_n(
                '0',
                10usize.saturating_sub(group.len()),
            ));
        }
        key.push_str(
            std::str::from_utf8(group).expect("ASCII digits cannot split a UTF-8 character"),
        );
    }
    key
}

fn parental_rank(value: Option<&str>) -> Option<u8> {
    Some(match value?.trim().trim_start_matches("US-") {
        "G" | "TV-Y" => 1,
        "TV-Y7" | "TV-Y7-FV" => 2,
        "TV-G" => 3,
        "PG" | "TV-PG" => 4,
        "PG-13" => 5,
        "TV-14" => 6,
        "R" => 7,
        "TV-MA" => 8,
        "NC-17" => 9,
        _ => return None,
    })
}

fn matching<'a>(
    scope: &'a Scope,
    history: &WatchHistory,
    recursive: bool,
) -> ApiResult<Vec<&'a Item>> {
    let catalog = &scope.catalog;
    let query = &scope.query;
    let parent = query
        .get("parentid")
        .map(|id| scope.item(id).map_err(|_| UNAUTHORIZED))
        .transpose()?;
    let includes = |field, expected: &str| {
        query.get(field).is_none()
            || query
                .list(field)
                .any(|value| value.eq_ignore_ascii_case(expected))
    };
    let ids = query
        .get("ids")
        .map(|_| query.list("ids").filter_map(key).collect::<HashSet<_>>());
    let search = query
        .get("searchterm")
        .filter(|term| !term.trim().is_empty())
        .map(search_text);
    let prefix = query.get("namestartswith").map(browse_text);
    let lower = query.get("namestartswithorgreater").map(browse_text);
    let upper = query.get("namelessthan").map(browse_text);
    let years = query.get("years").map(|_| {
        query
            .list("years")
            .filter_map(|year| year.parse::<u16>().ok())
            .collect::<HashSet<_>>()
    });
    let genre_ids: HashSet<_> = query.list("genreids").filter_map(key).collect();
    let genre_names: HashSet<_> = query.list("genres").map(str::to_lowercase).collect();
    let audio_languages = facets::requested(query, "audiolanguages");
    let subtitle_languages = facets::requested(query, "subtitlelanguages");
    let person_ids: HashSet<_> = query.list("personids").filter_map(key).collect();
    let person = query.get("person");
    let filters: Vec<_> = query.list("filters").map(str::to_ascii_lowercase).collect();
    let has_filter = |filter: &str| filters.iter().any(|f| f == filter);
    let favorite = query
        .flag("isfavorite")
        .or_else(|| has_filter("isfavorite").then_some(true));
    let played = query.flag("isplayed").or_else(|| {
        if has_filter("isplayed") {
            Some(true)
        } else if has_filter("isunplayed") {
            Some(false)
        } else {
            None
        }
    });
    // Known IDs can resolve side media for direct playback and group state.
    // Ordinary browse and search iterators leave it out.
    let requested_extras = ids.iter().flatten().filter_map(|id| {
        scope
            .item(id)
            .ok()
            .filter(|item| matches!(item.kind, Kind::Extra(..)))
    });
    Ok(scope
        .visible_items()
        .chain(requested_extras)
        .filter(|item| {
            let watch = history.get(&item.id);
            parent.is_none_or(|parent| related(catalog, parent, item, recursive))
                && includes("includeitemtypes", item.kind.name())
                && !query
                    .list("excludeitemtypes")
                    .any(|kind| kind.eq_ignore_ascii_case(item.kind.name()))
                && includes(
                    "mediatypes",
                    if item.is_video() { "Video" } else { "Unknown" },
                )
                && query
                    .flag("isfolder")
                    .is_none_or(|folder| folder != item.is_video())
                && ids.as_ref().is_none_or(|ids| ids.contains(&item.id))
                && years.as_ref().is_none_or(|years| {
                    item.production_year()
                        .is_some_and(|year| years.contains(&year))
                })
                && (query.get("genreids").is_none()
                    || item
                        .genres()
                        .iter()
                        .any(|genre| genre_ids.contains(&genre_id(genre))))
                && (genre_names.is_empty()
                    || item
                        .genres()
                        .iter()
                        .any(|genre| genre_names.contains(&genre.to_lowercase())))
                && (query.get("personids").is_none()
                    || item
                        .credits()
                        .iter()
                        .any(|credit| person_ids.contains(&person_id(&credit.name))))
                && person.is_none_or(|name| {
                    item.credits()
                        .iter()
                        .any(|credit| credit.name.eq_ignore_ascii_case(name))
                })
                && search.as_ref().is_none_or(|term| {
                    !term.is_empty()
                        && (search_text(item.display_name()).contains(term)
                            || search_text(item.sort_title()).contains(term))
                })
                && facets::matches(catalog, item, "audio", &audio_languages)
                && facets::matches(catalog, item, "subtitle", &subtitle_languages)
                && ((prefix.is_none() && lower.is_none() && upper.is_none()) || {
                    let name = browse_name(item.sort_title());
                    prefix
                        .as_ref()
                        .is_none_or(|prefix| name.starts_with(prefix))
                        && lower.as_ref().is_none_or(|lower| &name >= lower)
                        && upper.as_ref().is_none_or(|upper| &name < upper)
                })
                && favorite.is_none_or(|favorite| watch.is_some_and(|row| row.favorite) == favorite)
                && played.is_none_or(|played| {
                    episode_counts(catalog, item, history).map_or_else(
                        || watch.is_some_and(|row| row.played),
                        |(total, watched)| total > 0 && total == watched,
                    ) == played
                })
        })
        .collect())
}

pub(super) async fn user_items(
    state: ExtractState<State>,
    scope: Scope,
    Path(user): Path<String>,
) -> ApiResult<Json<Value>> {
    check_user(&user, &scope.session.account)?;
    items(state, scope).await
}

pub(super) async fn items(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    let server = &state.0;
    let catalog = &scope.catalog;
    let query = &scope.query;
    if let Some(children) = super::lists::children(server, &scope)? {
        return Ok(children);
    }
    let recursive = query.flag("recursive") == Some(true);
    if !recursive
        && [
            "parentid",
            "searchterm",
            "includeitemtypes",
            "ids",
            "mediatypes",
            "namestartswith",
            "namestartswithorgreater",
            "namelessthan",
            "genres",
            "genreids",
            "years",
            "audiolanguages",
            "subtitlelanguages",
            "personids",
            "person",
        ]
        .iter()
        .all(|key| query.get(key).is_none())
    {
        return view_page(server, &scope);
    }
    let watch = server.store.watch(&scope.session.account.id)?;
    let mut items = matching(&scope, &watch, recursive)?;
    let sort: Vec<_> = query.list("sortby").map(str::to_ascii_lowercase).collect();
    let descending: Vec<_> = query
        .list("sortorder")
        .map(|order| order.eq_ignore_ascii_case("Descending"))
        .collect();
    let names: HashMap<_, _> = items
        .iter()
        .map(|item| (&item.id, numeric_sort_name(&browse_name(item.sort_title()))))
        .collect();
    let shuffle: HashMap<_, _> = if sort.iter().any(|field| field == "random") {
        items
            .iter()
            .map(|item| {
                (
                    &item.id,
                    crate::store::stable_id(&scope.token, item.id.as_bytes()),
                )
            })
            .collect()
    } else {
        HashMap::new()
    };
    let runtimes: HashMap<_, _> = if sort.iter().any(|field| field == "runtime") {
        items
            .iter()
            .filter_map(|item| Some((&item.id, item.video()?.duration_ticks()?)))
            .collect()
    } else {
        HashMap::new()
    };
    let parent_index = |item: &Item| catalog.parent(item).and_then(|parent| parent.kind.index());
    let play_count = |item: &Item| watch.get(&item.id).map_or(0, |row| row.play_count);
    let release_date = |item: &Item| (item.production_year(), item.premiere_date());
    items.sort_by(|left, right| {
        sort.iter()
            .enumerate()
            .map(|(index, field)| {
                let order = match field.as_str() {
                    "datecreated" | "dateadded" => left.added.cmp(&right.added),
                    "premieredate" => release_date(left).cmp(&release_date(right)),
                    "productionyear" => left.production_year().cmp(&right.production_year()),
                    "communityrating" => left
                        .community_rating()
                        .unwrap_or_default()
                        .total_cmp(&right.community_rating().unwrap_or_default()),
                    "criticrating" => left
                        .critic_rating()
                        .unwrap_or_default()
                        .total_cmp(&right.critic_rating().unwrap_or_default()),
                    "officialrating" => parental_rank(left.official_rating())
                        .cmp(&parental_rank(right.official_rating())),
                    "playcount" => play_count(left).cmp(&play_count(right)),
                    "random" => shuffle[&left.id].cmp(&shuffle[&right.id]),
                    "runtime" => runtimes.get(&left.id).cmp(&runtimes.get(&right.id)),
                    "dateplayed" => watched_at(&watch, left).cmp(&watched_at(&watch, right)),
                    "indexnumber" => left.kind.index().cmp(&right.kind.index()),
                    "parentindexnumber" => parent_index(left).cmp(&parent_index(right)),
                    "sortname" | "seriessortname" | "name" => {
                        names[&left.id].cmp(&names[&right.id])
                    }
                    _ => std::cmp::Ordering::Equal,
                };
                if descending.get(index).or(descending.first()) == Some(&true) {
                    order.reverse()
                } else {
                    order
                }
            })
            .find(|order| order.is_ne())
            .unwrap_or_else(|| {
                left.kind
                    .index()
                    .cmp(&right.kind.index())
                    .then_with(|| names[&left.id].cmp(&names[&right.id]))
                    .then_with(|| left.id.cmp(&right.id))
            })
    });
    let lists = super::lists::listings(server, &scope, &watch, None)?;
    if lists.is_empty() {
        return Ok(item_page(&scope, server, &watch, &items));
    }
    // Explicit list queries typically contain only lists. For a mixed query apply
    // the normal catalog sort first and then append the sorted list records.
    let start = query.number("startindex").unwrap_or(0);
    let count = items.len() + lists.len();
    let limit = query.number("limit").unwrap_or(count);
    Ok(page(
        items
            .into_iter()
            .map(|item| {
                dto(
                    catalog,
                    &server.store.server_id,
                    item,
                    &watch,
                    None,
                    scope.session.account.download,
                )
            })
            .chain(lists)
            .skip(start)
            .take(limit),
        count,
        start,
    ))
}

pub(super) async fn seasons(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let server = &state.0;
    let catalog = &scope.catalog;
    let series = scope.series(&id)?;
    let history = server.store.watch(&scope.session.account.id)?;
    let seasons: Vec<_> = catalog.children(&series.id).collect();
    Ok(item_page(&scope, server, &history, &seasons))
}

pub(super) async fn episodes(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let server = &state.0;
    let catalog = &scope.catalog;
    let series = scope.series(&id)?;
    let history = server.store.watch(&scope.session.account.id)?;
    let selected = scope
        .query
        .get("seasonid")
        .map(|id| scope.item(id))
        .transpose()?;
    let number = scope.query.number("season");
    let start = scope.query.get("startitemid").map(key);
    let episodes: Vec<_> = catalog
        .children(&series.id)
        .filter(|season| {
            selected.is_none_or(|selected| selected.id == season.id)
                && number.is_none_or(|number| season.kind.index().map(usize::from) == Some(number))
        })
        .flat_map(|season| catalog.children(&season.id))
        .skip_while(|episode| {
            start
                .as_ref()
                .is_some_and(|start| start.as_deref() != Some(&episode.id))
        })
        .collect();
    Ok(item_page(&scope, server, &history, &episodes))
}

pub(super) async fn latest(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Vec<Value>>> {
    let server = &state.0;
    let catalog = &scope.catalog;
    let watch = server.store.watch(&scope.session.account.id)?;
    let mut videos = matching(&scope, &watch, true)?;
    videos.retain(|item| {
        item.is_video()
            && (scope.query.flag("isplayed").is_some()
                || !watch.get(&item.id).is_some_and(|row| row.played))
    });
    videos.sort_by_key(|item| Reverse(item.added));
    let mut seen = HashSet::new();
    let group = scope.query.flag("groupitems") != Some(false);
    let latest = videos
        .into_iter()
        .filter_map(|item| {
            let item = if group && matches!(item.kind, Kind::Episode(..)) {
                catalog
                    .ancestors(item)
                    .find(|parent| matches!(parent.kind, Kind::Series))
                    .unwrap_or(item)
            } else {
                item
            };
            seen.insert(&item.id).then_some(item)
        })
        .take(scope.query.number("limit").unwrap_or(20))
        .map(|item| {
            dto(
                catalog,
                &server.store.server_id,
                item,
                &watch,
                None,
                scope.session.account.download,
            )
        })
        .collect();
    Ok(Json(latest))
}

pub(super) async fn resume(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    let server = &state.0;
    let history = server.store.watch(&scope.session.account.id)?;
    let mut items = matching(&scope, &history, true)?;
    items.retain(|item| item.is_video() && history.get(&item.id).is_some_and(|row| row.ticks > 0));
    items.sort_by_key(|item| Reverse(watched_at(&history, item)));
    Ok(item_page(&scope, server, &history, &items))
}

fn watched_at(history: &WatchHistory, item: &Item) -> Option<i64> {
    history.get(&item.id).and_then(|watch| watch.last_played_ms)
}

fn cutoff_ms(iso: &str) -> Option<i64> {
    iso.parse::<jiff::Timestamp>()
        .ok()
        .or_else(|| {
            iso.parse::<jiff::civil::Date>()
                .ok()
                .and_then(|date| date.at(0, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC).ok())
                .map(|date| date.timestamp())
        })
        .map(|stamp| stamp.as_millisecond())
}

pub(super) async fn next_up(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    let server = &state.0;
    let catalog = &scope.catalog;
    let query = &scope.query;
    let history = server.store.watch(&scope.session.account.id)?;
    let series = query
        .get("seriesid")
        .map(|id| scope.series(id))
        .transpose()?;
    let parent = query.get("parentid").map(|id| scope.item(id)).transpose()?;
    let resumable = query.flag("enableresumable") != Some(false);
    let cutoff = query.get("nextupdatecutoff").and_then(cutoff_ms);
    let mut has_watched_series = false;
    let mut next: Vec<_> = scope
        .visible_items()
        .filter(|item| {
            matches!(item.kind, Kind::Series)
                && series.is_none_or(|series| series.id == item.id)
                && parent.is_none_or(|parent| {
                    parent.id == item.id || related(catalog, parent, item, true)
                })
        })
        .filter_map(|series| {
            let episodes: Vec<_> = catalog
                .children(&series.id)
                .filter(|season| season.kind.index() != Some(0))
                .flat_map(|season| catalog.children(&season.id))
                .collect();
            let last_watched = episodes
                .iter()
                .rposition(|episode| history.get(&episode.id).is_some_and(|watch| watch.played));
            let last_activity = episodes
                .iter()
                .filter_map(|episode| watched_at(&history, episode))
                .max();
            has_watched_series |= last_activity.is_some();
            if cutoff
                .zip(last_activity)
                .is_some_and(|(cutoff, activity)| activity < cutoff)
            {
                return None;
            }
            let remaining = &episodes[last_watched.map_or(0, |index| index + 1)..];
            let unfinished = remaining
                .iter()
                .copied()
                .filter(|episode| {
                    history
                        .get(&episode.id)
                        .is_some_and(|watch| watch.ticks > 0)
                })
                .max_by_key(|episode| watched_at(&history, episode));
            let episode = match unfinished {
                Some(unfinished) => resumable.then_some(unfinished)?,
                None => *remaining.first()?,
            };
            Some((episode, last_activity))
        })
        .collect();
    next.sort_by(|(left, left_date), (right, right_date)| {
        right_date
            .cmp(left_date)
            .then_with(|| left.display_name().cmp(right.display_name()))
    });
    // The global rail offers a first episode only until the viewer has started a show.
    if series.is_none() && !parent.is_some_and(|item| matches!(item.kind, Kind::Series)) {
        if has_watched_series {
            next.retain(|(_, activity)| activity.is_some());
        } else {
            next.truncate(1);
        }
    }
    let items: Vec<_> = next.into_iter().map(|(episode, _)| episode).collect();
    Ok(item_page(&scope, server, &history, &items))
}

pub(super) async fn empty_item_page(
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    scope.item(&id)?;
    Ok(empty_page(scope).await)
}

pub(super) async fn user_intros(
    scope: Scope,
    Path((user, id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    check_user(&user, &scope.session.account)?;
    empty_item_page(scope, Path(id)).await
}

pub(super) async fn ancestors(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let item = scope.item(&id)?;
    let watch = state.0.store.watch(&scope.session.account.id)?;
    Ok(Json(json!(
        scope
            .catalog
            .ancestors(item)
            .map(|parent| dto(
                &scope.catalog,
                &state.0.store.server_id,
                parent,
                &watch,
                None,
                scope.session.account.download,
            ))
            .collect::<Vec<_>>()
    )))
}

pub(super) async fn theme_media(scope: Scope, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let item = scope.item(&id)?;
    let empty = |owner: &str| json!({ "OwnerId": owner, "Items": [], "TotalRecordCount": 0, "StartIndex": 0 });
    Ok(Json(
        json!({ "ThemeSongsResult": empty(&item.id), "ThemeVideosResult": empty(&item.id),
                    "SoundtrackSongsResult": empty("00000000000000000000000000000000") }),
    ))
}

pub(super) async fn filters(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    check_query_user(&scope)?;
    let watch = state.0.store.watch(&scope.session.account.id)?;
    let items = matching(&scope, &watch, true)?;
    let years: BTreeSet<_> = items
        .iter()
        .copied()
        .filter_map(Item::production_year)
        .collect();
    Ok(Json(
        json!({ "Genres": named_values(items, false), "Tags": [], "OfficialRatings": [], "Years": years }),
    ))
}

pub(super) async fn language_filters(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    check_query_user(&scope)?;
    let watch = state.0.store.watch(&scope.session.account.id)?;
    let recursive = scope.query.flag("recursive") != Some(false)
        || scope
            .query
            .get("parentid")
            .and_then(|id| scope.item(id).ok())
            .is_some_and(|item| matches!(item.kind, Kind::Library(..)));
    let items = matching(&scope, &watch, recursive)?;
    Ok(Json(json!({
        "Genres": named_values(items.iter().copied(), false).into_iter()
            .map(|name| json!({"Name": name, "Id": genre_id(name)})).collect::<Vec<_>>(),
        "Tags": [],
        "AudioLanguages": facets::options(&scope.catalog, &items, "audio"),
        "SubtitleLanguages": facets::options(&scope.catalog, &items, "subtitle"),
    })))
}

fn check_query_user(scope: &Scope) -> ApiResult<()> {
    if let Some(id) = scope.query.get("userid")
        && key(id).as_deref() != Some("00000000000000000000000000000000")
    {
        check_user(id, &scope.session.account)?;
    }
    Ok(())
}
