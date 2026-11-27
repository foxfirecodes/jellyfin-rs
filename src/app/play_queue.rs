use crate::{
    jellyfin::{Client, Item, ItemKind},
    playback::Playback,
};
use anyhow::{Result, ensure};
use eframe::egui;
use rand::seq::SliceRandom;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Play {
    Resume,
    Beginning,
    Append,
    Next,
    Shuffle,
    InstantMix,
}

pub struct Selection {
    pub items: Vec<Item>,
    pub index: usize,
}

impl From<Vec<Item>> for Selection {
    fn from(items: Vec<Item>) -> Self {
        Self { items, index: 0 }
    }
}

impl Play {
    pub fn queues_following_episodes(self, item: &Item) -> bool {
        matches!(self, Self::Resume | Self::Beginning)
            && item.kind == ItemKind::Episode
            && item.series_id.is_some()
    }

    pub fn items(self, client: &Client, item: Item) -> Result<Selection> {
        let items = if self == Self::InstantMix {
            client.instant_mix(&item)?
        } else if item.playable() {
            let following = if self.queues_following_episodes(&item)
                && let Some(series) = item.series_id.as_deref()
            {
                // A queue lookup can fail independently of starting the chosen episode.
                client
                    .following_episodes(series, &item.id)
                    .unwrap_or_default()
            } else {
                vec![]
            };
            let mut queue = Vec::with_capacity(1 + following.len());
            queue.push(item.clone());
            queue.extend(following);
            queue
        } else {
            client.playable_children(&item)?
        };
        ensure!(
            !items.is_empty(),
            "No playable items are available in {}",
            item.name
        );
        let mut selection = self.selection(items);
        if self == Self::Resume
            && matches!(item.kind, ItemKind::Series | ItemKind::Season)
            && let Some(next) = selection
                .items
                .iter()
                .position(|candidate| !candidate.played())
        {
            selection.index = next;
        }
        Ok(selection)
    }

    pub fn selection(self, mut items: Vec<Item>) -> Selection {
        if self == Self::Shuffle {
            items.shuffle(&mut rand::rng());
        }
        items.into()
    }
}

struct Entry {
    item: Item,
    start_ms: i64,
}

#[derive(Default)]
pub struct Queue {
    previous: Vec<Item>,
    current: Option<Item>,
    upcoming: VecDeque<Entry>,
    replacement: Option<Entry>,
}

impl Queue {
    pub fn submit(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        selection: Selection,
        play: Play,
    ) {
        let mut items = selection.items.into_iter();
        let previous = items.by_ref().take(selection.index).collect();
        let mut entries = items.enumerate().map(|(index, item)| Entry {
            start_ms: if index == 0 && play == Play::Resume {
                item.resume_ms()
            } else {
                0
            },
            item,
        });
        match play {
            Play::Append if playback.busy() => self.upcoming.extend(entries),
            Play::Next if playback.busy() => {
                let mut next: VecDeque<_> = entries.collect();
                next.append(&mut self.upcoming);
                self.upcoming = next;
            }
            _ => {
                let Some(head) = entries.next() else {
                    return;
                };
                self.previous = previous;
                self.current = None;
                self.upcoming = entries.collect();
                playback.stop();
                if playback.busy() {
                    self.replacement = Some(head);
                } else {
                    self.replacement = None;
                    self.start(playback, ctx, client, head);
                }
            }
        }
    }

    pub fn finished(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        completed: bool,
    ) {
        if let Some(entry) = self.replacement.take() {
            self.start(playback, ctx, client, entry);
        } else if completed {
            if let Some(entry) = self.upcoming.pop_front() {
                self.remember_current();
                self.start(playback, ctx, client, entry);
            } else {
                *self = Self::default();
            }
        } else {
            *self = Self::default();
        }
    }

    pub fn stop(&mut self, playback: &mut Playback) {
        *self = Self::default();
        playback.stop();
    }

    pub fn next(&mut self, playback: &mut Playback) {
        if self.replacement.is_none()
            && let Some(entry) = self.upcoming.pop_front()
        {
            self.remember_current();
            self.replacement = Some(entry);
            playback.stop_for_transition();
        }
    }

    pub fn previous(&mut self, playback: &mut Playback) {
        if self.replacement.is_none()
            && let Some(item) = self.previous.pop()
        {
            if let Some(current) = self.current.take() {
                self.upcoming.push_front(Entry {
                    item: current,
                    start_ms: 0,
                });
            }
            self.replacement = Some(Entry { item, start_ms: 0 });
            playback.stop_for_transition();
        }
    }

    fn start(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        entry: Entry,
    ) {
        self.current = Some(entry.item.clone());
        playback.start(ctx, client, entry.item, entry.start_ms);
    }

    fn remember_current(&mut self) {
        if let Some(item) = self.current.take() {
            self.previous.push(item);
        }
    }

    pub fn has_previous(&self) -> bool {
        self.replacement.is_none() && !self.previous.is_empty()
    }

    #[cfg(not(target_os = "android"))]
    pub fn pending(&self, playback: &Playback) -> Option<(&Item, i64)> {
        let entry = self.replacement.as_ref().or_else(|| {
            if playback.saving_completed_item() {
                self.upcoming.front()
            } else {
                None
            }
        })?;
        Some((&entry.item, entry.start_ms))
    }

    pub fn has_next(&self) -> bool {
        !self.upcoming.is_empty()
    }
}
