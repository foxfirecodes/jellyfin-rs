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

impl Play {
    pub fn queues_following_episodes(self, item: &Item) -> bool {
        matches!(self, Self::Resume | Self::Beginning)
            && item.kind == ItemKind::Episode
            && item.series_id.is_some()
    }

    pub fn items(self, client: &Client, item: Item) -> Result<Vec<Item>> {
        let mut items = if self == Self::InstantMix {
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
        if self == Self::Shuffle {
            items.shuffle(&mut rand::rng());
        } else if self == Self::Resume
            && matches!(item.kind, ItemKind::Series | ItemKind::Season)
            && let Some(next) = items.iter().position(|candidate| !candidate.played())
        {
            items.drain(..next);
        }
        Ok(items)
    }
}

struct Entry {
    item: Item,
    start_ms: i64,
}

impl Entry {
    fn start(self, playback: &mut Playback, ctx: &egui::Context, client: &Client) {
        playback.start(ctx, client, self.item, self.start_ms);
    }
}

#[derive(Default)]
pub struct Queue {
    upcoming: VecDeque<Entry>,
    replacement: Option<Entry>,
}

impl Queue {
    pub fn submit(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        items: Vec<Item>,
        play: Play,
    ) {
        let mut entries = items.into_iter().enumerate().map(|(index, item)| Entry {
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
                self.upcoming = entries.collect();
                playback.replace();
                if playback.busy() {
                    self.replacement = Some(head);
                } else {
                    self.replacement = None;
                    head.start(playback, ctx, client);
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
            entry.start(playback, ctx, client);
        } else if completed {
            if let Some(entry) = self.upcoming.pop_front() {
                entry.start(playback, ctx, client);
            }
        } else {
            self.upcoming.clear();
        }
    }

    pub fn stop(&mut self, playback: &mut Playback) {
        self.replacement = None;
        self.upcoming.clear();
        playback.stop();
    }

    pub fn next(&mut self, playback: &mut Playback) {
        if let Some(entry) = self.upcoming.pop_front() {
            self.replacement = Some(entry);
            playback.replace();
        }
    }

    pub fn has_next(&self) -> bool {
        !self.upcoming.is_empty()
    }

    #[cfg(target_os = "android")]
    pub fn titles(&self) -> impl ExactSizeIterator<Item = &str> {
        self.upcoming.iter().map(|entry| entry.item.title())
    }
}
