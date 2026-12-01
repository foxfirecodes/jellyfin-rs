use super::{Catalog, Item};
use crate::store::LibraryAccess;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::broadcast, time::Instant};
use tokio_util::sync::CancellationToken;

const CHANGE_WINDOW: Duration = Duration::from_secs(30);
const BATCH_LIMIT: usize = 2000;

#[derive(Default)]
pub struct LibraryChange {
    pub items_added: BTreeSet<String>,
    pub items_removed: BTreeSet<String>,
    pub items_updated: BTreeSet<String>,
    pub folders_added_to: BTreeSet<String>,
    pub folders_removed_from: BTreeSet<String>,
}

#[derive(Default)]
pub struct LibraryBatch(BTreeMap<String, LibraryChange>);

pub(super) enum Published<'a> {
    Added(&'a Item),
    Removed(&'a Item),
    Updated(&'a Item),
}

pub(super) struct LibraryNotifications {
    batches: broadcast::Sender<Arc<LibraryBatch>>,
    pending: Mutex<Option<Pending>>,
}

struct Pending {
    changes: LibraryBatch,
    timer: CancellationToken,
}

impl LibraryNotifications {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            batches: broadcast::channel(16).0,
            pending: Mutex::new(None),
        })
    }

    pub(super) fn subscribe(&self) -> broadcast::Receiver<Arc<LibraryBatch>> {
        self.batches.subscribe()
    }

    pub(super) fn record<'a>(
        self: &Arc<Self>,
        catalog: &Catalog,
        changes: impl IntoIterator<Item = Published<'a>>,
    ) {
        let mut pending = self.pending.lock().expect("pending library changes");
        for change in changes {
            let batch = pending.get_or_insert_with(|| self.start_batch());
            let item = match change {
                Published::Added(item) | Published::Removed(item) | Published::Updated(item) => {
                    item
                }
            };
            // A removal carries its former root even after that item leaves the catalogue.
            let root = &catalog.library_of(item).id;
            batch
                .changes
                .0
                .entry(root.clone())
                .or_default()
                .record(change);
            if batch
                .changes
                .0
                .values()
                .map(LibraryChange::len)
                .sum::<usize>()
                >= BATCH_LIMIT
            {
                self.flush(&mut pending);
            }
        }
    }

    fn start_batch(self: &Arc<Self>) -> Pending {
        let timer = CancellationToken::new();
        let deadline = Instant::now() + CHANGE_WINDOW;
        let owner = self.clone();
        let cancel = timer.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = tokio::time::sleep_until(deadline) => {
                    let mut pending = owner.pending.lock().expect("pending library changes");
                    // A full batch may already have flushed while the timer waited for the lock.
                    if !cancel.is_cancelled() {
                        owner.flush(&mut pending);
                    }
                }
            }
        });
        Pending {
            changes: LibraryBatch::default(),
            timer,
        }
    }

    fn flush(&self, pending: &mut Option<Pending>) {
        if let Some(Pending { changes, timer }) = pending.take() {
            timer.cancel();
            let _ = self.batches.send(Arc::new(changes));
        }
    }
}

impl LibraryBatch {
    pub fn visible_to(&self, access: &LibraryAccess) -> Option<LibraryChange> {
        let mut visible = LibraryChange::default();
        for (id, group) in &self.0 {
            if access.allows(id) {
                visible
                    .items_added
                    .extend(group.items_added.iter().cloned());
                visible
                    .items_removed
                    .extend(group.items_removed.iter().cloned());
                visible
                    .items_updated
                    .extend(group.items_updated.iter().cloned());
                visible
                    .folders_added_to
                    .extend(group.folders_added_to.iter().cloned());
                visible
                    .folders_removed_from
                    .extend(group.folders_removed_from.iter().cloned());
            }
        }
        visible
            .items_updated
            .retain(|id| !visible.items_added.contains(id));
        (visible.len() > 0).then_some(visible)
    }
}

impl LibraryChange {
    fn record(&mut self, change: Published<'_>) {
        let (item, ids, folders) = match change {
            Published::Added(item) => (item, &mut self.items_added, &mut self.folders_added_to),
            Published::Removed(item) => (
                item,
                &mut self.items_removed,
                &mut self.folders_removed_from,
            ),
            Published::Updated(item) => {
                self.items_updated.insert(item.id.clone());
                return;
            }
        };
        ids.insert(item.id.clone());
        folders.extend(item.parent_id.iter().cloned());
    }

    fn len(&self) -> usize {
        self.items_added.len() + self.items_removed.len() + self.items_updated.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_item_stays_scoped_to_its_former_library() {
        let movies = LibraryChange {
            items_removed: BTreeSet::from(["retired-movie".into()]),
            folders_removed_from: BTreeSet::from(["movie-folder".into()]),
            ..LibraryChange::default()
        };
        let shows_only = LibraryAccess::Only(BTreeSet::from(["shows".into()]));
        let mut batch = LibraryBatch(BTreeMap::from([("movies".into(), movies)]));
        assert!(batch.visible_to(&shows_only).is_none());

        batch.0.insert(
            "shows".into(),
            LibraryChange {
                items_added: BTreeSet::from(["new-episode".into()]),
                ..LibraryChange::default()
            },
        );
        let visible = batch.visible_to(&shows_only).unwrap();
        assert_eq!(visible.items_added, BTreeSet::from(["new-episode".into()]));
        assert!(visible.items_removed.is_empty());
        assert!(visible.folders_removed_from.is_empty());
    }
}
