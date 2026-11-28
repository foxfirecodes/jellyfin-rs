use super::PlayerStatus;
use crate::jellyfin::{PlaybackPosition, Stream};
use anyhow::Result;
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, mpsc};

#[cfg(feature = "gstreamer-player")]
mod gst;
#[cfg(feature = "gstreamer-player")]
use gst::play;
#[cfg(not(feature = "gstreamer-player"))]
mod mpv;
#[cfg(not(feature = "gstreamer-player"))]
use mpv::play;

#[derive(Clone)]
pub struct Host;

impl Host {
    pub fn safe_area(&self, _: &eframe::egui::Context) -> eframe::egui::Margin {
        eframe::egui::Margin::ZERO
    }
}

pub struct Player {
    state: Arc<Mutex<State>>,
    frames: FrameSlot,
    commands: mpsc::Sender<Command>,
    preferences: Preferences,
    surface: Option<egui::TextureHandle>,
    #[cfg(not(feature = "gstreamer-player"))]
    size: [usize; 2],
}

type FrameSlot = Arc<Mutex<Option<Arc<egui::ColorImage>>>>;

#[derive(Clone)]
struct State {
    status: PlayerStatus,
    controls: Controls,
}

#[derive(Clone, Default)]
pub struct Controls {
    pub duration_ms: Option<i64>,
    pub seekable: bool,
    pub preferences: Preferences,
    pub audio: Arc<[Track]>,
    pub subtitles: Arc<[Track]>,
    pub audio_id: Option<i64>,
    pub subtitle_id: Option<i64>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub fill: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            volume: 100.0,
            muted: false,
            speed: 1.0,
            fill: false,
        }
    }
}

impl Preferences {
    pub fn for_playback(self, sync: bool) -> Self {
        Self {
            speed: if sync { 1.0 } else { self.speed },
            ..self
        }
    }
}

pub struct Track {
    pub id: i64,
    pub label: String,
}

pub enum Command {
    Stop,
    #[cfg(not(feature = "gstreamer-player"))]
    Resize([usize; 2]),
    Pause(bool),
    Seek(i64),
    Preferences(Preferences),
    SyncRate(f64),
    Audio(i64),
    Subtitle(Option<i64>),
}

impl Player {
    pub fn open(
        ctx: &egui::Context,
        stream: &Stream,
        start_ms: i64,
        paused: bool,
        preferences: Preferences,
    ) -> Result<Self> {
        let state = Arc::new(Mutex::new(State {
            status: PlayerStatus::Loading,
            controls: Controls {
                preferences,
                ..Controls::default()
            },
        }));
        let frames = FrameSlot::default();
        let (commands, receiver) = mpsc::channel();
        let worker_state = state.clone();
        let worker_frames = frames.clone();
        let ctx = ctx.clone();
        let url = stream.url.as_str().to_owned();
        let audio_only = stream.audio_only;
        std::thread::Builder::new()
            .name("playback".into())
            .spawn(move || {
                let mut position = PlaybackPosition {
                    millis: start_ms,
                    paused,
                };
                let result = play(
                    &url,
                    audio_only,
                    &mut position,
                    &worker_state,
                    &worker_frames,
                    receiver,
                    &ctx,
                );
                let (completed, error) = match result {
                    Ok(completed) => (completed, None),
                    Err(error) => (false, Some(format!("{error:#}"))),
                };
                worker_state.lock().unwrap().status = PlayerStatus::Finished {
                    position,
                    completed,
                    error,
                };
                ctx.request_repaint();
            })?;
        Ok(Self {
            state,
            frames,
            commands,
            preferences,
            surface: None,
            #[cfg(not(feature = "gstreamer-player"))]
            size: [0, 0],
        })
    }

    pub fn status(&self) -> PlayerStatus {
        self.state.lock().unwrap().status.clone()
    }

    pub fn controls(&self) -> Controls {
        self.state.lock().unwrap().controls.clone()
    }

    pub fn command(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn set_preferences(&mut self, mut preferences: Preferences, sync: bool) {
        if sync {
            preferences.speed = self.preferences.speed;
        }
        if self.preferences != preferences {
            self.command(Command::Preferences(preferences));
            self.preferences = preferences;
        }
    }

    pub fn set_sync_rate(&mut self, rate: f64) {
        if (self.preferences.speed - rate).abs() > 0.001 {
            self.command(Command::SyncRate(rate));
            self.preferences.speed = rate;
        }
    }

    pub fn sync_control(&self, paused: Option<bool>, position: Option<i64>) {
        if paused == Some(true) {
            self.command(Command::Pause(true));
        }
        if let Some(position) = position {
            self.command(Command::Seek(position));
        }
        if paused == Some(false) {
            self.command(Command::Pause(false));
        }
    }

    pub fn stop(&self) {
        self.command(Command::Stop);
    }

    pub fn paint(&mut self, ui: &egui::Ui, rect: egui::Rect) -> bool {
        #[cfg(not(feature = "gstreamer-player"))]
        {
            let pixels = rect.size() * ui.ctx().pixels_per_point();
            let scale = (1920.0 / pixels.x).min(1080.0 / pixels.y).min(1.0);
            let size = [
                (pixels.x * scale).round() as usize,
                (pixels.y * scale).round() as usize,
            ];
            if size != self.size && size.iter().all(|&dimension| dimension > 0) {
                self.size = size;
                self.command(Command::Resize(size));
            }
        }
        let newest_frame = self.frames.lock().unwrap().take();
        if let Some(frame) = newest_frame {
            let options = egui::TextureOptions::LINEAR;
            if let Some(texture) = &mut self.surface {
                texture.set(frame, options);
            } else {
                self.surface = Some(ui.ctx().load_texture("Video", frame, options));
            }
        }
        if let Some(texture) = &self.surface {
            let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
            #[cfg(feature = "gstreamer-player")]
            let (rect, uv) = {
                let size = texture.size_vec2();
                let fit = rect.width() / size.x;
                let height_fit = rect.height() / size.y;
                if self.preferences.fill {
                    let visible = rect.size() / (size * fit.max(height_fit));
                    (rect, egui::Rect::from_center_size(uv.center(), visible))
                } else {
                    (
                        egui::Rect::from_center_size(rect.center(), size * fit.min(height_fit)),
                        uv,
                    )
                }
            };
            ui.painter()
                .image(texture.id(), rect, uv, egui::Color32::WHITE);
        }
        self.surface.is_some()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}
