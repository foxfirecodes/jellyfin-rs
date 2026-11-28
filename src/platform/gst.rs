use anyhow::{Result, bail};
use gstreamer as gst;
#[cfg(not(target_os = "android"))]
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
    #[cfg(target_os = "android")]
    Size(u32, u32),
    #[cfg(target_os = "android")]
    MediaChanged,
}

impl Engine {
    pub(super) fn new(
        renderer: Option<PlayVideoOverlayVideoRenderer>,
        audio_only: bool,
    ) -> Result<Self> {
        let play = Play::new(renderer);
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
                #[cfg(target_os = "android")]
                Ok(PlayMessage::VideoDimensionsChanged(event)) => {
                    notify(Event::Size(event.width(), event.height()));
                }
                Ok(PlayMessage::MediaInfoUpdated(event)) => {
                    self.info = Some(event.media_info().clone());
                    #[cfg(target_os = "android")]
                    notify(Event::MediaChanged);
                }
                Ok(PlayMessage::EndOfStream(_)) => notify(Event::End),
                Ok(PlayMessage::Error(error)) => {
                    // The debug details can include the authenticated URI.
                    bail!(
                        "GStreamer playback error ({:?}, code {})",
                        error.error().domain(),
                        error.error().code()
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

    #[cfg(not(target_os = "android"))]
    pub(super) fn ready(&self) -> bool {
        self.prepared
    }

    #[cfg(not(target_os = "android"))]
    pub(super) fn buffering(&self) -> bool {
        self.state == PlayState::Buffering || self.percent < 100 || self.seeking
    }

    #[cfg(target_os = "android")]
    pub(super) fn buffer_percent(&self) -> u32 {
        self.percent
    }

    #[cfg(target_os = "android")]
    pub(super) fn running(&self) -> bool {
        !self.requested_pause && self.state == PlayState::Playing
    }

    #[cfg(not(target_os = "android"))]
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

    #[cfg(not(target_os = "android"))]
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
