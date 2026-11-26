use crate::{
    jellyfin::{Client, Item, PlayMethod, PlaybackPosition, ReportKind, Stream},
    job::Job,
    platform::{Host, Player, PlayerStatus},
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
        retry: Option<(Item, i64)>,
        ended: Ended,
    },
}

pub struct Opening {
    item: Item,
    start_ms: i64,
    force_transcode: bool,
    stream: Job<Stream>,
}

pub struct Active {
    item: Item,
    player: Player,
    reporter: Reporter,
    position: PlaybackPosition,
    last_progress: Instant,
    started: bool,
    can_retry: bool,
}

#[cfg(not(target_os = "android"))]
pub struct PlayerView<'a> {
    pub item: &'a Item,
    pub player: Option<&'a mut Player>,
    pub position: PlaybackPosition,
    pub started: bool,
    pub audio_only: bool,
}

pub enum Update {
    None,
    Ended(Ended),
}

pub struct Ended {
    pub item_id: String,
    pub completed: bool,
    pub error: Option<String>,
}

impl Playback {
    pub fn start(&mut self, ctx: &egui::Context, client: &Client, item: Item, start_ms: i64) {
        *self = Self::open(ctx, client, item, start_ms, false);
    }

    fn open(
        ctx: &egui::Context,
        client: &Client,
        item: Item,
        start_ms: i64,
        force_transcode: bool,
    ) -> Self {
        let client = client.clone();
        let target = item.clone();
        let stream = Job::start(ctx, move || {
            client.stream(&target, start_ms, force_transcode)
        });
        Self::Opening(Opening {
            item,
            start_ms,
            force_transcode,
            stream,
        })
    }

    pub fn busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub fn stop(&mut self) {
        self.end(false);
    }

    pub fn replace(&mut self) {
        self.end(true);
    }

    fn end(&mut self, transitioning: bool) {
        #[cfg(not(target_os = "android"))]
        let _ = transitioning;
        match self {
            Self::Opening(_) => *self = Self::Idle,
            Self::Active(active) => {
                active.can_retry = false;
                #[cfg(target_os = "android")]
                active.player.stop(transitioning);
                #[cfg(not(target_os = "android"))]
                active.player.stop();
            }
            Self::Saving { retry, .. } => *retry = None,
            Self::Idle => {}
        }
    }

    #[cfg(any(feature = "flow-qa", target_os = "android"))]
    pub fn label(&self) -> Option<(&str, bool)> {
        match self {
            Self::Opening(opening) => Some((opening.item.title(), false)),
            Self::Active(active) => Some((active.item.title(), active.started)),
            _ => None,
        }
    }

    #[cfg(feature = "flow-qa")]
    pub fn position(&self) -> Option<PlaybackPosition> {
        match self {
            Self::Active(active) if active.started => Some(active.position),
            _ => None,
        }
    }

    #[cfg(not(target_os = "android"))]
    pub fn view(&mut self) -> Option<PlayerView<'_>> {
        match self {
            Self::Opening(opening) => Some(PlayerView {
                item: &opening.item,
                player: None,
                position: PlaybackPosition {
                    millis: opening.start_ms,
                    paused: false,
                },
                started: false,
                audio_only: opening.item.kind.audio(),
            }),
            Self::Active(active) => Some(PlayerView {
                item: &active.item,
                player: Some(&mut active.player),
                position: active.position,
                started: active.started,
                audio_only: active.item.kind.audio(),
            }),
            _ => None,
        }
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

    pub fn poll(&mut self, ctx: &egui::Context, client: &Client, host: &Host) -> Update {
        #[cfg(not(target_os = "android"))]
        let _ = host;
        match self {
            Self::Idle => {}
            Self::Opening(opening) => {
                let Some(result) = opening.stream.take() else {
                    return Update::None;
                };
                match result.and_then(|stream| {
                    #[cfg(target_os = "android")]
                    let player = Player::open(
                        host,
                        &stream,
                        &opening.item.playback_title(),
                        opening.start_ms,
                    )?;
                    #[cfg(not(target_os = "android"))]
                    let player = Player::open(ctx, &stream, opening.start_ms)?;
                    let can_retry =
                        !opening.force_transcode && stream.source.method != PlayMethod::Transcode;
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
                            item,
                            player,
                            reporter,
                            can_retry,
                            position: PlaybackPosition {
                                millis: opening.start_ms,
                                paused: false,
                            },
                            last_progress: Instant::now(),
                            started: false,
                        });
                    }
                    Err(error) => {
                        let ended = Ended {
                            item_id: opening.item.id.clone(),
                            completed: false,
                            error: Some(format!("{error:#}")),
                        };
                        *self = Self::Idle;
                        return Update::Ended(ended);
                    }
                }
            }
            Self::Active(active) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                match active.player.status() {
                    PlayerStatus::Loading => {}
                    PlayerStatus::Playing(position) => {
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
                        let retry = (error.is_some() && active.can_retry)
                            .then(|| (active.item.clone(), position.millis));
                        if !active.started && !completed {
                            if let Some((item, start_ms)) = retry {
                                *self = Self::open(ctx, client, item, start_ms, true);
                            } else {
                                let ended = Ended {
                                    item_id: active.item.id.clone(),
                                    completed,
                                    error,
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
                            };
                            *self = Self::Saving { done, retry, ended };
                        }
                    }
                }
            }
            Self::Saving { done, retry, ended } => {
                if let Some(result) = done.take() {
                    if let Some((item, start_ms)) = retry.take() {
                        *self = Self::open(ctx, client, item, start_ms, true);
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
            Self::Active(active) if active.started => {
                let position = match active.player.status() {
                    PlayerStatus::Playing(position) | PlayerStatus::Finished { position, .. }
                        if position.millis >= 0 =>
                    {
                        position
                    }
                    _ => active.position,
                };
                #[cfg(target_os = "android")]
                active.player.stop(false);
                #[cfg(not(target_os = "android"))]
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
pub fn checkpoint(key: i64, millis: i64) {
    let sender = ANDROID_CHECKPOINT.lock().ok().and_then(|current| {
        let (active, sender) = current.as_ref()?;
        (*active == key).then(|| sender.upgrade()).flatten()
    });
    if let Some(sender) = sender {
        sender.send(
            ReportKind::Progress,
            PlaybackPosition {
                millis,
                paused: true,
            },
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
