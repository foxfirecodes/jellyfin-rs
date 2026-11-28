use super::{Command, FrameSlot, PlayerStatus, State, Track};
use crate::{
    jellyfin::PlaybackPosition,
    platform::gst::{Engine, Event},
};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use gstreamer as gst;
use gstreamer_app::AppSink;
use gstreamer_play::{PlayVideoOverlayVideoRenderer, prelude::*};
use gstreamer_video::{VideoFrameRef, VideoInfo, prelude::VideoFrameExt};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

pub(super) fn play(
    url: &str,
    audio_only: bool,
    position: &mut PlaybackPosition,
    state: &Mutex<State>,
    frames: &FrameSlot,
    commands: mpsc::Receiver<Command>,
    ctx: &egui::Context,
) -> Result<bool> {
    gst::init()?;
    let sink = (!audio_only).then(|| {
        AppSink::builder()
            .caps(
                &gst::Caps::builder("video/x-raw")
                    .field("format", "RGBA")
                    .field("width", gst::IntRange::<i32>::new(1, 1920))
                    .field("height", gst::IntRange::<i32>::new(1, 1080))
                    .build(),
            )
            .max_buffers(1)
            .drop(true)
            .wait_on_eos(false)
            .build()
    });
    let mut engine = Engine::new(
        sink.as_ref().map(PlayVideoOverlayVideoRenderer::with_sink),
        audio_only,
    )?;
    let mut controls = state.lock().unwrap().controls.clone();
    engine.volume(
        controls.preferences.volume * 0.01,
        controls.preferences.muted,
    );
    let start = *position;
    let mut started = false;
    let mut start_seek = false;
    let mut preroll = true;
    let mut ended = false;
    let mut last_update = Instant::now();
    let mut reported_unsupported_rate = false;
    engine.open(url);
    loop {
        match commands.recv_timeout(Duration::from_millis(8)) {
            Ok(command) => {
                match command {
                    Command::Stop => return Ok(false),
                    Command::Pause(paused) => engine.pause(paused),
                    Command::Seek(millis) => {
                        preroll = true;
                        engine.seek(millis);
                    }
                    Command::Preferences(preferences) => {
                        engine.volume(preferences.volume * 0.01, preferences.muted);
                        if controls.preferences.speed != preferences.speed {
                            engine.user_rate(preferences.speed);
                        }
                        controls.preferences = preferences;
                    }
                    Command::SyncRate(rate) => {
                        if !engine.sync_rate(rate) && !reported_unsupported_rate {
                            eprintln!("GStreamer playback pipeline rejected instant rate changes");
                            reported_unsupported_rate = true;
                        }
                        // Keep the preference snapshot consistent with the requested rate.
                        controls.preferences.speed = rate;
                    }
                    Command::Audio(id) => engine.audio(id as i32),
                    Command::Subtitle(id) => engine.subtitle(id.map(|id| id as i32)),
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(false),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let mut sought = false;
        engine.pump(|event| match event {
            Event::SeekDone => sought = true,
            Event::End => ended = true,
            _ => {}
        })?;
        if ended {
            return Ok(true);
        }
        if !started && engine.ready() {
            if start.millis > 0 && !start_seek {
                engine.seek(start.millis);
                start_seek = true;
            }
            if !start_seek || sought {
                started = true;
                engine.pause(start.paused);
                if controls.preferences.speed != 1.0 {
                    engine.user_rate(controls.preferences.speed);
                }
            }
        }
        if let Some(sink) = &sink {
            let sample = sink.try_pull_sample(gst::ClockTime::ZERO).or_else(|| {
                preroll
                    .then(|| sink.try_pull_preroll(gst::ClockTime::ZERO))
                    .flatten()
            });
            if let Some(sample) = sample {
                let info = VideoInfo::from_caps(sample.caps().context("Missing video caps")?)?;
                let frame = VideoFrameRef::from_buffer_ref_readable(
                    sample.buffer().context("Missing video buffer")?,
                    &info,
                )?;
                let width = info.width() as usize;
                let height = info.height() as usize;
                let stride = usize::try_from(frame.plane_stride()[0])?;
                let plane = frame.plane_data(0)?;
                ensure!(
                    stride >= width * 4 && plane.len() >= stride * height,
                    "Invalid video rows"
                );
                let pixels = plane
                    .chunks(stride)
                    .take(height)
                    .flat_map(|row| row[..width * 4].as_chunks::<4>().0)
                    .map(|rgba| egui::Color32::from_rgb(rgba[0], rgba[1], rgba[2]))
                    .collect();
                *frames.lock().unwrap() =
                    Some(Arc::new(egui::ColorImage::new([width, height], pixels)));
                preroll = false;
                ctx.request_repaint();
            }
        }
        if started && last_update.elapsed() >= Duration::from_millis(100) {
            if let Some(millis) = engine.position() {
                position.millis = millis;
            }
            position.paused = engine.paused();
            controls.duration_ms = engine.duration();
            if let Some(info) = engine.info() {
                controls.seekable = info.is_seekable();
                controls.audio = info
                    .audio_streams()
                    .into_iter()
                    .map(|track| Track {
                        id: i64::from(track.index()),
                        label: track
                            .language()
                            .map(String::from)
                            .unwrap_or_else(|| format!("Audio {}", track.index() + 1)),
                    })
                    .collect();
                controls.subtitles = info
                    .subtitle_streams()
                    .into_iter()
                    .map(|track| Track {
                        id: i64::from(track.index()),
                        label: track
                            .language()
                            .map(String::from)
                            .unwrap_or_else(|| format!("Subtitle {}", track.index() + 1)),
                    })
                    .collect();
            }
            controls.audio_id = engine.audio_id().map(i64::from);
            controls.subtitle_id = engine.subtitle_id().map(i64::from);
            *state.lock().unwrap() = State {
                status: PlayerStatus::Playing {
                    position: *position,
                    buffering: engine.buffering(),
                },
                controls: controls.clone(),
            };
            ctx.request_repaint();
            last_update = Instant::now();
        }
    }
}
