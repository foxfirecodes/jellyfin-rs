use super::{CatalogState, LibraryRoot, METADATA_WORKERS, SubtitleFormat, container};
use crate::report;
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, task::JoinHandle, time::Instant};

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[derive(Default)]
pub(super) struct LibraryMonitor {
    watcher: Mutex<Option<RecommendedWatcher>>,
    changes: Arc<Changes>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Changes {
    roots: Mutex<BTreeMap<PathBuf, WatchedRoot>>,
    wake: Notify,
}

struct WatchedRoot {
    library: String,
    changed: Option<Instant>,
}

impl LibraryMonitor {
    pub(super) fn start(&self, owner: &Arc<CatalogState>, settle: Duration) {
        let changes = self.changes.clone();
        let watcher = RecommendedWatcher::new(
            move |event| changes.record(event),
            Config::default().with_follow_symlinks(false),
        );
        match watcher {
            Ok(watcher) => {
                *self.watcher.lock().expect("library watcher") = Some(watcher);
                *self.worker.lock().expect("library monitor worker") = Some(tokio::spawn(
                    self.changes.clone().run(owner.clone(), settle),
                ));
            }
            Err(error) => report::warn(
                format_args!(
                    "Could not start library monitoring; scheduled and manual scans are available"
                ),
                format_args!("{error:#}"),
            ),
        }
    }

    pub(super) fn set_library(&self, id: &str, locations: &[LibraryRoot]) {
        let mut watcher = self.watcher.lock().expect("library watcher");
        let Some(watcher) = watcher.as_mut() else {
            return;
        };
        let mut roots = self.changes.roots.lock().expect("watched roots");
        let removed: Vec<_> = roots
            .iter()
            .filter_map(|(path, watched)| {
                (watched.library == id && !locations.iter().any(|root| &root.path == path))
                    .then(|| path.clone())
            })
            .collect();
        for path in &removed {
            roots.remove(path);
        }
        let added: Vec<_> = locations
            .iter()
            .filter(|root| !roots.contains_key(&root.path))
            .collect();
        drop(roots);

        for path in removed {
            let _ = watcher.unwatch(&path);
        }
        for root in added {
            let result = root.verify().and_then(|_| {
                self.changes.roots.lock().expect("watched roots").insert(
                    root.path.clone(),
                    WatchedRoot {
                        library: id.to_owned(),
                        changed: None,
                    },
                );
                Ok(watcher.watch(&root.path, RecursiveMode::Recursive)?)
            });
            if let Err(error) = result {
                self.changes
                    .roots
                    .lock()
                    .expect("watched roots")
                    .remove(&root.path);
                let _ = watcher.unwatch(&root.path);
                report::warn(
                    format_args!("Could not watch library folder library_id={id}"),
                    format_args!("{}: {error:#}", root.path.display()),
                );
            }
        }
    }

    pub(super) async fn drain(&self) {
        let worker = self.worker.lock().expect("library monitor worker").take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
        self.watcher.lock().expect("library watcher").take();
    }
}

impl Changes {
    fn record(&self, event: notify::Result<Event>) {
        let (all, paths) = match event {
            Ok(event) if event.need_rescan() => (true, Vec::new()),
            Ok(event) => (
                false,
                event
                    .paths
                    .into_iter()
                    .filter(|path| affects_catalogue(event.kind, path))
                    .collect(),
            ),
            Err(error) => {
                report::warn(
                    format_args!("Library watcher reported a filesystem error"),
                    format_args!("{error:#}"),
                );
                (error.paths.is_empty(), error.paths)
            }
        };
        if !all && paths.is_empty() {
            return;
        }
        let mut roots = self.roots.lock().expect("watched roots");
        let now = Instant::now();
        if all {
            for root in roots.values_mut() {
                root.changed = Some(now);
            }
        } else {
            for path in paths {
                for parent in path.ancestors() {
                    if let Some(root) = roots.get_mut(parent) {
                        root.changed = Some(now);
                        break;
                    }
                }
            }
        }
        self.wake.notify_one();
    }

    async fn run(self: Arc<Self>, owner: Arc<CatalogState>, settle: Duration) {
        loop {
            let next = deadlines(&self.roots.lock().expect("watched roots"), settle)
                .into_values()
                .min();
            let elapsed = async {
                match next {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                _ = owner.shutdown.cancelled() => break,
                _ = elapsed => {},
                _ = self.wake.notified() => continue,
            }

            // A full scan or item refresh can occupy the gate through the quiet window.
            // Consume dirt only once we can start, using the newest event and root registrations.
            let Ok(_slots) = owner.refreshes.acquire_many(METADATA_WORKERS).await else {
                break;
            };
            if owner.shutdown.is_cancelled() {
                break;
            }
            let Some(id) = self.take_ready(settle) else {
                continue;
            };
            let previous = owner.snapshot();
            let before = owner.provider_requests();
            eprintln!("INFO Library monitor refresh started library_id={id}");
            match owner
                .refresh_library(previous, &id, owner.automatic_lookup())
                .await
            {
                Ok(()) => eprintln!(
                    "INFO Library monitor refresh finished library_id={id} provider_requests={}",
                    owner.provider_requests().saturating_sub(before)
                ),
                Err(error) if !owner.shutdown.is_cancelled() => report::warn(
                    format_args!("Library monitor refresh failed library_id={id}"),
                    format_args!("{error:#}"),
                ),
                Err(_) => eprintln!("INFO Library monitor refresh cancelled library_id={id}"),
            }
        }
    }

    fn take_ready(&self, settle: Duration) -> Option<String> {
        let mut roots = self.roots.lock().expect("watched roots");
        let (id, deadline) = deadlines(&roots, settle)
            .into_iter()
            .min_by_key(|(_, time)| *time)?;
        if deadline > Instant::now() {
            return None;
        }
        for root in roots.values_mut().filter(|root| root.library == id) {
            root.changed = None;
        }
        Some(id)
    }
}

fn deadlines(
    roots: &BTreeMap<PathBuf, WatchedRoot>,
    settle: Duration,
) -> BTreeMap<String, Instant> {
    let mut deadlines = BTreeMap::new();
    for root in roots.values() {
        if let Some(changed) = root.changed {
            let deadline = deadlines
                .entry(root.library.clone())
                .or_insert(changed + settle);
            *deadline = (*deadline).max(changed + settle);
        }
    }
    deadlines
}

fn affects_catalogue(kind: EventKind, path: &Path) -> bool {
    match kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write))
        | EventKind::Create(CreateKind::File)
        | EventKind::Remove(RemoveKind::File)
        | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => {
            container(path).is_some()
                || super::segments::is_sidecar(path)
                || path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        let ext = ext.to_ascii_lowercase();
                        matches!(ext.as_str(), "nfo" | "jpg" | "jpeg" | "png" | "webp")
                            || SubtitleFormat::from_extension(&ext).is_some()
                    })
        }
        EventKind::Access(_) | EventKind::Other => false,
        // Directory and rename events can introduce or remove whole subtrees. Some
        // backends cannot report whether a disappeared path was a directory.
        _ => true,
    }
}
