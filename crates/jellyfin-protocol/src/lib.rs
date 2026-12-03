//! Wire types used by both the Jellyfin client and server.

use serde::{Deserialize, Serialize};

/// Jellyfin timestamps and durations use 100 ns units.
pub const TICKS_PER_MS: i64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum PlayMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackReport<Text = String> {
    pub item_id: Text,
    pub media_source_id: Option<Text>,
    pub play_session_id: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_play_session_id: Option<Text>,
    pub live_stream_id: Option<Text>,
    pub position_ticks: Option<i64>,
    pub is_paused: Option<bool>,
    pub can_seek: Option<bool>,
    pub play_method: Option<PlayMethod>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
}
