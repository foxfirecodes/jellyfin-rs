use super::{
    ApiResult, BAD_REQUEST, Catalog, FORBIDDEN, NOT_FOUND, Scope, State, Store, key, new_id,
};
use crate::store::{Account, SyncPlayAccess};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State as ExtractState},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jellyfin_protocol::TICKS_PER_MS;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::broadcast;
use uuid::Uuid;

const WAIT_LIMIT: Duration = Duration::from_secs(30);
const RECONNECT_GRACE: Duration = Duration::from_secs(10);
const MAX_QUEUE_ITEMS: usize = 1000;

pub(super) struct SyncPlay {
    groups: Mutex<Groups>,
    events: broadcast::Sender<Arc<Event>>,
}

impl Default for SyncPlay {
    fn default() -> Self {
        Self {
            groups: Mutex::default(),
            events: broadcast::channel(128).0,
        }
    }
}

#[derive(Default)]
struct Groups {
    groups: BTreeMap<Uuid, Group>,
    connections: HashMap<Vec<u8>, Presence>,
}

enum Presence {
    Connected(usize),
    Disconnected(Instant),
}

pub(super) struct Event {
    recipients: Vec<Vec<u8>>,
    libraries: Arc<BTreeSet<String>>,
    pub message: Value,
}

impl Event {
    pub fn visible_to(&self, token: &[u8], account: &Account) -> bool {
        self.recipients.iter().any(|recipient| recipient == token)
            && self.libraries.iter().all(|id| account.libraries.allows(id))
    }
}

type Events = broadcast::Sender<Arc<Event>>;

#[derive(Clone, Copy, Default)]
enum Playback {
    #[default]
    Idle,
    Waiting {
        resume: bool,
        deadline: Instant,
    },
    Paused,
    Playing,
}

impl Playback {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Paused => "Paused",
            Self::Playing => "Playing",
            Self::Waiting { .. } => "Waiting",
        }
    }

    fn will_play(self) -> bool {
        matches!(self, Self::Playing | Self::Waiting { resume: true, .. })
    }
}

struct Member {
    name: String,
    ping: u64,
    buffering: bool,
    ignore_wait: bool,
}

struct Entry {
    item_id: String,
    id: Uuid,
    duration: i64,
}

struct Group {
    id: Uuid,
    name: String,
    members: BTreeMap<Vec<u8>, Member>,
    queue: Vec<Entry>,
    libraries: Arc<BTreeSet<String>>,
    current: usize,
    playback: Playback,
    position: i64,
    anchor: Timestamp,
}

impl Group {
    fn new(name: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            members: BTreeMap::new(),
            queue: Vec::new(),
            libraries: Arc::default(),
            current: 0,
            playback: Playback::Idle,
            position: 0,
            anchor: Timestamp::now(),
        }
    }

    fn visible_to(&self, account: &Account) -> bool {
        account.sync_play != SyncPlayAccess::None
            && self.libraries.iter().all(|id| account.libraries.allows(id))
    }

    fn info(&self) -> Value {
        json!({
            "GroupId": self.id.simple().to_string(), "GroupName": self.name,
            "Participants": self.members.values().map(|member| member.name.as_str()).collect::<Vec<_>>(),
            "State": self.playback.name(), "LastUpdatedAt": Timestamp::now()
        })
    }

    fn current(&self) -> Option<&Entry> {
        self.queue.get(self.current)
    }

    fn clamp(&self, position: i64) -> i64 {
        position.clamp(0, self.current().map_or(0, |entry| entry.duration))
    }

    fn position_at(&self, now: Timestamp) -> i64 {
        let elapsed = if matches!(self.playback, Playback::Playing) {
            now.as_millisecond()
                .saturating_sub(self.anchor.as_millisecond())
                .max(0)
        } else {
            0
        };
        self.clamp(
            self.position
                .saturating_add(elapsed.saturating_mul(TICKS_PER_MS)),
        )
    }

    fn send<'a>(
        &self,
        events: &Events,
        recipients: impl IntoIterator<Item = &'a Vec<u8>>,
        kind: &str,
        data: Value,
        queue_scoped: bool,
    ) {
        let recipients = recipients.into_iter().cloned().collect::<Vec<_>>();
        if !recipients.is_empty() {
            let _ = events.send(Arc::new(Event {
                recipients,
                libraries: if queue_scoped {
                    self.libraries.clone()
                } else {
                    Arc::default()
                },
                message: json!({"MessageType": kind, "MessageId": new_id(), "Data": data}),
            }));
        }
    }

    fn update<'a>(
        &self,
        events: &Events,
        recipients: impl IntoIterator<Item = &'a Vec<u8>>,
        kind: &str,
        data: Value,
    ) {
        self.send(
            events,
            recipients,
            "SyncPlayGroupUpdate",
            json!({"GroupId": self.id.simple().to_string(), "Type": kind, "Data": data}),
            matches!(kind, "PlayQueue" | "GroupJoined"),
        );
    }

    fn playlist<'a>(
        &self,
        events: &Events,
        recipients: impl IntoIterator<Item = &'a Vec<u8>>,
        reason: &str,
    ) {
        let now = Timestamp::now();
        self.update(events, recipients, "PlayQueue", json!({
            "Reason": reason, "LastUpdate": now,
            "Playlist": self.queue.iter().map(|entry| json!({
                "ItemId": entry.item_id, "PlaylistItemId": entry.id.simple().to_string(),
            })).collect::<Vec<_>>(),
            "PlayingItemIndex": if self.queue.is_empty() { -1 } else { self.current as i64 },
            "StartPositionTicks": self.position_at(now), "IsPlaying": matches!(self.playback, Playback::Playing),
            "RepeatMode": "RepeatNone", "ShuffleMode": "Sorted"
        }));
    }

    fn command<'a>(
        &self,
        events: &Events,
        recipients: impl IntoIterator<Item = &'a Vec<u8>>,
        action: &str,
    ) {
        let id = self.current().map_or(Uuid::nil(), |entry| entry.id);
        self.send(
            events,
            recipients,
            "SyncPlayCommand",
            json!({
                "GroupId": self.id.simple().to_string(), "PlaylistItemId": id.simple().to_string(),
                "When": self.anchor, "EmittedAt": Timestamp::now(),
                "Command": action, "PositionTicks": self.position,
            }),
            true,
        );
    }

    fn state_update(&self, events: &Events, reason: &str) {
        self.update(
            events,
            self.members.keys(),
            "StateUpdate",
            json!({
                "State": self.playback.name(), "Reason": reason
            }),
        );
    }

    fn waiting(&mut self, resume: bool, all: bool) {
        self.playback = Playback::Waiting {
            resume,
            deadline: Instant::now() + WAIT_LIMIT,
        };
        if all {
            for member in self.members.values_mut() {
                member.buffering = true;
            }
        }
    }

    fn ready(&mut self, events: &Events, reason: &str) {
        let Playback::Waiting { resume, deadline } = self.playback else {
            return;
        };
        if Instant::now() < deadline && self.members.values().any(|m| m.buffering && !m.ignore_wait)
        {
            return;
        }
        self.finish_wait(events, resume, reason);
    }

    fn finish_wait(&mut self, events: &Events, resume: bool, reason: &str) {
        let now = Timestamp::now();
        for member in self.members.values_mut() {
            member.buffering = false;
        }
        if resume {
            let delay = self
                .members
                .values()
                .map(|m| m.ping * 2)
                .max()
                .unwrap_or(0)
                .max(500);
            self.anchor = now.checked_add(Duration::from_millis(delay)).unwrap_or(now);
            self.playback = Playback::Playing;
        } else {
            self.anchor = now;
            self.playback = Playback::Paused;
        }
        self.command(
            events,
            self.members.keys(),
            if resume { "Unpause" } else { "Pause" },
        );
        self.state_update(events, reason);
    }

    fn reset_item(&mut self, events: &Events, ticks: i64, reason: &str, resume: bool) {
        self.position = self.clamp(ticks);
        self.anchor = Timestamp::now();
        self.waiting(resume, true);
        self.playlist(events, self.members.keys(), reason);
        self.ready(events, "Ready");
    }

    fn join(&mut self, events: &Events, token: Vec<u8>, name: String, announce: bool) {
        self.members.entry(token.clone()).or_insert(Member {
            name: name.clone(),
            ping: 500,
            buffering: false,
            ignore_wait: false,
        });
        self.update(events, [&token], "GroupJoined", self.info());
        if announce {
            self.update(
                events,
                self.members.keys().filter(|id| **id != token),
                "UserJoined",
                json!(name),
            );
        }
        if matches!(self.playback, Playback::Idle) {
            self.command(events, [&token], "Stop");
        } else if matches!(self.playback, Playback::Paused) {
            // A joiner can load the paused snapshot without disturbing players
            // already holding that position. Ready confirms its pause anchor.
            self.playlist(events, [&token], "NewPlaylist");
        } else {
            let resume = self.playback.will_play();
            self.anchor_position();
            self.waiting(resume, false);
            self.members
                .get_mut(&token)
                .expect("joined member")
                .buffering = true;
            self.playlist(events, [&token], "NewPlaylist");
            self.command(
                events,
                self.members
                    .iter()
                    .filter(|(_, member)| !member.buffering)
                    .map(|(id, _)| id),
                "Pause",
            );
        }
    }

    fn anchor_position(&mut self) {
        let now = Timestamp::now();
        self.position = self.position_at(now);
        self.anchor = now;
    }

    fn remove(&mut self, events: &Events, token: &Vec<u8>) {
        if let Some(member) = self.members.remove(token) {
            self.update(events, [token], "GroupLeft", json!(self.id.to_string()));
            self.update(events, self.members.keys(), "UserLeft", json!(member.name));
        }
    }
}

impl Groups {
    fn group_for(&self, token: &[u8]) -> Option<Uuid> {
        self.groups
            .values()
            .find(|group| group.members.contains_key(token))
            .map(|group| group.id)
    }

    fn leave(&mut self, events: &Events, token: &Vec<u8>) -> bool {
        let Some(id) = self.group_for(token) else {
            return false;
        };
        let group = self.groups.get_mut(&id).expect("member's group");
        group.remove(events, token);
        if group.members.is_empty() {
            self.groups.remove(&id);
        } else {
            group.ready(events, "Ready");
        }
        true
    }

    fn maintain(&mut self, events: &Events, store: &Store, catalog: &Catalog) {
        self.groups.retain(|_, group| {
            let valid_queue = group
                .queue
                .iter()
                .all(|entry| catalog.items.contains_key(&entry.item_id));
            let removed: Vec<_> = group
                .members
                .keys()
                .filter(|token| {
                    !valid_queue
                        || !store
                            .session_by_hash(token)
                            .ok()
                            .flatten()
                            .is_some_and(|session| group.visible_to(&session.account))
                })
                .cloned()
                .collect();
            for token in removed {
                group.remove(events, &token);
            }
            if !group.members.is_empty() {
                group.ready(events, "Ready");
            }
            !group.members.is_empty()
        });
    }
}

impl SyncPlay {
    pub fn connect(&self, token: &Vec<u8>, account: &Account) -> broadcast::Receiver<Arc<Event>> {
        let mut groups = self.groups.lock().expect("SyncPlay groups");
        let receiver = self.events.subscribe();
        let count = match groups.connections.get(token) {
            Some(Presence::Connected(count)) => *count,
            _ => 0,
        };
        groups
            .connections
            .insert(token.clone(), Presence::Connected(count + 1));
        if count == 0
            && let Some(id) = groups.group_for(token)
        {
            let group = groups.groups.get_mut(&id).expect("member's group");
            if group.visible_to(account) {
                group.join(&self.events, token.clone(), account.name.clone(), false);
            }
        }
        receiver
    }

    pub fn disconnect(state: State, token: Vec<u8>) {
        let until = Instant::now() + RECONNECT_GRACE;
        {
            let mut groups = state.0.syncplay.groups.lock().expect("SyncPlay groups");
            let Some(Presence::Connected(count)) = groups.connections.get_mut(&token) else {
                return;
            };
            *count -= 1;
            if *count != 0 {
                return;
            }
            if groups.group_for(&token).is_none() {
                groups.connections.remove(&token);
                return;
            }
            groups
                .connections
                .insert(token.clone(), Presence::Disconnected(until));
        }
        tokio::spawn(async move {
            tokio::time::sleep_until(until.into()).await;
            let sync = &state.0.syncplay;
            let mut groups = sync.groups.lock().expect("SyncPlay groups");
            if matches!(groups.connections.get(&token), Some(Presence::Disconnected(deadline)) if *deadline == until)
            {
                groups.connections.remove(&token);
                groups.leave(&sync.events, &token);
            }
        });
    }

    pub fn logout(&self, token: &Vec<u8>) {
        self.groups
            .lock()
            .expect("SyncPlay groups")
            .leave(&self.events, token);
    }

    pub fn maintain(&self, store: &Store, catalog: &Catalog) {
        self.groups
            .lock()
            .expect("SyncPlay groups")
            .maintain(&self.events, store, catalog);
    }
}

pub(super) async fn utc_time(_: Scope) -> Json<Value> {
    let now = Timestamp::now();
    Json(json!({"RequestReceptionTime": now, "ResponseTransmissionTime": Timestamp::now()}))
}

fn allowed(scope: &Scope) -> ApiResult<()> {
    if scope.session.account.sync_play == SyncPlayAccess::None {
        Err(FORBIDDEN)
    } else {
        Ok(())
    }
}

pub(super) async fn list(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Vec<Value>>> {
    allowed(&scope)?;
    let sync = &state.0.syncplay;
    let mut groups = sync.groups.lock().expect("SyncPlay groups");
    groups.maintain(&sync.events, &state.0.store, &state.0.catalog.snapshot());
    Ok(Json(
        groups
            .groups
            .values()
            .filter(|group| group.visible_to(&scope.session.account))
            .map(Group::info)
            .collect(),
    ))
}

pub(super) async fn get_group(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    allowed(&scope)?;
    let sync = &state.0.syncplay;
    let mut groups = sync.groups.lock().expect("SyncPlay groups");
    groups.maintain(&sync.events, &state.0.store, &state.0.catalog.snapshot());
    let group = groups
        .groups
        .get(&id)
        .filter(|group| group.visible_to(&scope.session.account))
        .ok_or(NOT_FOUND)?;
    Ok(Json(group.info()))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Request {
    group_name: Option<String>,
    group_id: Option<Uuid>,
    #[serde(default)]
    playing_queue: Vec<String>,
    playing_item_position: Option<usize>,
    start_position_ticks: Option<i64>,
    position_ticks: Option<i64>,
    playlist_item_id: Option<Uuid>,
    #[serde(default)]
    item_ids: Vec<String>,
    mode: Option<QueueMode>,
    new_index: Option<usize>,
    #[serde(default)]
    playlist_item_ids: Vec<Uuid>,
    clear_playlist: Option<bool>,
    clear_playing_item: Option<bool>,
    when: Option<Timestamp>,
    is_playing: Option<bool>,
    ignore_wait: Option<bool>,
    ping: Option<i64>,
}

#[derive(Deserialize)]
enum QueueMode {
    Queue,
    QueueNext,
}

pub(super) async fn action(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(action): Path<String>,
    body: Bytes,
) -> ApiResult<Response> {
    allowed(&scope)?;
    let request = if body.is_empty() {
        Request::default()
    } else {
        serde_json::from_slice::<Option<Request>>(&body)
            .map_err(|_| BAD_REQUEST)?
            .unwrap_or_default()
    };
    let sync = &state.0.syncplay;
    let events = &sync.events;
    let token = &scope.session.token_hash;
    let mut groups = sync.groups.lock().expect("SyncPlay groups");
    // Resolve against the current tree after obtaining the group mutation lock.
    let catalog = state.0.catalog.snapshot();
    let session = state
        .0
        .store
        .session_by_hash(token)?
        .ok_or(super::UNAUTHORIZED)?;
    let account = &session.account;
    if account.sync_play == SyncPlayAccess::None {
        return Err(FORBIDDEN);
    }
    groups.maintain(events, &state.0.store, &catalog);
    match action.as_str() {
        "new" => {
            if account.sync_play != SyncPlayAccess::CreateAndJoinGroups {
                return Err(FORBIDDEN);
            }
            let name = request.group_name.as_deref().unwrap_or_default().trim();
            if name.is_empty() || name.chars().count() > 128 {
                return Err(BAD_REQUEST);
            }
            if !matches!(groups.connections.get(token), Some(Presence::Connected(_))) {
                return Err(FORBIDDEN);
            }
            groups.leave(events, token);
            let mut group = Group::new(name.to_owned());
            group.join(events, token.clone(), account.name.clone(), false);
            let response = group.info();
            groups.groups.insert(group.id, group);
            return Ok(Json(response).into_response());
        }
        "join" => {
            let id = request.group_id.ok_or(BAD_REQUEST)?;
            if !matches!(groups.connections.get(token), Some(Presence::Connected(_))) {
                return Err(FORBIDDEN);
            }
            let group = groups.groups.get(&id).ok_or(NOT_FOUND)?;
            if !group.visible_to(account) {
                group.update(events, [token], "LibraryAccessDenied", json!(""));
            } else {
                let switching = groups.group_for(token) != Some(id);
                if switching {
                    groups.leave(events, token);
                }
                groups.groups.get_mut(&id).expect("target group").join(
                    events,
                    token.clone(),
                    account.name.clone(),
                    switching,
                );
            }
        }
        "leave" => {
            if !groups.leave(events, token) {
                return Err(FORBIDDEN);
            }
        }
        "setnewqueue" | "queue" | "removefromplaylist" | "moveplaylistitem" | "setplaylistitem"
        | "nextitem" | "previousitem" | "pause" | "unpause" | "seek" | "stop" | "ready"
        | "buffering" | "setignorewait" | "ping" => {
            let id = groups.group_for(token).ok_or(FORBIDDEN)?;
            let group = groups.groups.get_mut(&id).expect("member's group");
            group_action(
                group,
                events,
                &state.0.store,
                &catalog,
                token,
                account,
                &action,
                request,
            )?;
        }
        _ => return Err(NOT_FOUND),
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn queue_entries(
    catalog: &Catalog,
    account: &Account,
    ids: Vec<String>,
) -> ApiResult<(Vec<Entry>, BTreeSet<String>)> {
    let mut libraries = BTreeSet::new();
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let id = key(&id).ok_or(BAD_REQUEST)?;
        let item = catalog.items.get(&id).ok_or(NOT_FOUND)?;
        let library = &catalog.library_of(item).id;
        if !account.libraries.allows(library) {
            return Err(NOT_FOUND);
        }
        let duration = item
            .video()
            .and_then(|v| v.duration_ticks())
            .ok_or(BAD_REQUEST)?;
        libraries.insert(library.clone());
        entries.push(Entry {
            item_id: id,
            id: Uuid::new_v4(),
            duration,
        });
    }
    Ok((entries, libraries))
}

fn members_can_access(
    group: &Group,
    store: &Store,
    libraries: &BTreeSet<String>,
) -> ApiResult<bool> {
    for member in group.members.keys() {
        let session = store.session_by_hash(member)?.ok_or(FORBIDDEN)?;
        if !libraries
            .iter()
            .all(|id| session.account.libraries.allows(id))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn group_action(
    group: &mut Group,
    events: &Events,
    store: &Store,
    catalog: &Catalog,
    token: &Vec<u8>,
    account: &Account,
    action: &str,
    request: Request,
) -> ApiResult<()> {
    let current = group.current().map(|entry| entry.id);
    match action {
        "setnewqueue" => {
            let index = request.playing_item_position.unwrap_or(0);
            if index >= request.playing_queue.len() || request.playing_queue.len() > MAX_QUEUE_ITEMS
            {
                return Err(BAD_REQUEST);
            }
            let (queue, libraries) = queue_entries(catalog, account, request.playing_queue)?;
            if !members_can_access(group, store, &libraries)? {
                group.update(events, [token], "LibraryAccessDenied", Value::Null);
                return Ok(());
            }
            group.queue = queue;
            group.libraries = Arc::new(libraries);
            group.current = index;
            group.reset_item(
                events,
                request.start_position_ticks.unwrap_or(0),
                "NewPlaylist",
                true,
            );
        }
        "queue" => {
            if request.item_ids.is_empty() {
                return Ok(());
            }
            if group.queue.len() + request.item_ids.len() > MAX_QUEUE_ITEMS {
                return Err(BAD_REQUEST);
            }
            let (entries, libraries) = queue_entries(catalog, account, request.item_ids)?;
            if !members_can_access(group, store, &libraries)? {
                group.update(events, [token], "LibraryAccessDenied", Value::Null);
                return Ok(());
            }
            let next = matches!(request.mode, Some(QueueMode::QueueNext));
            let index = if next && current.is_some() {
                group.current + 1
            } else {
                group.queue.len()
            };
            group.queue.splice(index..index, entries);
            Arc::make_mut(&mut group.libraries).extend(libraries);
            group.playlist(
                events,
                group.members.keys(),
                if next { "QueueNext" } else { "Queue" },
            );
        }
        "moveplaylistitem" => {
            let id = request.playlist_item_id.ok_or(BAD_REQUEST)?;
            let index = request.new_index.ok_or(BAD_REQUEST)?;
            if index >= group.queue.len() {
                return Ok(());
            }
            if let Some(old) = group.queue.iter().position(|entry| entry.id == id) {
                let entry = group.queue.remove(old);
                group.queue.insert(index, entry);
                group.current = group
                    .queue
                    .iter()
                    .position(|entry| Some(entry.id) == current)
                    .unwrap_or(0);
                group.playlist(events, group.members.keys(), "MoveItem");
            }
        }
        "removefromplaylist" => {
            let remove = request
                .playlist_item_ids
                .into_iter()
                .collect::<BTreeSet<_>>();
            let clear = request.clear_playlist == Some(true);
            let clear_current = request.clear_playing_item == Some(true);
            let prior = group.queue.len();
            let next_index = group.queue[..group.current.min(prior)]
                .iter()
                .filter(|entry| !clear && !remove.contains(&entry.id))
                .count();
            group.queue.retain(|entry| {
                if clear {
                    !clear_current && Some(entry.id) == current
                } else {
                    !remove.contains(&entry.id)
                }
            });
            if group.queue.len() == prior {
                return Ok(());
            }
            group.libraries = Arc::new(
                group
                    .queue
                    .iter()
                    .filter_map(|entry| catalog.items.get(&entry.item_id))
                    .map(|item| catalog.library_of(item).id.clone())
                    .collect(),
            );
            if let Some(index) = group
                .queue
                .iter()
                .position(|entry| Some(entry.id) == current)
            {
                group.current = index;
                group.playlist(events, group.members.keys(), "RemoveItems");
            } else if group.queue.is_empty() {
                group.current = 0;
                group.position = 0;
                group.anchor = Timestamp::now();
                group.playback = Playback::Idle;
                group.playlist(events, group.members.keys(), "RemoveItems");
                group.command(events, group.members.keys(), "Stop");
                group.state_update(events, "Stop");
            } else {
                group.current = next_index.min(group.queue.len() - 1);
                if matches!(group.playback, Playback::Idle) {
                    group.position = 0;
                    group.playlist(events, group.members.keys(), "RemoveItems");
                } else {
                    group.reset_item(events, 0, "RemoveItems", group.playback.will_play());
                }
            }
        }
        "setplaylistitem" | "nextitem" | "previousitem" => {
            let (index, reason) = match action {
                "setplaylistitem" => (
                    group
                        .queue
                        .iter()
                        .position(|entry| Some(entry.id) == request.playlist_item_id),
                    "SetCurrentItem",
                ),
                "nextitem" if current == request.playlist_item_id => {
                    (group.current.checked_add(1), "NextItem")
                }
                "previousitem" if current == request.playlist_item_id => {
                    (group.current.checked_sub(1), "PreviousItem")
                }
                _ => return Ok(()),
            };
            if let Some(index) = index.filter(|index| *index < group.queue.len()) {
                group.current = index;
                group.reset_item(events, 0, reason, true);
            }
        }
        "ping" => {
            group.members.get_mut(token).expect("member").ping =
                request.ping.ok_or(BAD_REQUEST)?.clamp(0, 10_000) as u64
        }
        "setignorewait" => {
            group.members.get_mut(token).expect("member").ignore_wait =
                request.ignore_wait.ok_or(BAD_REQUEST)?;
            group.ready(events, "Ready");
        }
        _ if current.is_none() => {}
        "pause" => {
            if matches!(group.playback, Playback::Paused) {
                group.command(events, [token], "Pause");
            } else if !matches!(group.playback, Playback::Idle) {
                group.anchor_position();
                group.finish_wait(events, false, "Pause");
            }
        }
        "unpause" => match group.playback {
            Playback::Idle => group.reset_item(events, 0, "NewPlaylist", true),
            Playback::Playing => group.command(events, [token], "Unpause"),
            _ => group.finish_wait(events, true, "Unpause"),
        },
        "stop" => {
            if !matches!(group.playback, Playback::Idle) {
                group.anchor_position();
                group.playback = Playback::Idle;
                group.command(events, group.members.keys(), "Stop");
                group.state_update(events, "Stop");
            }
        }
        _ if matches!(group.playback, Playback::Idle) => {}
        "seek" => {
            let resume = group.playback.will_play();
            group.position = group.clamp(request.position_ticks.ok_or(BAD_REQUEST)?);
            group.anchor = Timestamp::now();
            group.waiting(resume, true);
            group.command(events, group.members.keys(), "Seek");
            group.state_update(events, "Seek");
            group.ready(events, "Ready");
        }
        "buffering"
            if current == request.playlist_item_id
                && matches!(group.playback, Playback::Paused) =>
        {
            // Buffering while the clock is already stopped does not create a new group wait.
            group.command(events, [token], "Pause");
        }
        "buffering" if current == request.playlist_item_id => {
            let member = group.members.get_mut(token).expect("member");
            if !member.ignore_wait {
                member.buffering = true;
                if !matches!(group.playback, Playback::Waiting { .. }) {
                    let resume = group.playback.will_play();
                    group.anchor_position();
                    group.waiting(resume, false);
                    group.command(
                        events,
                        group
                            .members
                            .iter()
                            .filter(|(_, m)| !m.buffering)
                            .map(|(id, _)| id),
                        "Pause",
                    );
                    group.state_update(events, "Buffer");
                }
            }
        }
        "ready" if current == request.playlist_item_id => match group.playback {
            Playback::Waiting { .. } => {
                let mut position = group.clamp(request.position_ticks.ok_or(BAD_REQUEST)?);
                if request.is_playing == Some(true)
                    && let Some(when) = request.when
                {
                    let ms = Timestamp::now().as_millisecond() - when.as_millisecond();
                    if (0..=2000).contains(&ms) {
                        position = position.saturating_add(ms * TICKS_PER_MS);
                    }
                }
                if position.abs_diff(group.position) > (500 * TICKS_PER_MS) as u64 {
                    group.command(events, [token], "Seek");
                } else {
                    group.members.get_mut(token).expect("member").buffering = false;
                    group.ready(events, "Ready");
                    if matches!(group.playback, Playback::Waiting { .. })
                        && request.is_playing == Some(true)
                    {
                        group.command(events, [token], "Pause");
                    }
                }
            }
            Playback::Playing => group.command(events, [token], "Unpause"),
            Playback::Paused => group.command(events, [token], "Pause"),
            Playback::Idle => {}
        },
        _ => {}
    }
    Ok(())
}
