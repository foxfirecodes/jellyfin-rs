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
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};
use uuid::Uuid;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const PLAYER_TIMEOUT: Duration = Duration::from_secs(35);

#[derive(Default)]
pub(super) struct SyncPlay {
    pub menu_open: bool,
    link: Option<Link>,
    online: bool,
    groups: Vec<Group>,
    group_list: Option<Job<Vec<Group>>>,
    #[cfg(not(target_os = "android"))]
    name: String,
    error: Option<String>,
    group: Option<Group>,
    handshake: Option<Instant>,
    following: bool,
    reconnect: bool,
    clock: Option<Clock>,
    clock_job: Option<Job<Clock>>,
    next_clock: Option<Instant>,
    requests: VecDeque<Request>,
    request: Option<(Request, Job<()>)>,
    playlist: Option<Playlist>,
    media: Option<Media>,
    command: Option<Command>,
    last_command: Option<jiff::Timestamp>,
    anchor: Option<Command>,
    next_correction: Option<Instant>,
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
    opening_deadline: Option<Instant>,
}

enum Load {
    Fetching(Job<Item>),
    Fetched(Box<Item>),
    Opened,
}

#[derive(Clone, Copy)]
enum Readiness {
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
    pub fn joined(&self) -> bool {
        self.group.is_some() || self.handshake.is_some()
    }

    pub fn group_name(&self) -> Option<&str> {
        self.group.as_ref().map(|group| group.group_name.as_str())
    }

    pub fn has_next(&self) -> bool {
        self.playlist.as_ref().is_some_and(|queue| {
            let index = usize::try_from(queue.playing_item_index).ok();
            index.is_some_and(|index| index + 1 < queue.playlist.len()) || queue.repeats()
        })
    }

    pub fn open_menu(&mut self, ctx: &egui::Context, client: &Client) {
        self.menu_open = true;
        self.error = None;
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

    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        playback: &mut Playback,
        _host: &Host,
    ) {
        if !self.menu_open {
            return;
        }
        enum Action {
            Refresh,
            Create,
            Join(Uuid),
            Leave,
            Follow,
            StopGroup,
        }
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
                if self.online {
                    if !self.following && flow_qa::button(ui, "Resume group playback").clicked() {
                        return Some(Action::Follow);
                    }
                    if group.state != GroupState::Idle
                        && flow_qa::button(ui, "Stop group playback").clicked()
                    {
                        return Some(Action::StopGroup);
                    }
                }
                if flow_qa::button(ui, "Leave group").clicked() {
                    return Some(Action::Leave);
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
                                join = Some(Action::Join(group.group_id));
                            }
                        }
                    },
                );
                if join.is_some() {
                    return join;
                }
                if flow_qa::button(ui, "Refresh groups").clicked() {
                    return Some(Action::Refresh);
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
                    return Some(Action::Create);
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
        match modal.inner {
            Some(Action::Refresh) => self.refresh(ctx, client),
            Some(Action::Create) => {
                #[cfg(not(target_os = "android"))]
                self.create(self.name.clone());
                #[cfg(target_os = "android")]
                if let Err(error) = _host.prompt_sync_group() {
                    self.error = Some(error.to_string());
                }
            }
            Some(Action::Join(id)) => self.join(id),
            Some(Action::Leave) => {
                self.clear_group(playback);
                self.send("Leave", json!({}));
                self.refresh(ctx, client);
            }
            Some(Action::Follow) => {
                if let Some(id) = self.group.as_ref().map(|group| group.group_id) {
                    self.join(id);
                }
            }
            Some(Action::StopGroup) => self.send("Stop", json!({})),
            None => {}
        }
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
        self.handshake = Some(Instant::now() + HANDSHAKE_TIMEOUT);
        self.error = None;
        self.send("New", json!({"GroupName": name}));
    }

    pub fn submit(&mut self, items: &[Item], play: Play) {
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
            let start = if play == Play::Resume {
                items[0].resume_ms()
            } else {
                0
            };
            self.send("SetNewQueue", json!({
                "PlayingQueue": ids, "PlayingItemPosition": 0, "StartPositionTicks": ticks(start),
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
                self.error = Some(error.clone());
                self.menu_open = true;
            }
        }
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
        self.handshake = None;
        self.following = false;
        self.reconnect = false;
        self.last_command = None;
        self.playlist = None;
        self.requests.clear();
    }

    fn join(&mut self, id: Uuid) {
        self.error = None;
        self.handshake = Some(Instant::now() + HANDSHAKE_TIMEOUT);
        self.send("Join", json!({"GroupId": id}));
    }

    fn send(&mut self, route: &'static str, data: Value) {
        if self.online {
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

    pub fn tick(&mut self, ctx: &egui::Context, client: &Client, playback: &mut Playback) {
        while let Some(event) = self
            .link
            .as_ref()
            .and_then(|link| link.events.try_recv().ok())
        {
            match event {
                LinkEvent::Connected => {
                    self.online = true;
                    self.next_clock = Some(Instant::now());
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
        if self.handshake.is_some_and(|deadline| now >= deadline) {
            self.clear_group(playback);
            self.error =
                Some("Jellyfin did not confirm the SyncPlay group. Try joining again.".into());
            self.menu_open = true;
        }
        if self.online && self.clock_job.is_none() && self.next_clock.is_some_and(|at| now >= at) {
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
                            media.ready = Readiness::Pending(now + Duration::from_secs(1));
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
            self.link = None;
            self.online = false;
            self.clock = None;
            self.clock_job = None;
            self.next_clock = None;
        }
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
                self.stop_media(playback);
                self.group = Some(group);
                self.reconnect = false;
                self.following = true;
                self.handshake = None;
                self.last_command = None;
                self.playlist = None;
                if let Some(clock) = self.clock {
                    self.send("Ping", json!({"Ping": clock.ping_ms}));
                }
                self.send("SetIgnoreWait", json!({"IgnoreWait": false}));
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
                            group.participants.push(name);
                        }
                    }
                    GroupChange::UserLeft(name) => {
                        if let Some(group) = &mut self.group {
                            group
                                .participants
                                .retain(|participant| participant != &name);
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
                ready: Readiness::Pending(Instant::now()),
                opening_deadline: Some(Instant::now() + PLAYER_TIMEOUT),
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
        if media
            .opening_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.halt(playback);
            self.error = Some("Timed out preparing the SyncPlay item.".into());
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
                playback.replace();
            } else if let Load::Fetched(item) = std::mem::replace(&mut media.load, Load::Opened) {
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
        let server_now = clock.server_now().as_millisecond();
        if let Some(command) = self.command {
            let remaining = command.when.as_millisecond().saturating_sub(server_now);
            if remaining <= 0 || remaining > 30_000 {
                self.command = None;
                let target = command.position_ticks.map(millis);
                match command.action {
                    Transport::Seek => {
                        self.anchor = None;
                        playback.sync_control(Some(true), target);
                        media.ready = Readiness::Pending(now + Duration::from_millis(250));
                    }
                    Transport::Pause => {
                        self.anchor = None;
                        playback.sync_control(
                            Some(true),
                            target.filter(|ms| position.millis.abs_diff(*ms) > 160),
                        );
                    }
                    Transport::Unpause => {
                        self.anchor = Some(command);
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
        if let Some(anchor) = self.anchor
            && self.command.is_none()
            && !buffering
            && self.next_correction.is_some_and(|when| now >= when)
        {
            let target = millis(anchor.position_ticks.unwrap_or_default()).saturating_add(
                server_now
                    .saturating_sub(anchor.when.as_millisecond())
                    .max(0),
            );
            let drifted = position.millis.abs_diff(target) > 450;
            if drifted || position.paused {
                playback.sync_control(Some(false), drifted.then_some(target));
                media.ready = Readiness::Pending(now + Duration::from_millis(550));
                self.next_correction = Some(now + Duration::from_secs(3));
                return;
            }
            self.next_correction = Some(now + Duration::from_secs(2));
        }
        let notification = match media.ready {
            Readiness::Pending(when) if now >= when && !buffering => {
                media.ready = Readiness::Ready;
                media.opening_deadline = None;
                Some("Ready")
            }
            Readiness::Ready if buffering => {
                media.ready = Readiness::StalledSince(now);
                None
            }
            Readiness::StalledSince(_) if !buffering => {
                media.ready = Readiness::Ready;
                None
            }
            Readiness::StalledSince(since) if now - since >= Duration::from_millis(600) => {
                media.ready = Readiness::Buffering(since);
                Some("Buffering")
            }
            Readiness::Buffering(_) if !buffering => {
                media.ready = Readiness::Ready;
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
            self.notify_player(route, id, clock, position);
        }
    }

    fn notify_player(
        &mut self,
        route: &'static str,
        id: Uuid,
        clock: Clock,
        position: PlaybackPosition,
    ) {
        self.send(
            route,
            json!({
                "PlaylistItemId": id,
                "When": clock.server_now().to_string(),
                "PositionTicks": ticks(position.millis),
                "IsPlaying": !position.paused,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                opening_deadline: None,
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
