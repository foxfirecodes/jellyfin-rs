#[cfg(target_os = "android")]
use crate::jellyfin::{Client, PAGE_SIZE, PlaybackPosition, ReportKind, Stream};
use crate::jellyfin::{Item, PlaybackSource};
use serde::{Deserialize, Serialize};
#[cfg(target_os = "android")]
use std::time::Instant;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Journal(Arc<Storage>);

struct Storage {
    path: PathBuf,
    accounts: Mutex<HashMap<String, HashMap<String, Saved>>>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Saved {
    id: Uuid,
    source: PlaybackSource,
    millis: i64,
    server_millis: i64,
    starting_position: i64,
    starting_played: bool,
}

impl Journal {
    pub fn open(path: PathBuf) -> Self {
        let accounts = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self(Arc::new(Storage {
            path,
            accounts: Mutex::new(accounts),
        }))
    }

    #[cfg(target_os = "android")]
    pub fn recover(&self, client: &Client) {
        let account = client.account_key();
        let Some(pending) = self
            .0
            .accounts
            .lock()
            .ok()
            .and_then(|accounts| accounts.get(&account).cloned())
        else {
            return;
        };
        let ids: Vec<_> = pending.keys().map(String::as_str).collect();
        for ids in ids.chunks(PAGE_SIZE) {
            let Ok(items) = client.items_by_id(ids) else {
                return;
            };
            for item in items {
                let Some(saved) = pending.get(&item.id) else {
                    continue;
                };
                let Some(restore) = saved.should_restore(&item) else {
                    continue;
                };
                if restore
                    && client
                        .report(
                            &item.id,
                            &saved.source,
                            ReportKind::Stopped,
                            PlaybackPosition {
                                millis: saved.millis,
                                paused: true,
                            },
                        )
                        .is_err()
                {
                    return;
                }
                self.acknowledge(&account, &item.id, saved.id);
            }
        }
    }

    fn store(&self, account: &str, item: &str, saved: Saved) -> Option<Uuid> {
        let mut accounts = self.0.accounts.lock().ok()?;
        let id = saved.id;
        accounts
            .entry(account.to_owned())
            .or_default()
            .insert(item.to_owned(), saved);
        crate::storage::write_json(&self.0.path, &*accounts).ok()?;
        Some(id)
    }

    fn acknowledge(&self, account: &str, item: &str, id: Uuid) {
        let Ok(mut accounts) = self.0.accounts.lock() else {
            return;
        };
        let Some(items) = accounts.get_mut(account) else {
            return;
        };
        if items.get(item).is_none_or(|saved| saved.id != id) {
            return;
        }
        items.remove(item);
        if items.is_empty() {
            accounts.remove(account);
        }
        let _ = crate::storage::write_json(&self.0.path, &*accounts);
    }
}

impl Saved {
    fn should_restore(&self, item: &Item) -> Option<bool> {
        let data = item.user_data.as_ref()?;
        let position = item.resume_ms();
        let played = item.played();
        if position >= self.millis
            || played != self.starting_played
            || (self.starting_position > 0 && position == 0)
        {
            return Some(false);
        }
        if let Some(date) = &data.last_played_date {
            let date = date.parse::<jiff::Timestamp>().ok()?;
            return Some(date.as_millisecond() <= self.server_millis);
        }
        // Some unwatched items have never had a LastPlayedDate.
        Some(position == 0 && !played)
    }
}

#[derive(Clone)]
#[cfg(target_os = "android")]
pub(super) struct Capture {
    journal: Journal,
    account: String,
    item: String,
    source: PlaybackSource,
    server_clock: (i64, Instant),
    starting_position: i64,
    starting_played: bool,
}

#[cfg(target_os = "android")]
impl Capture {
    pub(super) fn new(
        journal: &Journal,
        client: &Client,
        item: &Item,
        stream: &Stream,
    ) -> Option<Self> {
        if item.kind.live()
            || stream.source.live_stream_id.is_some()
            || item.duration_ms().is_none_or(|duration| duration <= 0)
        {
            return None;
        }
        Some(Self {
            journal: journal.clone(),
            account: client.account_key(),
            item: item.id.clone(),
            source: stream.source.clone(),
            server_clock: stream.clock?,
            starting_position: item.resume_ms(),
            starting_played: item.played(),
        })
    }

    pub(super) fn record(&self, position: PlaybackPosition) -> Option<Uuid> {
        if position.millis < 0 {
            return None;
        }
        let (server_time, sampled) = self.server_clock;
        let elapsed = i64::try_from(sampled.elapsed().as_millis()).ok()?;
        self.journal.store(
            &self.account,
            &self.item,
            Saved {
                id: Uuid::new_v4(),
                source: self.source.clone(),
                millis: position.millis,
                server_millis: server_time.saturating_add(elapsed),
                starting_position: self.starting_position,
                starting_played: self.starting_played,
            },
        )
    }

    pub(super) fn acknowledge(&self, id: Uuid) {
        self.journal.acknowledge(&self.account, &self.item, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::PlayMethod;
    use serde_json::json;

    fn checkpoint() -> Saved {
        Saved {
            id: Uuid::new_v4(),
            source: PlaybackSource {
                media_source_id: "source".into(),
                play_session_id: "session".into(),
                method: PlayMethod::DirectPlay,
                live_stream_id: None,
                previous_play_session_id: None,
            },
            millis: 120_000,
            server_millis: "2026-01-01T00:01:00Z"
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond(),
            starting_position: 60_000,
            starting_played: false,
        }
    }

    fn remote(millis: i64, last_played: &str, played: bool) -> Item {
        serde_json::from_value(json!({
            "Id": "item", "Name": "Test video",
            "UserData": {
                "PlaybackPositionTicks": millis * 10_000,
                "LastPlayedDate": last_played,
                "Played": played
            }
        }))
        .unwrap()
    }

    #[test]
    fn recovery_keeps_a_newer_server_position_even_when_it_is_earlier_in_the_video() {
        let saved = checkpoint();
        assert_eq!(
            saved.should_restore(&remote(60_000, "2026-01-01T00:00:00Z", false)),
            Some(true)
        );
        assert_eq!(
            saved.should_restore(&remote(80_000, "2026-01-01T00:02:00Z", false)),
            Some(false)
        );
    }

    #[test]
    fn recovery_keeps_an_explicit_clear_and_a_watched_item() {
        let saved = checkpoint();
        assert_eq!(
            saved.should_restore(&remote(0, "2026-01-01T00:00:00Z", false)),
            Some(false)
        );
        assert_eq!(
            saved.should_restore(&remote(60_000, "2026-01-01T00:00:00Z", true)),
            Some(false)
        );
    }

    #[test]
    fn acknowledging_a_report_leaves_a_newer_checkpoint_on_disk() {
        let path = std::env::temp_dir().join(format!("jellyfin-playback-{}.json", Uuid::new_v4()));
        let journal = Journal::open(path.clone());
        let older = journal
            .store("server#account", "item", checkpoint())
            .unwrap();
        let newer = journal
            .store("server#account", "item", checkpoint())
            .unwrap();
        journal.acknowledge("server#account", "item", older);
        let reopened = Journal::open(path.clone());
        assert_eq!(
            reopened.0.accounts.lock().unwrap()["server#account"]["item"].id,
            newer
        );
        std::fs::remove_file(path).unwrap();
    }
}
