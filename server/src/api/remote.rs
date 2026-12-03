use super::{
    ApiError, ApiResult, BAD_REQUEST, FORBIDDEN, Json, NOT_FOUND, Scope, State, key, stable_id,
    video_item,
};
use crate::store::ClientDevice;
use axum::{
    extract::{Path, State as ExtractState},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use uuid::Uuid;

const LIVE_FOR: Duration = Duration::from_secs(75);

#[derive(Default)]
pub(super) struct Receivers(Mutex<HashMap<Vec<u8>, Receiver>>);

struct Receiver {
    id: String,
    device: ClientDevice,
    supported: bool,
    seen: Instant,
    socket: Option<(Uuid, mpsc::Sender<Value>)>,
}

impl Receiver {
    fn online(&self) -> bool {
        self.supported && self.socket.is_some() && self.seen.elapsed() < LIVE_FOR
    }
}

pub(super) struct Connection {
    state: State,
    token: Vec<u8>,
    generation: Uuid,
    messages: mpsc::Receiver<Value>,
}

impl Connection {
    pub(super) fn open(state: &State, token: &str, hash: &[u8], device: ClientDevice) -> Self {
        let generation = Uuid::new_v4();
        let (send, messages) = mpsc::channel(16);
        let id = stable_id(&state.0.store.server_id, token.as_bytes());
        let mut endpoints = state.0.receivers.0.lock().expect("remote receivers");
        prune_disconnected(&mut endpoints);
        let entry = endpoints.entry(hash.to_vec()).or_insert_with(|| Receiver {
            id,
            device,
            supported: false,
            seen: Instant::now(),
            socket: None,
        });
        entry.seen = Instant::now();
        entry.socket = Some((generation, send));
        Self {
            state: state.clone(),
            token: hash.to_vec(),
            generation,
            messages,
        }
    }

    pub(super) fn seen(&self) {
        let mut endpoints = self.state.0.receivers.0.lock().expect("remote receivers");
        if let Some(entry) = endpoints.get_mut(&self.token)
            && entry
                .socket
                .as_ref()
                .is_some_and(|(id, _)| *id == self.generation)
        {
            entry.seen = Instant::now();
        }
    }

    pub(super) async fn recv(&mut self) -> Value {
        match self.messages.recv().await {
            Some(message) => message,
            // A newer socket for this token owns remote commands. Keep the other subscriptions.
            None => std::future::pending().await,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut endpoints = self.state.0.receivers.0.lock().expect("remote receivers");
        if let Some(entry) = endpoints.get_mut(&self.token)
            && entry
                .socket
                .as_ref()
                .is_some_and(|(id, _)| *id == self.generation)
        {
            entry.socket = None;
            if !entry.supported {
                endpoints.remove(&self.token);
            }
        }
    }
}

fn prune_disconnected(endpoints: &mut HashMap<Vec<u8>, Receiver>) {
    endpoints.retain(|_, entry| entry.socket.is_some() || entry.seen.elapsed() < LIVE_FOR);
}

impl Receivers {
    pub(super) fn remove(&self, token: &[u8]) {
        self.0.lock().expect("remote receivers").remove(token);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Capabilities {
    #[serde(default)]
    playable_media_types: Vec<String>,
    #[serde(default)]
    supports_media_control: bool,
}

fn record(state: &State, scope: &Scope, allow: bool) -> ApiResult<StatusCode> {
    let id = stable_id(&state.0.store.server_id, scope.token.as_bytes());
    if let Some(target) = scope.query.get("id").filter(|s| !s.is_empty())
        && key(target).as_deref() != Some(&id)
    {
        return Err(NOT_FOUND);
    }
    let mut endpoints = state.0.receivers.0.lock().expect("remote receivers");
    prune_disconnected(&mut endpoints);
    let endpoint = endpoints
        .entry(scope.session.token_hash.clone())
        .or_insert_with(|| Receiver {
            id,
            device: scope.client.clone(),
            supported: false,
            seen: Instant::now(),
            socket: None,
        });
    if !scope.client.id.is_empty() {
        endpoint.device = scope.client.clone();
    }
    endpoint.supported = allow;
    endpoint.seen = Instant::now();
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn capabilities(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    let video = scope.query.get("playablemediatypes").is_some_and(|types| {
        types
            .split(',')
            .any(|kind| kind.trim().eq_ignore_ascii_case("Video"))
    });
    record(
        &state,
        &scope,
        video && scope.query.flag("supportsmediacontrol") == Some(true),
    )
}

pub(super) async fn full_capabilities(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(caps): Json<Capabilities>,
) -> ApiResult<StatusCode> {
    let video = caps
        .playable_media_types
        .iter()
        .any(|kind| kind.eq_ignore_ascii_case("Video"));
    record(&state, &scope, video && caps.supports_media_control)
}

pub(super) fn discover(state: &State, scope: &Scope, user: &str) -> ApiResult<Vec<Value>> {
    if key(user).as_deref() != Some(&scope.session.account.id) {
        return Err(FORBIDDEN);
    }
    let live: Vec<_> = {
        let endpoints = state.0.receivers.0.lock().expect("remote receivers");
        endpoints
            .iter()
            .filter(|(token, entry)| {
                *token != &scope.session.token_hash
                    && entry.online()
                    && scope
                        .query
                        .get("deviceid")
                        .is_none_or(|id| id.eq_ignore_ascii_case(&entry.device.id))
            })
            .map(|(token, entry)| (token.clone(), entry.id.clone(), entry.device.clone()))
            .collect()
    };
    let mut rows = Vec::new();
    for (token, id, device) in live {
        let Some(owner) = state.0.store.session_by_hash(&token)? else {
            continue;
        };
        if owner.account.id != scope.session.account.id {
            continue;
        }
        let device_name = if device.name.is_empty() {
            "Jellyfin device"
        } else {
            &device.name
        };
        let mut row = json!({
            "Id": id, "ServerId": state.0.store.server_id, "UserId": owner.account.id,
            "UserName": owner.account.name, "DeviceId": device.id, "DeviceName": device_name,
            "Client": device.app, "ApplicationVersion": device.version, "IsActive": true,
            "SupportsRemoteControl": true, "PlayableMediaTypes": ["Video"],
            "Capabilities": {"SupportsMediaControl": true, "PlayableMediaTypes": ["Video"],
                             "SupportedCommands": []},
        });
        if let Some(playing) = state.0.playback_sessions.remote_state(&token)
            && let Ok((item, video)) = video_item(scope, &playing.item_id)
            && eligible_item(item)
        {
            row["NowPlayingItem"] = json!({"Id": item.id, "Name": item.display_name(),
                "MediaType": "Video", "Type": item.kind.name(), "RunTimeTicks": video.duration_ticks()});
            row["PlayState"] = json!({"PositionTicks": playing.position, "IsPaused": playing.paused,
                "CanSeek": playing.can_seek});
        }
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        a["DeviceName"]
            .as_str()
            .cmp(&b["DeviceName"].as_str())
            .then_with(|| a["Id"].as_str().cmp(&b["Id"].as_str()))
    });
    Ok(rows)
}

fn eligible_item(item: &crate::catalog::Item) -> bool {
    matches!(item.kind.name(), "Movie" | "Episode") && super::downloadable(item)
}

struct Target {
    token: Vec<u8>,
    socket: mpsc::Sender<Value>,
}

fn target(state: &State, scope: &Scope, id: &str) -> ApiResult<Target> {
    let id = key(id).ok_or(NOT_FOUND)?;
    let (token, socket) = {
        let endpoints = state.0.receivers.0.lock().expect("remote receivers");
        let (token, entry) = endpoints
            .iter()
            .find(|(token, entry)| {
                *token != &scope.session.token_hash && entry.id == id && entry.online()
            })
            .ok_or(NOT_FOUND)?;
        (
            token.clone(),
            entry.socket.as_ref().ok_or(NOT_FOUND)?.1.clone(),
        )
    };
    let session = state.0.store.session_by_hash(&token)?.ok_or(NOT_FOUND)?;
    if session.account.id != scope.session.account.id {
        return Err(NOT_FOUND);
    }
    Ok(Target { token, socket })
}

fn position(value: Option<&str>) -> ApiResult<Option<i64>> {
    value
        .map(|value| {
            value
                .parse::<i64>()
                .ok()
                .filter(|&n| n >= 0)
                .ok_or(BAD_REQUEST)
        })
        .transpose()
}

fn deliver(target: Target, kind: &str, data: Value) -> ApiResult<StatusCode> {
    target
        .socket
        .try_send(json!({"MessageType": kind, "MessageId": super::new_id(), "Data": data}))
        .map_err(|error| match error {
            mpsc::error::TrySendError::Closed(_) => NOT_FOUND,
            mpsc::error::TrySendError::Full(_) => ApiError(StatusCode::SERVICE_UNAVAILABLE),
        })?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn play(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let target = target(&state, &scope, &id)?;
    if !scope
        .query
        .get("playcommand")
        .is_some_and(|s| s.eq_ignore_ascii_case("PlayNow"))
        || scope.query.get("startindex").is_some_and(|s| s != "0")
        || ["mediasourceid", "audiostreamindex", "subtitlestreamindex"]
            .iter()
            .any(|name| scope.query.get(name).is_some())
    {
        return Err(BAD_REQUEST);
    }
    let item =
        scope.item(&key(scope.query.get("itemids").ok_or(BAD_REQUEST)?).ok_or(BAD_REQUEST)?)?;
    if !eligible_item(item) {
        return Err(BAD_REQUEST);
    }
    let start = position(scope.query.get("startpositionticks"))?;
    deliver(
        target,
        "Play",
        json!({
            "ItemIds": [item.id], "PlayCommand": "PlayNow", "StartPositionTicks": start,
            "ControllingUserId": scope.session.account.id,
        }),
    )
}

pub(super) async fn transport(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, command)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let target = target(&state, &scope, &id)?;
    let command = match command.to_ascii_lowercase().as_str() {
        "pause" => "Pause",
        "unpause" => "Unpause",
        "stop" => "Stop",
        "seek" => "Seek",
        _ => return Err(BAD_REQUEST),
    };
    let running = state
        .0
        .playback_sessions
        .remote_state(&target.token)
        .ok_or(ApiError(StatusCode::CONFLICT))?;
    let item = scope.item(&running.item_id)?;
    if !eligible_item(item) {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    let seek = position(scope.query.get("seekpositionticks"))?;
    if command == "Seek" && (!running.can_seek || seek.is_none()) {
        return Err(BAD_REQUEST);
    }
    deliver(
        target,
        "Playstate",
        json!({
            "Command": command, "SeekPositionTicks": seek, "ControllingUserId": scope.session.account.id,
        }),
    )
}
