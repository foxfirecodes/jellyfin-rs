use anyhow::{Result, bail, ensure};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_play::{Play, PlayMediaInfo, PlayMessage, PlayState, PlayVideoOverlayVideoRenderer};

pub(super) struct Engine {
    play: Play,
    bus: gst::Bus,
    requested_pause: bool,
    state: PlayState,
    prepared: bool,
    percent: u32,
    seeking: bool,
    info: Option<PlayMediaInfo>,
    rate: f64,
}

pub(super) enum Event {
    Ready,
    SeekDone,
    End,
}

impl Engine {
    pub(super) fn new(
        renderer: Option<PlayVideoOverlayVideoRenderer>,
        audio_only: bool,
    ) -> Result<Self> {
        ensure!(
            gst::ElementFactory::find("playbin3").is_some(),
            "GStreamer is missing playbin3. Install the GStreamer base plugins."
        );
        let play = Play::new(renderer);
        if !audio_only && let Ok(pipeline) = play.pipeline().downcast::<gst::Bin>() {
            pipeline.connect_deep_element_added(|_, _, element| {
                if element
                    .factory()
                    .is_some_and(|factory| factory.name() == "pulsesink")
                {
                    // PipeWire's PulseAudio server can grant less than the requested buffer.
                    // Leave headroom for brief stalls in demuxing, decoding, or scheduling.
                    let buffer_time = element.property::<i64>("buffer-time");
                    element.set_property("buffer-time", buffer_time.max(400_000));
                }
            });
        }
        let mut config = play.config();
        config.set_position_update_interval(100);
        config.set_seek_accurate(true);
        play.set_config(config)?;
        play.set_video_track_enabled(!audio_only);
        // Prefer playbin3 for stream selection and the current adaptive demuxers.
        let bus = play.message_bus();
        Ok(Self {
            play,
            bus,
            requested_pause: true,
            state: PlayState::Stopped,
            prepared: false,
            percent: 100,
            seeking: false,
            info: None,
            rate: 1.0,
        })
    }

    pub(super) fn open(&self, uri: &str) {
        self.play.set_uri(Some(uri));
        self.play.pause();
    }

    pub(super) fn pump(&mut self, mut notify: impl FnMut(Event)) -> Result<()> {
        while let Some(message) = self.bus.pop() {
            match PlayMessage::parse(&message) {
                Ok(PlayMessage::StateChanged(event)) => {
                    self.state = event.state();
                    if !self.prepared
                        && matches!(self.state, PlayState::Paused | PlayState::Playing)
                    {
                        self.prepared = true;
                        notify(Event::Ready);
                    }
                }
                Ok(PlayMessage::Buffering(event)) => self.percent = event.percent(),
                Ok(PlayMessage::SeekDone(_)) => {
                    self.seeking = false;
                    self.rate = self.play.rate();
                    notify(Event::SeekDone);
                }
                Ok(PlayMessage::MediaInfoUpdated(event)) => {
                    self.info = Some(event.media_info().clone());
                }
                Ok(PlayMessage::EndOfStream(_)) => notify(Event::End),
                Ok(PlayMessage::Error(error)) => {
                    let error = error.error();
                    // GstPlay prepends the library's summary to the detailed message and debug
                    // output, which can include the authenticated URI.
                    if let Some((_, summary)) = error
                        .message()
                        .lines()
                        .next()
                        .and_then(|line| line.strip_prefix("Error from element "))
                        .and_then(|line| line.split_once(": "))
                        .filter(|(_, summary)| !summary.contains("://"))
                    {
                        bail!("GStreamer playback failed. {summary}");
                    }
                    bail!(
                        "GStreamer playback error ({:?}, code {})",
                        error.domain(),
                        error.code()
                    );
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn pause(&mut self, paused: bool) {
        self.requested_pause = paused;
        if paused {
            self.play.pause();
        } else {
            self.play.play();
        }
    }

    pub(super) fn seek(&mut self, millis: i64) {
        self.seeking = true;
        self.play
            .seek(gst::ClockTime::from_mseconds(millis.max(0) as u64));
    }

    pub(super) fn position(&self) -> Option<i64> {
        self.play.position().map(|time| time.mseconds() as i64)
    }

    pub(super) fn duration(&self) -> Option<i64> {
        self.play
            .duration()
            .or_else(|| self.info.as_ref()?.duration())
            .map(|time| time.mseconds() as i64)
    }

    pub(super) fn ready(&self) -> bool {
        self.prepared
    }

    pub(super) fn buffering(&self) -> bool {
        self.state == PlayState::Buffering || self.percent < 100 || self.seeking
    }

    pub(super) fn paused(&self) -> bool {
        self.requested_pause
    }

    pub(super) fn volume(&self, volume: f64, muted: bool) {
        self.play.set_volume(volume);
        self.play.set_mute(muted);
    }

    pub(super) fn user_rate(&mut self, rate: f64) {
        if (self.rate - rate).abs() > 0.001 {
            self.play.set_rate(rate);
            self.rate = rate;
        }
    }

    pub(super) fn sync_rate(&mut self, rate: f64) -> bool {
        if (self.rate - rate).abs() < 0.001 {
            return true;
        }
        // A flushing seek for every clock correction can make a slow stream unusable.
        let change = gst::event::Seek::new(
            rate,
            gst::SeekFlags::INSTANT_RATE_CHANGE,
            gst::SeekType::None,
            gst::ClockTime::NONE,
            gst::SeekType::None,
            gst::ClockTime::NONE,
        );
        let accepted = self.play.pipeline().send_event(change);
        if accepted {
            self.rate = rate;
        }
        accepted
    }

    pub(super) fn info(&self) -> Option<&PlayMediaInfo> {
        self.info.as_ref()
    }

    pub(super) fn playback_details(&self) -> crate::jellyfin::PlaybackDetails {
        use gstreamer_play::prelude::*;
        let mut rows = vec![("Player", "GStreamer".into())];
        if let Some(container) = self.info.as_ref().and_then(PlayMediaInfo::container_format) {
            rows.push(("Stream container", container.to_string()));
        }
        if let Some(video) = self.play.current_video_track() {
            if let Some(codec) = video.codec() {
                rows.push(("Video codec", codec.to_string()));
            }
            if video.width() > 0 && video.height() > 0 {
                rows.push((
                    "Decoded size",
                    format!("{} × {}", video.width(), video.height()),
                ));
            }
        }
        if let Some(audio) = self.play.current_audio_track() {
            if let Some(codec) = audio.codec() {
                rows.push(("Audio codec", codec.to_string()));
            }
            if audio.channels() > 0 && audio.sample_rate() > 0 {
                rows.push((
                    "Audio format",
                    format!("{} ch · {} Hz", audio.channels(), audio.sample_rate()),
                ));
            }
        }
        if self.percent < 100 {
            rows.push(("Pipeline buffering", format!("{}%", self.percent)));
        }
        if let Ok(pipeline) = self.play.pipeline().downcast::<gst::Bin>() {
            let mut elements = pipeline.iterate_recurse();
            while let Ok(Some(element)) = elements.next() {
                if let Some(factory) = element.factory()
                    && factory.klass().contains("Decoder/Video")
                    && element
                        .static_pad("src")
                        .and_then(|pad| pad.current_caps())
                        .is_some()
                {
                    rows.push(("Video decoder", factory.name().to_string()));
                    break;
                }
            }
        }
        rows
    }

    pub(super) fn audio(&self, id: i32) {
        let _ = self.play.set_audio_track(id);
    }

    pub(super) fn subtitle(&self, id: Option<i32>) {
        self.play.set_subtitle_track_enabled(id.is_some());
        if let Some(id) = id {
            let _ = self.play.set_subtitle_track(id);
        }
    }

    pub(super) fn audio_id(&self) -> Option<i32> {
        use gstreamer_play::prelude::*;
        self.play.current_audio_track().map(|track| track.index())
    }

    pub(super) fn subtitle_id(&self) -> Option<i32> {
        use gstreamer_play::prelude::*;
        self.play
            .current_subtitle_track()
            .map(|track| track.index())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.play.stop();
    }
}
