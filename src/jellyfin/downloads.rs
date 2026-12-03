use super::{Client, Item, ItemKind, media3_subtitle_format};
use anyhow::{Context, Result, ensure};
use reqwest::{StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Write, path::Path, sync::Mutex, time::Duration};
use tokio::sync::oneshot;

pub(crate) const VIDEO: &str = "video";
pub(crate) const ARTWORK: &str = "artwork";

#[derive(Clone, Copy, Default)]
pub(crate) struct Progress {
    pub bytes: u64,
    pub total: Option<u64>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Subtitle {
    pub index: i32,
    pub mime: String,
    pub label: String,
    pub language: String,
}

impl Subtitle {
    pub fn filename(&self) -> String {
        format!("subtitle-{}", self.index)
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Downloaded {
    pub item: Item,
    pub subtitles: Vec<Subtitle>,
    pub audio: Option<usize>,
    pub subtitle: Option<i32>,
    pub embedded_subtitle: Option<usize>,
    pub missing_assets: bool,
}

pub(crate) fn supported(item: &Item) -> bool {
    matches!(item.kind, ItemKind::Movie | ItemKind::Episode) && item.can_download == Some(true)
}

impl Client {
    pub(crate) fn download_owner(&self) -> String {
        format!(
            "{}#{}",
            self.account_key(),
            self.server_id.as_deref().unwrap_or("")
        )
    }

    pub(crate) fn download_offline(
        &self,
        id: &str,
        directory: &Path,
        progress: &Mutex<Progress>,
        cancel: oneshot::Receiver<()>,
    ) -> Result<Downloaded> {
        let item = self.item_details(id)?;
        ensure!(same_id(&item.id, id), "Jellyfin returned a different video");
        ensure!(
            supported(&item),
            "This video is no longer available to download"
        );

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancel => anyhow::bail!("Download cancelled"),
                result = self.download_files(&http, item, directory, progress) => result,
            }
        })
    }

    async fn download_files(
        &self,
        http: &reqwest::Client,
        item: Item,
        directory: &Path,
        progress: &Mutex<Progress>,
    ) -> Result<Downloaded> {
        let id = &item.id;
        self.copy_download(
            http,
            self.download_url(id),
            &directory.join(VIDEO),
            None,
            Some(progress),
        )
        .await
        .context("Could not save the original video")?;
        let source = item.media_sources.as_ref().and_then(|sources| {
            sources
                .iter()
                .find(|source| same_id(&source.id, id))
                .or_else(|| sources.first())
        });
        let tracks = source
            .map(|source| source.media_streams.as_slice())
            .filter(|tracks| !tracks.is_empty())
            .or(item.media_streams.as_deref())
            .unwrap_or_default();
        let source_id = source.map_or(id.as_str(), |source| source.id.as_str());
        let audio = source
            .and_then(|source| source.default_audio_stream_index)
            .and_then(|index| {
                tracks
                    .iter()
                    .filter(|track| track.kind == "Audio" && track.is_external != Some(true))
                    .position(|track| track.index == index)
            });
        let subtitle = source.and_then(|source| source.default_subtitle_stream_index);
        let embedded_subtitle = subtitle.and_then(|index| {
            tracks
                .iter()
                .filter(|track| track.kind == "Subtitle" && track.is_external != Some(true))
                .position(|track| track.index == index)
        });
        let mut subtitles = Vec::new();
        let mut missing_assets = false;
        for track in tracks
            .iter()
            .filter(|track| track.kind == "Subtitle" && track.is_external == Some(true))
        {
            let Some((format, mime)) = track.codec.as_deref().and_then(media3_subtitle_format)
            else {
                continue;
            };
            let subtitle = Subtitle {
                index: track.index,
                mime: mime.to_owned(),
                label: track.display_title.clone().unwrap_or_default(),
                language: track.language.clone().unwrap_or_default(),
            };
            let path = directory.join(subtitle.filename());
            let url = self.subtitle_url(id, source_id, track.index, format);
            if self
                .copy_download(http, url, &path, Some(2 * 1024 * 1024), None)
                .await
                .is_ok()
            {
                subtitles.push(subtitle);
            } else {
                let _ = std::fs::remove_file(path);
                missing_assets = true;
            }
        }
        if let Some(image) = item.image(false, false).or_else(|| item.image(true, true)) {
            let mut url = self.url(&["Items", &image.item_id, "Images", image.kind]);
            url.query_pairs_mut()
                .append_pair("tag", &image.tag)
                .append_pair("maxWidth", "480")
                .append_pair("maxHeight", "540")
                .append_pair("format", "Jpg");
            let path = directory.join(ARTWORK);
            if self
                .copy_download(http, url, &path, Some(6 * 1024 * 1024), None)
                .await
                .is_err()
            {
                let _ = std::fs::remove_file(path);
                missing_assets = true;
            }
        }
        Ok(Downloaded {
            item,
            subtitles,
            audio,
            subtitle,
            embedded_subtitle,
            missing_assets,
        })
    }

    async fn copy_download(
        &self,
        http: &reqwest::Client,
        url: Url,
        path: &Path,
        limit: Option<u64>,
        progress: Option<&Mutex<Progress>>,
    ) -> Result<()> {
        let mut response = http
            .get(url)
            .header(header::AUTHORIZATION, &self.authorization)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status() == StatusCode::OK,
            "Jellyfin returned HTTP {}",
            response.status()
        );
        let total = response.content_length();
        ensure!(
            !matches!((limit, total), (Some(limit), Some(total)) if total > limit),
            "Asset is too large"
        );
        let mut file = File::create_new(path)?;
        let mut bytes = 0;
        if let Some(progress) = progress {
            *progress.lock().unwrap() = Progress { bytes, total };
        }
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            bytes += chunk.len() as u64;
            ensure!(
                limit.is_none_or(|limit| bytes <= limit),
                "Asset is too large"
            );
            file.write_all(&chunk)?;
            if let Some(progress) = progress {
                progress.lock().unwrap().bytes = bytes;
            }
        }
        ensure!(
            bytes != 0 && total.is_none_or(|total| total == bytes),
            "Download ended before the file was complete"
        );
        Ok(())
    }
}

fn same_id(left: &str, right: &str) -> bool {
    left.replace('-', "")
        .eq_ignore_ascii_case(&right.replace('-', ""))
}
