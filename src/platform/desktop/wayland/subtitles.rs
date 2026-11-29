use super::subtitle_images::{self, BitmapCue, Frame, Styled};
use crate::{jellyfin::WaylandSubtitles, job::Job, platform::gst::Engine};
use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSink;
use reqwest::Url;
use std::{
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};

pub(in crate::platform::desktop) struct Subtitles {
    pub options: WaylandSubtitles,
    pending: Option<Job<Downloaded>>,
    content: Option<Content>,
}

enum Downloaded {
    Text(Vec<Cue>),
    Styled(Vec<u8>),
    Bitmap(Vec<BitmapCue>),
}

enum Content {
    Text(Vec<Cue>),
    Styled(Styled),
    Bitmap(Vec<BitmapCue>),
}

#[derive(Clone)]
pub(in crate::platform::desktop) enum Caption {
    Text(Arc<str>),
    Image(Arc<Frame>),
}

struct Cue {
    start: i64,
    end: i64,
    text: Arc<str>,
}

impl Subtitles {
    pub fn new(options: WaylandSubtitles, engine: &Engine, ctx: &egui::Context) -> Self {
        let mut subtitles = Self {
            options,
            pending: None,
            content: None,
        };
        subtitles.select(subtitles.options.selected, engine, ctx);
        subtitles
    }

    pub fn select(&mut self, id: Option<i64>, engine: &Engine, ctx: &egui::Context) {
        self.options.selected = id;
        self.content = None;
        let sidecar = self
            .options
            .sidecars
            .iter()
            .find(|track| Some(track.id) == id);
        self.pending = sidecar.map(|track| {
            let url = track.url.clone();
            let extension = track.extension;
            Job::start(ctx, move || download(url, extension))
        });
        // Sidecars are painted with the UI so the video buffers stay on the native path.
        engine.subtitle(id.filter(|id| *id >= 0).map(|id| id as i32));
    }

    pub fn caption(&mut self, millis: i64, size: [i32; 2], engine: &Engine) -> Option<Caption> {
        if let Some(result) = self.pending.as_ref().and_then(Job::take) {
            self.pending = None;
            let result = result.and_then(|downloaded| match downloaded {
                Downloaded::Text(cues) => Ok(Content::Text(cues)),
                Downloaded::Styled(script) => Styled::new(script).map(Content::Styled),
                Downloaded::Bitmap(cues) => Ok(Content::Bitmap(cues)),
            });
            match result {
                Ok(content) => self.content = Some(content),
                Err(error) => {
                    eprintln!("Could not load subtitles: {error:#}");
                    if let Some(index) = self
                        .options
                        .sidecars
                        .iter()
                        .find(|track| Some(track.id) == self.options.selected)
                        .and_then(|track| track.embedded_index)
                    {
                        engine.subtitle(Some(index));
                    }
                }
            }
        }
        match self.content.as_mut()? {
            Content::Text(cues) => cues
                .iter()
                .rev()
                .find(|cue| cue.start <= millis && millis < cue.end)
                .map(|cue| Caption::Text(Arc::clone(&cue.text))),
            Content::Styled(styled) => styled.frame(millis, size).map(Caption::Image),
            Content::Bitmap(cues) => {
                let count = cues.partition_point(|cue| cue.start <= millis);
                cues.get(count.checked_sub(1)?)
                    .filter(|cue| millis < cue.end)
                    .map(|cue| Caption::Image(Arc::clone(&cue.frame)))
            }
        }
    }

    pub fn animated(&self) -> bool {
        matches!(self.content, Some(Content::Styled(_)))
    }
}

fn download(url: Url, extension: &str) -> Result<Downloaded> {
    if matches!(extension, "srt" | "vtt") {
        return load(url).map(Downloaded::Text);
    }
    let limit = 96 * 1024 * 1024;
    let mut bytes = Vec::new();
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(35))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut response = client
        .get(url.clone())
        .send()
        .map_err(reqwest::Error::without_url)?;
    if extension == "mks"
        && matches!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::NOT_FOUND
        )
    {
        // Jellyfin can finish extracting a VobSub track after the first request fails.
        drop(response);
        response = client
            .get(url)
            .send()
            .map_err(reqwest::Error::without_url)?;
    }
    response
        .error_for_status()
        .map_err(reqwest::Error::without_url)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "Subtitle file is too large");
    match extension {
        "ass" | "ssa" => Ok(Downloaded::Styled(bytes)),
        "sup" | "mks" => {
            subtitle_images::bitmap(&bytes, extension == "sup").map(Downloaded::Bitmap)
        }
        _ => bail!("Unsupported subtitle format"),
    }
}

fn load(url: Url) -> Result<Vec<Cue>> {
    let source = gst::ElementFactory::make("souphttpsrc")
        .property("location", url.as_str())
        .build()?;
    let typefind = gst::ElementFactory::make("typefind").build()?;
    let parser = gst::ElementFactory::make("subparse").build()?;
    let sink = AppSink::builder()
        .caps(
            &gst::Caps::builder("text/x-raw")
                .field("format", "utf8")
                .build(),
        )
        .sync(false)
        .build();
    let pipeline = gst::Pipeline::new();
    pipeline.add_many([&source, &typefind, &parser, sink.upcast_ref()])?;
    gst::Element::link_many([&source, &typefind, &parser, sink.upcast_ref()])?;
    let bus = pipeline.bus().context("Missing subtitle bus")?;
    let result = (|| {
        pipeline.set_state(gst::State::Playing)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut cues = Vec::new();
        let mut bytes = 0;
        loop {
            ensure!(Instant::now() < deadline, "Subtitle download timed out");
            if bus.pop_filtered(&[gst::MessageType::Error]).is_some() {
                bail!("GStreamer could not read the subtitle track");
            }
            let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(100)) else {
                if sink.is_eos() {
                    break;
                }
                continue;
            };
            let Some(buffer) = sample.buffer() else {
                continue;
            };
            let (Some(start), Some(duration)) = (buffer.pts(), buffer.duration()) else {
                continue;
            };
            let text = buffer.map_readable()?;
            bytes += text.size();
            ensure!(
                bytes <= 4 * 1024 * 1024 && cues.len() < 25_000,
                "Subtitle track is too large"
            );
            let text = std::str::from_utf8(text.as_slice())?
                .trim_matches('\0')
                .trim();
            if !text.is_empty() {
                cues.push(Cue {
                    start: start.mseconds() as i64,
                    end: start.saturating_add(duration).mseconds() as i64,
                    text: Arc::from(text),
                });
            }
        }
        cues.sort_by_key(|cue| cue.start);
        Ok(cues)
    })();
    let _ = pipeline.set_state(gst::State::Null);
    result
}

pub(in crate::platform::desktop) fn paint(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    let painter = ui.painter_at(rect);
    let font = egui::FontId::proportional((rect.height() * 0.038).clamp(15.0, 32.0));
    let galley = painter.layout(
        text.to_owned(),
        font,
        egui::Color32::WHITE,
        rect.width() * 0.82,
    );
    let pos = egui::pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.bottom() - (rect.height() * 0.14).clamp(64.0, 120.0) - galley.size().y,
    );
    let background = egui::Rect::from_min_size(pos, galley.size()).expand2(egui::vec2(8.0, 4.0));
    painter.rect_filled(background, 4.0, egui::Color32::from_black_alpha(192));
    painter.galley(pos, galley, egui::Color32::WHITE);
}
