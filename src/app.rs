use crate::{
    APP_NAME,
    jellyfin::{
        Client, Item, ItemKind, ItemPage,
        home::{LiveView, NextUpOptions},
    },
    job::Job,
    platform::Host,
    playback::{Playback, Update},
};
use anyhow::Result;
use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

mod artwork;
mod home;
use artwork::Artwork;
use home::{Action as HomeAction, Catalog, Change, Home, Tab};

pub struct App {
    host: Host,
    settings_path: Option<PathBuf>,
    settings: Settings,
    password: String,
    sign_in: Option<Job<Client>>,
    session: Option<Session>,
    message: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Settings {
    device_id: Uuid,
    server: String,
    username: String,
    #[serde(default)]
    next_up: HashMap<String, NextUpOptions>,
}

impl Settings {
    fn load(path: Option<&Path>) -> Self {
        path.and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| Self {
                device_id: Uuid::new_v4(),
                server: String::new(),
                username: String::new(),
                next_up: HashMap::new(),
            })
    }

    fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
        std::fs::write(&temp, serde_json::to_vec(self)?)?;
        if let Err(error) = std::fs::rename(&temp, path) {
            let _ = std::fs::remove_file(temp);
            return Err(error.into());
        }
        Ok(())
    }
}

struct Session {
    client: Client,
    history: Vec<Destination>,
    page: Page,
    home: Home,
    changing: Option<Job<(String, Change)>>,
    preparing: Option<Job<(Item, bool)>>,
    artwork: Artwork,
    search: String,
    selected: Option<Item>,
    playback: Playback,
    page_id: u64,
}

#[derive(Clone)]
enum Destination {
    Home,
    HomeList(Catalog),
    Details(Item),
    Related(Item),
    Folder(Item),
    Series(Item),
    Season {
        name: String,
        series: String,
        season: String,
    },
    Search(String),
}

impl Destination {
    fn title(&self) -> String {
        match self {
            Self::Home => "Home".into(),
            Self::HomeList(catalog) => catalog.title(),
            Self::Details(item) | Self::Related(item) | Self::Folder(item) | Self::Series(item) => {
                item.name.clone()
            }
            Self::Season { name, .. } => name.clone(),
            Self::Search(_) => "Search results".into(),
        }
    }

    fn load(&self, client: &Client, start: usize) -> Result<ItemPage> {
        match self {
            Self::Home => unreachable!("Home loads its own feeds"),
            Self::HomeList(catalog) => catalog.load(client, start),
            Self::Details(item) => Ok(ItemPage {
                items: vec![client.item_details(&item.id)?],
                next: None,
            }),
            Self::Related(item) => client.related(item, start),
            Self::Folder(item) => client.children(&item.id, start),
            Self::Series(item) if start == 0 => {
                let seasons = client.seasons(&item.id)?;
                if seasons.is_empty() {
                    client.episodes(&item.id, None, 0)
                } else {
                    Ok(ItemPage {
                        items: seasons,
                        next: None,
                    })
                }
            }
            Self::Series(item) => client.episodes(&item.id, None, start),
            Self::Season { series, season, .. } => client.episodes(series, Some(season), start),
            Self::Search(term) => client.search(term, start),
        }
    }
}

struct Page {
    contents: ItemPage,
    request: Option<Job<ItemPage>>,
    error: Option<String>,
    offset: usize,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        host: Host,
        settings_path: Option<PathBuf>,
    ) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(17, 20, 29);
        visuals.extreme_bg_color = Color32::from_rgb(11, 13, 21);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 42, 59);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(50, 62, 86);
        visuals.selection.bg_fill = Color32::from_rgb(32, 81, 129);
        cc.egui_ctx.set_visuals(visuals);
        cc.egui_ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(10.0, 8.0);
            style.spacing.button_padding = egui::vec2(11.0, 8.0);
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(16.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
        });
        Self {
            host,
            settings: Settings::load(settings_path.as_deref()),
            settings_path,
            password: String::new(),
            sign_in: None,
            session: None,
            message: None,
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        let server = self.settings.server.trim().to_owned();
        let username = self.settings.username.trim().to_owned();
        if server.is_empty() || username.is_empty() {
            self.message = Some("Enter your server address and username".into());
            return;
        }
        let password = std::mem::take(&mut self.password);
        let id = self.settings.device_id;
        self.message = None;
        self.sign_in = Some(Job::start(ctx, move || {
            Client::sign_in(&server, &username, &password, id)
        }));
    }

    fn poll_sign_in(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.sign_in.as_ref().and_then(Job::take) {
            self.sign_in = None;
            match result {
                Ok(client) => {
                    self.settings.server = client.server().as_str().to_owned();
                    self.settings.username = self.settings.username.trim().to_owned();
                    if let Some(path) = &self.settings_path {
                        let _ = self.settings.save(path);
                    }
                    let next_up = self
                        .settings
                        .next_up
                        .get(&client.account_key())
                        .copied()
                        .unwrap_or_default();
                    self.session = Some(Session::new(ctx, client, next_up));
                }
                Err(error) => self.message = Some(format!("{error:#}")),
            }
        }
    }

    fn login_screen(&mut self, ctx: &egui::Context, safe: egui::Margin) {
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(safe + 8))
            .show(ctx, |ui| {
                let width = (ui.available_width() - 40.0).clamp(220.0, 420.0);
                ui.add_space((ui.available_height() * 0.20).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.set_max_width(width);
                    ui.label(RichText::new(APP_NAME).size(36.0).strong());
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Sign in to your Jellyfin server")
                            .color(Color32::from_rgb(174, 187, 211)),
                    );
                    ui.add_space(24.0);
                    ui.add_enabled_ui(self.sign_in.is_none(), |ui| {
                        #[cfg(not(target_os = "android"))]
                        {
                            ui.label("Server address");
                            let server = ui.add(
                                egui::TextEdit::singleline(&mut self.settings.server)
                                    .hint_text("http://192.168.1.10:8096")
                                    .desired_width(width),
                            );
                            ui.label("Username");
                            let name = ui.add(
                                egui::TextEdit::singleline(&mut self.settings.username)
                                    .desired_width(width),
                            );
                            ui.label("Password");
                            let password = ui.add(
                                egui::TextEdit::singleline(&mut self.password)
                                    .password(true)
                                    .desired_width(width),
                            );
                            let enter = [server, name, password]
                                .iter()
                                .any(|field| field.lost_focus())
                                && ui.input(|input| input.key_pressed(egui::Key::Enter));
                            ui.add_space(12.0);
                            if primary_button(ui, "Connect").clicked() || enter {
                                self.connect(ctx);
                            }
                        }
                        #[cfg(target_os = "android")]
                        if primary_button(ui, "Connect").clicked() {
                            if let Err(error) = self
                                .host
                                .show_login(&self.settings.server, &self.settings.username)
                            {
                                self.message = Some(error.to_string());
                            }
                        }
                    });
                    if self.sign_in.is_some() {
                        ui.spinner();
                        ui.label("Connecting…");
                    }
                    if let Some(message) = &self.message {
                        error_label(ui, message);
                    }
                });
            });
    }

    #[cfg(target_os = "android")]
    fn android_input(&mut self, ctx: &egui::Context) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        if let Some(session) = &mut self.session {
            if let Ok(Some(term)) = self.host.take_search() {
                session.open_search(ctx, &term);
            }
            if self.host.take_back().unwrap_or(false) {
                if session.preparing.take().is_some() {
                    return;
                } else if session.playback.busy() {
                    session.playback.stop();
                } else if !session.home.close_editor()
                    && session.selected.take().is_none()
                    && !session.back(ctx)
                {
                    self.host.finish();
                }
            }
        } else {
            if let Ok(Some([server, name, password])) = self.host.take_credentials() {
                self.settings.server = server;
                self.settings.username = name;
                self.password = password;
                self.connect(ctx);
            }
            if self.host.take_back().unwrap_or(false) {
                self.host.finish();
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        #[cfg(target_os = "android")]
        self.android_input(ctx);
        let safe = self.host.safe_area(ctx);
        self.poll_sign_in(ctx);
        if let Some(session) = &mut self.session {
            if let Update::Ended(error) = session.playback.poll(ctx, &session.client, &self.host) {
                self.message = error;
                session.home.invalidate(None);
                if matches!(session.destination(), Destination::Details(_)) {
                    session.load(ctx);
                }
            }
            let sign_out = session.draw(ctx, &self.host, safe, &mut self.message);
            let account = session.client.account_key();
            if self
                .settings
                .next_up
                .get(&account)
                .copied()
                .unwrap_or_default()
                != session.home.next_up
            {
                self.settings.next_up.insert(account, session.home.next_up);
                if let Some(path) = &self.settings_path {
                    let _ = self.settings.save(path);
                }
            }
            if sign_out {
                let client = session.client.clone();
                std::thread::spawn(move || client.sign_out());
                self.session = None;
                self.message = None;
            }
        } else {
            self.login_screen(ctx, safe);
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(session) = &mut self.session {
            session.playback.close();
        }
    }
}

impl Session {
    fn new(ctx: &egui::Context, client: Client, next_up: NextUpOptions) -> Self {
        Self {
            artwork: Artwork::new(ctx, &client),
            home: Home::new(ctx, &client, next_up),
            client,
            history: vec![Destination::Home],
            page: Page {
                contents: ItemPage {
                    items: vec![],
                    next: None,
                },
                request: None,
                error: None,
                offset: 0,
            },
            changing: None,
            preparing: None,
            search: String::new(),
            selected: None,
            playback: Playback::Idle,
            page_id: 0,
        }
    }

    fn destination(&self) -> &Destination {
        self.history.last().expect("home is always in the history")
    }

    fn is_home(&self) -> bool {
        matches!(self.destination(), Destination::Home)
    }

    fn load(&mut self, ctx: &egui::Context) {
        self.page_id += 1;
        self.page.contents = ItemPage {
            items: vec![],
            next: None,
        };
        self.page.request = None;
        self.page.error = None;
        if !self.is_home() {
            self.fetch(ctx, 0);
        }
    }

    fn fetch(&mut self, ctx: &egui::Context, offset: usize) {
        let client = self.client.clone();
        let destination = self.destination().clone();
        self.page.error = None;
        self.page.offset = offset;
        self.page.request = Some(Job::start(ctx, move || destination.load(&client, offset)));
    }

    fn navigate(&mut self, ctx: &egui::Context, destination: Destination) {
        self.history.push(destination);
        self.load(ctx);
    }

    fn back(&mut self, ctx: &egui::Context) -> bool {
        if self.history.len() <= 1 {
            return false;
        }
        self.history.pop();
        self.load(ctx);
        true
    }

    fn open_search(&mut self, ctx: &egui::Context, term: &str) {
        let term = term.trim();
        if term.is_empty() || self.busy() {
            return;
        }
        self.search = term.to_owned();
        if matches!(self.destination(), Destination::Search(_)) {
            self.history.pop();
        }
        self.navigate(ctx, Destination::Search(term.to_owned()));
    }

    fn open_item(&mut self, ctx: &egui::Context, item: Item) {
        if item.kind.playable() {
            if item.resume_ms() > 0 {
                self.selected = Some(item);
            } else {
                self.playback.start(ctx, &self.client, item, 0);
            }
            return;
        }
        self.browse_item(ctx, item);
    }

    fn browse_item(&mut self, ctx: &egui::Context, item: Item) {
        let destination = match item.kind {
            ItemKind::Series => Destination::Series(item),
            ItemKind::Season => {
                let series = item.series_id.clone().or_else(|| match self.destination() {
                    Destination::Series(series) => Some(series.id.clone()),
                    _ => None,
                });
                if let Some(series) = series {
                    Destination::Season {
                        name: item.name,
                        series,
                        season: item.id,
                    }
                } else {
                    Destination::Folder(item)
                }
            }
            ItemKind::Person | ItemKind::Studio => Destination::Related(item),
            _ if item.collection_type.as_deref() == Some("livetv") => {
                Destination::HomeList(Catalog::Live(LiveView::Programs))
            }
            _ if item.folder() => Destination::Folder(item),
            _ => Destination::Details(item),
        };
        self.navigate(ctx, destination);
    }

    fn poll_page(&mut self) {
        if let Some(result) = self.page.request.as_ref().and_then(Job::take) {
            self.page.request = None;
            match result {
                Ok(page) => {
                    self.page.contents.items.extend(page.items);
                    self.page.contents.next = page.next;
                }
                Err(error) => self.page.error = Some(format!("{error:#}")),
            }
        }
    }

    fn busy(&self) -> bool {
        self.playback.busy() || self.preparing.is_some()
    }

    fn advance_home_action(&mut self, ctx: &egui::Context, message: &mut Option<String>) {
        if let Some(result) = self.preparing.as_ref().and_then(Job::take) {
            self.preparing = None;
            match result {
                Ok((item, resume)) => self.play_home_item(ctx, item, resume),
                Err(error) => *message = Some(format!("{error:#}")),
            }
        }
        if let Some(result) = self.changing.as_ref().and_then(Job::take) {
            self.changing = None;
            match result {
                Ok((item_id, change)) => {
                    self.home.item_changed(&item_id, change);
                    if matches!(self.destination(), Destination::Details(item) if item.id == item_id)
                        || matches!(
                            self.destination(),
                            Destination::HomeList(Catalog::Favorites(_))
                        )
                    {
                        self.load(ctx);
                    }
                }
                Err(error) => *message = Some(format!("{error:#}")),
            }
        }
    }

    fn play_home_item(&mut self, ctx: &egui::Context, item: Item, resume: bool) {
        if item.kind.playable() {
            let start = if resume { item.resume_ms() } else { 0 };
            self.playback.start(ctx, &self.client, item, start);
        } else if item.folder() {
            let client = self.client.clone();
            self.preparing = Some(Job::start(ctx, move || {
                Ok((client.first_playable(&item, resume)?, resume))
            }));
        } else {
            self.navigate(ctx, Destination::Details(item));
        }
    }

    fn home_action(
        &mut self,
        ctx: &egui::Context,
        action: HomeAction,
        message: &mut Option<String>,
    ) {
        *message = None;
        match action {
            HomeAction::Library(item) => self.browse_item(ctx, item),
            HomeAction::Open(item) => self.navigate(ctx, Destination::Details(item)),
            HomeAction::Play(item, resume) => self.play_home_item(ctx, item, resume),
            HomeAction::Browse(catalog) => self.navigate(ctx, Destination::HomeList(catalog)),
            HomeAction::Change(item, change) if self.changing.is_none() => {
                let client = self.client.clone();
                self.changing = Some(Job::start(ctx, move || {
                    change.send(&client, &item)?;
                    Ok((item.id, change))
                }));
            }
            HomeAction::ManageLibraries => {
                if let Ok(url) = self.client.server().join("web/#/dashboard/libraries") {
                    ctx.open_url(egui::OpenUrl::new_tab(url.as_str()));
                }
            }
            HomeAction::Change(_, _) => {}
        }
    }

    fn draw(
        &mut self,
        ctx: &egui::Context,
        _host: &Host,
        safe: egui::Margin,
        message: &mut Option<String>,
    ) -> bool {
        self.poll_page();
        self.advance_home_action(ctx, message);
        self.home.tick(ctx, &self.client, self.is_home());
        self.artwork.receive(ctx);
        let mut sign_out = false;
        let mut picked_library = None;
        let mut go_home = false;
        let mut go_favorites = false;
        let side = egui::Margin {
            top: 0,
            bottom: 0,
            ..safe
        };
        let width = ctx.screen_rect().width();
        let compact = width < 720.0;
        let padding = (width * 0.033).round().clamp(10.0, 60.0) as i8;
        let left = safe.left + padding;
        let right = safe.right + padding;
        let background = Color32::from_gray(17);
        egui::TopBottomPanel::top("navigation")
            .show_separator_line(false)
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .fill(background)
                    .inner_margin(egui::Margin {
                        left,
                        right,
                        top: safe.top + 4,
                        bottom: 4,
                    }),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.busy(), |ui| {
                    ui.horizontal(|ui| {
                        if compact {
                            let menu = ui
                                .add_sized([38.0, 40.0], egui::Button::new("☰").frame(false))
                                .on_hover_text("Libraries");
                            egui::Popup::menu(&menu).show(|ui| {
                                if ui.button("Home").clicked() {
                                    go_home = true;
                                    ui.close();
                                }
                                if ui.button("Favorites").clicked() {
                                    go_favorites = true;
                                    ui.close();
                                }
                                ui.separator();
                                for view in self.home.drawer_items() {
                                    if ui.button(view.title()).clicked() {
                                        picked_library = Some(view.clone());
                                        ui.close();
                                    }
                                }
                            });
                        } else {
                            let name = self.home.server_name().unwrap_or(APP_NAME);
                            if ui
                                .add_sized(
                                    [72.0, 40.0],
                                    egui::Button::new(RichText::new(name).strong()).frame(false),
                                )
                                .on_hover_text("Home")
                                .clicked()
                            {
                                go_home = true;
                            }
                            if ui
                                .add(egui::Button::new("♥  Favorites").frame(false))
                                .clicked()
                            {
                                go_favorites = true;
                            }
                            let max_shortcuts = ((width - 400.0) / 122.0).clamp(1.0, 8.0) as usize;
                            for view in self.home.drawer_items().take(max_shortcuts) {
                                if ui
                                    .add(egui::Button::new(view.title()).frame(false).truncate())
                                    .clicked()
                                {
                                    picked_library = Some(view.clone());
                                }
                            }
                            if self.home.drawer_items().nth(max_shortcuts).is_some() {
                                ui.menu_button("More", |ui| {
                                    for view in self.home.drawer_items().skip(max_shortcuts) {
                                        if ui.button(view.title()).clicked() {
                                            picked_library = Some(view.clone());
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let profile = ui
                                .add_sized(
                                    [40.0, 40.0],
                                    egui::Button::new(
                                        RichText::new("●").size(21.0).color(Color32::WHITE),
                                    )
                                    .corner_radius(20)
                                    .fill(Color32::from_rgb(0, 113, 151)),
                                )
                                .on_hover_text("Account");
                            egui::Popup::menu(&profile).show(|ui| {
                                if ui
                                    .add_enabled(
                                        self.home.can_edit(),
                                        egui::Button::new("Home Settings"),
                                    )
                                    .clicked()
                                {
                                    self.home.edit();
                                    ui.close();
                                }
                                if ui.button("Sign out").clicked() {
                                    sign_out = true;
                                    ui.close();
                                }
                            });
                            let search_button = ui.add(egui::Button::new("Search").frame(false));
                            #[cfg(not(target_os = "android"))]
                            egui::Popup::menu(&search_button).show(|ui| {
                                let field = ui.add(
                                    egui::TextEdit::singleline(&mut self.search)
                                        .desired_width(230.0)
                                        .hint_text("Search library"),
                                );
                                if search_button.clicked() {
                                    field.request_focus();
                                }
                                if ui.button("Search").clicked()
                                    || (field.lost_focus()
                                        && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                                {
                                    self.open_search(ctx, &self.search.clone());
                                    *message = None;
                                    ui.close();
                                }
                            });
                            #[cfg(target_os = "android")]
                            if search_button.clicked()
                                && let Err(error) = _host.show_search(&self.search)
                            {
                                *message = Some(error.to_string());
                            }
                        });
                    });
                });
            });
        if go_home || go_favorites {
            self.history.truncate(1);
            self.home.open_tab(if go_favorites {
                Tab::Favorites
            } else {
                Tab::Home
            });
            self.load(ctx);
            ctx.request_repaint();
            *message = None;
        }
        if let Some(item) = picked_library {
            self.browse_item(ctx, item);
            *message = None;
        }
        if self.is_home() && !self.busy() && ctx.input(|input| input.key_pressed(egui::Key::F5)) {
            self.home.invalidate(Some(Change::Favorite(false)));
            self.home.reload(ctx, &self.client);
        }
        let mut bottom = safe.bottom;
        if let Some((title, started)) = self.playback.label() {
            bottom = 0;
            let stop = egui::TopBottomPanel::bottom("playback")
                .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(
                    egui::Margin {
                        bottom: safe.bottom,
                        ..side
                    } + 8,
                ))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let stop = ui.button("Stop").clicked();
                        if !started {
                            ui.spinner();
                        }
                        ui.label(if started {
                            format!("Playing {title}")
                        } else {
                            format!("Opening {title}…")
                        });
                        stop
                    })
                    .inner
                })
                .inner;
            if stop {
                self.playback.stop();
            }
        }

        let mut action = None;
        let mut clicked = None;
        let mut browse = None;
        let frame = egui::Frame::central_panel(&ctx.style());
        let frame = if self.is_home() {
            frame.fill(background).inner_margin(egui::Margin {
                left,
                right: safe.right,
                top: 9,
                bottom,
            })
        } else {
            frame.inner_margin(egui::Margin { bottom, ..side } + 16)
        };
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            ui.add_enabled_ui(!self.busy(), |ui| {
                if !self.is_home() && ui.button("‹  Back").clicked() {
                    self.back(ctx);
                    *message = None;
                }
                if let Some(text) = message.as_deref() {
                    let dismiss = ui
                        .horizontal_wrapped(|ui| {
                            error_label(ui, text);
                            ui.button("Dismiss").clicked()
                        })
                        .inner;
                    if dismiss {
                        *message = None;
                    }
                }
                if self.is_home() {
                    action = self.home.draw(ui, &mut self.artwork, &self.client);
                    return;
                }
                ui.heading(
                    RichText::new(self.destination().title())
                        .size(27.0)
                        .strong(),
                );
                if let Destination::Search(term) = self.destination() {
                    ui.label(term);
                }
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt(self.page_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if matches!(self.destination(), Destination::Details(_)) {
                            if let Some(item) = self.page.contents.items.first() {
                                let (selected, open_folder) =
                                    draw_details(ui, &mut self.artwork, item);
                                action = selected;
                                browse = open_folder.then(|| item.clone());
                            }
                        } else {
                            clicked = self.artwork.grid(ui, &self.page.contents.items);
                        }
                        if self.page.request.is_some() {
                            ui.spinner();
                        } else if let Some(error) = self.page.error.as_ref() {
                            error_label(ui, error);
                            if ui.button("Retry").clicked() {
                                self.fetch(ctx, self.page.offset);
                            }
                        } else if let Some(next) = self.page.contents.next {
                            if ui.button("Load more").clicked() {
                                self.fetch(ctx, next);
                            }
                        } else if self.page.contents.items.is_empty() {
                            ui.label("No items found.");
                        }
                    });
            });
            if self.preparing.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Opening media…");
                    if ui.button("Cancel").clicked() {
                        self.preparing = None;
                    }
                });
            }
        });
        if let Some(item) = clicked {
            *message = None;
            if matches!(self.destination(), Destination::HomeList(_)) {
                self.home_action(ctx, HomeAction::Open(item), message);
            } else {
                self.open_item(ctx, item);
            }
        }
        if let Some(item) = browse {
            self.browse_item(ctx, item);
        }
        if let Some(action) = action {
            self.home_action(ctx, action, message);
        }
        self.home.draw_editor(ctx, &self.client);
        self.resume_dialog(ctx);
        sign_out
    }

    fn resume_dialog(&mut self, ctx: &egui::Context) {
        let Some(item) = self.selected.as_ref() else {
            return;
        };
        let mut start = None;
        let modal = egui::Modal::new(egui::Id::new("resume")).show(ctx, |ui| {
            ui.heading(item.title());
            ui.horizontal_wrapped(|ui| {
                if primary_button(ui, &format!("Resume at {}", timestamp(item.resume_ms())))
                    .clicked()
                {
                    start = Some(item.resume_ms());
                }
                if ui.button("Play from start").clicked() {
                    start = Some(0);
                }
            });
            ui.button("Cancel").clicked()
        });
        if let Some(start) = start {
            let item = self.selected.take().expect("selected item");
            self.playback.start(ctx, &self.client, item, start);
        } else if modal.inner || modal.should_close() {
            self.selected = None;
        }
    }
}

fn draw_details(
    ui: &mut egui::Ui,
    artwork: &mut Artwork,
    item: &Item,
) -> (Option<HomeAction>, bool) {
    let photo = item.kind == ItemKind::Photo;
    let width = ui.available_width().min(if photo { 720.0 } else { 185.0 });
    if let Some(image) = item.image(photo, false) {
        let size = egui::vec2(width, width * if photo { 0.68 } else { 1.48 });
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        artwork.paint(ui, rect, Some(image), false);
    }
    let subtitle = item.subtitle();
    if !subtitle.is_empty() {
        ui.label(subtitle);
    }
    let mut action = None;
    let mut browse = false;
    ui.horizontal_wrapped(|ui| {
        if item.kind.playable() || item.folder() {
            let pos = item.resume_ms();
            let label = if pos > 0 {
                format!("Resume at {}", timestamp(pos))
            } else {
                "Play".into()
            };
            if primary_button(ui, &label).clicked() {
                action = Some(HomeAction::Play(item.clone(), true));
            }
            if pos > 0 && ui.button("Play from beginning").clicked() {
                action = Some(HomeAction::Play(item.clone(), false));
            }
        }
        if (item.folder() || matches!(item.kind, ItemKind::Person | ItemKind::Studio))
            && ui
                .button(
                    if matches!(item.kind, ItemKind::Series | ItemKind::Season) {
                        "Browse episodes"
                    } else {
                        "Browse"
                    },
                )
                .clicked()
        {
            browse = true;
        }
        if !matches!(
            item.kind,
            ItemKind::Other | ItemKind::Timer | ItemKind::SeriesTimer
        ) && ui
            .button(if item.favorite() {
                "Remove from favorites"
            } else {
                "Add to favorites"
            })
            .clicked()
        {
            action = Some(HomeAction::Change(
                item.clone(),
                Change::Favorite(!item.favorite()),
            ));
        }
        if matches!(
            item.kind,
            ItemKind::Movie
                | ItemKind::Episode
                | ItemKind::Series
                | ItemKind::Season
                | ItemKind::Video
                | ItemKind::BoxSet
        ) && ui
            .button(if item.played() {
                "Mark as unplayed"
            } else {
                "Mark as played"
            })
            .clicked()
        {
            action = Some(HomeAction::Change(
                item.clone(),
                Change::Played(!item.played()),
            ));
        }
    });
    if let Some(overview) = &item.overview {
        ui.label(overview);
    }
    (action, browse)
}

pub fn timestamp(ms: i64) -> String {
    let seconds = ms / 1_000;
    if seconds >= 3_600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3_600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).strong()).fill(Color32::from_rgb(37, 88, 145)))
}

fn error_label(ui: &mut egui::Ui, message: &str) {
    ui.colored_label(Color32::from_rgb(255, 168, 157), message);
}
