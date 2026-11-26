use crate::{
    APP_NAME,
    jellyfin::{Client, Item, ItemKind, ItemPage},
    job::Job,
    platform::Host,
    playback::{Playback, Update},
};
use anyhow::Result;
use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

mod artwork;
use artwork::Artwork;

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
}

impl Settings {
    fn load(path: Option<&Path>) -> Self {
        path.and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| Self {
                device_id: Uuid::new_v4(),
                server: String::new(),
                username: String::new(),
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
    resume: Vec<Item>,
    load_resume: Option<Job<Vec<Item>>>,
    artwork: Artwork,
    search: String,
    selected: Option<Item>,
    playback: Playback,
    page_id: u64,
}

#[derive(Clone)]
enum Destination {
    Home,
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
    fn title(&self) -> &str {
        match self {
            Self::Home => "Library",
            Self::Folder(item) | Self::Series(item) => item.title(),
            Self::Season { name, .. } => name,
            Self::Search(_) => "Search results",
        }
    }

    fn load(&self, client: &Client, start: usize) -> Result<ItemPage> {
        match self {
            Self::Home => Ok(ItemPage {
                items: client.views()?,
                next: None,
            }),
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
                    self.session = Some(Session::new(ctx, client));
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
                if session.playback.busy() {
                    session.playback.stop();
                } else if session.selected.take().is_none() && !session.back(ctx) {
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
                if session.is_home() {
                    session.refresh_resume(ctx);
                }
            }
            if session.draw(ctx, &self.host, safe, &mut self.message) {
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
    fn new(ctx: &egui::Context, client: Client) -> Self {
        let mut session = Self {
            artwork: Artwork::new(ctx, &client),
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
            resume: vec![],
            load_resume: None,
            search: String::new(),
            selected: None,
            playback: Playback::Idle,
            page_id: 0,
        };
        session.load(ctx);
        session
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
        self.fetch(ctx, 0);
        if self.is_home() {
            self.refresh_resume(ctx);
        } else {
            self.load_resume = None;
        }
    }

    fn fetch(&mut self, ctx: &egui::Context, offset: usize) {
        let client = self.client.clone();
        let destination = self.destination().clone();
        self.page.error = None;
        self.page.offset = offset;
        self.page.request = Some(Job::start(ctx, move || destination.load(&client, offset)));
    }

    fn refresh_resume(&mut self, ctx: &egui::Context) {
        let client = self.client.clone();
        self.load_resume = Some(Job::start(ctx, move || client.resume()));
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
        if term.is_empty() || self.playback.busy() {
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
            _ => Destination::Folder(item),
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
        if let Some(result) = self.load_resume.as_ref().and_then(Job::take) {
            self.load_resume = None;
            if let Ok(items) = result {
                self.resume = items;
            }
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
        self.artwork.receive(ctx);
        let mut sign_out = false;
        let side = egui::Margin {
            top: 0,
            bottom: 0,
            ..safe
        };
        egui::TopBottomPanel::top("navigation")
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(side + 8))
            .show(ctx, |ui| {
                ui.add_space(f32::from(safe.top));
                ui.add_space(7.0);
                ui.add_enabled_ui(!self.playback.busy(), |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new(APP_NAME).strong()).clicked() && !self.is_home()
                        {
                            self.history.truncate(1);
                            self.load(ctx);
                            *message = None;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            sign_out = ui.button("Sign out").clicked();
                            #[cfg(not(target_os = "android"))]
                            {
                                let search = ui.button("Search").clicked();
                                let width = ui.available_width().clamp(64.0, 245.0);
                                let field = ui.add(
                                    egui::TextEdit::singleline(&mut self.search)
                                        .desired_width(width)
                                        .hint_text("Movies, shows, episodes"),
                                );
                                if search
                                    || (field.lost_focus()
                                        && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                                {
                                    self.open_search(ctx, &self.search.clone());
                                    *message = None;
                                }
                            }
                            #[cfg(target_os = "android")]
                            if ui.button("Search").clicked() {
                                if let Err(error) = _host.show_search(&self.search) {
                                    *message = Some(error.to_string());
                                }
                            }
                        });
                    });
                });
                ui.add_space(7.0);
            });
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

        let mut clicked = None;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .inner_margin(egui::Margin { bottom, ..side } + 16),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.playback.busy(), |ui| {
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
                            if self.is_home() {
                                ui.horizontal_wrapped(|ui| {
                                    for library in &self.page.contents.items {
                                        if ui
                                            .button(RichText::new(library.title()).size(18.0))
                                            .clicked()
                                        {
                                            clicked = Some(library.clone());
                                        }
                                    }
                                });
                                if !self.resume.is_empty() {
                                    ui.add_space(16.0);
                                    ui.heading("Continue watching");
                                    if let Some(item) = self.artwork.grid(ui, &self.resume) {
                                        clicked = Some(item);
                                    }
                                }
                            } else if let Some(item) =
                                self.artwork.grid(ui, &self.page.contents.items)
                            {
                                clicked = Some(item);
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
                            } else if self.page.contents.items.is_empty()
                                && (!self.is_home() || self.resume.is_empty())
                            {
                                ui.label(if self.is_home() {
                                    "No movie or TV libraries are available."
                                } else {
                                    "No items found."
                                });
                            }
                        });
                });
            });
        if let Some(item) = clicked {
            *message = None;
            self.open_item(ctx, item);
        }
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
