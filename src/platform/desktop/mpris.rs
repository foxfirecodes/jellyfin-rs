use crate::{APP_NAME, platform::PlaybackIntent};
use anyhow::Result;
use async_channel::{Receiver, Sender};
use eframe::egui;
use futures_lite::future::{block_on, race};
use mpris_server::{Metadata, PlaybackStatus, Player, Time, TrackId};
use std::sync::{Arc, mpsc};

#[derive(PartialEq)]
pub(crate) struct Track {
    id: TrackId,
    title: String,
}

impl Track {
    pub(crate) fn new(title: String) -> Arc<Self> {
        let path = format!(
            "/org/mpris/MediaPlayer2/Track/{}",
            uuid::Uuid::new_v4().simple()
        );
        Arc::new(Self {
            id: TrackId::try_from(path).expect("valid MPRIS track path"),
            title,
        })
    }
}

#[derive(PartialEq)]
pub(crate) struct NowPlaying {
    pub track: Arc<Track>,
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    pub paused: bool,
    pub can_previous: bool,
    pub can_next: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Toggle,
    Transport(PlaybackIntent),
}

pub(crate) struct Command {
    track: TrackId,
    pub action: Action,
}

impl Command {
    pub(crate) fn applies_to(&self, track: &Track) -> bool {
        self.track == track.id
    }
}

pub(crate) struct MediaKeys {
    updates: Sender<Option<NowPlaying>>,
    pub commands: mpsc::Receiver<Command>,
}

impl MediaKeys {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let (updates, snapshots) = async_channel::bounded(1);
        let (send, commands) = mpsc::sync_channel(16);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Err(error) = block_on(serve(ctx, snapshots, send)) {
                eprintln!("Could not enable Linux media keys: {error:#}");
            }
        });
        Self { updates, commands }
    }

    pub(crate) fn update(&self, playing: Option<NowPlaying>) {
        let _ = self.updates.force_send(playing);
    }
}

async fn serve(
    ctx: egui::Context,
    snapshots: Receiver<Option<NowPlaying>>,
    send: mpsc::SyncSender<Command>,
) -> Result<()> {
    let player = Player::builder(&format!("jellyfin_rs.instance{}", std::process::id()))
        .identity(APP_NAME)
        .desktop_entry("jellyfin-rust")
        .build()
        .await?;
    let route = |action| {
        let ctx = ctx.clone();
        let send = send.clone();
        move |player: &Player| {
            if let Some(track) = player.metadata().trackid()
                && send.try_send(Command { track, action }).is_ok()
            {
                ctx.request_repaint();
            }
        }
    };
    player.connect_play_pause(route(Action::Toggle));
    player.connect_play(route(Action::Transport(PlaybackIntent::Pause(false))));
    player.connect_pause(route(Action::Transport(PlaybackIntent::Pause(true))));
    player.connect_stop(route(Action::Transport(PlaybackIntent::Stop)));
    player.connect_next(route(Action::Transport(PlaybackIntent::Next)));
    player.connect_previous(route(Action::Transport(PlaybackIntent::Previous)));
    race(
        async {
            player.run().await;
            Ok(())
        },
        publish(&player, snapshots),
    )
    .await
}

async fn publish(player: &Player, snapshots: Receiver<Option<NowPlaying>>) -> Result<()> {
    let mut previous = None;
    while let Ok(playing) = snapshots.recv().await {
        if playing == previous {
            continue;
        }
        let current = playing.as_ref();
        let position = Time::from_micros(
            current.map_or(0, |media| media.position_ms.max(0).saturating_mul(1000)),
        );
        player.set_position(position);
        let track = |media: Option<&NowPlaying>| {
            media.map(|media| (media.track.clone(), media.duration_ms))
        };
        if track(current) != track(previous.as_ref()) {
            let metadata = current.map_or_else(Metadata::new, |media| {
                let mut metadata = Metadata::builder()
                    .trackid(media.track.id.clone())
                    .title(media.track.title.as_str());
                if let Some(duration) = media.duration_ms {
                    metadata = metadata.length(Time::from_micros(duration.saturating_mul(1000)));
                }
                metadata.build()
            });
            player.set_metadata(metadata).await?;
        }
        player.set_can_play(current.is_some()).await?;
        player.set_can_pause(current.is_some()).await?;
        player
            .set_can_go_previous(current.is_some_and(|media| media.can_previous))
            .await?;
        player
            .set_can_go_next(current.is_some_and(|media| media.can_next))
            .await?;
        let status = match current {
            None => PlaybackStatus::Stopped,
            Some(media) if media.paused => PlaybackStatus::Paused,
            Some(_) => PlaybackStatus::Playing,
        };
        player.set_playback_status(status).await?;
        previous = playing;
    }
    Ok(())
}
