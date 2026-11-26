use super::PlayerStatus;
use crate::jellyfin::{PlaybackPosition, Stream};
use anyhow::{Context, Result, ensure};
use libloading::Library;
use std::{
    ffi::{CString, c_char, c_double, c_int, c_void},
    ptr::{self, NonNull},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[derive(Clone)]
pub struct Host;

impl Host {
    pub fn safe_area(&self, _: &eframe::egui::Context) -> eframe::egui::Margin {
        eframe::egui::Margin::ZERO
    }
}

pub struct Player {
    status: Arc<Mutex<PlayerStatus>>,
    stop: mpsc::Sender<()>,
}

impl Player {
    pub fn open(_: &Host, stream: &Stream, title: &str, start_ms: i64) -> Result<Self> {
        let status = Arc::new(Mutex::new(PlayerStatus::Loading));
        let (stop, receiver) = mpsc::channel();
        let worker_status = status.clone();
        let title = title.to_owned();
        let url = stream.url.as_str().to_owned();
        let audio_only = stream.audio_only;
        std::thread::Builder::new()
            .name("libmpv".into())
            .spawn(move || {
                let mut position = PlaybackPosition {
                    millis: start_ms,
                    paused: false,
                };
                let result = play(
                    &url,
                    &title,
                    audio_only,
                    &mut position,
                    &worker_status,
                    receiver,
                );
                let (completed, error) = match result {
                    Ok(completed) => (completed, None),
                    Err(error) => (false, Some(format!("{error:#}"))),
                };
                *worker_status.lock().unwrap() = PlayerStatus::Finished {
                    position,
                    completed,
                    error,
                };
            })?;
        Ok(Self { status, stop })
    }

    pub fn status(&self) -> PlayerStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn stop(&self) {
        let _ = self.stop.send(());
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

fn play(
    url: &str,
    title: &str,
    audio_only: bool,
    position: &mut PlaybackPosition,
    status: &Mutex<PlayerStatus>,
    stop: mpsc::Receiver<()>,
) -> Result<bool> {
    let mpv = Mpv::new()?;
    for (name, value) in [
        (c"config", c"no"),
        (c"load-scripts", c"no"),
        (c"osc", c"yes"),
        (c"input-default-bindings", c"yes"),
        (c"input-vo-keyboard", c"yes"),
        (c"tls-verify", c"yes"),
        (c"network-timeout", c"15"),
        (c"vo", c"gpu"),
        (c"hwdec", c"auto-safe"),
        (c"title", c"${media-title} — Jellyfin Rust"),
    ] {
        mpv.option(name, value)?;
    }
    if audio_only {
        mpv.option(c"force-window", c"yes")?;
    }
    #[cfg(target_os = "linux")]
    {
        mpv.option(c"gpu-api", c"opengl")?;
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            mpv.option(c"gpu-context", c"wayland")?;
        } else if std::env::var_os("DISPLAY").is_some() {
            // Use GLX on X11; Mesa's EGL probe can crash under Xvfb.
            mpv.option(c"gpu-context", c"x11")?;
        }
    }
    let title = CString::new(title.replace('\0', ""))?;
    mpv.option(c"force-media-title", &title)?;
    if position.millis > 0 {
        let start = CString::new(format!("{:.3}", position.millis as f64 / 1000.0))?;
        mpv.option(c"start", &start)?;
    }
    // SAFETY: All function pointers belong to the loaded libmpv and the handle is alive.
    ensure!(
        unsafe { (mpv.api.initialize)(mpv.handle.as_ptr()) } >= 0,
        "Could not initialize libmpv"
    );
    let url = CString::new(url)?;
    let args = [c"loadfile".as_ptr(), url.as_ptr(), ptr::null()];
    // SAFETY: Args are a null-terminated list of live C strings.
    ensure!(
        unsafe { (mpv.api.command)(mpv.handle.as_ptr(), args.as_ptr()) } >= 0,
        "Could not open the video in libmpv"
    );

    let mut loaded = false;
    loop {
        match stop.try_recv() {
            Ok(()) | Err(mpsc::TryRecvError::Disconnected) => return Ok(false),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        // SAFETY: The event and its data remain valid until the next wait_event call.
        let event = unsafe {
            &*(mpv.api.wait_event)(
                mpv.handle.as_ptr(),
                Duration::from_millis(200).as_secs_f64(),
            )
        };
        match event.id {
            MPV_EVENT_FILE_LOADED => loaded = true,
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
        if loaded {
            if let Some(seconds) = mpv.property::<f64>(c"time-pos", MPV_FORMAT_DOUBLE) {
                position.millis = (seconds * 1000.0).round().max(0.0) as i64;
            }
            position.paused = mpv
                .property::<c_int>(c"pause", MPV_FORMAT_FLAG)
                .unwrap_or(0)
                != 0;
            *status.lock().unwrap() = PlayerStatus::Playing(*position);
        }
    }
}

const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_END_FILE_EOF: c_int = 0;
const MPV_END_FILE_ERROR: c_int = 4;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_DOUBLE: c_int = 5;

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

    // The caller pairs the specified libmpv format with its C representation.
    fn property<T: Default>(&self, name: &std::ffi::CStr, format: c_int) -> Option<T> {
        let mut value = T::default();
        // SAFETY: All call sites use either c_int/FLAG or f64/DOUBLE.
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
    wait_event: unsafe extern "C" fn(*mut c_void, c_double) -> *const Event,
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
                wait_event: *library.get(b"mpv_wait_event\0")?,
                _library: library,
            })
        }
    }
}
