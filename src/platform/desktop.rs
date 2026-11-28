use super::PlayerStatus;
use crate::jellyfin::{PlaybackPosition, Stream};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use libloading::Library;
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, CString, c_char, c_double, c_int, c_void},
    ptr::{self, NonNull},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

mod video;
use video::{RenderApi, Video};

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
            .name("libmpv".into())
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
    }
}

fn play(
    url: &str,
    audio_only: bool,
    position: &mut PlaybackPosition,
    state: &Mutex<State>,
    frames: &FrameSlot,
    commands: mpsc::Receiver<Command>,
    ctx: &egui::Context,
) -> Result<bool> {
    let mpv = Mpv::new()?;
    for (name, value) in [
        (c"config", c"no"),
        (c"load-scripts", c"no"),
        (c"osc", c"no"),
        (c"input-default-bindings", c"no"),
        (c"tls-verify", c"yes"),
        (c"network-timeout", c"15"),
        (c"audio-fallback-to-null", c"yes"),
        (c"vo", c"libmpv"),
    ] {
        mpv.option(name, value)?;
    }
    #[cfg(target_os = "linux")]
    // JACK can open while the desktop output is missing and stay detached when it returns.
    mpv.option(c"ao", c"pipewire,pulse,alsa")?;
    if audio_only {
        mpv.option(c"vid", c"no")?;
    }
    if position.paused {
        mpv.option(c"pause", c"yes")?;
    }
    if position.millis > 0 {
        let start = CString::new(format!("{:.3}", position.millis as f64 / 1000.0))?;
        mpv.option(c"start", &start)?;
    }
    // SAFETY: All function pointers belong to the loaded libmpv and the handle is alive.
    ensure!(
        unsafe { (mpv.api.initialize)(mpv.handle.as_ptr()) } >= 0,
        "Could not initialize libmpv"
    );
    let mut controls = state.lock().unwrap().controls.clone();
    mpv.apply(Command::Preferences(controls.preferences))?;
    mpv.observe_audio_devices();
    let mut video = (!audio_only).then(|| Video::new(&mpv)).transpose()?;
    let url = CString::new(url)?;
    mpv.command([c"loadfile", &url])
        .context("Could not open the media")?;

    let mut loaded = false;
    let mut last_sample = Instant::now();
    let trace = std::env::var_os("JELLYFIN_SYNCPLAY_TRACE").is_some();
    let mut last_trace = last_sample;
    let mut observed_audio_devices = false;
    let mut audio_devices_changed = false;
    let mut audio_fallback_retry = None;
    loop {
        let mut sample = false;
        loop {
            match commands.try_recv() {
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    if loaded {
                        mpv.read_position(position);
                    }
                    return Ok(false);
                }
                Ok(Command::Resize(size)) => {
                    if let Some(video) = &mut video {
                        video.resize(size);
                    }
                }
                Ok(command) if loaded || matches!(command, Command::Preferences(_)) => {
                    if let Err(error) = mpv.apply(command) {
                        eprintln!("Playback control: {error}");
                    }
                    sample = true;
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        // SAFETY: The event and its data remain valid until the next wait_event call.
        let event = unsafe {
            &*(mpv.api.wait_event)(mpv.handle.as_ptr(), Duration::from_millis(8).as_secs_f64())
        };
        match event.id {
            MPV_EVENT_FILE_LOADED => {
                loaded = true;
                sample = true;
                (controls.audio, controls.subtitles) = mpv.tracks();
            }
            MPV_EVENT_PROPERTY_CHANGE if event.userdata == AUDIO_DEVICES => {
                audio_devices_changed |= observed_audio_devices;
                observed_audio_devices = true;
                sample = true;
            }
            MPV_EVENT_SHUTDOWN => return Ok(false),
            MPV_EVENT_END_FILE => {
                // SAFETY: END_FILE events always have mpv_event_end_file data.
                let event = unsafe { &*event.data.cast::<EndFileEvent>() };
                ensure!(
                    event.reason != MPV_END_FILE_ERROR,
                    "libmpv could not play this video (error {})",
                    event.error
                );
                return Ok(event.reason == MPV_END_FILE_EOF);
            }
            _ => {}
        }
        if loaded && (sample || last_sample.elapsed() >= Duration::from_millis(100)) {
            mpv.read_position(position);
            let cache_paused = mpv.flag(c"paused-for-cache");
            let seeking = mpv.flag(c"seeking");
            let audio_output = mpv.string(c"current-ao");
            if trace && last_trace.elapsed() >= Duration::from_secs(1) {
                eprintln!(
                    "Playback position_ms={} paused={} cache_paused={cache_paused} seeking={seeking} idle={} cache_secs={:?} audio={}",
                    position.millis,
                    position.paused,
                    mpv.flag(c"core-idle"),
                    mpv.property::<f64>(c"demuxer-cache-duration", MPV_FORMAT_DOUBLE),
                    audio_output.as_deref().unwrap_or("none"),
                );
                last_trace = Instant::now();
            }
            controls.duration_ms = mpv
                .property::<f64>(c"duration", MPV_FORMAT_DOUBLE)
                .map(|seconds| (seconds * 1000.0).round() as i64);
            controls.seekable = mpv.flag(c"seekable");
            controls.preferences = Preferences {
                volume: mpv.property(c"volume", MPV_FORMAT_DOUBLE).unwrap_or(100.0),
                muted: mpv.flag(c"mute"),
                speed: mpv.property(c"speed", MPV_FORMAT_DOUBLE).unwrap_or(1.0),
                fill: mpv
                    .property::<f64>(c"panscan", MPV_FORMAT_DOUBLE)
                    .unwrap_or(0.0)
                    > 0.0,
            };
            controls.audio_id = mpv.property(c"aid", MPV_FORMAT_INT64);
            controls.subtitle_id = mpv.property(c"sid", MPV_FORMAT_INT64);
            let devices_changed = std::mem::take(&mut audio_devices_changed);
            match audio_output.as_deref() {
                Some("null") if controls.audio_id.is_some_and(|id| id > 0) => {
                    // The default output can return without a device-list notification.
                    // Give it one retry during this gap, then wait for a device change.
                    let (retry_at, retried) = audio_fallback_retry
                        .get_or_insert_with(|| (Instant::now() + Duration::from_secs(5), false));
                    if devices_changed || (!*retried && Instant::now() >= *retry_at) {
                        *retried = true;
                        if trace {
                            eprintln!("Playback reopening audio (device_change={devices_changed})");
                        }
                        if let Err(error) = mpv.command([c"ao-reload"]) {
                            eprintln!("Audio output recovery: {error}");
                        }
                    }
                }
                Some(output) if output != "null" => audio_fallback_retry = None,
                _ => {}
            }
            *state.lock().unwrap() = State {
                status: PlayerStatus::Playing {
                    position: *position,
                    buffering: cache_paused || seeking,
                },
                controls: controls.clone(),
            };
            last_sample = Instant::now();
            ctx.request_repaint();
        }
        if let Some(video) = &mut video
            && let Some(frame) = video.render()?
        {
            *frames.lock().unwrap() = Some(Arc::new(frame));
            ctx.request_repaint();
        }
    }
}

const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;
const MPV_END_FILE_EOF: c_int = 0;
const MPV_END_FILE_ERROR: c_int = 4;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;
const MPV_FORMAT_NODE: c_int = 6;
const AUDIO_DEVICES: u64 = 1;

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *const c_void,
}

#[repr(C)]
struct EndFileEvent {
    reason: c_int,
    error: c_int,
}

struct Mpv {
    api: Api,
    handle: NonNull<c_void>,
}

impl Mpv {
    fn new() -> Result<Self> {
        let api = Api::load()?;
        // SAFETY: libmpv owns the returned handle until terminate_destroy.
        let handle =
            NonNull::new(unsafe { (api.create)() }).context("Could not create a libmpv player")?;
        Ok(Self { api, handle })
    }

    fn option(&self, name: &std::ffi::CStr, value: &std::ffi::CStr) -> Result<()> {
        // SAFETY: The handle is live and both arguments are C strings.
        let result = unsafe {
            (self.api.set_option_string)(self.handle.as_ptr(), name.as_ptr(), value.as_ptr())
        };
        ensure!(
            result >= 0,
            "libmpv rejected the {} option (error {result})",
            name.to_string_lossy()
        );
        Ok(())
    }

    fn observe_audio_devices(&self) {
        // SAFETY: The initialized handle and property name are valid for registration.
        let result = unsafe {
            (self.api.observe_property)(
                self.handle.as_ptr(),
                AUDIO_DEVICES,
                c"audio-device-list".as_ptr(),
                MPV_FORMAT_NODE,
            )
        };
        if result < 0 {
            eprintln!("Watching for audio device changes: libmpv error {result}");
        }
    }

    fn command<const N: usize>(&self, args: [&CStr; N]) -> Result<()> {
        let pointers: Vec<_> = args
            .into_iter()
            .map(CStr::as_ptr)
            .chain([ptr::null()])
            .collect();
        // SAFETY: This is a null-terminated array of pointers to live C strings.
        let result = unsafe { (self.api.command)(self.handle.as_ptr(), pointers.as_ptr()) };
        ensure!(
            result >= 0,
            "libmpv rejected {} (error {result})",
            args[0].to_string_lossy()
        );
        Ok(())
    }

    fn apply(&self, command: Command) -> Result<()> {
        match command {
            Command::Stop | Command::Resize(_) => unreachable!(),
            Command::Pause(paused) => {
                self.command([c"set", c"pause", if paused { c"yes" } else { c"no" }])
            }
            Command::Seek(millis) => self.command([
                c"seek",
                &CString::new(format!("{:.3}", millis as f64 / 1000.0))?,
                c"absolute+exact",
            ]),
            Command::Preferences(preferences) => {
                let volume = CString::new(preferences.volume.clamp(0.0, 100.0).to_string())?;
                let speed = CString::new(preferences.speed.clamp(0.5, 2.0).to_string())?;
                for (name, value) in [
                    (c"volume", volume.as_c_str()),
                    (c"mute", if preferences.muted { c"yes" } else { c"no" }),
                    (c"speed", speed.as_c_str()),
                    (c"panscan", if preferences.fill { c"1" } else { c"0" }),
                ] {
                    self.command([c"set", name, value])?;
                }
                Ok(())
            }
            Command::SyncRate(rate) => {
                self.command([c"set", c"speed", &CString::new(rate.to_string())?])
            }
            Command::Audio(id) => self.command([c"set", c"aid", &CString::new(id.to_string())?]),
            Command::Subtitle(id) => match id {
                Some(id) => self.command([c"set", c"sid", &CString::new(id.to_string())?]),
                None => self.command([c"set", c"sid", c"no"]),
            },
        }
    }

    fn flag(&self, name: &CStr) -> bool {
        self.property::<c_int>(name, MPV_FORMAT_FLAG).unwrap_or(0) != 0
    }

    fn read_position(&self, position: &mut PlaybackPosition) {
        if let Some(seconds) = self.property::<f64>(c"time-pos", MPV_FORMAT_DOUBLE) {
            position.millis = (seconds * 1000.0).round().max(0.0) as i64;
        }
        position.paused = self.flag(c"pause");
    }

    fn string(&self, name: &CStr) -> Option<String> {
        // SAFETY: mpv returns a null pointer or an owned C string to release with mpv_free.
        let value = unsafe { (self.api.get_property_string)(self.handle.as_ptr(), name.as_ptr()) };
        if value.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.api.free)(value.cast()) };
        Some(text)
    }

    fn tracks(&self) -> (Arc<[Track]>, Arc<[Track]>) {
        let count = self
            .property::<i64>(c"track-list/count", MPV_FORMAT_INT64)
            .unwrap_or(0);
        let (mut audio, mut subtitles) = (Vec::new(), Vec::new());
        for index in 0..count {
            let key = |property| CString::new(format!("track-list/{index}/{property}")).unwrap();
            let destination = match self.string(&key("type")).as_deref() {
                Some("audio") => &mut audio,
                Some("sub") => &mut subtitles,
                _ => continue,
            };
            let Some(id) = self.property(&key("id"), MPV_FORMAT_INT64) else {
                continue;
            };
            let label = self
                .string(&key("title"))
                .filter(|title| !title.is_empty())
                .or_else(|| self.string(&key("lang")))
                .or_else(|| self.string(&key("codec")))
                .unwrap_or_else(|| format!("Track {}", destination.len() + 1));
            destination.push(Track { id, label });
        }
        (audio.into(), subtitles.into())
    }

    // The caller pairs the specified libmpv format with its C representation.
    fn property<T: Default>(&self, name: &std::ffi::CStr, format: c_int) -> Option<T> {
        let mut value = T::default();
        // SAFETY: Call sites pair c_int/FLAG, i64/INT64, and f64/DOUBLE.
        let result = unsafe {
            (self.api.get_property)(
                self.handle.as_ptr(),
                name.as_ptr(),
                format,
                ptr::from_mut(&mut value).cast(),
            )
        };
        (result >= 0).then_some(value)
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: This object uniquely owns the handle.
        unsafe { (self.api.terminate_destroy)(self.handle.as_ptr()) }
    }
}

struct Api {
    _library: Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    initialize: unsafe extern "C" fn(*mut c_void) -> c_int,
    terminate_destroy: unsafe extern "C" fn(*mut c_void),
    set_option_string: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
    get_property_string: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    observe_property: unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
    wait_event: unsafe extern "C" fn(*mut c_void, c_double) -> *const Event,
    render: RenderApi,
}

impl Api {
    fn load() -> Result<Self> {
        #[cfg(target_os = "windows")]
        let library = {
            let exe = std::env::current_exe()?;
            let parent = exe
                .parent()
                .context("Could not locate the application directory")?;
            ["libmpv-2.dll", "mpv-2.dll"]
                .into_iter()
                .find_map(|name| {
                    // SAFETY: Load the distributed library by full path beside our executable.
                    unsafe { Library::new(parent.join(name)).ok() }
                })
                .context("Put libmpv-2.dll beside jellyfin-rs.exe")?
        };
        #[cfg(not(target_os = "windows"))]
        let library = {
            #[cfg(target_os = "macos")]
            let names = [
                "libmpv.2.dylib",
                "libmpv.dylib",
                "/opt/homebrew/lib/libmpv.dylib",
                "/usr/local/lib/libmpv.dylib",
            ];
            #[cfg(not(target_os = "macos"))]
            let names = ["libmpv.so.2", "libmpv.so"];
            // SAFETY: Load the platform's installed version of libmpv.
            names
                .into_iter()
                .find_map(|name| unsafe { Library::new(name).ok() })
                .context("Install libmpv (mpv client library) to play videos")?
        };
        // SAFETY: These signatures match mpv/client.h. The library outlives the copied pointers.
        unsafe {
            Ok(Self {
                create: *library.get(b"mpv_create\0")?,
                initialize: *library.get(b"mpv_initialize\0")?,
                terminate_destroy: *library.get(b"mpv_terminate_destroy\0")?,
                set_option_string: *library.get(b"mpv_set_option_string\0")?,
                command: *library.get(b"mpv_command\0")?,
                get_property: *library.get(b"mpv_get_property\0")?,
                get_property_string: *library.get(b"mpv_get_property_string\0")?,
                observe_property: *library.get(b"mpv_observe_property\0")?,
                free: *library.get(b"mpv_free\0")?,
                wait_event: *library.get(b"mpv_wait_event\0")?,
                render: RenderApi::load(&library)?,
                _library: library,
            })
        }
    }
}
