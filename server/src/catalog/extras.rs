use super::{
    Catalog, CatalogState, Item, Kind, LibraryRoot, Nfo, Remux, ScanProgress, container, stable_id,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtraType {
    Trailer,
    BehindTheScenes,
    DeletedScene,
    Interview,
    Scene,
    Sample,
    Short,
    Featurette,
    Clip,
    Unknown,
}

fn grouped(path: &Path) -> Option<ExtraType> {
    Some(
        match path.file_name()?.to_str()?.to_ascii_lowercase().as_str() {
            "trailers" => ExtraType::Trailer,
            "behind the scenes" => ExtraType::BehindTheScenes,
            "deleted scenes" => ExtraType::DeletedScene,
            "interviews" => ExtraType::Interview,
            "scenes" => ExtraType::Scene,
            "samples" | "sample" => ExtraType::Sample,
            "shorts" => ExtraType::Short,
            "featurettes" => ExtraType::Featurette,
            "clips" => ExtraType::Clip,
            "extras" | "extra" | "other" => ExtraType::Unknown,
            _ => return None,
        },
    )
}

pub(super) fn reserved_directory(path: &Path) -> bool {
    grouped(path).is_some()
        || path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("backdrops") || name.eq_ignore_ascii_case("theme-music")
            })
}

pub(super) fn named(path: &Path) -> Option<ExtraType> {
    let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
    if stem == "trailer"
        || ["-trailer", ".trailer", "_trailer", "- trailer"]
            .iter()
            .any(|suffix| stem.ends_with(suffix))
    {
        return Some(ExtraType::Trailer);
    }
    if stem == "sample"
        || ["-sample", ".sample", "_sample", "- sample"]
            .iter()
            .any(|suffix| stem.ends_with(suffix))
    {
        return Some(ExtraType::Sample);
    }
    [
        ("-featurette", ExtraType::Featurette),
        ("-behindthescenes", ExtraType::BehindTheScenes),
        ("-deleted", ExtraType::DeletedScene),
        ("-deletedscene", ExtraType::DeletedScene),
        ("-interview", ExtraType::Interview),
        ("-scene", ExtraType::Scene),
        ("-clip", ExtraType::Clip),
        ("-short", ExtraType::Short),
        ("-extra", ExtraType::Unknown),
        ("-other", ExtraType::Unknown),
    ]
    .into_iter()
    .find_map(|(suffix, kind)| stem.ends_with(suffix).then_some(kind))
}

pub(super) fn reserved_path(relative: &Path) -> bool {
    named(relative).is_some() || relative.ancestors().skip(1).any(reserved_directory)
}

fn entries(folder: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
}

fn discover(folder: &Path) -> Vec<(PathBuf, ExtraType)> {
    let mut files = Vec::new();
    for entry in entries(folder) {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir()
            && let Some(kind) = grouped(&path)
        {
            files.extend(entries(&path).filter_map(|entry| {
                entry
                    .file_type()
                    .ok()?
                    .is_file()
                    .then(|| (entry.path(), kind))
            }));
        } else if file_type.is_file()
            && let Some(kind) = named(&path)
        {
            files.push((path, kind));
        }
    }
    files.retain(|(path, _)| container(path).is_some());
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    files
}

pub(super) struct Scan<'a> {
    pub previous: &'a Catalog,
    pub root: &'a LibraryRoot,
    pub library: &'a str,
    pub namespace: &'a str,
    pub cancel: &'a CancellationToken,
    pub owner: &'a CatalogState,
    pub remux: Option<&'a Remux>,
    pub progress: &'a ScanProgress,
}

impl Scan<'_> {
    pub async fn add(&self, catalog: &mut Catalog, parent: &str, folder: &Path) -> Result<()> {
        for (path, extra_type) in discover(folder) {
            anyhow::ensure!(!self.cancel.is_cancelled(), "library scan cancelled");
            self.progress.checked.set(self.progress.checked.get() + 1);
            // Keep the identity tied to this title directory's path, including
            // when the primary media file switches to another version.
            let relative = path.strip_prefix(&self.root.path)?;
            let namespace = format!("{}-extra", self.namespace);
            let id = stable_id(&namespace, relative.as_os_str().as_encoded_bytes());
            let Some(video) = self
                .previous
                .open_video(
                    &path,
                    &id,
                    self.cancel,
                    self.remux,
                    self.owner,
                    self.library,
                    &self.root.path,
                )
                .await
            else {
                continue;
            };
            let Some(name) = path.file_stem() else {
                continue;
            };
            let mut extra = Item::new(
                id,
                Some(parent),
                Kind::Extra(extra_type, video),
                &path,
                &name.to_string_lossy(),
                Nfo::default(),
            );
            extra.media_root = Some(self.root.clone());
            catalog.insert(Arc::new(extra));
            self.progress.ready.set(self.progress.ready.get() + 1);
        }
        Ok(())
    }
}
