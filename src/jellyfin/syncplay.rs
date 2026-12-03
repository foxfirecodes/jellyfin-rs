use super::{Client, Item, TICKS_PER_MS, read, send};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};
use tungstenite::{Error, Message, WebSocket, client::IntoClientRequest, stream::MaybeTlsStream};
use uuid::Uuid;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Group {
    pub group_id: Uuid,
    pub group_name: String,
    pub participants: Vec<String>,
    pub state: GroupState,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub enum GroupState {
    Idle,
    Waiting,
    Paused,
    Playing,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Playlist {
    reason: String,
    pub last_update: Timestamp,
    pub playlist: Vec<Entry>,
    pub playing_item_index: i32,
    pub start_position_ticks: i64,
    repeat_mode: String,
}

impl Playlist {
    pub fn current(&self) -> Option<&Entry> {
        self.playlist
            .get(usize::try_from(self.playing_item_index).ok()?)
    }

    pub fn new_playlist(&self) -> bool {
        self.reason == "NewPlaylist"
    }

    pub fn repeats(&self) -> bool {
        self.repeat_mode == "RepeatAll"
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Entry {
    pub item_id: String,
    pub playlist_item_id: Uuid,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Command {
    pub group_id: Uuid,
    pub playlist_item_id: Uuid,
    pub when: Timestamp,
    pub emitted_at: Timestamp,
    #[serde(rename = "Command")]
    pub action: Transport,
    pub position_ticks: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub enum Transport {
    Unpause,
    Pause,
    Stop,
    Seek,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "MessageType", content = "Data")]
pub enum Event {
    SyncPlayGroupUpdate(GroupUpdate),
    SyncPlayCommand(Command),
    #[serde(rename = "Play")]
    RemotePlay(super::remote::Play),
    #[serde(rename = "Playstate")]
    RemotePlaystate(super::remote::Playstate),
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct GroupUpdate {
    pub group_id: Uuid,
    #[serde(flatten)]
    pub change: GroupChange,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "Type", content = "Data")]
pub enum GroupChange {
    GroupJoined(Group),
    GroupLeft,
    PlayQueue(Playlist),
    StateUpdate(StateUpdate),
    UserJoined(String),
    UserLeft(String),
    LibraryAccessDenied,
    GroupDoesNotExist,
    JoinGroupDenied,
    NotInGroup,
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct StateUpdate {
    pub state: GroupState,
}

#[derive(Clone, Copy)]
pub struct Clock {
    server_time: Timestamp,
    local_time: Instant,
    pub ping_ms: i64,
}

impl Clock {
    pub fn server_now(self) -> Timestamp {
        self.server_time
            .checked_add(self.local_time.elapsed())
            .unwrap_or(Timestamp::MAX)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ServerTime {
    request_reception_time: Timestamp,
    response_transmission_time: Timestamp,
}

impl Client {
    pub fn sync_groups(&self) -> Result<Vec<Group>> {
        read(self.get(&["SyncPlay", "List"]).timeout(RESPONSE_TIMEOUT))
    }

    pub fn sync_request(&self, route: &'static str, payload: &Value) -> Result<()> {
        send(
            self.post(&["SyncPlay", route], payload)
                .timeout(RESPONSE_TIMEOUT),
        )?;
        Ok(())
    }

    pub fn sync_item(&self, id: &str) -> Result<Item> {
        let result: Item = read(
            self.get(&["Items", id])
                .query(&[("userId", self.user_id.as_str())])
                .timeout(RESPONSE_TIMEOUT),
        )?;
        ensure!(
            result.playable() && !result.kind.live(),
            "This item cannot be played in SyncPlay"
        );
        Ok(result)
    }

    pub fn sync_clock(&self) -> Result<Clock> {
        let mut best: Option<Clock> = None;
        for _ in 0..3 {
            let start = Instant::now();
            let wire: ServerTime = read(self.get(&["GetUtcTime"]).timeout(RESPONSE_TIMEOUT))?;
            let end = Instant::now();
            let elapsed = end - start;
            let processing_ms = (wire.response_transmission_time.as_millisecond()
                - wire.request_reception_time.as_millisecond())
            .max(0);
            let round_trip_ms = (elapsed.as_millis() as i64 - processing_ms).max(0);
            let clock = Clock {
                server_time: wire
                    .response_transmission_time
                    .checked_add(Duration::from_millis(round_trip_ms as u64 / 2))?,
                local_time: end,
                ping_ms: round_trip_ms / 2,
            };
            if best.is_none_or(|previous| clock.ping_ms < previous.ping_ms) {
                best = Some(clock);
            }
        }
        best.context("Jellyfin did not return a server clock")
    }

    pub fn sync_socket(&self) -> Result<Socket> {
        let mut url = self.url(&["socket"]);
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme)
            .map_err(|_| anyhow::anyhow!("Invalid Jellyfin WebSocket URL"))?;
        let host = url.host_str().context("Jellyfin server has no host")?;
        let port = url
            .port_or_known_default()
            .context("Jellyfin server has no port")?;
        let mut addresses = (host.trim_matches(['[', ']']), port).to_socket_addrs()?;
        let mut connected = None;
        for address in &mut addresses {
            if let Ok(stream) = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                connected = Some(stream);
                break;
            }
        }
        let stream = connected.context("Could not connect to Jellyfin WebSocket")?;
        stream.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
        stream.set_write_timeout(Some(RESPONSE_TIMEOUT))?;
        url.query_pairs_mut()
            .append_pair("api_key", &self.token)
            .append_pair("deviceId", &self.device_id.to_string());
        let mut request = url.as_str().into_client_request()?;
        request
            .headers_mut()
            .insert("Authorization", self.authorization.parse()?);
        let (mut connection, _) = tungstenite::client_tls_with_config(
            request,
            stream,
            Some(
                tungstenite::protocol::WebSocketConfig::default()
                    .max_message_size(Some(4 * 1024 * 1024)),
            ),
            None,
        )
        .map_err(|_| anyhow::anyhow!("Jellyfin did not accept the WebSocket connection"))?;
        let stream = match connection.get_mut() {
            MaybeTlsStream::Plain(stream) => stream,
            MaybeTlsStream::Rustls(stream) => &mut stream.sock,
            _ => unreachable!("only TCP and rustls are enabled"),
        };
        stream.set_read_timeout(Some(Duration::from_millis(350)))?;
        Ok(Socket {
            connection,
            last_received: Instant::now(),
            keep_alive: Instant::now(),
        })
    }
}

pub struct Socket {
    connection: WebSocket<MaybeTlsStream<TcpStream>>,
    last_received: Instant,
    keep_alive: Instant,
}

impl Socket {
    pub fn poll(&mut self) -> Result<Option<Event>> {
        if self.keep_alive.elapsed() >= Duration::from_secs(10) {
            self.connection.send(Message::Text(
                json!({"MessageType": "KeepAlive"}).to_string().into(),
            ))?;
            self.keep_alive = Instant::now();
        }
        let message = match self.connection.read() {
            Ok(message) => {
                self.last_received = Instant::now();
                message
            }
            Err(Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                ensure!(
                    self.last_received.elapsed() < Duration::from_secs(30),
                    "Jellyfin stopped responding"
                );
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        match message {
            Message::Close(_) => anyhow::bail!("Jellyfin closed the WebSocket"),
            Message::Text(text) => Ok(serde_json::from_str(&text).ok()),
            _ => Ok(None),
        }
    }
}

pub fn ticks(ms: i64) -> i64 {
    ms.max(0).saturating_mul(TICKS_PER_MS)
}

pub fn millis(ticks: i64) -> i64 {
    (ticks / TICKS_PER_MS).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_server_commands_accept_compact_ids_and_fractional_utc() {
        let wire = json!({
            "MessageType": "SyncPlayCommand",
            "Data": {
                "GroupId": "0997314c6c8f42928bea36eeb0ffb8f0",
                "PlaylistItemId": "0386b5d9-a8ea-4d21-8adf-7fa87b576858",
                "Command": "Unpause",
                "PositionTicks": 400_000_000,
                "When": "2026-01-14T04:25:12.0012345Z",
                "EmittedAt": "2026-01-14T04:25:11.0012345Z"
            }
        });
        let Event::SyncPlayCommand(command) = serde_json::from_value(wire).unwrap() else {
            panic!("expected a command");
        };
        assert_eq!(command.action, Transport::Unpause);
        assert_eq!(
            command.when.as_millisecond() - command.emitted_at.as_millisecond(),
            1000
        );
        assert_eq!(command.position_ticks.map(millis), Some(40_000));
    }

    #[test]
    fn stock_server_uses_negative_index_for_an_empty_group() {
        let wire = json!({
            "MessageType": "SyncPlayGroupUpdate",
            "Data": {
                "Type": "PlayQueue",
                "GroupId": "0997314c6c8f42928bea36eeb0ffb8f0",
                "Data": {
                    "Playlist": [], "PlayingItemIndex": -1, "StartPositionTicks": 0,
                    "Reason": "NewPlaylist", "RepeatMode": "RepeatNone",
                    "LastUpdate": "2026-01-14T04:25:11.0012345Z"
                }
            }
        });
        let Event::SyncPlayGroupUpdate(GroupUpdate {
            change: GroupChange::PlayQueue(playlist),
            ..
        }) = serde_json::from_value(wire).unwrap()
        else {
            panic!("expected playlist update");
        };
        assert!(playlist.current().is_none());
        assert!(playlist.new_playlist());
    }
}
