use super::{ApiResult, Json, Scope, State, stable_id, video_item};
use crate::{
    remux::Plan,
    store::{ClientDevice, PlaybackEvent},
};
use axum::extract::State as ExtractState;
use jellyfin_protocol::{PlayMethod, PlaybackReport};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const PLAYER_TTL: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct PlaybackSessions(Mutex<HashMap<Vec<u8>, Playing>>);

#[derive(Clone)]
pub(super) struct Playing {
    session_id: String,
    device: ClientDevice,
    pub(super) item_id: String,
    offer: Option<String>,
    method: PlayMethod,
    pub(super) position: i64,
    pub(super) paused: bool,
    pub(super) can_seek: bool,
    last_report: Instant,
}

impl PlaybackSessions {
    pub(super) fn reported(
        &self,
        scope: &Scope,
        server_id: &str,
        id: &str,
        report: &PlaybackReport,
        event: PlaybackEvent,
        plan: Option<&Plan>,
    ) {
        let now = Instant::now();
        let mut sessions = self.0.lock().expect("playback sessions");
        sessions.retain(|_, state| now.duration_since(state.last_report) < PLAYER_TTL);
        let token = &scope.session.token_hash;
        let prior = sessions.get(token).filter(|state| state.item_id == id);
        if event == PlaybackEvent::Stop {
            if prior.is_some() {
                sessions.remove(token);
            }
            return;
        }
        if event == PlaybackEvent::Progress && prior.is_none() {
            return;
        }
        let method = plan
            .map(Plan::transport)
            .or(report.play_method)
            .or_else(|| prior.map(|state| state.method))
            .unwrap_or(PlayMethod::DirectPlay);
        let record = Playing {
            session_id: stable_id(server_id, scope.token.as_bytes()),
            device: scope.client.clone(),
            item_id: id.to_owned(),
            offer: report
                .play_session_id
                .clone()
                .or_else(|| prior.and_then(|state| state.offer.clone())),
            method,
            position: report
                .position_ticks
                .or_else(|| prior.map(|state| state.position))
                .unwrap_or(0),
            paused: report
                .is_paused
                .or_else(|| prior.map(|state| state.paused))
                .unwrap_or(false),
            can_seek: report
                .can_seek
                .or_else(|| prior.map(|state| state.can_seek))
                .unwrap_or(true),
            last_report: now,
        };
        sessions.insert(token.clone(), record);
    }

    pub(super) fn remove(&self, token: &[u8]) {
        self.0.lock().expect("playback sessions").remove(token);
    }

    pub(super) fn remote_state(&self, token: &[u8]) -> Option<Playing> {
        self.0
            .lock()
            .expect("playback sessions")
            .get(token)
            .filter(|row| row.last_report.elapsed() < PLAYER_TTL)
            .cloned()
    }
}

pub(super) async fn sessions(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Vec<Value>>> {
    if let Some(user) = scope.query.get("controllablebyuserid") {
        return Ok(Json(super::remote::discover(&state, &scope, user)?));
    }
    let device = scope.query.get("deviceid");
    if !scope.session.account.administrator || device.is_some() {
        // Web's Playback Info requests its own offer by DeviceId, even before Start.
        return super::hls::own_playback_session(ExtractState(state), scope).await;
    }
    Ok(Json(administrative_rows(&state, &scope).await?))
}

pub(super) async fn administrative_rows(state: &State, scope: &Scope) -> ApiResult<Vec<Value>> {
    let server = &state.0;
    let entries: Vec<_> = {
        let mut sessions = server
            .playback_sessions
            .0
            .lock()
            .expect("playback sessions");
        sessions.retain(|_, state| state.last_report.elapsed() < PLAYER_TTL);
        sessions
            .iter()
            .map(|(token, row)| (token.clone(), row.clone()))
            .collect()
    };
    let mut results = Vec::with_capacity(entries.len());
    for (token, row) in entries {
        let Some(session) = server.store.session_by_hash(&token)? else {
            continue;
        };
        let Ok((item, video)) = video_item(scope, &row.item_id) else {
            continue;
        };
        if !session
            .account
            .libraries
            .allows(&scope.catalog.library_of(item).id)
        {
            continue;
        }
        let plan = row
            .offer
            .as_deref()
            .and_then(super::key)
            .and_then(|id| server.remux.as_ref()?.find(&id, &token, &item.id))
            .filter(|plan| plan.allows(session.account.transcode));
        let mut result = json!({
            "Id": row.session_id,
            "ServerId": server.store.server_id,
            "UserId": session.account.id,
            "UserName": session.account.name,
            "DeviceId": row.device.id,
            "DeviceName": row.device.name,
            "Client": row.device.app,
            "ApplicationVersion": row.device.version,
            "IsActive": true,
            "NowPlayingItem": {
                "Id": item.id, "Name": item.display_name(), "Type": item.kind.name(),
                "MediaType": "Video", "RunTimeTicks": video.duration_ticks(),
            },
            "PlayState": {
                "PlayMethod": row.method, "PositionTicks": row.position, "IsPaused": row.paused,
                "CanSeek": row.can_seek,
            },
        });
        if let Some(plan) = plan {
            result["TranscodingInfo"] = plan.transcoding_info(&video);
            result["RustPlaybackDiagnostics"] = plan.observed_playback();
        }
        results.push(result);
    }
    Ok(results)
}
