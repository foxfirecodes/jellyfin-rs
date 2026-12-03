#[cfg(target_os = "android")]
use crate::cache::Cache;
use crate::platform::Host;
#[cfg(not(target_os = "android"))]
use crate::platform::PlayerPreferences;
#[cfg(target_os = "linux")]
use crate::platform::mpris;
use crate::{
    jellyfin::{
        Client, Item, NoCompatibleStream, PlayMethod, PlaybackPosition, ReportKind, Stream,
    },
    job::Job,
    platform::{Player, PlayerStatus},
};
use anyhow::Result;
use eframe::egui;
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[cfg(target_os = "android")]
use std::sync::Weak;
#[cfg(any(target_os = "android", test))]
mod journal;
#[cfg(target_os = "android")]
pub use journal::Journal;

pub enum Playback {
    Idle,
    Opening(Opening),
    Active(Active),
    Saving {
        done: Job<()>,
        retry: Option<(Item, i64, bool, String)>,
        ended: Ended,
    },
}

pub struct Opening {
    item: Item,
    start_ms: i64,
    fallback: Option<String>,
    sync: bool,
    #[cfg(not(target_os = "android"))]
    stream: Job<Stream>,
    #[cfg(target_os = "android")]
    stream: Option<Job<Stream>>,
    #[cfg(target_os = "android")]
    player: Option<Player>,
}

impl Opening {
    fn end(&self, error: Option<String>, rejected_subtitle: Option<i32>) -> Update {
        #[cfg(target_os = "android")]
        if let Some(player) = &self.player {
            player.stop();
        }
        Update::Ended(Ended {
            item_id: self.item.id.clone(),
            completed: false,
            error,
            rejected_subtitle,
            sync: self.sync,
        })
    }
}

pub struct Active {
    item: Item,
    #[cfg(target_os = "linux")]
    media_track: Arc<mpris::Track>,
    player: Player,
    reporter: Reporter,
    position: PlaybackPosition,
    last_progress: Instant,
    started: bool,
    can_retry: bool,
    sync: bool,
    buffering: bool,
}

#[cfg(not(target_os = "android"))]
pub struct PlayerView<'a> {
    pub item: &'a Item,
    pub player: Option<&'a mut Player>,
    pub position: PlaybackPosition,
    pub started: bool,
    pub buffering: bool,
    pub audio_only: bool,
    pub sync: bool,
}

#[cfg(not(target_os = "android"))]
impl<'a> PlayerView<'a> {
    pub fn loading(item: &'a Item, start_ms: i64, sync: bool) -> Self {
        Self {
            item,
            player: None,
            position: PlaybackPosition {
                millis: start_ms,
                paused: sync,
            },
            started: false,
            buffering: false,
            audio_only: item.kind.audio(),
            sync,
        }
    }
}

pub enum Update {
    None,
    Ended(Ended),
}

pub struct Ended {
    pub item_id: String,
    pub completed: bool,
    pub error: Option<String>,
    pub rejected_subtitle: Option<i32>,
    pub sync: bool,
}

impl Playback {
    pub fn start(&mut self, ctx: &egui::Context, client: &Client, item: Item, start_ms: i64) {
        *self = Self::open(ctx, client, item, start_ms, None, false);
    }

    pub fn start_sync(&mut self, ctx: &egui::Context, client: &Client, item: Item, start_ms: i64) {
        *self = Self::open(ctx, client, item, start_ms, None, true);
    }

    pub fn sync_sample(&self) -> Option<(PlaybackPosition, bool)> {
        match self {
            Self::Active(active) if active.sync && active.started => {
                Some((active.position, active.buffering))
            }
            _ => None,
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn set_sync_rate(&mut self, rate: f64) {
        if let Self::Active(active) = self
            && active.sync
        {
            active.player.set_sync_rate(rate);
        }
    }

    pub fn solo_group_seed(&self) -> Option<(String, PlaybackPosition)> {
        match self {
            Self::Active(active) if !active.sync && !active.item.kind.live() => {
                Some((active.item.id.clone(), active.position))
            }
            _ => None,
        }
    }

    pub fn sync_control(&self, pause: Option<bool>, position: Option<i64>) {
        if let Self::Active(active) = self
            && active.sync
        {
            let position = position.map(|millis| {
                active
                    .item
                    .duration_ms()
                    .map_or(millis, |duration| millis.min((duration - 150).max(0)))
            });
            active.player.sync_control(pause, position);
        }
    }

    pub fn stop_sync(&mut self) {
        if self.in_sync() {
            self.stop();
        }
    }

    pub fn detach_sync(&mut self) {
        if let Self::Active(active) = self
            && active.sync
        {
            active.sync = false;
            #[cfg(target_os = "android")]
            active.player.detach_sync();
        }
    }

    pub fn in_sync(&self) -> bool {
        match self {
            Self::Opening(opening) => opening.sync,
            Self::Active(active) => active.sync,
            Self::Saving { ended, .. } => ended.sync,
            Self::Idle => false,
        }
    }

    fn open(
        ctx: &egui::Context,
        client: &Client,
        item: Item,
        start_ms: i64,
        fallback: Option<String>,
        sync: bool,
    ) -> Self {
        #[cfg(not(target_os = "android"))]
        let stream = {
            let client = client.clone();
            let target = item.clone();
            let force_transcode = fallback.is_some();
            Job::start(ctx, move || {
                client.stream(
                    &target,
                    start_ms,
                    force_transcode,
                    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
                    Host::native_video_requested(),
                )
            })
        };
        #[cfg(target_os = "android")]
        let _ = client;
        ctx.request_repaint();
        Self::Opening(Opening {
            item,
            start_ms,
            fallback,
            sync,
            #[cfg(not(target_os = "android"))]
            stream,
            #[cfg(target_os = "android")]
            stream: None,
            #[cfg(target_os = "android")]
            player: None,
        })
    }

    pub fn busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub fn saving_item(&self) -> Option<&str> {
        match self {
            Self::Saving { ended, .. } => Some(&ended.item_id),
            _ => None,
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn saving_completed_item(&self) -> bool {
        matches!(self, Self::Saving { ended, .. } if ended.completed && !ended.sync)
    }

    pub fn stop(&mut self) {
        self.stop_playback(false);
    }

    pub fn stop_for_transition(&mut self) {
        self.stop_playback(true);
    }

    fn stop_playback(&mut self, _transition: bool) {
        match self {
            Self::Opening(_opening) => {
                #[cfg(target_os = "android")]
                if let Some(player) = &_opening.player {
                    player.stop();
                }
                *self = Self::Idle;
            }
            Self::Active(active) => {
                active.can_retry = false;
                #[cfg(target_os = "android")]
                active.player.stop_with_transition(_transition);
                #[cfg(not(target_os = "android"))]
                active.player.stop();
            }
            Self::Saving { retry, .. } => *retry = None,
            Self::Idle => {}
        }
    }

    #[cfg(feature = "flow-qa")]
    pub fn label(&self) -> Option<(String, bool)> {
        let (item, started) = match self {
            Self::Opening(opening) => (&opening.item, false),
            Self::Active(active) => (&active.item, active.started),
            #[cfg(not(target_os = "android"))]
            Self::Saving {
                retry: Some((item, ..)),
                ..
            } => (item, false),
            _ => return None,
        };
        let title = if item.kind == crate::jellyfin::ItemKind::Episode {
            item.playback_title()
        } else {
            item.title().to_owned()
        };
        Some((title, started))
    }

    #[cfg(feature = "flow-qa")]
    pub fn position(&self) -> Option<PlaybackPosition> {
        match self {
            Self::Active(active) if active.started => Some(active.position),
            _ => None,
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn view<'a>(&'a mut self, pending: Option<(&'a Item, i64)>) -> Option<PlayerView<'a>> {
        match self {
            Self::Opening(opening) => Some(PlayerView::loading(
                &opening.item,
                opening.start_ms,
                opening.sync,
            )),
            Self::Active(active) => Some(PlayerView {
                item: &active.item,
                player: Some(&mut active.player),
                position: active.position,
                started: active.started,
                buffering: active.buffering,
                audio_only: active.item.kind.audio(),
                sync: active.sync,
            }),
            Self::Saving {
                retry: Some((item, start_ms, sync, _)),
                ..
            } => Some(PlayerView::loading(item, *start_ms, *sync)),
            _ => pending.map(|(item, start_ms)| PlayerView::loading(item, start_ms, false)),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn now_playing(
        &self,
        (can_previous, can_next): (bool, bool),
    ) -> Option<mpris::NowPlaying> {
        let Self::Active(active) = self else {
            return None;
        };
        active.started.then(|| mpris::NowPlaying {
            track: active.media_track.clone(),
            position_ms: active.position.millis,
            duration_ms: active
                .player
                .controls()
                .duration_ms
                .or_else(|| active.item.duration_ms()),
            paused: active.position.paused,
            can_previous,
            can_next,
        })
    }

    #[cfg(not(target_os = "android"))]
    pub fn favorite_changed(&mut self, item_id: &str, favorite: bool) {
        if let Self::Active(active) = self
            && active.item.id == item_id
        {
            active
                .item
                .user_data
                .get_or_insert_with(Default::default)
                .is_favorite = Some(favorite);
        }
    }

    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        host: &Host,
        #[cfg(target_os = "android")] cache: Option<&Arc<Cache>>,
        #[cfg(not(target_os = "android"))] preferences: PlayerPreferences,
    ) -> Update {
        match self {
            Self::Idle => {}
            Self::Opening(opening) => {
                #[cfg(target_os = "android")]
                {
                    if opening.player.is_none() {
                        match Player::show(
                            host,
                            client,
                            cache,
                            &opening.item,
                            opening.start_ms,
                            opening.sync,
                        ) {
                            Ok(player) => opening.player = Some(player),
                            Err(error) => {
                                let ended = opening.end(Some(format!("{error:#}")), None);
                                *self = Self::Idle;
                                return ended;
                            }
                        }
                    }
                    if let PlayerStatus::Finished { error, .. } =
                        opening.player.as_ref().unwrap().status()
                    {
                        let ended = opening.end(error, None);
                        *self = Self::Idle;
                        return ended;
                    }
                }
                #[cfg(target_os = "android")]
                let stream = opening.stream.get_or_insert_with(|| {
                    let (host, client, item) = (host.clone(), client.clone(), opening.item.clone());
                    let (start_ms, force_transcode) =
                        (opening.start_ms, opening.fallback.is_some());
                    Job::start(ctx, move || {
                        let profile = host.media3_profile()?;
                        client.stream(&item, start_ms, force_transcode, profile)
                    })
                });
                #[cfg(not(target_os = "android"))]
                let stream = &mut opening.stream;
                let Some(result) = stream.take() else {
                    return Update::None;
                };
                match result.and_then(|mut stream| {
                    if let Some(reason) = &opening.fallback {
                        stream
                            .details
                            .insert(1, ("Playback fallback", reason.clone()));
                    }
                    #[cfg(target_os = "android")]
                    let player = {
                        opening.player.as_ref().unwrap().load(&stream)?;
                        opening.player.take().unwrap()
                    };
                    #[cfg(not(target_os = "android"))]
                    let player = Player::open(
                        ctx,
                        host,
                        &stream,
                        opening.start_ms,
                        opening.sync,
                        preferences.for_playback(opening.sync),
                    )?;
                    let can_retry =
                        opening.fallback.is_none() && stream.source.method != PlayMethod::Transcode;
                    Ok((player, stream, can_retry))
                }) {
                    Ok((player, stream, can_retry)) => {
                        let item = opening.item.clone();
                        let reporter = Reporter::new(
                            ctx,
                            client.clone(),
                            item.clone(),
                            stream,
                            #[cfg(target_os = "android")]
                            player.checkpoint_key(),
                            #[cfg(target_os = "android")]
                            host.journal(),
                        );
                        *self = Self::Active(Active {
                            #[cfg(target_os = "linux")]
                            media_track: mpris::Track::new(item.playback_title()),
                            item,
                            player,
                            reporter,
                            can_retry,
                            position: PlaybackPosition {
                                millis: opening.start_ms,
                                paused: opening.sync,
                            },
                            last_progress: Instant::now(),
                            started: false,
                            sync: opening.sync,
                            buffering: true,
                        });
                    }
                    Err(error) => {
                        let rejected_subtitle = opening
                            .item
                            .playback_options
                            .subtitle
                            .filter(|index| *index >= 0 && error.is::<NoCompatibleStream>());
                        let ended = opening.end(Some(format!("{error:#}")), rejected_subtitle);
                        *self = Self::Idle;
                        return ended;
                    }
                }
            }
            Self::Active(active) => {
                #[cfg(not(target_os = "android"))]
                active.player.set_preferences(preferences, active.sync);
                ctx.request_repaint_after(Duration::from_millis(200));
                match active.player.status() {
                    PlayerStatus::Loading => active.buffering = true,
                    PlayerStatus::Playing {
                        position,
                        buffering,
                    } => {
                        active.buffering = buffering;
                        if !active.started {
                            active.started = true;
                            active.reporter.progress(ReportKind::Started, position);
                            active.last_progress = Instant::now();
                        } else if active.position.paused != position.paused
                            || (active.position.millis - position.millis).abs() > 2_000
                            || active.last_progress.elapsed()
                                >= Duration::from_secs(if cfg!(target_os = "android") {
                                    4
                                } else {
                                    8
                                })
                        {
                            active.reporter.progress(ReportKind::Progress, position);
                            active.last_progress = Instant::now();
                        }
                        active.position = position;
                    }
                    PlayerStatus::Finished {
                        mut position,
                        completed,
                        error,
                    } => {
                        if position.millis < 0 {
                            position = active.position;
                        }
                        if completed {
                            position.millis = active
                                .item
                                .duration_ms()
                                .unwrap_or(position.millis)
                                .max(position.millis);
                        }
                        let retry = error.as_ref().filter(|_| active.can_retry).map(|error| {
                            (
                                active.item.clone(),
                                position.millis,
                                active.sync,
                                error.clone(),
                            )
                        });
                        if !active.started && !completed {
                            if let Some((item, start_ms, sync, reason)) = retry {
                                *self = Self::open(ctx, client, item, start_ms, Some(reason), sync);
                            } else {
                                let ended = Ended {
                                    item_id: active.item.id.clone(),
                                    completed,
                                    error,
                                    rejected_subtitle: None,
                                    sync: active.sync,
                                };
                                *self = Self::Idle;
                                return Update::Ended(ended);
                            }
                        } else {
                            if !active.started {
                                active.reporter.progress(ReportKind::Started, position);
                            }
                            let done = active.reporter.finish(position);
                            let ended = Ended {
                                item_id: active.item.id.clone(),
                                completed,
                                error,
                                rejected_subtitle: None,
                                sync: active.sync,
                            };
                            *self = Self::Saving { done, retry, ended };
                        }
                    }
                }
            }
            Self::Saving { done, retry, ended } => {
                if let Some(result) = done.take() {
                    if let Some((item, start_ms, sync, reason)) = retry.take() {
                        *self = Self::open(ctx, client, item, start_ms, Some(reason), sync);
                    } else {
                        let error = ended.error.take().or_else(|| {
                            result
                                .err()
                                .map(|_| "Could not sync playback position to Jellyfin".into())
                        });
                        let result = Ended {
                            item_id: std::mem::take(&mut ended.item_id),
                            completed: ended.completed,
                            error,
                            rejected_subtitle: None,
                            sync: ended.sync,
                        };
                        *self = Self::Idle;
                        return Update::Ended(result);
                    }
                }
            }
        }
        if matches!(self, Self::Active(_)) {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        Update::None
    }

    pub fn close(&mut self) {
        let done = match self {
            #[cfg(target_os = "android")]
            Self::Opening(opening) => {
                if let Some(player) = &opening.player {
                    player.stop();
                }
                None
            }
            Self::Active(active) if active.started => {
                let position = match active.player.status() {
                    PlayerStatus::Playing { position, .. }
                    | PlayerStatus::Finished { position, .. }
                        if position.millis >= 0 =>
                    {
                        position
                    }
                    _ => active.position,
                };
                active.player.stop();
                Some(active.reporter.finish(position))
            }
            Self::Saving { .. } => {
                let Self::Saving { done, .. } = std::mem::replace(self, Self::Idle) else {
                    unreachable!()
                };
                Some(done)
            }
            _ => None,
        };
        *self = Self::Idle;
        if let Some(done) = done {
            let _ = done.0.recv_timeout(Duration::from_secs(2));
        }
    }
}

struct Reporter(Arc<ReportSender>);

struct ReportSender {
    channel: Mutex<Option<mpsc::Sender<Report>>>,
    #[cfg(target_os = "android")]
    capture: Option<journal::Capture>,
}

struct Report {
    kind: ReportKind,
    position: PlaybackPosition,
    completion: Option<mpsc::Sender<Result<()>>>,
    #[cfg(target_os = "android")]
    saved: Option<uuid::Uuid>,
}

#[cfg(target_os = "android")]
static ANDROID_CHECKPOINT: Mutex<Option<(i64, Weak<ReportSender>)>> = Mutex::new(None);

#[cfg(target_os = "android")]
pub fn checkpoint(key: i64, millis: i64, paused: bool) {
    let sender = ANDROID_CHECKPOINT.lock().ok().and_then(|current| {
        let (active, sender) = current.as_ref()?;
        (*active == key).then(|| sender.upgrade()).flatten()
    });
    if let Some(sender) = sender {
        sender.send(
            ReportKind::Progress,
            PlaybackPosition { millis, paused },
            None,
        );
    }
}

impl ReportSender {
    fn send(
        &self,
        kind: ReportKind,
        position: PlaybackPosition,
        completion: Option<mpsc::Sender<Result<()>>>,
    ) {
        let Ok(mut channel) = self.channel.lock() else {
            return;
        };
        let Some(sender) = channel.as_ref() else {
            return;
        };
        let stopped = completion.is_some();
        let _ = sender.send(Report {
            kind,
            position,
            completion,
            #[cfg(target_os = "android")]
            saved: self
                .capture
                .as_ref()
                .and_then(|capture| capture.record(position)),
        });
        if stopped {
            // An Activity pause can arrive on the Android thread while Rust is stopping.
            *channel = None;
        }
    }
}

impl Reporter {
    fn new(
        ctx: &egui::Context,
        client: Client,
        item: Item,
        stream: Stream,
        #[cfg(target_os = "android")] key: i64,
        #[cfg(target_os = "android")] journal: Option<&Journal>,
    ) -> Self {
        let (channel, recv) = mpsc::channel::<Report>();
        #[cfg(target_os = "android")]
        let capture =
            journal.and_then(|journal| journal::Capture::new(journal, &client, &item, &stream));
        let send = Arc::new(ReportSender {
            channel: Mutex::new(Some(channel)),
            #[cfg(target_os = "android")]
            capture: capture.clone(),
        });
        #[cfg(target_os = "android")]
        if let Ok(mut current) = ANDROID_CHECKPOINT.lock() {
            *current = Some((key, Arc::downgrade(&send)));
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(report) = recv.recv() {
                let attempt =
                    || client.report(&item.id, &stream.source, report.kind, report.position);
                let mut result = attempt();
                if cfg!(target_os = "android")
                    && result.is_err()
                    && (report.completion.is_some() || report.position.paused)
                {
                    result = attempt();
                }
                #[cfg(target_os = "android")]
                if result.is_ok()
                    && !matches!(report.kind, ReportKind::Started)
                    && let (Some(capture), Some(id)) = (&capture, report.saved)
                {
                    capture.acknowledge(id);
                }
                if let Some(done) = report.completion {
                    let _ = done.send(result);
                    ctx.request_repaint();
                    break;
                }
            }
        });
        Self(send)
    }

    fn progress(&self, kind: ReportKind, position: PlaybackPosition) {
        self.0.send(kind, position, None);
    }

    fn finish(&self, position: PlaybackPosition) -> Job<()> {
        let (send, recv) = mpsc::channel();
        self.0.send(ReportKind::Stopped, position, Some(send));
        Job(recv)
    }
}
