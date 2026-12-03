use super::wayland::subtitles::Subtitles;
use super::{Command, PlayerStatus, State, Track, wayland::Target};
use crate::{
    jellyfin::PlaybackPosition,
    platform::gst::{Engine, Event},
};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use gstreamer as gst;
use gstreamer_play::{PlayVideoOverlayVideoRenderer, prelude::*};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

pub(super) struct Output {
    pub target: Option<Arc<Target>>,
    pub size: [usize; 2],
    pub subtitles: Option<crate::jellyfin::WaylandSubtitles>,
    pub audio: Option<usize>,
}

fn initialize() -> Result<()> {
    gst::init()?;
    static LOCAL_PLUGINS: std::sync::Once = std::sync::Once::new();
    LOCAL_PLUGINS.call_once(|| {
        if let Ok(executable) = std::env::current_exe()
            && let Some(directory) = executable.parent()
        {
            let plugins = directory.join("gstreamer-1.0");
            if plugins.is_dir() {
                gst::Registry::get().scan_path(plugins);
            }
        }
    });
    ensure!(
        gst::ElementFactory::find("waylandsink").is_some(),
        "GStreamer is missing waylandsink. Install the GStreamer bad plugins."
    );
    Ok(())
}

pub(super) fn play(
    url: &str,
    audio_only: bool,
    position: &mut PlaybackPosition,
    state: &Mutex<State>,
    output: Output,
    commands: mpsc::Receiver<Command>,
    ctx: &egui::Context,
) -> Result<bool> {
    initialize()?;
    let (scheme, _) = url
        .split_once("://")
        .context("Invalid GStreamer stream URL")?;
    ensure!(
        gst::ElementFactory::factories_with_type(gst::ElementFactoryType::SRC, gst::Rank::MARGINAL)
            .iter()
            .any(|factory| factory
                .uri_protocols()
                .iter()
                .any(|protocol| protocol == scheme)),
        "GStreamer has no {scheme} source plugin. Install a GStreamer {scheme} source such as souphttpsrc."
    );
    let native = output
        .target
        .as_ref()
        .map(|target| target.sink(output.size))
        .transpose()?;
    let renderer = native
        .as_ref()
        .map(PlayVideoOverlayVideoRenderer::with_sink);
    let mut engine = Engine::new(renderer, audio_only)?;
    let mut subtitles = output
        .subtitles
        .map(|options| Subtitles::new(options, &engine, ctx));
    let mut controls = state.lock().unwrap().controls.clone();
    engine.volume(
        controls.preferences.volume * 0.01,
        controls.preferences.muted,
    );
    let start = *position;
    let mut started = false;
    let mut start_seek = false;
    let mut initial_audio = output.audio;
    let mut ended = false;
    let mut last_update = Instant::now();
    let mut last_details = None;
    let mut reported_unsupported_rate = false;
    let mut video_ready = native.is_none();
    engine.open(url);
    loop {
        match commands.recv_timeout(Duration::from_millis(8)) {
            Ok(command) => {
                match command {
                    Command::Stop => return Ok(false),
                    Command::Resize(size) => {
                        if let Some(sink) = &native {
                            super::wayland::resize(sink, size)?;
                        }
                    }
                    Command::Pause(paused) => engine.pause(paused),
                    Command::Seek(millis) => engine.seek(millis),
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
                    Command::Subtitle(id) => {
                        if let Some(subtitles) = &mut subtitles {
                            subtitles.select(id, &engine, ctx);
                            continue;
                        }
                        engine.subtitle(id.map(|id| id as i32));
                    }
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
                if let Some(id) = subtitles
                    .as_ref()
                    .and_then(|subtitles| subtitles.options.selected)
                    && id >= 0
                {
                    engine.subtitle(Some(id as i32));
                }
                engine.pause(start.paused);
                if controls.preferences.speed != 1.0 {
                    engine.user_rate(controls.preferences.speed);
                }
            }
        }
        let interval = Duration::from_millis(100);
        let interval = if subtitles.as_ref().is_some_and(Subtitles::animated) {
            Duration::from_millis(33)
        } else {
            interval
        };
        if started && last_update.elapsed() >= interval {
            last_update = Instant::now();
            if !video_ready {
                video_ready = native.as_ref().is_some_and(|sink| {
                    sink.property::<Option<gst::Sample>>("last-sample")
                        .is_some()
                });
                if !video_ready {
                    continue;
                }
            }
            if let Some(millis) = engine.position() {
                position.millis = millis;
            }
            position.paused = engine.paused();
            controls.duration_ms = engine.duration();
            if let Some(info) = engine.info() {
                let audio = info.audio_streams();
                if !audio.is_empty()
                    && let Some(ordinal) = initial_audio.take()
                {
                    if let Some(track) = audio.get(ordinal) {
                        engine.audio(track.index());
                    }
                }
                controls.seekable = info.is_seekable();
                controls.audio = audio
                    .into_iter()
                    .map(|track| Track {
                        id: i64::from(track.index()),
                        label: track
                            .language()
                            .map(String::from)
                            .unwrap_or_else(|| format!("Audio {}", track.index() + 1)),
                    })
                    .collect();
                let embedded = info.subtitle_streams().into_iter().map(|track| Track {
                    id: i64::from(track.index()),
                    label: track
                        .language()
                        .map(String::from)
                        .unwrap_or_else(|| format!("Subtitle {}", track.index() + 1)),
                });
                let embedded = subtitles
                    .iter()
                    .flat_map(|subtitles| &subtitles.options.sidecars)
                    .map(|track| Track {
                        id: track.id,
                        label: track.label.clone(),
                    })
                    .chain(embedded.filter(|track| {
                        !subtitles.as_ref().is_some_and(|subtitles| {
                            subtitles.options.sidecars.iter().any(|sidecar| {
                                sidecar.embedded_index.map(i64::from) == Some(track.id)
                            })
                        })
                    }));
                controls.subtitles = embedded.collect();
            }
            controls.audio_id = engine.audio_id().map(i64::from);
            controls.subtitle_id = engine.subtitle_id().map(i64::from);
            if last_details.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(1)) {
                let mut details = engine.playback_details();
                if let Some(sink) = &native {
                    describe_wayland_output(sink, &mut details);
                }
                controls.details = details.into();
                last_details = Some(Instant::now());
            }
            if let Some(subtitles) = &mut subtitles {
                controls.subtitle_id = subtitles.options.selected;
                let size = native
                    .as_ref()
                    .and_then(|sink| sink.static_pad("sink"))
                    .and_then(|pad| pad.current_caps())
                    .and_then(|caps| {
                        let caps = caps.structure(0)?;
                        Some([
                            caps.get::<i32>("width").ok()?,
                            caps.get::<i32>("height").ok()?,
                        ])
                    })
                    .unwrap_or([1920, 1080]);
                controls.caption = subtitles.caption(position.millis, size, &engine);
            }
            *state.lock().unwrap() = State {
                status: PlayerStatus::Playing {
                    position: *position,
                    buffering: engine.buffering(),
                },
                controls: controls.clone(),
            };
            ctx.request_repaint();
        }
    }
}

fn describe_wayland_output(sink: &gst::Element, details: &mut crate::jellyfin::PlaybackDetails) {
    use gstreamer_video::{VideoColorimetry, VideoTransferFunction};

    details.push(("Video output", "Native Wayland surface".into()));
    let Some(caps) = sink.static_pad("sink").and_then(|pad| pad.current_caps()) else {
        return;
    };
    let Some(format) = caps.structure(0) else {
        return;
    };
    if let (Ok(w), Ok(h)) = (format.get::<i32>("width"), format.get::<i32>("height")) {
        details.push(("Output size", format!("{w} × {h}")));
    }
    if let Ok(color) = format.get::<&str>("colorimetry") {
        let range = match color
            .parse::<VideoColorimetry>()
            .ok()
            .map(|signal| signal.transfer())
        {
            Some(VideoTransferFunction::Smpte2084) => "HDR (PQ)",
            Some(VideoTransferFunction::AribStdB67) => "HDR (HLG)",
            Some(
                VideoTransferFunction::Bt709
                | VideoTransferFunction::Bt601
                | VideoTransferFunction::Srgb
                | VideoTransferFunction::Bt202010
                | VideoTransferFunction::Bt202012
                | VideoTransferFunction::Gamma22
                | VideoTransferFunction::Gamma28,
            ) => "SDR",
            _ => "Unknown range",
        };
        details.push(("Wayland signal", format!("{range} · {color}")));
    }
    if let Ok(pixel) = format
        .get::<&str>("drm-format")
        .or_else(|_| format.get::<&str>("format"))
    {
        let mode = if caps
            .features(0)
            .is_some_and(|features| features.contains("memory:DMABuf"))
        {
            " · DMA-BUF"
        } else {
            ""
        };
        details.push(("Output buffer", format!("{pixel}{mode}")));
    }
    if let Ok(rate) = format.get::<gst::Fraction>("framerate")
        && rate.numer() > 0
    {
        details.push((
            "Output frame rate",
            format!(
                "{:.2} fps",
                f64::from(rate.numer()) / f64::from(rate.denom())
            ),
        ));
    }
    if let Ok(dropped) = sink
        .property::<gst::Structure>("stats")
        .get::<u64>("dropped")
    {
        details.push(("Dropped frames", dropped.to_string()));
    }
}
