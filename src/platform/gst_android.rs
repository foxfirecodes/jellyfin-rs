// The JVM dispatches these symbols by their fully qualified names.
#![allow(non_snake_case)]

use super::gst::{Engine, Event};
use anyhow::Result;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_play::{PlayVideoOverlayVideoRenderer, prelude::*};
use jni::{
    EnvUnowned,
    objects::{JClass, JObject, JString},
    sys::{JNIEnv, jarray, jboolean, jdouble, jint, jlong, jobject, jstring},
};
use std::{ffi::c_void, ptr::NonNull};

struct Window(NonNull<c_void>);

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut JNIEnv, surface: jobject) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: fromSurface acquired a reference for this Window.
        unsafe { ANativeWindow_release(self.0.as_ptr()) }
    }
}

struct Player {
    engine: Engine,
    renderer: Option<PlayVideoOverlayVideoRenderer>,
    sink: Option<gst::Element>,
    window: Option<Window>,
    opening: Option<String>,
    size: (u32, u32),
    first_frame: bool,
}

impl Player {
    fn open(uri: String, audio_only: bool) -> Result<Self> {
        gst::init()?;
        let sink = (!audio_only)
            .then(|| gst::ElementFactory::make("glimagesink").build())
            .transpose()?;
        let renderer = sink.as_ref().map(PlayVideoOverlayVideoRenderer::with_sink);
        let engine = Engine::new(renderer.clone(), audio_only)?;
        let opening = if audio_only {
            engine.open(&uri);
            None
        } else {
            Some(uri)
        };
        Ok(Self {
            engine,
            renderer,
            sink,
            window: None,
            opening,
            size: (0, 0),
            first_frame: false,
        })
    }

    fn surface(&mut self, window: Option<Window>) {
        if let Some(renderer) = &self.renderer {
            let handle = window
                .as_ref()
                .map_or(0, |window| window.0.as_ptr() as usize);
            // SAFETY: The Android native window remains retained until replacement or teardown.
            unsafe { renderer.set_window_handle(handle) };
            self.window = window;
            if self.window.is_some()
                && let Some(uri) = self.opening.take()
            {
                self.engine.open(&uri);
            }
        }
    }

    fn snapshot(&mut self) -> [i64; 7] {
        let mut events = 0;
        let size = &mut self.size;
        if let Err(error) = self.engine.pump(|event| match event {
            Event::Ready => events |= 1,
            Event::SeekDone => events |= 2,
            Event::End => events |= 8,
            Event::MediaChanged => events |= 64,
            Event::Size(w, h) => {
                *size = (w, h);
                events |= 32;
            }
        }) {
            eprintln!("{error}");
            events |= 16;
        }
        if !self.first_frame
            && let Some(sink) = &self.sink
            && sink
                .property::<Option<gst::Sample>>("last-sample")
                .is_some()
        {
            self.first_frame = true;
            events |= 4;
        }
        [
            events,
            self.engine.position().unwrap_or_default(),
            self.engine.duration().unwrap_or_default(),
            i64::from(self.engine.buffer_percent()),
            i64::from(self.size.0),
            i64::from(self.size.1),
            i64::from(self.engine.running()),
        ]
    }
}

/// Only Java's main thread calls these methods. The handle belongs to one
/// PlaybackEngine instance and is cleared before destroy.
fn with_player<T>(handle: jlong, default: T, call: impl FnOnce(&mut Player) -> T) -> T {
    if handle == 0 {
        return default;
    }
    // SAFETY: The Java owner serializes calls on the main thread and only passes live handles.
    call(unsafe { &mut *(handle as *mut Player) })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_create<'local>(
    mut env: EnvUnowned<'local>,
    _: JClass<'local>,
    uri: JString<'local>,
    audio_only: jboolean,
) -> jlong {
    env.with_env(|env| -> jni::errors::Result<_> {
        let uri = uri.try_to_string(env)?;
        match Player::open(uri, audio_only) {
            Ok(player) => Ok(Box::into_raw(Box::new(player)) as jlong),
            Err(error) => {
                eprintln!("GStreamer setup: {error}");
                Ok(0)
            }
        }
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_destroy(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    if handle != 0 {
        // SAFETY: Java gives up ownership before calling destroy exactly once.
        drop(unsafe { Box::from_raw(handle as *mut Player) });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_setNativeSurface(
    env: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    surface: JObject<'_>,
) {
    with_player(handle, (), |player| {
        let window = if surface.is_null() {
            None
        } else {
            // SAFETY: The JNI call supplies a live Surface and the current thread's environment.
            NonNull::new(unsafe { ANativeWindow_fromSurface(env.as_raw(), surface.as_raw()) })
                .map(Window)
        };
        player.surface(window);
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_command(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    action: jint,
    value: jdouble,
) {
    with_player(handle, (), |player| match action {
        0 => player.engine.pause(false),
        1 => player.engine.pause(true),
        2 => player.engine.seek(value as i64),
        3 => player.engine.volume(value, false),
        4 => player.engine.user_rate(value),
        5 => player.engine.audio(value as i32),
        6 => player
            .engine
            .subtitle((value >= 0.0).then_some(value as i32)),
        _ => {}
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_snapshot(
    mut env: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
) -> jarray {
    let data = with_player(handle, [16, 0, 0, 0, 0, 0, 0], Player::snapshot);
    env.with_env(|env| -> jni::errors::Result<_> {
        let sample = env.new_long_array(data.len())?;
        sample.set_region(env, 0, &data)?;
        Ok(sample.into_raw())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_nativeTracks(
    mut env: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
) -> jstring {
    let tracks = with_player(handle, Vec::new(), |player| {
        let mut tracks = Vec::new();
        if let Some(info) = player.engine.info() {
            tracks.extend(info.audio_streams().into_iter().map(|track| {
                (
                    track.index(),
                    2,
                    track.language().map(String::from).unwrap_or_default(),
                )
            }));
            tracks.extend(info.subtitle_streams().into_iter().map(|track| {
                (
                    track.index(),
                    4,
                    track.language().map(String::from).unwrap_or_default(),
                )
            }));
        }
        tracks
    });
    let json = serde_json::to_string(&tracks).unwrap_or_else(|_| "[]".to_owned());
    env.with_env(|env| -> jni::errors::Result<_> { Ok(env.new_string(json)?.into_raw()) })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_foxfirecodes_jellyfinrs_PlaybackEngine_selectedTrack(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    kind: jint,
) -> jint {
    with_player(handle, -1, |player| match kind {
        2 => player.engine.audio_id().unwrap_or(-1),
        4 => player.engine.subtitle_id().unwrap_or(-1),
        _ => -1,
    })
}
