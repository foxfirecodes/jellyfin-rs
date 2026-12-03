use super::*;

#[cfg(test)]
mod tests;

const MANAGED_TRACK_LIMIT: usize = 64;

impl CatalogState {
    pub(crate) async fn add_managed_subtitle(
        &self,
        id: &str,
        expected: &Source,
        upload: SubtitleUpload,
    ) -> Result<bool> {
        let _slot = self
            .refreshes
            .acquire()
            .await
            .context("subtitle editing stopped")?;
        let mut current = self.current.write().expect("published catalogue");
        ensure!(!self.shutdown.is_cancelled(), "subtitle editing stopped");
        let Some(item) = current.items.get(id) else {
            return Ok(false);
        };
        let same_file = item.video().is_some_and(|video| {
            video.source.file() == Some(expected)
                && Source::open(&expected.path)
                    .as_ref()
                    .is_ok_and(|source| source == expected)
        });
        if !same_file {
            return Ok(false);
        }
        current.library_root(item).verify()?;
        ensure!(
            item.managed_subtitles.len() < MANAGED_TRACK_LIMIT,
            "too many managed subtitles for this item"
        );

        let directory = self.store.data_directory().join(MANAGED_SUBTITLE_DIR);
        fs::create_dir_all(&directory)?;
        ensure!(
            directory.canonicalize()? == directory,
            "invalid managed subtitle directory"
        );
        let mut temporary = tempfile::Builder::new()
            .prefix("subtitle-")
            .suffix(".srt")
            .tempfile_in(&directory)?;
        temporary.write_all(&upload.bytes)?;
        temporary.as_file().sync_all()?;
        let index = item.next_managed_subtitle.max(MANAGED_SUBTITLE_START);
        let mut next = item.as_ref().clone();
        next.next_managed_subtitle = index.checked_add(1).context("subtitle index exhausted")?;
        next.managed_subtitles
            .push(ManagedSubtitle::open(index, temporary.path(), &upload)?);

        let (file, path) = temporary.keep()?;
        drop(file);
        if let Err(error) = self.publish_subtitles(&mut current, next) {
            let _ = fs::remove_file(path);
            return Err(error);
        }
        Ok(true)
    }

    pub(crate) async fn remove_managed_subtitle(&self, id: &str, index: i32) -> Result<bool> {
        let _slot = self
            .refreshes
            .acquire()
            .await
            .context("subtitle editing stopped")?;
        let mut current = self.current.write().expect("published catalogue");
        ensure!(!self.shutdown.is_cancelled(), "subtitle editing stopped");
        let Some(item) = current.items.get(id) else {
            return Ok(false);
        };
        let Some(ordinal) = item
            .managed_subtitles
            .iter()
            .position(|track| track.index == index)
        else {
            return Ok(false);
        };
        current.library_root(item).verify()?;
        let mut next = item.as_ref().clone();
        let removed = next.managed_subtitles.remove(ordinal);
        let name = removed.filename().context("invalid managed subtitle")?;
        let directory = self.store.data_directory().join(MANAGED_SUBTITLE_DIR);
        if directory.try_exists()? {
            ensure!(
                directory.canonicalize()? == directory,
                "invalid managed subtitle directory"
            );
        }
        self.publish_subtitles(&mut current, next)?;
        if let Err(error) = fs::remove_file(directory.join(name))
            && error.kind() != std::io::ErrorKind::NotFound
        {
            report::warn(
                format_args!("Could not remove managed subtitle item={id}"),
                format_args!("{error:#}"),
            );
        }
        Ok(true)
    }

    fn publish_subtitles(&self, current: &mut Arc<Catalog>, item: Item) -> Result<()> {
        let library = current.library_of(&item);
        self.store
            .checkpoint_catalogue(&library.id, &[(&item.id, serde_json::to_vec(&item)?)])?;
        let item = Arc::new(item);
        Arc::make_mut(current)
            .items
            .insert(item.id.clone(), item.clone());
        self.changes.record(current, [Published::Updated(&item)]);
        Ok(())
    }
}
