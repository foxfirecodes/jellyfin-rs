use super::PlayerStatus;
use crate::jellyfin::{PlaybackDetails, PlaybackPosition, Stream};
use anyhow::Result;
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, mpsc};

#[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
mod gst;
#[cfg(target_os = "linux")]
pub(crate) mod mpris;
mod mpv;
#[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
mod wayland;

pub struct Host {
    #[cfg(target_os = "linux")]
    pub(crate) media_keys: mpris::MediaKeys,
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    wayland: Option<Arc<wayland::Target>>,
}

impl Host {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Result<Self> {
        Ok(Self {
            #[cfg(target_os = "linux")]
            media_keys: mpris::MediaKeys::new(&_cc.egui_ctx),
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            wayland: Self::native_video_requested()
                .then(|| wayland::Target::new(_cc).map(Arc::new))
                .transpose()?,
        })
    }

    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    pub(crate) fn native_video_requested() -> bool {
        ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|key| std::env::var(key).is_ok_and(|value| !value.is_empty()))
    }

    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    pub fn native_video(&self) -> bool {
        self.wayland.is_some()
    }

    pub fn safe_area(&self, _: &eframe::egui::Context) -> eframe::egui::Margin {
        eframe::egui::Margin::ZERO
    }
}

pub struct Player {
    state: Arc<Mutex<State>>,
    pub details: PlaybackDetails,
    frames: FrameSlot,
    commands: mpsc::Sender<Command>,
    preferences: Preferences,
    surface: Option<egui::TextureHandle>,
    size: [usize; 2],
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    native_worker: Option<std::thread::JoinHandle<()>>,
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    subtitle_textures: Option<wayland::subtitle_images::Textures>,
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
    pub details: Arc<[(&'static str, String)]>,
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    caption: Option<wayland::subtitles::Caption>,
}

impl Controls {
    pub fn with_preferences(preferences: Preferences) -> Self {
        Self {
            preferences,
            ..Self::default()
        }
    }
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

#[derive(Clone)]
pub struct Track {
    pub id: i64,
    pub label: String,
}

pub enum Command {
    Stop,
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
        _host: &Host,
        stream: &Stream,
        start_ms: i64,
        paused: bool,
        preferences: Preferences,
    ) -> Result<Self> {
        let state = Arc::new(Mutex::new(State {
            status: PlayerStatus::Loading,
            controls: Controls::with_preferences(preferences),
        }));
        let frames = FrameSlot::default();
        let (commands, receiver) = mpsc::channel();
        let worker_state = state.clone();
        let worker_frames = frames.clone();
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        let output = _host.wayland.as_ref().map(|target| gst::Output {
            target: (!stream.audio_only).then(|| target.clone()),
            size: wayland::size(ctx, ctx.screen_rect().size()),
            subtitles: stream.wayland_subtitles.clone(),
            audio: stream.initial_audio,
        });
        #[cfg(not(all(target_os = "linux", feature = "gstreamer-player")))]
        let output: Option<()> = None;
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        let native = output
            .as_ref()
            .is_some_and(|output| output.target.is_some());
        let ctx = ctx.clone();
        let url = stream.url.as_str().to_owned();
        let audio_only = stream.audio_only;
        let mpv_options = mpv::Options {
            audio_only,
            subtitles_off: stream.subtitles_off,
            subtitles: stream.text_subtitles.clone(),
            audio: stream.initial_audio,
            subtitle: stream.initial_subtitle,
        };
        let _worker = std::thread::Builder::new()
            .name("playback".into())
            .spawn(move || {
                let mut position = PlaybackPosition {
                    millis: start_ms,
                    paused,
                };
                let result = match output {
                    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
                    Some(output) => gst::play(
                        &url,
                        audio_only,
                        &mut position,
                        &worker_state,
                        output,
                        receiver,
                        &ctx,
                    ),
                    _ => mpv::play(
                        &url,
                        mpv_options,
                        &mut position,
                        &worker_state,
                        &worker_frames,
                        receiver,
                        &ctx,
                    ),
                };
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
            details: stream.details.clone(),
            frames,
            commands,
            preferences,
            surface: None,
            size: [0, 0],
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            native_worker: native.then_some(_worker),
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            subtitle_textures: None,
        })
    }

    pub fn status(&self) -> PlayerStatus {
        self.state.lock().unwrap().status.clone()
    }

    pub fn has_video_frame(&self) -> bool {
        self.native_video() || self.surface.is_some() || self.frames.lock().unwrap().is_some()
    }

    pub fn controls(&self) -> Controls {
        self.state.lock().unwrap().controls.clone()
    }

    pub fn quality_tracks(&self, stream: &Stream) -> (Option<i32>, Option<i32>) {
        let controls = self.controls();
        let audio = controls
            .audio
            .iter()
            .position(|track| Some(track.id) == controls.audio_id)
            .and_then(|ordinal| stream.tracks.audio(ordinal));
        let subtitle = match controls.subtitle_id {
            None => Some(-1),
            Some(id) if id < 0 => i32::try_from(-1 - id).ok(),
            Some(id) => {
                let ordinal = if self.native_video() { id } else { id - 1 };
                usize::try_from(ordinal)
                    .ok()
                    .and_then(|ordinal| stream.tracks.subtitle(ordinal))
            }
        };
        (audio, subtitle)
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

    pub fn replace(
        &mut self,
        ctx: &egui::Context,
        host: &Host,
        stream: &Stream,
        position: PlaybackPosition,
        preferences: Preferences,
    ) -> Result<()> {
        self.stop();
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        if let Some(worker) = self.native_worker.take() {
            let _ = worker.join();
        }
        *self = Self::open(
            ctx,
            host,
            stream,
            position.millis,
            position.paused,
            preferences,
        )?;
        Ok(())
    }

    pub fn native_video(&self) -> bool {
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        return self.native_worker.is_some();
        #[cfg(not(all(target_os = "linux", feature = "gstreamer-player")))]
        false
    }

    pub fn paint(&mut self, ui: &egui::Ui, rect: egui::Rect) -> bool {
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        if self.native_video() {
            let size = wayland::size(ui.ctx(), rect.size());
            if size != self.size {
                self.size = size;
                self.command(Command::Resize(size));
            }
            let state = self.state.lock().unwrap();
            let caption = state.controls.caption.clone();
            let has_frame = matches!(state.status, PlayerStatus::Playing { .. });
            drop(state);
            if !has_frame {
                // The overlay is transparent so the native video surface can show through.
                // Cover it while GStreamer waits for its first sample.
                ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
                return false;
            }
            match caption {
                Some(wayland::subtitles::Caption::Image(frame)) => {
                    wayland::subtitle_images::Textures::paint(
                        &mut self.subtitle_textures,
                        ui,
                        rect,
                        frame,
                    );
                }
                Some(wayland::subtitles::Caption::Text(text)) => {
                    self.subtitle_textures = None;
                    wayland::subtitles::paint(ui, rect, &text);
                }
                None => self.subtitle_textures = None,
            }
            return true;
        }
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
            ui.painter()
                .image(texture.id(), rect, uv, egui::Color32::WHITE);
        }
        self.surface.is_some()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
        #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
        if let Some(worker) = self.native_worker.take() {
            // GStreamer must release its subsurfaces before eframe closes the display.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_only_frame_of_a_paused_replacement_stays_ready_after_paint() {
        let preferences = Preferences::default();
        let (commands, _receiver) = mpsc::channel();
        let mut player = Player {
            state: Arc::new(Mutex::new(State {
                status: PlayerStatus::Loading,
                controls: Controls::with_preferences(preferences),
            })),
            details: Vec::new(),
            frames: FrameSlot::default(),
            commands,
            preferences,
            surface: None,
            size: [0, 0],
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            native_worker: None,
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            subtitle_textures: None,
        };
        assert!(!player.has_video_frame());
        *player.frames.lock().unwrap() = Some(Arc::new(egui::ColorImage::new(
            [1, 1],
            vec![egui::Color32::WHITE],
        )));
        assert!(player.has_video_frame());

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(player.paint(ui, ui.max_rect()));
            });
        });

        assert!(player.frames.lock().unwrap().is_none());
        assert!(player.has_video_frame());
    }
}
