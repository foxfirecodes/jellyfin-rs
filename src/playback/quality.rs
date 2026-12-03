use super::{Active, Playback};
#[cfg(target_os = "android")]
use super::{Journal, journal};
#[cfg(not(target_os = "android"))]
use crate::platform::PlayerPreferences;
use crate::{
    jellyfin::{
        Client, PlayMethod, PlaybackOptions, PlaybackPosition, Quality, Stream, StreamRequest,
    },
    job::Job,
    platform::{Host, Player, PlayerStatus},
};
use eframe::egui;
use std::time::{Duration, Instant};

pub(super) enum QualityChange {
    Negotiating {
        quality: Quality,
        choices: PlaybackOptions,
        offer: Job<Stream>,
    },
    Loading {
        candidate: Option<(Quality, Stream)>,
        position: PlaybackPosition,
        since: Instant,
    },
}

impl QualityChange {
    pub(super) fn position(&self) -> Option<PlaybackPosition> {
        match self {
            Self::Negotiating { .. } => None,
            Self::Loading { position, .. } => Some(*position),
        }
    }
}

impl Playback {
    pub fn change_quality(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        quality: Quality,
        #[cfg(target_os = "android")] (key, audio, subtitle): (i64, i64, i64),
    ) {
        let Self::Active(active) = self else { return };
        if !active.started
            || active.sync
            || active.replacing()
            || active.stop_position.is_some()
            || !active.stream.quality_options.contains(&quality)
        {
            return;
        }
        #[cfg(target_os = "android")]
        if active.player.checkpoint_key() != key {
            return;
        }
        if active.reporter.handoff_pending() {
            #[cfg(target_os = "android")]
            active
                .player
                .set_quality(&active.stream, active.quality, true);
            return;
        }
        #[cfg(not(target_os = "android"))]
        {
            active.quality_notice = None;
        }
        if active.quality == quality {
            active.change = None;
            #[cfg(target_os = "android")]
            active
                .player
                .set_quality(&active.stream, active.quality, true);
            return;
        }
        #[cfg(not(target_os = "android"))]
        let (audio, subtitle) = active.player.quality_tracks(&active.stream);
        #[cfg(target_os = "android")]
        let (audio, subtitle) = (
            usize::try_from(audio)
                .ok()
                .and_then(|ordinal| active.stream.tracks.audio(ordinal)),
            match subtitle {
                -1 => Some(-1),
                sidecar if sidecar < -1 => i32::try_from(-2 - sidecar).ok(),
                ordinal => active.stream.tracks.subtitle(ordinal as usize),
            },
        );
        let choices = PlaybackOptions {
            source: Some(active.stream.source.media_source_id.clone()),
            audio,
            subtitle,
        };
        let mut item = active.item.clone();
        item.playback_options = choices.clone();
        let (client, position) = (client.clone(), active.position.millis);
        #[cfg(target_os = "android")]
        let host = active.player.host();
        let offer = Job::start(ctx, move || {
            #[cfg(target_os = "android")]
            let profile = host.media3_profile()?;
            client.stream(
                &item,
                position,
                StreamRequest {
                    quality: Some(quality),
                    quality_change: true,
                    ..Default::default()
                },
                #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
                Host::native_video_requested(),
                #[cfg(target_os = "android")]
                profile,
            )
        });
        active.change = Some(QualityChange::Negotiating {
            quality,
            choices,
            offer,
        });
    }
}

impl Active {
    pub(super) fn replacing(&self) -> bool {
        matches!(self.change, Some(QualityChange::Loading { .. }))
    }

    fn quality_failed(&mut self, _host: &Host, error: &anyhow::Error) {
        let message = format!("Could not change quality. {error:#}");
        #[cfg(not(target_os = "android"))]
        {
            self.quality_notice = Some((Instant::now(), message));
        }
        #[cfg(target_os = "android")]
        {
            _host.show_sync_notice(&message);
        }
    }

    pub(super) fn poll_quality(
        &mut self,
        _ctx: &egui::Context,
        _client: &Client,
        host: &Host,
        status: &PlayerStatus,
        #[cfg(not(target_os = "android"))] preferences: PlayerPreferences,
        #[cfg(target_os = "android")] journal: Option<&Journal>,
    ) -> bool {
        let Some(change) = &mut self.change else {
            return false;
        };
        let replace = |player: &mut Player, stream: &Stream, position| {
            #[cfg(target_os = "android")]
            return player.replace(stream, position);
            #[cfg(not(target_os = "android"))]
            player.replace(_ctx, host, stream, position, preferences)
        };
        match change {
            QualityChange::Negotiating { offer, .. } => {
                let PlayerStatus::Playing { position, .. } = status else {
                    return false;
                };
                let Some(result) = offer.take() else {
                    return false;
                };
                let Some(QualityChange::Negotiating {
                    quality, choices, ..
                }) = self.change.take()
                else {
                    unreachable!()
                };
                let stream = match result {
                    Ok(stream) => stream,
                    Err(error) => {
                        #[cfg(target_os = "android")]
                        self.player.set_quality(&self.stream, self.quality, true);
                        self.quality_failed(host, &error);
                        return false;
                    }
                };
                if stream.source.method == PlayMethod::DirectPlay
                    && self.stream.source.method == PlayMethod::DirectPlay
                {
                    self.quality = quality;
                    #[cfg(target_os = "android")]
                    self.player.set_quality(&self.stream, quality, true);
                    return false;
                }
                let position = *position;
                #[cfg(target_os = "android")]
                let position = self.player.quality_position(position);
                self.stream.restore_tracks(&choices);
                #[cfg(target_os = "android")]
                self.reporter.suspend_checkpoint();
                self.position = position;
                let candidate = match replace(&mut self.player, &stream, position) {
                    Ok(()) => Some((quality, stream)),
                    Err(error) => {
                        self.quality_failed(host, &error);
                        let _ = replace(&mut self.player, &self.stream, position);
                        None
                    }
                };
                self.change = Some(QualityChange::Loading {
                    candidate,
                    position,
                    since: Instant::now(),
                });
                true
            }
            QualityChange::Loading {
                candidate,
                position,
                since,
            } => {
                if matches!(
                    status,
                    PlayerStatus::Finished {
                        completed: false,
                        error: None,
                        ..
                    }
                ) {
                    self.can_retry = false;
                    self.stop_position = Some(*position);
                    self.change = None;
                    return false;
                }
                #[cfg(not(target_os = "android"))]
                let frame_ready = self.player.has_video_frame();
                #[cfg(target_os = "android")]
                let frame_ready = true;
                if frame_ready
                    && let PlayerStatus::Playing {
                        position: current,
                        buffering: false,
                    } = status
                    && current.millis.saturating_add(1_500) >= position.millis
                {
                    if let Some((quality, mut stream)) = candidate.take() {
                        stream.source.previous_play_session_id =
                            Some(self.stream.source.play_session_id.clone());
                        self.reporter.replace(
                            &stream,
                            self.stream.encoding.take(),
                            *current,
                            #[cfg(target_os = "android")]
                            journal.and_then(|journal| {
                                journal::Capture::new(journal, _client, &self.item, &stream)
                            }),
                        );
                        self.stream = stream;
                        self.quality = quality;
                        // Further failures belong to this logical play and must not Start it again.
                        self.can_retry = false;
                        self.last_progress = Instant::now();
                        self.position = *current;
                    }
                    #[cfg(target_os = "android")]
                    {
                        self.reporter.resume_checkpoint();
                        self.player.set_quality(&self.stream, self.quality, true);
                    }
                    self.change = None;
                    return false;
                }
                let error = match status {
                    PlayerStatus::Finished { error, .. } => Some(
                        error
                            .as_deref()
                            .unwrap_or("The player ended before the stream was ready"),
                    ),
                    _ if since.elapsed() >= Duration::from_secs(35) => {
                        Some("The stream took too long to open")
                    }
                    _ => None,
                };
                let Some(error) = error else { return true };
                let position = *position;
                if candidate.is_some() {
                    let restored = replace(&mut self.player, &self.stream, position);
                    self.quality_failed(host, &anyhow::anyhow!("{error}"));
                    if restored.is_ok() {
                        self.change = Some(QualityChange::Loading {
                            candidate: None,
                            position,
                            since: Instant::now(),
                        });
                        return true;
                    }
                }
                self.can_retry = false;
                self.stop_position = Some(position);
                self.player.stop();
                self.change = None;
                true
            }
        }
    }
}
