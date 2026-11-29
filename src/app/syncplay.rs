use super::{flow_qa, play_queue::Play};
use crate::{
    jellyfin::{
        Client, Item, PlaybackPosition,
        syncplay::{
            Clock, Command, Event, Group, GroupChange, GroupState, Playlist, Transport, millis,
            ticks,
        },
    },
    job::Job,
    platform::{Host, PlaybackIntent},
    playback::{Ended, Playback},
};
use eframe::egui;
use serde_json::{Value, json};
#[cfg(not(target_os = "android"))]
use std::collections::BTreeMap;
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};
use uuid::Uuid;

// The group confirmation arrives over the control socket after the HTTP action.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const PLAYER_TIMEOUT: Duration = Duration::from_secs(35);
// Leave time to release our wait before Jellyfin's 30-second group deadline.
const SEEK_READY_TIMEOUT: Duration = Duration::from_secs(20);
const PLAYHEAD_STALL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct SyncPlay {
    pub menu_open: bool,
    #[cfg(target_os = "android")]
    player_menu: bool,
    #[cfg(target_os = "android")]
    rendered_player_menu: String,
    link: Option<Link>,
    online: bool,
    groups: Vec<Group>,
    group_list: Option<Job<Vec<Group>>>,
    #[cfg(not(target_os = "android"))]
    name: String,
    error: Option<String>,
    group: Option<Group>,
    notice: Option<(String, Instant)>,
    handshake: Option<Handshake>,
    following: bool,
    reconnect: bool,
    clock: Option<Clock>,
    clock_job: Option<Job<Clock>>,
    next_clock: Option<Instant>,
    requests: VecDeque<Request>,
    request: Option<(Request, Job<()>)>,
    playlist: Option<Playlist>,
    #[cfg(not(target_os = "android"))]
    queue_titles: BTreeMap<String, String>,
    #[cfg(not(target_os = "android"))]
    queue_titles_job: Option<Job<BTreeMap<String, String>>>,
    #[cfg(not(target_os = "android"))]
    queue_titles_failed: bool,
    media: Option<Media>,
    playback_options: Option<(String, crate::jellyfin::PlaybackOptions)>,
    command: Option<Command>,
    last_command: Option<jiff::Timestamp>,
    anchor: Option<PlaybackAnchor>,
    next_correction: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Handshake {
    deadline: Instant,
    creating: bool,
}

#[derive(Clone, Copy)]
struct PlaybackAnchor {
    position_ms: i64,
    when: jiff::Timestamp,
}

#[derive(Clone, Copy)]
enum MenuAction {
    Refresh,
    Create,
    Join(Uuid),
    Leave,
    Follow,
    Halt,
    StopGroup,
    #[cfg(not(target_os = "android"))]
    MoveQueueItem(Uuid, usize),
    #[cfg(not(target_os = "android"))]
    RemoveQueueItem(Uuid),
}

struct Request {
    route: &'static str,
    data: Value,
}

struct Media {
    id: Uuid,
    start_ms: i64,
    load: Load,
    ready: Readiness,
    ready_deadline: Option<Instant>,
    pause_aligned: bool,
    motion: Option<(i64, Instant)>,
}

impl Media {
    fn playhead_stalled(
        &mut self,
        now: Instant,
        position: PlaybackPosition,
        running: bool,
    ) -> bool {
        if !running || position.paused {
            self.motion = None;
            return false;
        }
        if let Some((millis, since)) = self.motion
            && millis == position.millis
        {
            return now - since >= PLAYHEAD_STALL;
        }
        self.motion = Some((position.millis, now));
        false
    }

    fn wait_until_ready(&mut self, now: Instant, settle: Duration) {
        self.ready = Readiness::Pending(now + settle);
        self.ready_deadline.get_or_insert(now + SEEK_READY_TIMEOUT);
    }

    fn align_pause(&mut self, position: PlaybackPosition, target: Option<i64>) -> Option<i64> {
        let target = target?;
        // Wait acknowledgments can repeat a Pause while another client loads.
        let align = !std::mem::replace(&mut self.pause_aligned, true);
        (align && position.millis.abs_diff(target) > 160).then_some(target)
    }
}

enum Load {
    Fetching(Job<Item>),
    Fetched(Box<Item>),
    Opened,
}

#[derive(Clone, Copy)]
enum Readiness {
    Starting,
    Pending(Instant),
    Ready,
    StalledSince(Instant),
    Buffering(Instant),
}

enum LinkEvent {
    Connected,
    Disconnected,
    Message(Event),
}

struct Link {
    events: Receiver<LinkEvent>,
    _stop: Sender<()>,
}

impl Link {
    fn start(ctx: &egui::Context, client: &Client) -> Self {
        let (send, events) = mpsc::channel();
        let (stop, stopped) = mpsc::channel::<()>();
        let ctx = ctx.clone();
        let client = client.clone();
        std::thread::spawn(move || {
            let send = |event| {
                let active = send.send(event).is_ok();
                ctx.request_repaint();
                active
            };
            let mut delay = 1;
            loop {
                if let Ok(mut socket) = client.sync_socket() {
                    if !send(LinkEvent::Connected) {
                        return;
                    }
                    delay = 1;
                    while stopped.try_recv() == Err(TryRecvError::Empty) {
                        match socket.poll() {
                            Ok(Some(Event::Other) | None) => {}
                            Ok(Some(event)) => {
                                if !send(LinkEvent::Message(event)) {
                                    return;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if !send(LinkEvent::Disconnected) {
                        return;
                    }
                }
                if stopped.recv_timeout(Duration::from_secs(delay))
                    != Err(mpsc::RecvTimeoutError::Timeout)
                {
                    return;
                }
                delay = (delay * 2).min(8);
            }
        });
        Self {
            events,
            _stop: stop,
        }
    }
}

impl SyncPlay {
    #[cfg(not(target_os = "android"))]
    pub fn local_buffering(&self) -> bool {
        self.media.as_ref().is_some_and(|media| {
            matches!(
                media.ready,
                Readiness::StalledSince(_) | Readiness::Buffering(_)
            )
        })
    }

    pub fn joined(&self) -> bool {
        self.group.is_some() || self.handshake.is_some()
    }

    pub(super) fn retire(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
    ) -> Option<Job<()>> {
        let pending = self.request.take();
        let leave = self.joined()
            || pending
                .as_ref()
                .is_some_and(|(request, _)| matches!(request.route, "Join" | "New"));
        self.link = None;
        self.clear_group(playback);
        if !leave && pending.is_none() {
            return None;
        }
        let client = client.clone();
        Some(Job::start(ctx, move || {
            if let Some((_, request)) = pending {
                let _ = request.0.recv();
            }
            if leave {
                client.sync_request("Leave", &json!({}))?;
            }
            Ok(())
        }))
    }

    pub fn group_name(&self) -> Option<&str> {
        self.group.as_ref().map(|group| group.group_name.as_str())
    }

    pub fn draw_notice(&mut self, ctx: &egui::Context, _host: &Host) {
        #[cfg(target_os = "android")]
        if let Some((message, _)) = self.notice.take() {
            _host.show_sync_notice(&message);
        }
        #[cfg(not(target_os = "android"))]
        if let Some((message, deadline)) = &self.notice {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.notice = None;
                return;
            }
            ctx.request_repaint_after(remaining);
            egui::Area::new(egui::Id::new("syncplay-notice"))
                .order(egui::Order::Tooltip)
                .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -112.0))
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(message);
                    });
                });
        }
        #[cfg(target_os = "android")]
        let _ = ctx;
    }

    pub fn has_next(&self) -> bool {
        self.playlist.as_ref().is_some_and(|queue| {
            let index = usize::try_from(queue.playing_item_index).ok();
            index.is_some_and(|index| index + 1 < queue.playlist.len()) || queue.repeats()
        })
    }

    pub fn has_previous(&self) -> bool {
        self.playlist
            .as_ref()
            .is_some_and(|queue| queue.playing_item_index > 0 || queue.repeats())
    }

    pub fn open_menu(&mut self, ctx: &egui::Context, client: &Client) {
        self.menu_open = true;
        self.error = None;
        #[cfg(not(target_os = "android"))]
        {
            self.queue_titles_failed = false;
        }
        if self.link.is_none() {
            self.link = Some(Link::start(ctx, client));
        }
        self.refresh(ctx, client);
    }

    fn refresh(&mut self, ctx: &egui::Context, client: &Client) {
        if self.group_list.is_none() {
            let client = client.clone();
            self.group_list = Some(Job::start(ctx, move || client.sync_groups()));
        }
    }

    fn member_actions(&self, playback: &Playback) -> Vec<(&'static str, MenuAction)> {
        let mut actions = Vec::new();
        if self.online && self.handshake.is_none() {
            if self.following && playback.in_sync() {
                actions.push(("Stop local playback", MenuAction::Halt));
            } else if !self.following
                && let Some(entry) = self.playlist.as_ref().and_then(Playlist::current)
            {
                let label = if self.playback_options.as_ref().is_some_and(|(id, options)| {
                    *id == entry.item_id && options.subtitle == Some(-1)
                }) {
                    "Resume without subtitles"
                } else {
                    "Resume local playback"
                };
                actions.push((label, MenuAction::Follow));
            }
            if self
                .group
                .as_ref()
                .is_some_and(|group| group.state != GroupState::Idle)
            {
                actions.push(("Stop group playback", MenuAction::StopGroup));
            }
        }
        actions.push(("Leave group", MenuAction::Leave));
        actions
    }

    fn menu_action(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        _host: &Host,
        action: MenuAction,
    ) {
        match action {
            MenuAction::Refresh => self.refresh(ctx, client),
            MenuAction::Create => {
                #[cfg(not(target_os = "android"))]
                self.create(self.name.clone());
                #[cfg(target_os = "android")]
                if let Err(error) = _host.prompt_sync_group() {
                    self.error = Some(error.to_string());
                }
            }
            MenuAction::Join(id) => self.join(id),
            MenuAction::Leave => {
                playback.detach_sync();
                self.clear_group(playback);
                self.send("Leave", json!({}));
                self.menu_open = false;
            }
            MenuAction::Follow => {
                if let Some(id) = self.group.as_ref().map(|group| group.group_id) {
                    self.join(id);
                }
            }
            MenuAction::Halt => {
                self.menu_open = false;
                self.halt(playback);
            }
            MenuAction::StopGroup => {
                self.menu_open = false;
                self.send("Stop", json!({}));
            }
            #[cfg(not(target_os = "android"))]
            MenuAction::MoveQueueItem(id, index) => {
                self.send(
                    "MovePlaylistItem",
                    json!({"PlaylistItemId": id, "NewIndex": index}),
                );
            }
            #[cfg(not(target_os = "android"))]
            MenuAction::RemoveQueueItem(id) => {
                self.send("RemoveFromPlaylist", json!({"PlaylistItemIds": [id]}));
            }
        }
    }

    #[cfg(target_os = "android")]
    pub fn open_android_menu(&mut self, ctx: &egui::Context, client: &Client) {
        self.player_menu = true;
        self.open_menu(ctx, client);
    }

    #[cfg(target_os = "android")]
    pub fn player_menu_action(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        host: &Host,
        command: &str,
    ) {
        if command == "open" && playback.busy() {
            self.open_android_menu(ctx, client);
            return;
        }
        if !self.player_menu || !self.menu_open {
            return;
        }
        let action = match command {
            "close" => {
                self.menu_open = false;
                return;
            }
            "refresh" => MenuAction::Refresh,
            "create" if self.online && !self.joined() => MenuAction::Create,
            "leave" if self.group.is_some() => MenuAction::Leave,
            "follow" if self.online && self.group.is_some() => MenuAction::Follow,
            "halt" if self.group.is_some() => MenuAction::Halt,
            "stop" if self.online && self.group.is_some() => MenuAction::StopGroup,
            id if self.online && !self.joined() => {
                let Ok(id) = Uuid::parse_str(id) else { return };
                if !self.groups.iter().any(|group| group.group_id == id) {
                    return;
                }
                MenuAction::Join(id)
            }
            _ => return,
        };
        self.menu_action(ctx, client, playback, host, action);
    }

    #[cfg(target_os = "android")]
    fn draw_player_menu(&mut self, playback: &Playback, host: &Host) {
        let mut rows = Vec::new();
        let mut details = Vec::new();
        if let Some(error) = &self.error {
            details.push(error.clone());
        }
        if !self.online {
            details.push("Connecting to SyncPlay…".into());
        }
        if let Some(group) = &self.group {
            details.push(group.group_name.clone());
            if !group.participants.is_empty() {
                details.push(group.participants.join(", "));
            }
            if group.state == GroupState::Waiting {
                details.push("Waiting for players…".into());
            }
            rows.extend(
                self.member_actions(playback)
                    .into_iter()
                    .map(|(label, action)| {
                        let command = match action {
                            MenuAction::Leave => "leave",
                            MenuAction::Follow => "follow",
                            MenuAction::Halt => "halt",
                            MenuAction::StopGroup => "stop",
                            _ => unreachable!(),
                        };
                        (label.to_owned(), command.to_owned())
                    }),
            );
        } else if self.handshake.is_some() {
            details.push("Joining the group…".into());
        } else {
            if self.group_list.is_some() {
                details.push("Loading groups…".into());
            } else if self.groups.is_empty() {
                details.push("No active groups".into());
            }
            if self.online {
                rows.extend(self.groups.iter().map(|group| {
                    (
                        format!("Join {}", group.group_name),
                        group.group_id.to_string(),
                    )
                }));
                rows.push(("Create group".into(), "create".into()));
            }
            rows.push(("Refresh groups".into(), "refresh".into()));
        }
        let payload = json!({"details": details.join("\n"), "rows": rows}).to_string();
        if payload != self.rendered_player_menu {
            host.show_player_sync_menu(&payload);
            self.rendered_player_menu = payload;
        }
    }

    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        _host: &Host,
    ) {
        #[cfg(target_os = "android")]
        if self.player_menu {
            if self.menu_open && (playback.busy() || _host.is_television()) {
                self.draw_player_menu(playback, _host);
                return;
            }
            _host.show_player_sync_menu("");
            self.rendered_player_menu.clear();
            self.player_menu = false;
        }
        if !self.menu_open {
            return;
        }
        #[cfg(not(target_os = "android"))]
        self.load_queue_titles(ctx, client);
        let modal = egui::Modal::new(egui::Id::new("syncplay")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("SyncPlay");
            if let Some(error) = &self.error {
                super::error_label(ui, error);
            }
            if !self.online {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Connecting to SyncPlay…");
                });
            }
            if let Some(group) = &self.group {
                ui.strong(&group.group_name);
                if !group.participants.is_empty() {
                    ui.label(group.participants.join(", "));
                }
                if group.state == GroupState::Waiting {
                    ui.label("Waiting for players…");
                }
                for (label, action) in self.member_actions(playback) {
                    if flow_qa::button(ui, label).clicked() {
                        return Some(action);
                    }
                }
                #[cfg(not(target_os = "android"))]
                if let Some(action) = self.draw_queue(ui) {
                    return Some(action);
                }
            } else if self.handshake.is_none() {
                if self.group_list.is_some() {
                    ui.spinner();
                } else if self.groups.is_empty() {
                    ui.label("No active groups");
                }
                let mut join = None;
                super::scroll::list(
                    ui,
                    egui::ScrollArea::vertical().max_height(170.0),
                    "groups",
                    |ui| {
                        for group in &self.groups {
                            let response = ui.add_enabled(
                                self.online,
                                egui::Button::new(format!("Join {}", group.group_name)),
                            );
                            if flow_qa::control(
                                response,
                                &format!("Join {}", group.group_name),
                                "button",
                                "SyncPlay",
                            )
                            .clicked()
                            {
                                join = Some(MenuAction::Join(group.group_id));
                            }
                        }
                    },
                );
                if join.is_some() {
                    return join;
                }
                if flow_qa::button(ui, "Refresh groups").clicked() {
                    return Some(MenuAction::Refresh);
                }
                ui.separator();
                #[cfg(not(target_os = "android"))]
                let named = {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .hint_text("Group name")
                            .char_limit(100)
                            .desired_width(175.0),
                    );
                    flow_qa::control(field, "Group name", "textbox", "SyncPlay");
                    !self.name.trim().is_empty()
                };
                #[cfg(target_os = "android")]
                let named = true;
                let create =
                    ui.add_enabled(self.online && named, egui::Button::new("Create group"));
                if flow_qa::control(create, "Create group", "button", "SyncPlay").clicked() {
                    return Some(MenuAction::Create);
                }
            } else {
                ui.spinner();
            }
            if flow_qa::button(ui, "Close").clicked() {
                self.menu_open = false;
            }
            None
        });
        if modal.should_close() {
            self.menu_open = false;
        }
        if let Some(action) = modal.inner {
            self.menu_action(ctx, client, playback, _host, action);
        }
    }

    #[cfg(not(target_os = "android"))]
    fn load_queue_titles(&mut self, ctx: &egui::Context, client: &Client) {
        let Some(playlist) = &self.playlist else {
            return;
        };
        if let Some(result) = self.queue_titles_job.as_ref().and_then(Job::take) {
            self.queue_titles_job = None;
            match result {
                Ok(titles) => self.queue_titles.extend(titles),
                Err(_) => self.queue_titles_failed = true,
            }
            self.queue_titles
                .retain(|id, _| playlist.playlist.iter().any(|entry| &entry.item_id == id));
        }
        if self.queue_titles_job.is_some() || self.queue_titles_failed {
            return;
        }
        let ids: Vec<_> = playlist
            .playlist
            .iter()
            .filter(|entry| !self.queue_titles.contains_key(&entry.item_id))
            .map(|entry| entry.item_id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let client = client.clone();
        self.queue_titles_job = Some(Job::start(ctx, move || {
            let mut titles: BTreeMap<_, _> =
                ids.iter().map(|id| (id.clone(), String::new())).collect();
            for batch in ids.chunks(64) {
                for item in
                    client.items_by_id(&batch.iter().map(String::as_str).collect::<Vec<_>>())?
                {
                    titles.insert(item.id, item.name);
                }
            }
            Ok(titles)
        }));
    }

    #[cfg(not(target_os = "android"))]
    fn draw_queue(&self, ui: &mut egui::Ui) -> Option<MenuAction> {
        let playlist = self.playlist.as_ref()?;
        if playlist.playlist.is_empty() {
            return None;
        }
        ui.separator();
        ui.strong("Queue");
        let mut action = None;
        super::scroll::list(
            ui,
            egui::ScrollArea::vertical().max_height(180.0),
            "sync-queue",
            |ui| {
                for (index, entry) in playlist.playlist.iter().enumerate() {
                    ui.push_id(entry.playlist_item_id, |ui| {
                        let running = index as i32 == playlist.playing_item_index;
                        let fallback = format!("Item {}", index + 1);
                        let title = self
                            .queue_titles
                            .get(&entry.item_id)
                            .filter(|name| !name.is_empty())
                            .map_or(fallback.as_str(), String::as_str);
                        ui.horizontal(|ui| {
                            let title_text = if running {
                                egui::RichText::new(title).strong()
                            } else {
                                egui::RichText::new(title)
                            };
                            let title_response = ui
                                .add_sized([137.0, 18.0], egui::Label::new(title_text).truncate());
                            flow_qa::control(title_response, title, "label", "SyncPlay queue");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let mut button = |symbol, control: &str, enabled, value| {
                                        let label = format!("{control} {title}");
                                        let response = ui.add_enabled(
                                            self.online && enabled,
                                            egui::Button::new(symbol).small(),
                                        );
                                        if flow_qa::control(
                                            response,
                                            &label,
                                            "button",
                                            "SyncPlay queue",
                                        )
                                        .on_hover_text(label)
                                        .clicked()
                                        {
                                            action = Some(value);
                                        }
                                    };
                                    button(
                                        "Remove",
                                        "Remove",
                                        true,
                                        MenuAction::RemoveQueueItem(entry.playlist_item_id),
                                    );
                                    button(
                                        "Down",
                                        "Move down",
                                        index + 1 < playlist.playlist.len(),
                                        MenuAction::MoveQueueItem(
                                            entry.playlist_item_id,
                                            index + 1,
                                        ),
                                    );
                                    button(
                                        "Up",
                                        "Move up",
                                        index > 0,
                                        MenuAction::MoveQueueItem(
                                            entry.playlist_item_id,
                                            index.saturating_sub(1),
                                        ),
                                    );
                                },
                            );
                        });
                    });
                }
            },
        );
        action
    }

    pub fn create(&mut self, name: String) {
        let name = name.trim();
        if !self.online || self.joined() {
            return;
        }
        if name.is_empty() || name.chars().count() > 100 {
            self.error = Some("Enter a group name between 1 and 100 characters.".into());
            return;
        }
        self.handshake = Some(Handshake {
            deadline: Instant::now() + HANDSHAKE_TIMEOUT,
            creating: true,
        });
        self.error = None;
        self.send("New", json!({"GroupName": name}));
    }

    pub fn submit(&mut self, selection: &super::play_queue::Selection, play: Play) {
        let items = &selection.items;
        if !self.online || self.handshake.is_some() || self.group.is_none() {
            self.error = Some("SyncPlay is connecting. Try again when the group is ready.".into());
            self.menu_open = true;
            return;
        }
        let ids: Vec<_> = items
            .iter()
            .filter(|item| !item.kind.live() && item.playable())
            .map(|item| &item.id)
            .collect();
        if ids.len() != items.len() || ids.is_empty() {
            self.error =
                Some("SyncPlay requires playable items from your Jellyfin library.".into());
            self.menu_open = true;
            return;
        }
        if matches!(play, Play::Append | Play::Next)
            && self.playlist.as_ref().and_then(Playlist::current).is_some()
        {
            let mode = if play == Play::Next {
                "QueueNext"
            } else {
                "Queue"
            };
            self.send("Queue", json!({"ItemIds": ids, "Mode": mode}));
        } else {
            self.following = true;
            self.send("SetIgnoreWait", json!({"IgnoreWait": false}));
            let item = &items[selection.index];
            self.playback_options = (item.playback_options != Default::default())
                .then(|| (item.id.clone(), item.playback_options.clone()));
            let start = if play == Play::Resume {
                item.resume_ms()
            } else {
                0
            };
            self.send("SetNewQueue", json!({
                "PlayingQueue": ids, "PlayingItemPosition": selection.index, "StartPositionTicks": ticks(start),
            }));
        }
    }

    pub fn intent(&mut self, intent: PlaybackIntent, playback: &mut Playback) {
        if matches!(intent, PlaybackIntent::Stop) {
            self.halt(playback);
            return;
        }
        if !self.online || self.handshake.is_some() || !self.following || self.media.is_none() {
            return;
        }
        match intent {
            PlaybackIntent::Pause(paused) => {
                self.send(if paused { "Pause" } else { "Unpause" }, json!({}))
            }
            PlaybackIntent::Seek(ms) => self.send("Seek", json!({"PositionTicks": ticks(ms)})),
            PlaybackIntent::Next => self.next(),
            PlaybackIntent::Previous => {
                if let Some(id) = self.media.as_ref().map(|media| media.id) {
                    self.send("PreviousItem", json!({"PlaylistItemId": id}));
                }
            }
            PlaybackIntent::Stop => unreachable!(),
        }
    }

    pub fn ended(&mut self, playback: &mut Playback, ended: &Ended) {
        let Some(media) = &self.media else { return };
        if !matches!(media.load, Load::Opened) {
            return;
        }
        if ended.completed && self.online {
            self.next();
            self.media = None;
        } else {
            self.halt(playback);
            if let Some(error) = &ended.error {
                let retry_without_subtitles = self.discard_rejected_subtitle(ended);
                self.error = Some(if retry_without_subtitles {
                    format!("{error}. You can retry with subtitles off.")
                } else {
                    error.clone()
                });
                self.menu_open = true;
            }
        }
    }

    fn discard_rejected_subtitle(&mut self, ended: &Ended) -> bool {
        let Some(index) = ended.rejected_subtitle else {
            return false;
        };
        let Some((id, options)) = &mut self.playback_options else {
            return false;
        };
        if *id != ended.item_id || options.subtitle != Some(index) {
            return false;
        }
        options.subtitle = Some(-1);
        true
    }

    fn next(&mut self) {
        if let Some(id) = self.media.as_ref().map(|media| media.id) {
            self.send("NextItem", json!({"PlaylistItemId": id}));
        }
    }

    fn halt(&mut self, playback: &mut Playback) {
        self.following = false;
        self.stop_media(playback);
        if self.online && self.group.is_some() {
            self.send("SetIgnoreWait", json!({"IgnoreWait": true}));
        }
    }

    fn stop_media(&mut self, playback: &mut Playback) {
        self.media = None;
        self.command = None;
        self.anchor = None;
        playback.stop_sync();
    }

    fn clear_group(&mut self, playback: &mut Playback) {
        self.stop_media(playback);
        self.group = None;
        self.notice = None;
        self.handshake = None;
        self.following = false;
        self.reconnect = false;
        self.last_command = None;
        self.playlist = None;
        #[cfg(not(target_os = "android"))]
        {
            self.queue_titles.clear();
            self.queue_titles_job = None;
            self.queue_titles_failed = false;
        }
        self.playback_options = None;
        self.requests.clear();
    }

    fn join(&mut self, id: Uuid) {
        self.error = None;
        self.handshake = Some(Handshake {
            deadline: Instant::now() + HANDSHAKE_TIMEOUT,
            creating: false,
        });
        self.send("Join", json!({"GroupId": id}));
    }

    fn send(&mut self, route: &'static str, data: Value) {
        if self.online {
            #[cfg(not(target_os = "android"))]
            if std::env::var_os("JELLYFIN_SYNCPLAY_TRACE").is_some() {
                eprintln!("SyncPlay request {route}");
            }
            // Scrubbing can supersede seeks which have not reached the server yet.
            if route == "Seek"
                && self
                    .requests
                    .back()
                    .is_some_and(|request| request.route == "Seek")
            {
                self.requests.pop_back();
            }
            self.requests.push_back(Request { route, data });
        }
    }

    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        remote: &mut super::remote::Remote,
        receive: bool,
    ) -> Vec<crate::jellyfin::remote::Incoming> {
        use crate::jellyfin::remote::Incoming;
        if self.link.is_none() {
            self.link = Some(Link::start(ctx, client));
        }
        let mut incoming = Vec::new();
        while let Some(event) = self
            .link
            .as_ref()
            .and_then(|link| link.events.try_recv().ok())
        {
            match event {
                LinkEvent::Connected => {
                    self.online = true;
                    self.next_clock = Some(Instant::now());
                    remote.reconnected();
                    if self.reconnect
                        && let Some(id) = self.group.as_ref().map(|group| group.group_id)
                    {
                        self.join(id);
                    }
                }
                LinkEvent::Disconnected => {
                    self.online = false;
                    self.clock = None;
                    self.clock_job = None;
                    self.requests.clear();
                    self.handshake = None;
                    self.reconnect = self.group.is_some();
                    self.stop_media(playback);
                }
                LinkEvent::Message(Event::SyncPlayGroupUpdate(update)) => {
                    self.group_update(ctx, client, playback, update.group_id, update.change)
                }
                LinkEvent::Message(Event::SyncPlayCommand(command)) => {
                    self.receive_command(command)
                }
                LinkEvent::Message(Event::RemotePlay(command)) => {
                    incoming.push(Incoming::Play(command))
                }
                LinkEvent::Message(Event::RemotePlaystate(command)) => {
                    incoming.push(Incoming::Playstate(command))
                }
                LinkEvent::Message(Event::Other) => {}
            }
        }
        if let Some(result) = self.group_list.as_ref().and_then(Job::take) {
            self.group_list = None;
            match result {
                Ok(groups) => self.groups = groups,
                Err(error) => {
                    self.error = Some(format!("Could not list SyncPlay groups. {error:#}"))
                }
            }
        }
        let now = Instant::now();
        if self
            .handshake
            .is_some_and(|handshake| now >= handshake.deadline)
        {
            self.clear_group(playback);
            self.error =
                Some("Jellyfin did not confirm the SyncPlay group. Try joining again.".into());
            self.menu_open = true;
        }
        let use_clock = self.menu_open || self.joined();
        if use_clock
            && self.online
            && self.clock_job.is_none()
            && self.next_clock.is_none_or(|at| now >= at)
        {
            let client = client.clone();
            self.clock_job = Some(Job::start(ctx, move || client.sync_clock()));
            self.next_clock = None;
        }
        if let Some(result) = self.clock_job.as_ref().and_then(Job::take) {
            self.clock_job = None;
            self.next_clock = Some(now + Duration::from_secs(if result.is_ok() { 30 } else { 2 }));
            if let Ok(clock) = result {
                self.clock = Some(clock);
                if self.group.is_some() {
                    self.send("Ping", json!({"Ping": clock.ping_ms}));
                }
            }
        }
        if let Some(result) = self.request.as_ref().and_then(|(_, job)| job.take()) {
            let (request, _) = self.request.take().unwrap();
            if let Err(error) = result
                && self.online
            {
                self.error = Some(format!(
                    "SyncPlay could not complete {}. {error:#}",
                    request.route
                ));
                match request.route {
                    "New" | "Join" => self.clear_group(playback),
                    "Ready" | "Buffering" => {
                        if let Some(media) = &mut self.media {
                            media.wait_until_ready(now, Duration::from_secs(1));
                        }
                    }
                    _ => {}
                }
                self.menu_open = true;
            }
        }
        if self.online
            && self.request.is_none()
            && let Some(request) = self.requests.pop_front()
        {
            let client = client.clone();
            let route = request.route;
            let data = request.data.clone();
            self.request = Some((
                request,
                Job::start(ctx, move || client.sync_request(route, &data)),
            ));
        }
        self.advance_media(ctx, client, playback, now);
        if self.media.is_some() || self.handshake.is_some() {
            ctx.request_repaint_after(Duration::from_millis(45));
        } else if self.online
            && let Some(clock) = self.next_clock
        {
            ctx.request_repaint_after(clock.saturating_duration_since(now));
        }
        if !self.menu_open && !self.joined() && self.request.is_none() && self.requests.is_empty() {
            self.clock = None;
            self.clock_job = None;
            self.next_clock = None;
        }
        remote.advertise(
            ctx,
            client,
            self.online,
            receive && !self.joined() && !playback.in_sync(),
        );
        incoming
    }

    fn group_update(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        id: Uuid,
        change: GroupChange,
    ) {
        match change {
            GroupChange::GroupJoined(group) if self.handshake.is_some() => {
                let start = self
                    .handshake
                    .take()
                    .filter(|handshake| handshake.creating)
                    .and_then(|_| playback.solo_group_seed());
                self.stop_media(playback);
                self.group = Some(group);
                self.reconnect = false;
                self.following = true;
                self.notice = None;
                self.last_command = None;
                self.playlist = None;
                if let Some(clock) = self.clock {
                    self.send("Ping", json!({"Ping": clock.ping_ms}));
                }
                self.send("SetIgnoreWait", json!({"IgnoreWait": false}));
                if let Some((id, position)) = start {
                    self.send("SetNewQueue", json!({
                        "PlayingQueue": [id], "PlayingItemPosition": 0, "StartPositionTicks": ticks(position.millis),
                    }));
                    if position.paused {
                        self.send("Pause", json!({}));
                    }
                } else if !playback.in_sync() {
                    playback.stop();
                }
                self.menu_open = false;
            }
            GroupChange::GroupDoesNotExist
            | GroupChange::JoinGroupDenied
            | GroupChange::LibraryAccessDenied
                if self.handshake.is_some() =>
            {
                self.clear_group(playback);
                self.error = Some(
                    "This SyncPlay group is unavailable or your account cannot access its media."
                        .into(),
                );
                self.menu_open = true;
                self.refresh(ctx, client);
            }
            GroupChange::NotInGroup if self.group.is_some() && self.handshake.is_none() => {
                self.clear_group(playback);
                self.error = Some("Jellyfin ended your SyncPlay membership.".into());
                self.menu_open = true;
            }
            change
                if self
                    .group
                    .as_ref()
                    .is_some_and(|group| group.group_id == id) =>
            {
                match change {
                    GroupChange::GroupLeft => self.clear_group(playback),
                    GroupChange::StateUpdate(update) => {
                        if let Some(group) = &mut self.group {
                            group.state = update.state;
                        }
                    }
                    GroupChange::PlayQueue(playlist) => {
                        self.receive_playlist(ctx, client, playback, playlist)
                    }
                    GroupChange::UserJoined(name) => {
                        if let Some(group) = &mut self.group
                            && !group.participants.contains(&name)
                        {
                            self.notice = Some((
                                format!("{name} has joined the group."),
                                Instant::now() + Duration::from_secs(3),
                            ));
                            group.participants.push(name);
                        }
                    }
                    GroupChange::UserLeft(name) => {
                        if let Some(group) = &mut self.group
                            && group.participants.contains(&name)
                        {
                            group
                                .participants
                                .retain(|participant| participant != &name);
                            self.notice = Some((
                                format!("{name} has left the group."),
                                Instant::now() + Duration::from_secs(3),
                            ));
                        }
                    }
                    GroupChange::LibraryAccessDenied => {
                        self.error = Some(
                            "A member of the group does not have access to this media.".into(),
                        );
                        self.menu_open = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn receive_playlist(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        playlist: Playlist,
    ) {
        if self
            .playlist
            .as_ref()
            .is_some_and(|old| old.last_update > playlist.last_update)
        {
            return;
        }
        let old_entry = self
            .playlist
            .as_ref()
            .and_then(Playlist::current)
            .map(|entry| entry.playlist_item_id);
        let current = playlist.current();
        if current.is_none() {
            self.stop_media(playback);
        } else if let Some(entry) = current
            && (self.following || playlist.new_playlist())
            && (old_entry != Some(entry.playlist_item_id)
                || self.media.is_none() && playlist.new_playlist())
        {
            if !self.following {
                self.send("SetIgnoreWait", json!({"IgnoreWait": false}));
            }
            self.following = true;
            self.stop_media(playback);
            let client = client.clone();
            let item_id = entry.item_id.clone();
            // The playlist snapshot contains the server's position at the start of its wait.
            self.media = Some(Media {
                id: entry.playlist_item_id,
                start_ms: millis(playlist.start_position_ticks),
                load: Load::Fetching(Job::start(ctx, move || client.sync_item(&item_id))),
                ready: Readiness::Starting,
                ready_deadline: Some(Instant::now() + PLAYER_TIMEOUT),
                pause_aligned: false,
                motion: None,
            });
        }
        self.playlist = Some(playlist);
    }

    fn receive_command(&mut self, command: Command) {
        if !self.following
            || self.reconnect
            || self
                .group
                .as_ref()
                .is_none_or(|group| group.group_id != command.group_id)
            || self
                .last_command
                .is_some_and(|last| last > command.emitted_at)
            || command.action == Transport::Unknown
            || command.action == Transport::Stop
                && self
                    .playlist
                    .as_ref()
                    .is_some_and(|playlist| playlist.last_update > command.emitted_at)
            || command.action != Transport::Stop
                && self
                    .media
                    .as_ref()
                    .is_none_or(|media| media.id != command.playlist_item_id)
        {
            return;
        }
        self.last_command = Some(command.emitted_at);
        self.command = Some(command);
        #[cfg(not(target_os = "android"))]
        if std::env::var_os("JELLYFIN_SYNCPLAY_TRACE").is_some() {
            eprintln!(
                "SyncPlay command {:?} position_ms={:?}",
                command.action,
                command.position_ticks.map(millis)
            );
        }
    }

    fn advance_media(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        now: Instant,
    ) {
        if self
            .command
            .is_some_and(|command| command.action == Transport::Stop)
        {
            self.stop_media(playback);
            return;
        }
        let Some(media) = &mut self.media else { return };
        if media.ready_deadline.is_some_and(|deadline| {
            // Opening the item chains metadata and stream requests before the
            // decoder can report readiness. The seek and stall budgets stay independent.
            let extra = match (media.ready, self.clock) {
                (Readiness::Starting, Some(clock)) => {
                    Duration::from_millis(clock.ping_ms as u64) * 4
                }
                _ => Duration::ZERO,
            };
            now >= deadline + extra
        }) {
            self.halt(playback);
            self.error = Some("This player timed out. The group can continue without it.".into());
            self.menu_open = true;
            return;
        }
        if let Load::Fetching(job) = &media.load
            && let Some(result) = job.take()
        {
            match result {
                Ok(item) => media.load = Load::Fetched(Box::new(item)),
                Err(error) => {
                    self.halt(playback);
                    self.error = Some(format!("Could not load the SyncPlay item. {error:#}"));
                    self.menu_open = true;
                    return;
                }
            }
        }
        if matches!(media.load, Load::Fetched(_)) {
            if playback.busy() {
                playback.stop();
            } else if let Load::Fetched(mut item) = std::mem::replace(&mut media.load, Load::Opened)
            {
                if let Some((id, options)) = &self.playback_options
                    && id == &item.id
                {
                    item.playback_options = options.clone();
                }
                playback.start_sync(ctx, client, *item, media.start_ms);
            }
        }
        let sample = matches!(media.load, Load::Opened)
            .then(|| playback.sync_sample())
            .flatten();
        let Some((position, buffering)) = sample else {
            return;
        };
        let Some(clock) = self.clock else { return };
        let server_time = clock.server_now();
        let server_now = server_time.as_millisecond();
        if let Some(command) = self.command {
            let remaining = command.when.as_millisecond().saturating_sub(server_now);
            if remaining <= 0 || remaining > 30_000 {
                self.command = None;
                media.motion = None;
                #[cfg(not(target_os = "android"))]
                playback.set_sync_rate(1.0);
                #[cfg(not(target_os = "android"))]
                if std::env::var_os("JELLYFIN_SYNCPLAY_TRACE").is_some() {
                    eprintln!("SyncPlay apply {:?} delay_ms={remaining}", command.action);
                }
                let target = command.position_ticks.map(millis);
                match command.action {
                    Transport::Seek => {
                        self.anchor = None;
                        media.pause_aligned = true;
                        playback.sync_control(Some(true), target);
                        media.wait_until_ready(now, Duration::from_millis(250));
                    }
                    Transport::Pause => {
                        self.anchor = None;
                        playback.sync_control(Some(true), media.align_pause(position, target));
                    }
                    Transport::Unpause => {
                        media.pause_aligned = false;
                        self.anchor = Some(PlaybackAnchor {
                            position_ms: target.unwrap_or_default(),
                            when: command.when,
                        });
                        self.next_correction = Some(now + Duration::from_secs(2));
                        let target =
                            target.map(|ms| ms.saturating_add((-remaining).clamp(0, 30_000)));
                        playback.sync_control(
                            Some(false),
                            target.filter(|ms| position.millis.abs_diff(*ms) > 140),
                        );
                    }
                    _ => {}
                }
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(remaining as u64));
        }
        let running = self.command.is_none()
            && self.anchor.is_some()
            && self
                .group
                .as_ref()
                .is_some_and(|group| group.state == GroupState::Playing);
        // The decoder can report unpaused with no frames moving and no cache-pause flag.
        let stalled = media.playhead_stalled(
            now,
            position,
            self.command.is_none() && self.anchor.is_some(),
        );
        let buffering = buffering || stalled;
        #[cfg(not(target_os = "android"))]
        if buffering || !running {
            playback.set_sync_rate(1.0);
        }
        let can_send_ready = match media.ready {
            Readiness::Starting => true,
            Readiness::Pending(when) => now >= when,
            _ => false,
        };
        let notification = match media.ready {
            _ if can_send_ready && !buffering => {
                media.ready = Readiness::Ready;
                media.ready_deadline = None;
                Some("Ready")
            }
            Readiness::Ready if buffering && self.anchor.is_some() => {
                media.ready = Readiness::StalledSince(now);
                None
            }
            Readiness::StalledSince(_) if !buffering || self.anchor.is_none() => {
                media.ready = Readiness::Ready;
                None
            }
            Readiness::StalledSince(since) if now - since >= Duration::from_millis(600) => {
                media.ready = Readiness::Buffering(since);
                Some("Buffering")
            }
            Readiness::Buffering(_) if !buffering => {
                media.ready = Readiness::Ready;
                // Jellyfin can schedule the other players from our Ready position
                // without sending us another Unpause.
                if self.anchor.is_some() && !position.paused {
                    self.anchor = Some(PlaybackAnchor {
                        position_ms: position.millis,
                        when: server_time,
                    });
                    self.next_correction = Some(now + Duration::from_secs(2));
                }
                Some("Ready")
            }
            Readiness::Buffering(since) if now - since >= PLAYER_TIMEOUT => {
                self.halt(playback);
                self.error = Some("SyncPlay stopped waiting after this player stalled.".into());
                self.menu_open = true;
                return;
            }
            _ => None,
        };
        if let Some(route) = notification {
            let id = media.id;
            self.notify_player(route, id, server_time, position);
            return;
        }
        if let Some(anchor) = self.anchor
            && running
            && !buffering
            && matches!(media.ready, Readiness::Ready)
            && self.next_correction.is_some_and(|when| now >= when)
        {
            let target = anchor.position_ms.saturating_add(
                server_now
                    .saturating_sub(anchor.when.as_millisecond())
                    .max(0),
            );
            if position.paused {
                playback.sync_control(Some(false), None);
            }
            // A local correction does not need a Ready acknowledgment from Jellyfin.
            #[cfg(not(target_os = "android"))]
            playback.set_sync_rate(catch_up_rate(target.saturating_sub(position.millis)));
            #[cfg(target_os = "android")]
            if position.millis.abs_diff(target) > 450 {
                playback.sync_control(None, Some(target));
            }
            self.next_correction = Some(now + Duration::from_secs(2));
        }
    }

    fn notify_player(
        &mut self,
        route: &'static str,
        id: Uuid,
        when: jiff::Timestamp,
        position: PlaybackPosition,
    ) {
        self.send(
            route,
            json!({
                "PlaylistItemId": id,
                "When": when.to_string(),
                "PositionTicks": ticks(position.millis),
                "IsPlaying": !position.paused,
            }),
        );
    }
}

#[cfg(not(target_os = "android"))]
fn catch_up_rate(drift_ms: i64) -> f64 {
    if drift_ms.abs_diff(0) < 200 {
        1.0
    } else {
        1.0 + (drift_ms as f64 / 12_000.0).clamp(-0.04, 0.04)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_turns_off_only_the_rejected_subtitle_for_this_item() {
        use crate::jellyfin::PlaybackOptions;
        let mut sync = SyncPlay {
            playback_options: Some((
                "episode".into(),
                PlaybackOptions {
                    source: Some("version".into()),
                    audio: Some(2),
                    subtitle: Some(5),
                },
            )),
            ..Default::default()
        };
        let mut ended = Ended {
            item_id: "another episode".into(),
            completed: false,
            error: None,
            rejected_subtitle: Some(5),
            sync: true,
        };
        assert!(!sync.discard_rejected_subtitle(&ended));
        ended.item_id = "episode".into();
        ended.rejected_subtitle = Some(6);
        assert!(!sync.discard_rejected_subtitle(&ended));
        ended.rejected_subtitle = Some(5);
        assert!(sync.discard_rejected_subtitle(&ended));
        assert!(!sync.discard_rejected_subtitle(&ended));
        let (_, options) = sync.playback_options.unwrap();
        assert_eq!(options.source.as_deref(), Some("version"));
        assert_eq!(options.audio, Some(2));
        assert_eq!(options.subtitle, Some(-1));
    }

    #[test]
    fn an_unpaused_frozen_playhead_stays_stalled_until_it_moves() {
        let start = Instant::now();
        let mut media = Media {
            id: Uuid::new_v4(),
            start_ms: 0,
            load: Load::Opened,
            ready: Readiness::Ready,
            ready_deadline: None,
            pause_aligned: false,
            motion: None,
        };
        let position = PlaybackPosition {
            millis: 2_000,
            paused: false,
        };
        assert!(!media.playhead_stalled(start, position, true));
        assert!(media.playhead_stalled(start + PLAYHEAD_STALL, position, true));
        let resumed = PlaybackPosition {
            millis: 2_040,
            ..position
        };
        assert!(!media.playhead_stalled(start + PLAYHEAD_STALL, resumed, true));
        let paused = PlaybackPosition {
            paused: true,
            ..resumed
        };
        assert!(!media.playhead_stalled(start + PLAYHEAD_STALL * 2, paused, true));
        assert!(!media.playhead_stalled(start + PLAYHEAD_STALL * 3, resumed, true));
    }

    #[test]
    fn rescheduling_readiness_preserves_the_deadline() {
        let start = Instant::now();
        let mut media = Media {
            id: Uuid::new_v4(),
            start_ms: 0,
            load: Load::Opened,
            ready: Readiness::Ready,
            ready_deadline: None,
            pause_aligned: false,
            motion: None,
        };

        media.wait_until_ready(start, Duration::from_millis(250));
        let retry = start + Duration::from_secs(2);
        media.wait_until_ready(retry, Duration::from_secs(1));

        assert_eq!(media.ready_deadline, Some(start + SEEK_READY_TIMEOUT));
        assert!(
            matches!(media.ready, Readiness::Pending(when) if when == retry + Duration::from_secs(1))
        );
    }

    #[test]
    fn a_pause_waits_on_the_same_frame_after_alignment() {
        let mut media = Media {
            id: Uuid::new_v4(),
            start_ms: 0,
            load: Load::Opened,
            ready: Readiness::Ready,
            ready_deadline: None,
            pause_aligned: false,
            motion: None,
        };
        let playing = PlaybackPosition {
            millis: 12_000,
            paused: false,
        };
        let paused = PlaybackPosition {
            millis: 11_700,
            paused: true,
        };
        assert_eq!(media.align_pause(playing, Some(11_650)), Some(11_650));
        assert_eq!(media.align_pause(paused, Some(12_000)), None);
        assert_eq!(media.align_pause(paused, Some(11_400)), None);
    }

    #[test]
    fn commands_from_a_previous_item_or_group_cannot_replace_a_current_command() {
        let group_id = Uuid::new_v4();
        let entry_id = Uuid::new_v4();
        let mut sync = SyncPlay {
            group: Some(Group {
                group_id,
                group_name: "Watch together".into(),
                participants: vec![],
                state: GroupState::Paused,
            }),
            following: true,
            media: Some(Media {
                id: entry_id,
                start_ms: 0,
                load: Load::Opened,
                ready: Readiness::Ready,
                ready_deadline: None,
                pause_aligned: false,
                motion: None,
            }),
            ..SyncPlay::default()
        };
        let when = jiff::Timestamp::from_second(2000).unwrap();
        let seek = Command {
            group_id,
            playlist_item_id: entry_id,
            when,
            emitted_at: when,
            action: Transport::Seek,
            position_ticks: Some(ticks(40_000)),
        };
        sync.receive_command(seek);
        for command in [
            Command {
                group_id: Uuid::new_v4(),
                action: Transport::Stop,
                ..seek
            },
            Command {
                playlist_item_id: Uuid::new_v4(),
                action: Transport::Pause,
                ..seek
            },
            Command {
                emitted_at: jiff::Timestamp::from_second(1999).unwrap(),
                action: Transport::Pause,
                ..seek
            },
        ] {
            sync.receive_command(command);
        }
        assert_eq!(sync.command.unwrap().action, Transport::Seek);
    }
}
