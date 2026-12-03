use crate::{jellyfin::ImageRef, storage};
use ring::digest::{self, SHA256};
use std::{
    fmt::Write,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const IMAGE_LIMIT: usize = 2 * 1024 * 1024;
const HOME_LIMIT: usize = 8 * 1024 * 1024;
const ARTWORK_LIMIT: u64 = 64 * 1024 * 1024;
const ARTWORK_FILES: usize = 256;

pub(crate) struct Cache {
    root: PathBuf,
    image_writes: AtomicUsize,
}

impl Cache {
    pub fn new(root: &Path, account: &str) -> Self {
        let root = root.join("startup-v1").join(account_directory(account));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let _ = fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&root);
        }
        Self {
            root,
            image_writes: AtomicUsize::new(0),
        }
    }

    pub fn load_home<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        let bytes = read(&self.root.join("home.json"), HOME_LIMIT)?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save_home(&self, snapshot: &impl serde::Serialize) -> anyhow::Result<()> {
        let bytes = serde_json::to_vec(snapshot)?;
        if bytes.len() <= HOME_LIMIT {
            storage::write_bytes(&self.root.join("home.json"), &bytes)?;
        }
        Ok(())
    }

    pub fn load_artwork(&self, image: &ImageRef) -> Option<Vec<u8>> {
        read(&self.image_path(image), IMAGE_LIMIT)
    }

    pub fn save_artwork(&self, image: &ImageRef, bytes: &[u8]) {
        if storage::write_bytes(&self.image_path(image), bytes).is_ok()
            && self
                .image_writes
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(16)
        {
            self.prune_artwork();
        }
    }

    fn image_path(&self, image: &ImageRef) -> PathBuf {
        let mut key = digest::Context::new(&SHA256);
        for part in [image.item_id.as_str(), image.kind, image.tag.as_str()] {
            key.update(&(part.len() as u64).to_le_bytes());
            key.update(part.as_bytes());
        }
        self.root
            .join("artwork")
            .join(format!("{}.img", hex(key.finish())))
    }

    fn prune_artwork(&self) {
        let Ok(files) = fs::read_dir(self.root.join("artwork")) else {
            return;
        };
        let mut files: Vec<_> = files
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()? != "img" {
                    return None;
                }
                let metadata = entry.metadata().ok()?;
                Some((metadata.modified().ok()?, metadata.len(), path))
            })
            .collect();
        files.sort_unstable_by_key(|file| std::cmp::Reverse(file.0));
        let mut bytes = 0;
        for (index, (_, size, path)) in files.into_iter().enumerate() {
            bytes += size;
            if index >= ARTWORK_FILES || bytes > ARTWORK_LIMIT {
                let _ = fs::remove_file(path);
            }
        }
    }
}

pub(crate) fn account_directory(account: &str) -> String {
    hex(digest::digest(&SHA256, account.as_bytes()))
}

fn hex(digest: digest::Digest) -> String {
    let mut text = String::with_capacity(digest.as_ref().len() * 2);
    for byte in digest.as_ref() {
        write!(text, "{byte:02x}").expect("writing to a String cannot fail");
    }
    text
}

fn read(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_and_artwork_are_scoped_to_the_server_account_and_image_tag() {
        struct TestDirectory(PathBuf);
        impl Drop for TestDirectory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = TestDirectory(
            std::env::temp_dir().join(format!("jellyfin-cache-{}", uuid::Uuid::new_v4())),
        );
        let local = Cache::new(&root.0, "https://one.example/#user-a");
        let image = ImageRef {
            item_id: "fixture-id".into(),
            kind: "Primary",
            tag: "first".into(),
        };
        local.save_home(&["Signal"]).unwrap();
        local.save_artwork(&image, b"fixture artwork");
        assert_eq!(local.load_home::<Vec<String>>().unwrap(), ["Signal"]);
        assert_eq!(
            local.load_artwork(&image).as_deref(),
            Some(b"fixture artwork".as_slice())
        );
        assert!(
            local
                .load_artwork(&ImageRef {
                    tag: "second".into(),
                    ..image.clone()
                })
                .is_none()
        );
        for account in ["https://one.example/#user-b", "https://two.example/#user-a"] {
            let other = Cache::new(&root.0, account);
            assert!(other.load_home::<Vec<String>>().is_none());
            assert!(other.load_artwork(&image).is_none());
        }
        fs::write(local.root.join("home.json"), "{truncated").unwrap();
        assert!(local.load_home::<Vec<String>>().is_none());
    }
}
