use super::{Session, flow_qa, play_queue::Play};
use crate::{
    jellyfin::{
        Client, Item, ItemKind,
        remote::{Incoming, Play as RemotePlay, Receiver, TICKS_PER_MS, Transport},
    },
    job::Job,
    platform::PlaybackIntent,
};
use anyhow::ensure;
use eframe::egui;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(3);

enum MenuAction {
    Select(Option<String>),
    Control(Transport),
    Close,
}

#[derive(Default)]
pub(super) struct Remote {
    pub menu_open: bool,
    targets: Vec<Receiver>,
    selected: Option<String>,
    targets_job: Option<Job<Vec<Receiver>>>,
    next_refresh: Option<Instant>,
    outgoing: Option<Job<()>>,
    incoming: Option<Job<(super::play_queue::Selection, Play)>>,
    notice: Option<String>,
    advertised: Option<bool>,
    advertising: Option<(bool, Job<()>)>,
    retry_capabilities: Option<Instant>,
}

impl Remote {
    pub fn open(&mut self) {
        self.menu_open = true;
        self.next_refresh = None;
        self.notice = None;
    }

    pub fn reconnected(&mut self) {
        self.advertised = None;
        self.retry_capabilities = None;
    }

    pub fn advertise(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        online: bool,
        available: bool,
    ) {
        let now = Instant::now();
        if let Some((wanted, result)) = self
            .advertising
            .as_ref()
            .and_then(|(wanted, job)| job.take().map(|result| (*wanted, result)))
        {
            self.advertising = None;
            if result.is_ok() && online {
                self.advertised = Some(wanted);
            } else {
                self.retry_capabilities = Some(now + REFRESH);
            }
        }
        if online && self.advertised != Some(available) && self.advertising.is_none() {
            if let Some(retry) = self.retry_capabilities.filter(|&retry| retry > now) {
                ctx.request_repaint_after(retry - now);
                return;
            }
            let client = client.clone();
            self.advertising = Some((
                available,
                Job::start(ctx, move || client.publish_receiver(available)),
            ));
        }
    }

    pub fn update(&mut self, ctx: &egui::Context, client: &Client) {
        let now = Instant::now();
        if let Some(result) = self.outgoing.as_ref().and_then(Job::take) {
            self.outgoing = None;
            self.next_refresh = None;
            if let Err(error) = result {
                self.notice = Some(format!("{error:#}"));
                self.menu_open = true;
            }
        }
        if let Some(result) = self.targets_job.as_ref().and_then(Job::take) {
            self.targets_job = None;
            self.next_refresh = Some(now + REFRESH);
            match result {
                Ok(targets) => self.targets = targets,
                Err(error) => {
                    self.targets.clear();
                    self.notice = Some(format!("{error:#}"));
                }
            }
            if let Some(id) = &self.selected
                && !self.targets.iter().any(|target| &target.id == id)
            {
                self.selected = None;
                self.notice
                    .get_or_insert_with(|| "The selected receiver is unavailable.".into());
                self.menu_open = true;
            }
        }
        if (self.menu_open || self.selected.is_some()) && self.targets_job.is_none() {
            if let Some(refresh) = self.next_refresh.filter(|&refresh| refresh > now) {
                ctx.request_repaint_after(refresh - now);
            } else {
                let client = client.clone();
                self.targets_job = Some(Job::start(ctx, move || client.receivers()));
            }
        }
    }

    pub fn play(&mut self, ctx: &egui::Context, client: &Client, item: &Item, play: Play) -> bool {
        let Some(id) = self.selected.clone() else {
            return false;
        };
        if !ordinary_video(item) || !matches!(play, Play::Beginning | Play::Resume) {
            self.notice = Some("Choose a movie or episode to play on the receiver.".into());
            self.menu_open = true;
        } else if self.outgoing.is_none() {
            let start_ms = if play == Play::Resume {
                item.resume_ms()
            } else {
                0
            };
            let (client, item) = (client.clone(), item.clone());
            self.outgoing = Some(Job::start(ctx, move || {
                client.remote_play(&id, &item, start_ms)
            }));
        }
        true
    }

    pub fn draw(&mut self, ctx: &egui::Context, client: &Client, in_syncplay: bool) {
        if !self.menu_open {
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("play-to")).show(ctx, |ui| {
            let mut action = None;
            ui.set_width((ctx.screen_rect().width() - 32.0).clamp(0.0, 440.0));
            ui.horizontal(|ui| {
                ui.heading("Play To");
                if flow_qa::button(ui, "Close").clicked() {
                    action = Some(MenuAction::Close);
                }
            });
            if in_syncplay {
                ui.label("Leave SyncPlay to use Play To.");
                return action;
            }
            if let Some(message) = &self.notice {
                super::error_label(ui, message);
            }
            super::scroll::list(
                ui,
                egui::ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.45),
                "play-to-devices",
                |ui| {
                    if flow_qa::button(ui, "This device").clicked() {
                        action = Some(MenuAction::Select(None));
                    }
                    if self.targets.is_empty() {
                        if self.targets_job.is_some() {
                            ui.spinner();
                        } else {
                            ui.label("No receivers are online.");
                        }
                    }
                    for target in &self.targets {
                        ui.push_id(&target.id, |ui| {
                            let selected = self.selected.as_ref() == Some(&target.id);
                            let button = flow_qa::control(
                                ui.selectable_label(selected, &target.device_name),
                                &target.device_name,
                                "button",
                                "Play To",
                            );
                            if button.clicked() {
                                action = Some(MenuAction::Select(Some(target.id.clone())));
                            }
                            if let Some(client) = &target.client {
                                ui.small(client);
                            }
                        });
                    }
                },
            );
            let selected = self
                .targets
                .iter()
                .find(|target| Some(&target.id) == self.selected.as_ref());
            if let Some(target) = selected
                && let Some(item) = &target.now_playing_item
                && ordinary_kind(item.kind)
                && let Some(state) = &target.play_state
            {
                ui.separator();
                ui.label(&item.name);
                ui.add_enabled_ui(self.outgoing.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let (label, transport) = if state.is_paused {
                            ("Play", Transport::Unpause)
                        } else {
                            ("Pause", Transport::Pause)
                        };
                        if flow_qa::control(ui.button(label), label, "button", "Play To").clicked()
                        {
                            action = Some(MenuAction::Control(transport));
                        }
                        if flow_qa::control(ui.button("Stop"), "Stop", "button", "Play To")
                            .clicked()
                        {
                            action = Some(MenuAction::Control(Transport::Stop));
                        }
                    });
                    if state.can_seek
                        && let Some(duration) = item.run_time_ticks.filter(|&n| n > 0)
                        && let Some(position) = seek(
                            ui,
                            state.position_ticks.unwrap_or_default() / TICKS_PER_MS,
                            duration / TICKS_PER_MS,
                        )
                    {
                        action = Some(MenuAction::Control(Transport::Seek(position)));
                    }
                });
            }
            action
        });
        match modal.inner {
            Some(MenuAction::Select(id)) => {
                self.selected = id;
                self.outgoing = None;
                self.notice = None;
                self.menu_open = false;
            }
            Some(MenuAction::Control(transport)) => {
                if let Some(id) = self.selected.clone() {
                    let client = client.clone();
                    self.outgoing = Some(Job::start(ctx, move || {
                        client.remote_control(&id, transport)
                    }));
                }
            }
            Some(MenuAction::Close) => self.menu_open = false,
            None if modal.should_close() => self.menu_open = false,
            None => {}
        }
    }

    fn prepare(&mut self, ctx: &egui::Context, client: &Client, command: RemotePlay) {
        if !command
            .controlling_user_id
            .as_deref()
            .is_some_and(|id| client.is_viewer(id))
            || !command.play_command.eq_ignore_ascii_case("PlayNow")
            || command.start_index.is_some_and(|index| index != 0)
            || command.media_source_id.is_some()
            || command.audio_stream_index.is_some()
            || command.subtitle_stream_index.is_some()
        {
            return;
        }
        let [id] = command.item_ids.as_slice() else {
            return;
        };
        let start = command.start_position_ticks.unwrap_or(0);
        if start < 0 {
            return;
        }
        let client = client.clone();
        let id = id.clone();
        self.incoming = Some(Job::start(ctx, move || {
            let item = client.item_details(&id)?;
            ensure!(
                ordinary_video(&item),
                "Play To requires an available movie or episode"
            );
            let millis = start / TICKS_PER_MS;
            let play = Play::At(
                item.duration_ms()
                    .map_or(millis, |duration| millis.min(duration)),
            );
            Ok((play.items(&client, item)?, play))
        }));
    }
}

fn seek(ui: &mut egui::Ui, position: i64, duration: i64) -> Option<i64> {
    if duration <= 0 {
        return None;
    }
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
        egui::Sense::click_and_drag(),
    );
    let track = rect.shrink2(egui::vec2(8.0, 0.0));
    let position = position.clamp(0, duration);
    let pointer = response.interact_pointer_pos().map(|point| {
        let fraction = egui::remap_clamp(point.x, track.x_range(), 0.0..=1.0);
        (fraction as f64 * duration as f64).round() as i64
    });
    let shown = if response.dragged() {
        pointer.unwrap_or(position)
    } else {
        position
    };
    let knob = egui::pos2(
        egui::lerp(track.x_range(), shown as f32 / duration as f32),
        track.center().y,
    );
    let style = ui.style().interact(&response);
    ui.painter().line_segment(
        [track.left_center(), track.right_center()],
        egui::Stroke::new(2.0_f32, ui.visuals().widgets.inactive.fg_stroke.color),
    );
    ui.painter()
        .circle(knob, 7.0, ui.visuals().selection.bg_fill, style.fg_stroke);
    response
        .widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), shown as f64, "Seek receiver"));
    let response = flow_qa::control(response, "Seek receiver", "slider", "Play To");
    if response.clicked() || response.drag_stopped() {
        pointer
    } else if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            );
        });
        ui.input(|input| {
            if input.key_pressed(egui::Key::ArrowLeft) {
                Some(position.saturating_sub(10_000).max(0))
            } else if input.key_pressed(egui::Key::ArrowRight) {
                Some(position.saturating_add(10_000).min(duration))
            } else {
                None
            }
        })
    } else {
        None
    }
}

fn ordinary_video(item: &Item) -> bool {
    ordinary_kind(item.kind) && item.playable()
}

fn ordinary_kind(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::Movie | ItemKind::Episode)
}

impl Session {
    pub(super) fn remote_tick(&mut self, ctx: &egui::Context, allowed: bool) {
        let events = self.syncplay.tick(
            ctx,
            &self.client,
            &mut self.playback,
            &mut self.remote,
            allowed,
        );
        self.apply_remote(ctx, events, allowed);
        self.remote.update(ctx, &self.client);
    }

    fn apply_remote(&mut self, ctx: &egui::Context, events: Vec<Incoming>, allowed: bool) {
        if !allowed || self.syncplay.joined() || self.playback.in_sync() {
            self.remote.incoming = None;
            return;
        }
        for event in events {
            match event {
                Incoming::Play(command) => {
                    self.remote.prepare(ctx, &self.client, command);
                }
                Incoming::Playstate(command) => {
                    if !command
                        .controlling_user_id
                        .as_deref()
                        .is_some_and(|id| self.client.is_viewer(id))
                    {
                        continue;
                    }
                    let playing = self.playback.active_item().is_some_and(ordinary_video);
                    let intent = match command.command.to_ascii_lowercase().as_str() {
                        "stop" if playing || self.remote.incoming.is_some() => {
                            self.remote.incoming = None;
                            if !playing {
                                continue;
                            }
                            self.preparing = None;
                            PlaybackIntent::Stop
                        }
                        "pause" if playing => PlaybackIntent::Pause(true),
                        "unpause" if playing => PlaybackIntent::Pause(false),
                        "seek" if playing => {
                            let Some(ticks) =
                                command.seek_position_ticks.filter(|&ticks| ticks >= 0)
                            else {
                                continue;
                            };
                            let millis = ticks / TICKS_PER_MS;
                            let position = self
                                .playback
                                .active_item()
                                .and_then(Item::duration_ms)
                                .map_or(millis, |duration| millis.min(duration));
                            PlaybackIntent::Seek(position)
                        }
                        _ => continue,
                    };
                    #[cfg(not(target_os = "android"))]
                    self.desktop_transport(ctx, intent);
                    #[cfg(target_os = "android")]
                    if matches!(intent, PlaybackIntent::Stop) {
                        self.stop_playback();
                    } else {
                        self.playback.remote_transport(intent);
                    }
                }
            }
        }
        if let Some(result) = self.remote.incoming.as_ref().and_then(Job::take) {
            self.remote.incoming = None;
            if let Ok((items, play)) = result {
                self.remote.selected = None;
                self.remote.menu_open = false;
                self.preparing = None;
                self.submit_playback(ctx, items, play);
            }
        }
    }

    pub(super) fn cancel_remote_open(&mut self) {
        self.remote.incoming = None;
    }
}
