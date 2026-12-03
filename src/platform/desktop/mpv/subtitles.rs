use super::{Command, MPV_FORMAT_INT64, Mpv, Track};
use crate::{jellyfin::TextSubtitles, job::Job};
use anyhow::{Context, Result, anyhow, ensure};
use eframe::egui;
use std::{ffi::CString, io::Read, time::Duration};

const MAX_SUBTITLE_BYTES: usize = 2 * 1024 * 1024;

pub(super) struct Sidecars {
    source: TextSubtitles,
    requested: Option<i64>,
    pending: Option<(i64, Job<CString>)>,
    loaded: Option<(i64, i64)>,
}

impl Sidecars {
    pub(super) fn new(source: TextSubtitles) -> Self {
        Self {
            requested: source.selected,
            source,
            pending: None,
            loaded: None,
        }
    }

    pub(super) fn wants_sidecar(&self) -> bool {
        self.requested.is_some()
    }

    pub(super) fn tracks(&self) -> impl ExactSizeIterator<Item = Track> + '_ {
        self.source.tracks.iter().map(|track| Track {
            id: track.id,
            label: track.label.clone(),
        })
    }

    pub(super) fn select(&mut self, id: Option<i64>, mpv: &Mpv) -> Result<()> {
        self.requested = id.filter(|id| self.source.tracks.iter().any(|track| track.id == *id));
        if let Some(id) = self.requested {
            if let Some((_, mpv_id)) = self.loaded.filter(|(track, _)| *track == id) {
                self.requested = None;
                mpv.apply(Command::Subtitle(Some(mpv_id)))?;
            }
        } else {
            mpv.apply(Command::Subtitle(id.filter(|id| *id >= 0)))?;
        }
        Ok(())
    }

    pub(super) fn poll(&mut self, mpv: &Mpv, ctx: &egui::Context) {
        if let Some((id, job)) = &self.pending
            && let Some(result) = job.take()
        {
            let id = *id;
            self.pending = None;
            // Off or another track can supersede a download without waiting for HTTP.
            if self.requested == Some(id) {
                self.requested = None;
                if let Err(error) = result.and_then(|url| self.attach(id, &url, mpv)) {
                    eprintln!("Could not load subtitles: {error:#}");
                }
            }
        }
        if self.pending.is_none()
            && let Some(track) = self
                .source
                .tracks
                .iter()
                .find(|track| Some(track.id) == self.requested)
        {
            let (id, url, http) = (track.id, track.url.clone(), self.source.http.clone());
            if std::env::var_os("JELLYFIN_SYNCPLAY_TRACE").is_some() {
                eprintln!("Playback requesting an external text subtitle");
            }
            self.pending = Some((
                id,
                Job::start(ctx, move || {
                    let response = http
                        .get(url)
                        .timeout(Duration::from_secs(15))
                        .send()
                        .map_err(reqwest::Error::without_url)?;
                    ensure!(
                        response.status().is_success(),
                        "Jellyfin returned HTTP {}",
                        response.status()
                    );
                    // Give libmpv a bounded local input so network I/O never blocks its player commands.
                    let mut data = b"memory://".to_vec();
                    let prefix = data.len();
                    response
                        .take(MAX_SUBTITLE_BYTES as u64 + 1)
                        .read_to_end(&mut data)
                        .map_err(|_| anyhow!("Could not read the subtitle response"))?;
                    ensure!(
                        (1..=MAX_SUBTITLE_BYTES).contains(&(data.len() - prefix)),
                        "Invalid subtitle size"
                    );
                    CString::new(data).context("Subtitle is not plain text")
                }),
            ));
        }
    }

    fn attach(&mut self, id: i64, memory: &CString, mpv: &Mpv) -> Result<()> {
        mpv.command([c"sub-add", memory.as_c_str(), c"select"])?;
        let mpv_id = mpv
            .property(c"sid", MPV_FORMAT_INT64)
            .context("Subtitle track was not selected")?;
        if std::env::var_os("JELLYFIN_SYNCPLAY_TRACE").is_some() {
            eprintln!("Playback added external text subtitle as track {mpv_id}");
        }
        if let Some((_, previous)) = self.loaded.replace((id, mpv_id))
            && previous != mpv_id
        {
            mpv.command([c"sub-remove", &CString::new(previous.to_string())?])?;
        }
        Ok(())
    }

    pub(super) fn selected(&self, mpv: &Mpv) -> Option<i64> {
        let sid = mpv.property(c"sid", MPV_FORMAT_INT64)?;
        Some(
            self.loaded
                .filter(|(_, mpv_id)| *mpv_id == sid)
                .map_or(sid, |(id, _)| id),
        )
    }
}
