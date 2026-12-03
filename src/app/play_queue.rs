use crate::{
    jellyfin::{Client, Item, ItemKind, Quality},
    playback::Playback,
};
use anyhow::{Result, ensure};
use eframe::egui;
use rand::{RngExt, seq::SliceRandom};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Play {
    Resume,
    Beginning,
    At(i64),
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
        matches!(self, Self::Resume | Self::Beginning | Self::At(_))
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

type EntryId = i64;

struct Entry {
    id: EntryId,
    item: Item,
    start_ms: i64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Repeat {
    #[default]
    Off,
    One,
    All,
}

#[derive(Clone, Copy)]
pub enum Action {
    Jump(EntryId),
    Remove(EntryId),
    MoveUp(EntryId),
    MoveDown(EntryId),
    CycleRepeat,
    ToggleShuffle,
}

#[derive(Default)]
pub struct Queue {
    entries: Vec<Entry>,
    // The cursor stays on the outgoing occurrence until its stop report is complete.
    current: Option<EntryId>,
    replacement: Option<EntryId>,
    last_id: EntryId,
    repeat: Repeat,
    sorted_order: Option<Vec<EntryId>>,
    pub default_quality: Quality,
}

impl Queue {
    pub fn with_default_quality(default_quality: Quality) -> Self {
        Self {
            default_quality,
            ..Self::default()
        }
    }

    pub fn submit(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        selection: Selection,
        play: Play,
    ) {
        if selection.index >= selection.items.len() {
            return;
        }
        let entries: Vec<_> = selection
            .items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let start_ms = if index == selection.index {
                    match play {
                        Play::Resume => item.resume_ms(),
                        Play::At(millis) => millis,
                        _ => 0,
                    }
                } else {
                    0
                };
                self.entry(item, start_ms)
            })
            .collect();
        if matches!(play, Play::Append | Play::Next) && playback.busy() && !self.entries.is_empty()
        {
            self.insert(entries, play == Play::Next);
        } else {
            let head = entries[selection.index].id;
            self.current = None;
            self.repeat = Repeat::Off;
            self.sorted_order = None;
            self.entries = entries;
            self.switch_to(playback, ctx, client, head);
        }
    }

    fn insert(&mut self, entries: Vec<Entry>, play_next: bool) {
        // During a replacement, Play Next follows the selected destination.
        let after = if play_next {
            self.replacement.or(self.current)
        } else {
            None
        };
        let index = after
            .and_then(|id| self.index(id))
            .map_or(self.entries.len(), |index| index + 1);
        if let Some(order) = &mut self.sorted_order {
            let sorted_index = after
                .and_then(|id| order.iter().position(|entry| *entry == id))
                .map_or(order.len(), |index| index + 1);
            order.splice(
                sorted_index..sorted_index,
                entries.iter().map(|entry| entry.id),
            );
        }
        self.entries.splice(index..index, entries);
    }

    pub fn finished(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        completed: bool,
    ) {
        if self.replacement.is_none() && completed {
            self.replacement = self.autoplay_next_id(client.episode_autoplay());
        }
        if !self.start_replacement(playback, ctx, client) {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        *self = Self {
            last_id: self.last_id,
            default_quality: self.default_quality,
            ..Self::default()
        };
    }

    pub fn adopt(&mut self, item: Item) {
        self.clear();
        let entry = self.entry(item, 0);
        self.current = Some(entry.id);
        self.entries.push(entry);
    }

    fn entry(&mut self, item: Item, start_ms: i64) -> Entry {
        self.last_id += 1;
        Entry {
            id: self.last_id,
            item,
            start_ms,
        }
    }

    pub fn stop(&mut self, playback: &mut Playback) {
        self.clear();
        playback.stop();
    }

    pub fn skip(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        forward: bool,
    ) {
        if self.replacement.is_some() {
            return;
        }
        let target = if forward {
            self.next_id()
        } else {
            self.previous_id()
        };
        if let Some(id) = target {
            self.switch_to(playback, ctx, client, id);
        }
    }

    pub fn act(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        action: Action,
    ) {
        match action {
            Action::Jump(id) => {
                if Some(id) != self.current && self.index(id).is_some() {
                    self.switch_to(playback, ctx, client, id);
                }
            }
            Action::Remove(id) => self.remove(id),
            Action::MoveUp(id) => self.move_entry(id, -1),
            Action::MoveDown(id) => self.move_entry(id, 1),
            Action::CycleRepeat => self.cycle_repeat(),
            Action::ToggleShuffle => self.toggle_shuffle(),
        }
    }

    fn remove(&mut self, id: EntryId) {
        if self.status(id).is_none()
            && let Some(index) = self.index(id)
        {
            self.entries.remove(index);
            if let Some(order) = &mut self.sorted_order {
                order.retain(|entry| *entry != id);
            }
        }
    }

    fn move_entry(&mut self, id: EntryId, direction: isize) {
        if let Some(from) = self.index(id)
            && let Some(to) = from.checked_add_signed(direction)
            && to < self.entries.len()
        {
            self.entries.swap(from, to);
        }
    }

    fn cycle_repeat(&mut self) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::One,
            Repeat::One => Repeat::All,
            Repeat::All => Repeat::Off,
        };
    }

    fn toggle_shuffle(&mut self) {
        if let Some(order) = self.sorted_order.take() {
            let indexes: HashMap<_, _> = order
                .into_iter()
                .enumerate()
                .map(|(i, id)| (id, i))
                .collect();
            self.entries
                .sort_unstable_by_key(|entry| indexes[&entry.id]);
        } else if let Some(index) = self.current.and_then(|id| self.index(id)) {
            self.sorted_order = Some(self.entries.iter().map(|entry| entry.id).collect());
            let current = self.entries.remove(index);
            // Web moves the current occurrence to the front and shuffles every other row.
            let mut rng = rand::rng();
            for index in (1..self.entries.len()).rev() {
                self.entries.swap(index, rng.random_range(0..index));
            }
            self.entries.insert(0, current);
        }
    }

    fn switch_to(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
        id: EntryId,
    ) {
        if self.replacement.replace(id).is_none() {
            playback.stop_for_transition();
        }
        if !playback.busy() {
            self.start_replacement(playback, ctx, client);
        }
    }

    fn start_replacement(
        &mut self,
        playback: &mut Playback,
        ctx: &egui::Context,
        client: &Client,
    ) -> bool {
        let Some(id) = self.replacement.take() else {
            return false;
        };
        let index = self
            .index(id)
            .expect("queue retains its replacement occurrence");
        let entry = &mut self.entries[index];
        self.current = Some(id);
        playback.start(
            ctx,
            client,
            entry.item.clone(),
            std::mem::take(&mut entry.start_ms),
            self.default_quality,
        );
        true
    }

    fn index(&self, id: EntryId) -> Option<usize> {
        self.entries.iter().position(|entry| entry.id == id)
    }

    fn previous_id(&self) -> Option<EntryId> {
        let index = self.index(self.current?)?.checked_sub(1)?;
        Some(self.entries[index].id)
    }

    fn next_id(&self) -> Option<EntryId> {
        let current = self.current?;
        match self.repeat {
            Repeat::One => Some(current),
            Repeat::Off | Repeat::All => {
                let index = self.index(current)? + 1;
                self.entries
                    .get(index)
                    .or_else(|| (self.repeat == Repeat::All).then(|| &self.entries[0]))
                    .map(|entry| entry.id)
            }
        }
    }

    fn autoplay_next_id(&self, enabled: bool) -> Option<EntryId> {
        let id = self.next_id()?;
        if enabled || self.entries[self.index(id)?].item.kind.audio() {
            Some(id)
        } else {
            None
        }
    }

    pub fn has_previous(&self) -> bool {
        self.replacement.is_none() && self.previous_id().is_some()
    }

    pub fn has_next(&self) -> bool {
        self.replacement.is_none() && self.next_id().is_some()
    }

    fn status(&self, id: EntryId) -> Option<&'static str> {
        if Some(id) == self.replacement {
            Some("Loading")
        } else if Some(id) == self.current {
            Some("Now playing")
        } else {
            None
        }
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = (EntryId, &Item, Option<&'static str>)> {
        self.entries
            .iter()
            .map(|entry| (entry.id, &entry.item, self.status(entry.id)))
    }

    pub fn repeat_label(&self) -> &'static str {
        match self.repeat {
            Repeat::Off => "Repeat: Off",
            Repeat::One => "Repeat: One",
            Repeat::All => "Repeat: All",
        }
    }

    pub fn shuffle_label(&self) -> &'static str {
        if self.sorted_order.is_some() {
            "Shuffle: On"
        } else {
            "Shuffle: Off"
        }
    }

    #[cfg(target_os = "android")]
    pub fn menu_json(&self) -> Option<String> {
        let scope = self.current.or(self.replacement)?;
        let entries: Vec<_> = self
            .entries()
            .map(|(id, item, status)| (id, item.playback_title(), status.unwrap_or("")))
            .collect();
        Some(
            serde_json::json!({
                "scope": scope,
                "entries": entries,
                "repeat": self.repeat_label(),
                "shuffle": self.shuffle_label(),
            })
            .to_string(),
        )
    }

    #[cfg(target_os = "android")]
    pub fn menu_edit(&self, scope: EntryId, action: i64, id: EntryId) -> Option<Action> {
        if Some(scope) != self.current.or(self.replacement) {
            return None;
        }
        match action {
            2 => Some(Action::Jump(id)),
            3 => Some(Action::MoveUp(id)),
            4 => Some(Action::MoveDown(id)),
            5 => Some(Action::Remove(id)),
            6 => Some(Action::CycleRepeat),
            7 => Some(Action::ToggleShuffle),
            _ => None,
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn pending(&self, playback: &Playback, autoplay: bool) -> Option<(&Item, i64)> {
        let id = self.replacement.or_else(|| {
            if playback.saving_completed_item() {
                self.autoplay_next_id(autoplay)
            } else {
                None
            }
        })?;
        let entry = &self.entries[self.index(id)?];
        Some((&entry.item, entry.start_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        serde_json::from_value(serde_json::json!({"Id": id, "Name": id, "Type": "Episode"}))
            .expect("synthetic episode")
    }

    fn queue(ids: &[&str], current: usize) -> Queue {
        let mut queue = Queue::default();
        queue.entries = ids.iter().map(|id| queue.entry(item(id), 0)).collect();
        queue.current = Some(queue.entries[current].id);
        queue
    }

    fn order(queue: &Queue) -> Vec<EntryId> {
        queue.entries().map(|(id, _, _)| id).collect()
    }

    #[test]
    fn moving_and_removing_a_duplicate_targets_its_occurrence() {
        let mut queue = queue(&["arrival", "departure", "arrival"], 0);
        let [current, departure, duplicate] = order(&queue).try_into().unwrap();
        queue.remove(current);
        queue.move_entry(duplicate, -1);
        assert_eq!(order(&queue), [current, duplicate, departure]);
        assert_eq!(queue.next_id(), Some(duplicate));
        queue.remove(duplicate);
        assert_eq!(order(&queue), [current, departure]);
        assert_eq!(queue.current, Some(current));
        assert_eq!(queue.next_id(), Some(departure));
    }

    #[test]
    fn turning_off_shuffle_keeps_edits_to_membership_and_restores_order() {
        let mut queue = queue(&["arrival", "departure", "departure"], 1);
        let [arrival, current, duplicate] = order(&queue).try_into().unwrap();
        queue.toggle_shuffle();
        assert_eq!(order(&queue), [current, duplicate, arrival]);
        queue.move_entry(arrival, -1);
        assert_eq!(order(&queue), [current, arrival, duplicate]);
        let next = queue.entry(item("departure"), 0);
        let next_id = next.id;
        queue.insert(vec![next], true);
        let appended = queue.entry(item("return"), 0);
        let appended_id = appended.id;
        queue.insert(vec![appended], false);
        assert_eq!(
            order(&queue),
            [current, next_id, arrival, duplicate, appended_id]
        );
        queue.remove(duplicate);
        queue.toggle_shuffle();
        assert_eq!(order(&queue), [arrival, current, next_id, appended_id]);
        assert_eq!(queue.current, Some(current));
        assert_eq!(queue.previous_id(), Some(arrival));
        assert_eq!(queue.next_id(), Some(next_id));
    }

    #[test]
    fn repeat_and_transport_at_the_queue_boundaries() {
        let mut empty = Queue::default();
        empty.toggle_shuffle();
        assert!(empty.sorted_order.is_none());
        assert!(!empty.has_next() && !empty.has_previous());

        let mut single = queue(&["arrival"], 0);
        let current = single.current;
        assert_eq!(single.next_id(), None);
        single.toggle_shuffle();
        single.toggle_shuffle();
        single.cycle_repeat();
        assert_eq!(single.next_id(), current);
        single.cycle_repeat();
        assert_eq!(single.next_id(), current);
        assert_eq!(single.previous_id(), None);
        single.cycle_repeat();
        assert_eq!(single.next_id(), None);

        let mut ended = queue(&["arrival", "departure", "return"], 2);
        let [first, previous, last] = order(&ended).try_into().unwrap();
        assert!(!ended.has_next());
        assert_eq!(ended.previous_id(), Some(previous));
        ended.cycle_repeat();
        assert_eq!(ended.next_id(), Some(last));
        ended.cycle_repeat();
        assert_eq!(ended.next_id(), Some(first));
        ended.current = Some(first);
        assert!(!ended.has_previous());
    }

    #[test]
    fn autoplay_off_gates_the_upcoming_video_without_disabling_next() {
        let mut queue = queue(&["arrival", "departure"], 0);
        let next = queue.next_id();
        assert!(queue.has_next());
        assert_eq!(queue.autoplay_next_id(false), None);
        assert_eq!(queue.autoplay_next_id(true), next);
        queue.entries[1].item.kind = ItemKind::Audio;
        assert_eq!(queue.autoplay_next_id(false), next);
    }

    #[test]
    fn a_pending_handoff_keeps_both_occurrences_and_has_no_second_skip() {
        let mut queue = queue(&["arrival", "departure", "return"], 0);
        let [current, pending, last] = order(&queue).try_into().unwrap();
        queue.replacement = Some(pending);
        queue.remove(current);
        queue.remove(pending);
        queue.move_entry(pending, 1);
        assert_eq!(order(&queue), [current, last, pending]);
        assert!(!queue.has_next() && !queue.has_previous());
        assert_eq!(queue.status(pending), Some("Loading"));
        queue.clear();
        assert!(queue.current.is_none() && queue.replacement.is_none());
        queue.adopt(item("arrival"));
        assert!(queue.current.unwrap() > last);
    }
}
