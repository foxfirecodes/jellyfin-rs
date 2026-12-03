use super::{Client, Item, ItemKind, read, send};
use anyhow::Result;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Receiver {
    pub id: String,
    pub device_id: Option<String>,
    pub device_name: String,
    pub client: Option<String>,
    pub user_id: Option<String>,
    #[serde(default)]
    pub playable_media_types: Vec<String>,
    #[serde(default)]
    pub supports_remote_control: bool,
    pub now_playing_item: Option<Playing>,
    pub play_state: Option<State>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Playing {
    pub name: String,
    pub run_time_ticks: Option<i64>,
    #[serde(default, rename = "Type")]
    pub kind: ItemKind,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct State {
    pub position_ticks: Option<i64>,
    #[serde(default)]
    pub is_paused: bool,
    #[serde(default)]
    pub can_seek: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Play {
    pub controlling_user_id: Option<String>,
    pub item_ids: Vec<String>,
    pub play_command: String,
    pub start_position_ticks: Option<i64>,
    pub start_index: Option<usize>,
    pub media_source_id: Option<String>,
    pub audio_stream_index: Option<i32>,
    pub subtitle_stream_index: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Playstate {
    pub controlling_user_id: Option<String>,
    pub command: String,
    pub seek_position_ticks: Option<i64>,
}

pub(crate) enum Incoming {
    Play(Play),
    Playstate(Playstate),
}

pub(crate) const TICKS_PER_MS: i64 = jellyfin_protocol::TICKS_PER_MS;

#[derive(Clone, Copy)]
pub(crate) enum Transport {
    Pause,
    Unpause,
    Stop,
    Seek(i64),
}

impl Client {
    pub(crate) fn publish_receiver(&self, available: bool) -> Result<()> {
        send(
            self.post(
                &["Sessions", "Capabilities", "Full"],
                &json!({
                    "SupportsMediaControl": available,
                    "SupportsPersistentIdentifier": true,
                    "PlayableMediaTypes": ["Video"],
                    "SupportedCommands": [],
                }),
            )
            .timeout(Duration::from_secs(4)),
        )?;
        Ok(())
    }

    pub(crate) fn receivers(&self) -> Result<Vec<Receiver>> {
        let mut rows = read::<Vec<Receiver>>(
            self.get(&["Sessions"])
                .query(&[("controllableByUserId", self.user_id.as_str())])
                .timeout(Duration::from_secs(5)),
        )?;
        let own = self.device_id.to_string();
        rows.retain(|row| {
            row.supports_remote_control
                && row
                    .user_id
                    .as_deref()
                    .is_some_and(|owner| self.is_viewer(owner))
                && row
                    .device_id
                    .as_deref()
                    .is_some_and(|id| !same_id(id, &own))
                && row
                    .playable_media_types
                    .iter()
                    .any(|kind| kind.eq_ignore_ascii_case("Video"))
        });
        Ok(rows)
    }

    pub(crate) fn is_viewer(&self, id: &str) -> bool {
        same_id(id, &self.user_id)
    }

    pub(crate) fn remote_play(&self, id: &str, item: &Item, millis: i64) -> Result<()> {
        let ticks = millis.max(0).saturating_mul(TICKS_PER_MS).to_string();
        send(
            self.post_request(&["Sessions", id, "Playing"])
                .query(&[
                    ("playCommand", "PlayNow"),
                    ("itemIds", &item.id),
                    ("startPositionTicks", &ticks),
                ])
                .timeout(Duration::from_secs(5)),
        )?;
        Ok(())
    }

    pub(crate) fn remote_control(&self, id: &str, command: Transport) -> Result<()> {
        let name = match command {
            Transport::Pause => "Pause",
            Transport::Unpause => "Unpause",
            Transport::Stop => "Stop",
            Transport::Seek(_) => "Seek",
        };
        let request = self
            .post_request(&["Sessions", id, "Playing", name])
            .timeout(Duration::from_secs(5));
        let request = match command {
            Transport::Seek(ms) => {
                request.query(&[("seekPositionTicks", ms.max(0).saturating_mul(TICKS_PER_MS))])
            }
            _ => request,
        };
        send(request)?;
        Ok(())
    }
}

fn same_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || matches!((Uuid::parse_str(a), Uuid::parse_str(b)), (Ok(a), Ok(b)) if a == b)
}
