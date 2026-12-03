use super::{Artwork, Catalog, Item, Kind, Tmdb, container};
use crate::{
    report,
    store::{CatalogueRows, Store},
};
use anyhow::Result;
use std::{
    collections::BTreeMap,
    path::{Component, Path},
    sync::Arc,
};

pub(super) type SavedLibraries = BTreeMap<String, Vec<Item>>;

pub(super) fn load(store: &Store) -> Result<SavedLibraries> {
    let mut saved = SavedLibraries::new();
    let mut invalid = 0;
    for (library, rows) in store.catalogue()? {
        let mut items = Vec::new();
        for (key, bytes) in rows {
            match serde_json::from_slice::<Item>(&bytes) {
                Ok(item) if key == item.id => items.push(item),
                _ => invalid += 1,
            }
        }
        items.sort_by_key(|item| match item.kind {
            Kind::Library(..) => 0,
            Kind::Movie(_) | Kind::Series => 1,
            Kind::Season(_) => 2,
            Kind::Episode(..) => 3,
            Kind::Extra(..) => 4,
        });
        saved.insert(library, items);
    }
    if invalid != 0 {
        eprintln!("WARN Ignoring {invalid} unreadable catalogue records");
    }
    Ok(saved)
}

pub(super) fn root<'a>(
    items: Option<&'a Vec<Item>>,
    id: &str,
    expected: &Path,
) -> Option<&'a Item> {
    items?.iter().find(|item| {
        item.id == id
            && item.parent_id.is_none()
            && matches!(&item.kind, Kind::Library(_, root) if root.path == expected)
    })
}

impl Catalog {
    pub(super) fn restore_library(
        &mut self,
        root: &Arc<Item>,
        items: Vec<Item>,
        tmdb: Option<&Tmdb>,
        uploaded_art: &Path,
    ) -> usize {
        let mut restored = 0;
        for mut item in items {
            if !matches!(item.kind, Kind::Library(..)) && self.restore_item(root, &item) {
                let path = self
                    .registered_root(root, &item)
                    .expect("restore a registered item")
                    .path
                    .clone();
                let series_cache = super::SeriesMetadata::cache_root(
                    uploaded_art.parent().expect("data directory"),
                );
                validate_artwork(&mut item, &path, tmdb, &series_cache);
                // A data volume can be mounted at a different path during restore.
                item.uploaded_primary
                    .take_if(|art| !art.rebase_uploaded(uploaded_art));
                item.uploaded_backdrop
                    .take_if(|art| !art.rebase_uploaded(uploaded_art));
                let subtitle_directory = uploaded_art
                    .parent()
                    .expect("data directory")
                    .join(super::MANAGED_SUBTITLE_DIR);
                item.managed_subtitles
                    .retain_mut(|track| track.rebase(&subtitle_directory));
                if let Some(video) = item.video()
                    && let Some(file) = video.source.file()
                {
                    item.subtitles
                        .retain(|subtitle| subtitle.belongs_to(&file.path));
                }
                self.insert(Arc::new(item));
                restored += 1;
            }
        }
        restored
    }

    fn restore_item(&self, root: &Item, item: &Item) -> bool {
        let Some(parent) = self.parent(item) else {
            return false;
        };
        if self.items.contains_key(&item.id) || self.library_of(parent).id != root.id {
            return false;
        }
        let Some(location) = self.registered_root(root, item) else {
            return false;
        };
        match (&item.kind, &parent.kind) {
            (Kind::Series, Kind::Library(super::Library::Shows, _))
            | (Kind::Season(_), Kind::Series) => true,
            (Kind::Movie(video), Kind::Library(super::Library::Movies, _))
            | (Kind::Episode(_, video), Kind::Season(_))
            | (Kind::Extra(_, video), Kind::Movie(_) | Kind::Series) => {
                video.source.file().is_some_and(|file| {
                    let visible_path =
                        file.path
                            .strip_prefix(&location.path)
                            .ok()
                            .and_then(|relative| match item.kind {
                                Kind::Movie(_) => Some(!super::extras::reserved_path(relative)),
                                Kind::Episode(..) => Some(!super::extras::reserved_path(
                                    relative
                                        .strip_prefix(relative.components().next()?.as_os_str())
                                        .ok()?,
                                )),
                                Kind::Extra(..) => Some(true),
                                _ => None,
                            });
                    visible_path == Some(true)
                        && inside(&file.path, &location.path)
                        && container(&file.path) == Some(video.container.as_str())
                })
            }
            _ => false,
        }
    }

    pub(super) fn encode_catalogue(&self) -> Result<CatalogueRows> {
        let mut rows = CatalogueRows::new();
        for item in self.items.values() {
            if item
                .video()
                .is_some_and(|video| video.source.file().is_none())
            {
                continue;
            }
            let library = self.library_of(item).id.clone();
            rows.entry(library)
                .or_default()
                .insert(item.id.clone(), serde_json::to_vec(item)?);
        }
        Ok(rows)
    }
}

pub(super) fn validate_artwork(
    item: &mut Item,
    library: &Path,
    tmdb: Option<&Tmdb>,
    series_cache: &Path,
) {
    let local = |art: &Artwork| art.cache_root.is_none() && inside(&art.path, library);
    item.primary.take_if(|art| !local(art));
    item.thumb.take_if(|art| !local(art));
    item.backdrops.retain(local);
    if item.online.external.is_some() || tmdb.is_some() {
        let cached = |art: &Artwork| {
            art.cache_root.as_deref().is_some_and(|cache| {
                (cache == series_cache
                    || tmdb.is_some_and(|provider| cache == provider.cache_root()))
                    && inside(&art.path, cache)
            })
        };
        item.online.primary.take_if(|art| !cached(art));
        item.online.backdrops.retain(cached);
    } else {
        item.online = Default::default();
    }
}

pub(super) fn checkpoint<'a>(
    store: &Store,
    library: &str,
    items: impl IntoIterator<Item = &'a Item>,
) {
    let result = (|| -> Result<()> {
        let rows = items
            .into_iter()
            .map(|item| Ok((item.id.as_str(), serde_json::to_vec(item)?)))
            .collect::<Result<Vec<_>>>()?;
        store.checkpoint_catalogue(library, &rows)
    })();
    if let Err(error) = result {
        report::warn(
            format_args!("Could not checkpoint catalogue library_id={library}"),
            format_args!("{error:#}"),
        );
    }
}

fn inside(path: &Path, root: &Path) -> bool {
    path != root
        && path.starts_with(root)
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
}
