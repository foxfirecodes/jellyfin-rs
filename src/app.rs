#[cfg(not(target_os = "android"))]
use crate::platform::PlayerPreferences;
#[cfg(target_os = "android")]
use crate::platform::StartupCheckpoint;
use crate::{
    APP_NAME,
    jellyfin::{
        Client, Item, ItemKind, ItemPage, PlaybackOptions, Quality,
        home::{
            LiveView, NextUpOptions,
            library::{BrowseOptions, LibrarySort, is_video_library},
            lists::ListKind,
        },
        search::SearchType,
        segments::Preferences as SegmentPreferences,
    },
    job::Job,
    platform::{Host, PlaybackIntent},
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

mod action_menu;
mod artwork;
mod episodes;
#[cfg(not(target_os = "android"))]
mod feedback;
mod flow_qa;
mod home;
mod item_details;
mod library_facets;
mod list_management;
#[cfg(not(target_os = "android"))]
mod navigation;
#[cfg(target_os = "android")]
pub(crate) mod offline;
mod play_queue;
mod playback_preferences;
#[cfg(not(target_os = "android"))]
mod player;
mod quick_connect;
mod scroll;
mod search;
#[cfg(all(target_os = "linux", feature = "flow-qa"))]
pub(crate) use scroll::calibration::run as run_scroll_calibration;
mod syncplay;
use artwork::Artwork;
use home::{Action as HomeAction, Catalog, Change, Home, Tab};
use play_queue::{Play, Queue, Selection};

pub struct App {
    host: Host,
    settings_path: Option<PathBuf>,
    cache_root: Option<PathBuf>,
    settings: Settings,
    #[cfg(not(target_os = "android"))]
    login: LoginFields,
    #[cfg(not(target_os = "android"))]
    feedback: Option<feedback::Dialog>,
    #[cfg(target_os = "android")]
    first_update: bool,
    #[cfg(target_os = "android")]
    downloads: offline::Downloads,
    sign_in: Option<Job<Option<SignIn>>>,
    quick_connect: Option<quick_connect::SignIn>,
    show_credentials: bool,
    session: Option<Session>,
    message: Option<String>,
    #[cfg(feature = "flow-qa")]
    probe: Option<flow_qa::Probe>,
}

struct SignIn {
    client: Client,
    username: String,
    startup: home::Startup,
}

enum SessionAction {
    SignOut,
    QuickConnect,
    SaveLibraryView {
        id: String,
        view: LibraryView,
    },
    SavePlaybackDevicePreferences(Quality, SegmentPreferences),
    #[cfg(target_os = "android")]
    Downloads,
    #[cfg(not(target_os = "android"))]
    Feedback,
}

#[cfg(not(target_os = "android"))]
struct LoginFields {
    server: String,
    username: String,
    password: String,
}

#[derive(Deserialize, Serialize)]
struct Settings {
    device_id: Uuid,
    server: String,
    username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
    #[cfg(target_os = "android")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    download_owner: Option<String>,
    #[cfg(not(target_os = "android"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    control_server: Option<String>,
    #[cfg(not(target_os = "android"))]
    #[serde(default)]
    player: PlayerPreferences,
    #[serde(default)]
    next_up: HashMap<String, NextUpOptions>,
    #[serde(default)]
    library_views: HashMap<String, HashMap<String, LibraryView>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    playback_quality: HashMap<String, u32>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    playback_segments: HashMap<String, SegmentPreferences>,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
struct LibraryView {
    browse: BrowseOptions,
    layout: LibraryLayout,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
enum LibraryLayout {
    #[default]
    Grid,
    List,
}

impl Settings {
    fn load(path: Option<&Path>) -> Self {
        path.and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| Self {
                device_id: Uuid::new_v4(),
                server: String::new(),
                username: String::new(),
                access_token: None,
                #[cfg(target_os = "android")]
                download_owner: None,
                #[cfg(not(target_os = "android"))]
                control_server: None,
                #[cfg(not(target_os = "android"))]
                player: PlayerPreferences::default(),
                next_up: HashMap::new(),
                library_views: HashMap::new(),
                playback_quality: HashMap::new(),
                playback_segments: HashMap::new(),
            })
    }

    fn save(&self, path: &Path) -> Result<()> {
        crate::storage::write_json(path, self)
    }

    fn playback_quality(&self, account: &str) -> Quality {
        self.playback_quality
            .get(account)
            .copied()
            .and_then(Quality::from_id)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod playback_settings_tests {
    use super::*;

    #[test]
    fn local_quality_is_scoped_to_both_server_and_viewer_and_defaults_to_auto() {
        let account = "https://first.example/#alice";
        let mut settings = Settings::load(None);
        assert_eq!(settings.playback_quality(account), Quality::Auto);
        settings
            .playback_quality
            .insert(account.into(), Quality::Bitrate(720_000).id());
        let restored: Settings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(
            restored.playback_quality(account),
            Quality::Bitrate(720_000)
        );
        assert_eq!(
            restored.playback_quality("https://first.example/#bob"),
            Quality::Auto
        );
        assert_eq!(
            restored.playback_quality("https://second.example/#alice"),
            Quality::Auto
        );
    }
}

struct Session {
    client: Client,
    #[cfg(not(target_os = "android"))]
    quick_connect_approval: Option<quick_connect::Approval>,
    #[cfg(target_os = "android")]
    quick_connect_approval: Option<Job<()>>,
    library_views: HashMap<String, LibraryView>,
    destination: Destination,
    history: Vec<(Destination, Page)>,
    page: Page,
    home: Home,
    starting_home: bool,
    changing: Option<Job<(String, Change)>>,
    preparing: Option<Job<(Selection, Play)>>,
    queue: Queue,
    #[cfg(target_os = "android")]
    offline_add: Option<Item>,
    playback_editor: Option<playback_preferences::Editor>,
    artwork: Artwork,
    search: String,
    search_draft: search::Draft,
    #[cfg(target_os = "android")]
    search_dialog: Option<(String, Option<u32>)>,
    selected: Option<Item>,
    playback: Playback,
    segment_preferences: SegmentPreferences,
    playback_refresh_page: Option<u64>,
    #[cfg(target_os = "android")]
    refresh_on_return: bool,
    syncplay: syncplay::SyncPlay,
    #[cfg(not(target_os = "android"))]
    player_overlay: player::Overlay,
    #[cfg(target_os = "android")]
    player_tracks: (bool, bool),
    #[cfg(target_os = "android")]
    player_queue_menu: Option<String>,
    next_page_id: u64,
    drawer_open: bool,
    #[cfg(not(target_os = "android"))]
    navigation: navigation::Navigation,
    recording: Option<(Item, bool)>,
    episode_dialog: Option<episodes::Dialog>,
    list_management: Option<list_management::Dialog>,
}

#[derive(Clone)]
enum Destination {
    Home,
    HomeList(Catalog),
    Details(Item),
    Related {
        id: String,
        name: String,
        kind: ItemKind,
    },
    Folder(Item),
    Series {
        id: String,
        name: String,
    },
    Season {
        name: String,
        series: String,
        season: String,
    },
    Search {
        term: String,
        kind: SearchType,
    },
}

impl Destination {
    fn title(&self) -> String {
        match self {
            Self::Home => "Home".into(),
            Self::HomeList(catalog) => catalog.title(),
            Self::Details(item) | Self::Folder(item) => item.name.clone(),
            Self::Related { name, .. } => name.clone(),
            Self::Series { name, .. } | Self::Season { name, .. } => name.clone(),
            Self::Search { .. } => "Search results".into(),
        }
    }

    fn video_library(&self) -> Option<&Item> {
        match self {
            Self::Folder(item) if is_video_library(item) => Some(item),
            Self::HomeList(Catalog::Library(item, landing))
                if landing.key.is_empty() && is_video_library(item) =>
            {
                Some(item)
            }
            _ => None,
        }
    }

    fn list_section(&self) -> Option<ListKind> {
        let section = match self {
            Self::HomeList(Catalog::Library(_, landing)) => Some(landing.key),
            Self::Folder(item) => item.collection_type.as_deref(),
            _ => None,
        };
        match section {
            Some("playlists") => Some(ListKind::Playlist),
            Some("collections" | "boxsets") => Some(ListKind::Collection),
            _ => None,
        }
    }

    fn load(&self, client: &Client, start: usize, options: &BrowseOptions) -> Result<ItemPage> {
        match self {
            Self::Home => unreachable!("Home loads its own feeds"),
            Self::HomeList(catalog) => catalog.load(client, start, options),
            Self::Details(item) => Ok(ItemPage {
                items: vec![client.live_item_details(item)?],
                next: None,
            }),
            Self::Related { id, kind, .. } => client.related(*kind, id, start),
            Self::Folder(item) if item.kind == ItemKind::Playlist => {
                client.playlist_items(&item.id, start)
            }
            Self::Folder(item) if is_video_library(item) => {
                client.library_children(item, start, options)
            }
            Self::Folder(item) => client.children(&item.id, start),
            Self::Series { id, .. } if start == 0 => {
                let seasons = client.seasons(id)?;
                if seasons.is_empty() {
                    client.episodes(id, None, 0)
                } else {
                    Ok(ItemPage {
                        items: seasons,
                        next: None,
                    })
                }
            }
            Self::Series { id, .. } => client.episodes(id, None, start),
            Self::Season { series, season, .. } => client.episodes(series, Some(season), start),
            Self::Search { term, kind } => client.search(term, *kind, start),
        }
    }
}

struct Page {
    id: u64,
    contents: ItemPage,
    summary: Option<Item>,
    episode_rail: Vec<Item>,
    details: item_details::Panel,
    playback_options: PlaybackOptions,
    library_options: BrowseOptions,
    library_facets: library_facets::Panel,
    request: Option<Job<LoadedPage>>,
    error: Option<String>,
    offset: usize,
    watch_state_stale: bool,
}

struct LoadedPage {
    contents: ItemPage,
    summary: Option<Item>,
    episode_rail: Vec<Item>,
}

impl Page {
    fn new(id: u64) -> Self {
        Self {
            id,
            contents: ItemPage {
                items: vec![],
                next: None,
            },
            summary: None,
            episode_rail: Vec::new(),
            details: item_details::Panel::default(),
            playback_options: PlaybackOptions::default(),
            library_options: BrowseOptions::default(),
            library_facets: library_facets::Panel::default(),
            request: None,
            error: None,
            offset: 0,
            watch_state_stale: false,
        }
    }
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        host: Host,
        settings_path: Option<PathBuf>,
        cache_root: Option<PathBuf>,
    ) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        action_menu::install_font(&cc.egui_ctx);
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
        #[cfg(target_os = "android")]
        host.startup(StartupCheckpoint::SettingsReading);
        let settings = Settings::load(settings_path.as_deref());
        #[cfg(target_os = "android")]
        let downloads = offline::Downloads::new(settings_path.as_deref());
        #[cfg(target_os = "android")]
        host.startup(StartupCheckpoint::SettingsRead);
        let mut app = Self {
            host,
            settings_path,
            cache_root,
            #[cfg(not(target_os = "android"))]
            login: LoginFields {
                server: settings.server.clone(),
                username: settings.username.clone(),
                password: String::new(),
            },
            #[cfg(not(target_os = "android"))]
            feedback: None,
            #[cfg(target_os = "android")]
            first_update: true,
            #[cfg(target_os = "android")]
            downloads,
            sign_in: None,
            quick_connect: None,
            show_credentials: false,
            settings,
            session: None,
            message: None,
            #[cfg(feature = "flow-qa")]
            probe: flow_qa::Probe::from_env(),
        };
        app.restore(&cc.egui_ctx);
        app
    }

    fn connect(&mut self, ctx: &egui::Context, server: String, username: String, password: String) {
        let server = server.trim().to_owned();
        let username = username.trim().to_owned();
        if server.is_empty() || username.is_empty() {
            self.message = Some("Enter your server address and username".into());
            return;
        }
        let id = self.settings.device_id;
        self.begin_sign_in(ctx, move || {
            Ok((
                Client::sign_in(&server, &username, &password, id)?,
                username,
            ))
        });
    }

    fn begin_sign_in(
        &mut self,
        ctx: &egui::Context,
        authenticate: impl FnOnce() -> Result<(Client, String)> + Send + 'static,
    ) {
        let cache_root = self.cache_root.clone();
        self.message = None;
        #[cfg(target_os = "android")]
        let journal = self.host.journal().cloned();
        self.sign_in = Some(Job::start(ctx, move || {
            let (client, username) = authenticate()?;
            #[cfg(target_os = "android")]
            if let Some(journal) = journal {
                journal.recover(&client);
            }
            let startup = home::Startup::load(cache_root.as_deref(), &client);
            Ok(Some(SignIn {
                client,
                username,
                startup,
            }))
        }));
    }

    fn restore(&mut self, ctx: &egui::Context) {
        let Some(token) = self.settings.access_token.clone() else {
            #[cfg(target_os = "android")]
            self.host.startup(StartupCheckpoint::NoSavedSession);
            return;
        };
        let server = self.settings.server.clone();
        let username = self.settings.username.clone();
        let id = self.settings.device_id;
        let cache_root = self.cache_root.clone();
        #[cfg(target_os = "android")]
        let host = self.host.clone();
        self.message = None;
        self.show_credentials = false;
        self.sign_in = Some(Job::start(ctx, move || {
            #[cfg(target_os = "android")]
            host.startup(StartupCheckpoint::RestoreRequest);
            let restored = Client::restore(&server, token, id);
            #[cfg(target_os = "android")]
            host.startup(match &restored {
                Ok(Some(_)) => StartupCheckpoint::RestoreAccepted,
                Ok(None) => StartupCheckpoint::RestoreRejected,
                Err(_) => StartupCheckpoint::RestoreFailed,
            });
            let Some(client) = restored? else {
                return Ok(None);
            };
            #[cfg(target_os = "android")]
            if let Some(journal) = host.journal() {
                host.startup(StartupCheckpoint::PlaybackRecovery);
                journal.recover(&client);
                host.startup(StartupCheckpoint::PlaybackRecovered);
            }
            #[cfg(target_os = "android")]
            host.startup(StartupCheckpoint::HomeCacheReading);
            let startup = home::Startup::load(cache_root.as_deref(), &client);
            #[cfg(target_os = "android")]
            host.startup(StartupCheckpoint::HomeCacheRead);
            Ok(Some(SignIn {
                client,
                username,
                startup,
            }))
        }));
    }

    fn save_settings(&self) -> Result<()> {
        match &self.settings_path {
            Some(path) => self.settings.save(path),
            #[cfg(target_os = "android")]
            None => anyhow::bail!("Android did not provide app storage"),
            #[cfg(not(target_os = "android"))]
            None => anyhow::bail!("Could not locate the desktop settings directory"),
        }
    }

    fn poll_sign_in(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.sign_in.as_ref().and_then(Job::take) {
            self.sign_in = None;
            match result {
                Ok(Some(SignIn {
                    client,
                    username,
                    startup,
                })) => {
                    self.show_credentials = false;
                    #[cfg(target_os = "android")]
                    self.host.startup(StartupCheckpoint::SessionCreating);
                    self.settings.server = client.server().as_str().to_owned();
                    self.settings.username = username;
                    self.settings.access_token = Some(client.access_token().to_owned());
                    #[cfg(target_os = "android")]
                    {
                        self.settings.download_owner = Some(client.download_owner());
                    }
                    #[cfg(not(target_os = "android"))]
                    {
                        self.login.server.clone_from(&self.settings.server);
                        self.login.username.clone_from(&self.settings.username);
                        self.login.password.clear();
                    }
                    self.message = self
                        .save_settings()
                        .err()
                        .map(|error| format!("Could not save your Jellyfin settings: {error}"));
                    let account = client.account_key();
                    let next_up = self
                        .settings
                        .next_up
                        .get(&account)
                        .copied()
                        .unwrap_or_default();
                    let library_views = self
                        .settings
                        .library_views
                        .get(&account)
                        .cloned()
                        .unwrap_or_default();
                    let quality = self.settings.playback_quality(&account);
                    let segments = self
                        .settings
                        .playback_segments
                        .get(&account)
                        .copied()
                        .unwrap_or_default();
                    self.session = Some(Session::new(
                        ctx,
                        client,
                        next_up,
                        library_views,
                        startup,
                        quality,
                        segments,
                    ));
                    #[cfg(target_os = "android")]
                    self.host.startup(StartupCheckpoint::SessionReady);
                }
                Ok(None) => {
                    self.settings.access_token = None;
                    #[cfg(target_os = "android")]
                    {
                        self.settings.download_owner = None;
                    }
                    let _ = self.save_settings();
                    self.message = Some("Your Jellyfin session expired. Sign in again.".into());
                }
                Err(error) => self.message = Some(format!("{error:#}")),
            }
        }
    }

    fn saved_session_screen(&mut self, ctx: &egui::Context, safe: egui::Margin) {
        if self.sign_in.is_some() {
            startup_screen(ctx, safe, "Connecting…");
            return;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(safe + 24))
            .show(ctx, |ui| {
                ui.add_space((ui.available_height() * 0.20).max(24.0));
                ui.vertical_centered(|ui| {
                    ui.heading(APP_NAME);
                    if let Some(message) = &self.message {
                        error_label(ui, message);
                    }
                    #[cfg(target_os = "android")]
                    if let Some(owner) = self.settings.download_owner.as_deref()
                        && flow_qa::button(ui, "Downloads").clicked()
                        && let Err(error) = self.downloads.open(owner)
                    {
                        self.message = Some(format!("{error:#}"));
                    }
                    if primary_button(ui, "Retry saved session").clicked() {
                        self.restore(ctx);
                    }
                    if flow_qa::button(ui, "Sign in").clicked() {
                        self.show_credentials = true;
                        self.message = None;
                    }
                    #[cfg(not(target_os = "android"))]
                    if flow_qa::button(ui, "Feedback").clicked() {
                        self.open_feedback();
                    }
                    #[cfg(target_os = "android")]
                    if flow_qa::button(ui, "Updates & feedback").clicked()
                        && let Err(error) = self.host.show_control("login")
                    {
                        self.message = Some(error.to_string());
                    }
                });
            });
    }

    #[cfg(not(target_os = "android"))]
    fn open_feedback(&mut self) {
        let address = self
            .settings
            .control_server
            .clone()
            .or_else(|| std::env::var("JELLYFIN_CONTROL_URL").ok())
            .unwrap_or_else(|| "http://127.0.0.1:8787".into());
        let screen = match self.session.as_ref().map(Session::destination) {
            None => "login",
            Some(Destination::Home) => "home",
            Some(Destination::Details(_)) => "details",
            Some(Destination::Search { .. }) => "search",
            Some(_) => "browse",
        };
        self.feedback = Some(feedback::Dialog::new(address, screen));
    }

    #[cfg(not(target_os = "android"))]
    fn draw_feedback(&mut self, ctx: &egui::Context) {
        let action = self.feedback.as_mut().and_then(|dialog| dialog.draw(ctx));
        let origin = match action {
            Some(feedback::Action::Remember(url)) => url,
            Some(feedback::Action::Open(url)) => {
                ctx.open_url(egui::OpenUrl::new_tab(url.as_str()));
                self.feedback = None;
                url
            }
            Some(feedback::Action::Close) => {
                self.feedback = None;
                return;
            }
            None => return,
        };
        let origin = origin.origin().ascii_serialization();
        if self.settings.control_server.as_ref() != Some(&origin) {
            self.settings.control_server = Some(origin);
            if let Err(error) = self.save_settings() {
                let message = format!("Could not save the control server. {error}");
                if let Some(dialog) = &mut self.feedback {
                    dialog.error = Some(message);
                } else {
                    self.message = Some(message);
                }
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
                    let can_connect = self.sign_in.is_none() && self.quick_connect.is_none();
                    ui.add_enabled_ui(can_connect, |ui| {
                        #[cfg(not(target_os = "android"))]
                        {
                            ui.label("Server address");
                            let server = ui.add(
                                egui::TextEdit::singleline(&mut self.login.server)
                                    .hint_text("http://192.168.1.10:8096")
                                    .desired_width(width),
                            );
                            ui.label("Username");
                            let name = ui.add(
                                egui::TextEdit::singleline(&mut self.login.username)
                                    .desired_width(width),
                            );
                            ui.label("Password");
                            let password = ui.add(
                                egui::TextEdit::singleline(&mut self.login.password)
                                    .password(true)
                                    .desired_width(width),
                            );
                            let server = flow_qa::control(server, "Server address", "textbox", "");
                            let name = flow_qa::control(name, "Username", "textbox", "");
                            let password = flow_qa::control(password, "Password", "textbox", "");
                            let enter = [server, name, password]
                                .iter()
                                .any(|field| field.lost_focus())
                                && ui.input(|input| input.key_pressed(egui::Key::Enter));
                            ui.add_space(12.0);
                            if primary_button(ui, "Connect").clicked() || enter {
                                let password = std::mem::take(&mut self.login.password);
                                self.connect(
                                    ctx,
                                    self.login.server.clone(),
                                    self.login.username.clone(),
                                    password,
                                );
                            }
                            if flow_qa::button(ui, "Use Quick Connect").clicked() {
                                self.start_quick_connect(ctx, self.login.server.clone());
                            }
                        }
                        #[cfg(target_os = "android")]
                        {
                            if primary_button(ui, "Connect").clicked()
                                && let Err(error) = self
                                    .host
                                    .show_login(&self.settings.server, &self.settings.username)
                            {
                                self.message = Some(error.to_string());
                            }
                        }
                        if self.sign_in.is_none()
                            && self.settings.access_token.is_some()
                            && flow_qa::button(ui, "Retry saved session").clicked()
                        {
                            self.restore(ctx);
                        }
                    });
                    if self.sign_in.is_some() {
                        ui.spinner();
                        ui.label("Connecting…");
                    }
                    if let Some(message) = &self.message {
                        error_label(ui, message);
                    }
                    #[cfg(target_os = "android")]
                    if flow_qa::button(ui, "Updates & feedback").clicked()
                        && let Err(error) = self.host.show_control("login")
                    {
                        self.message = Some(error.to_string());
                    }
                    #[cfg(not(target_os = "android"))]
                    if flow_qa::button(ui, "Feedback").clicked() {
                        self.open_feedback();
                    }
                });
            });
    }

    #[cfg(target_os = "android")]
    fn android_input(&mut self, ctx: &egui::Context) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        if self.downloads.input(&self.host) {
            return;
        }
        let refresh_page = self.host.take_page_refresh().unwrap_or(false);
        if let Some(session) = &mut self.session {
            session.refresh_on_return |= refresh_page;
            if let Ok(Some(code)) = self.host.take_quick_connect_code() {
                session.quick_connect_approval =
                    Some(quick_connect::approve(ctx, &session.client, code));
            }
            if let Some(result) = session.quick_connect_approval.as_ref().and_then(Job::take) {
                session.quick_connect_approval = None;
                let error = result
                    .err()
                    .map(|error| format!("{error:#}"))
                    .unwrap_or_default();
                if let Err(error) = self.host.finish_quick_connect_approval(&error) {
                    self.message = Some(error.to_string());
                }
            }
            if let Ok(Some(action)) = self.host.take_player_sync_action() {
                let was_in_sync = session.playback.in_sync();
                session.syncplay.player_menu_action(
                    ctx,
                    &session.client,
                    &mut session.playback,
                    &self.host,
                    &action,
                );
                session.adopt_detached_playback(was_in_sync);
            }
            if let Ok(Some(name)) = self.host.take_sync_group_name() {
                session.syncplay.create(name);
            }
            while let Ok(Some(intent)) = self.host.take_playback_intent() {
                if matches!(intent, PlaybackIntent::Stop) {
                    session.stop_playback();
                } else if matches!(intent, PlaybackIntent::Next | PlaybackIntent::Previous) {
                    session.skip_playback(ctx, intent);
                } else if session.playback.in_sync() {
                    session.syncplay.intent(intent, &mut session.playback);
                }
            }
            while let Ok(Some([scope, action, id])) = self.host.take_player_queue_action() {
                match action {
                    0 => {
                        session.player_queue_menu = Some(String::new());
                    }
                    1 => session.player_queue_menu = None,
                    _ => {
                        if let Some(edit) = session.queue.menu_edit(scope, action, id) {
                            session.edit_queue(ctx, edit);
                        }
                    }
                }
            }
            if let Some((quality, selection)) = self.host.take_quality_change() {
                session
                    .playback
                    .change_quality(ctx, &session.client, quality, selection);
            }
            session.update_search_dialog(ctx, &self.host);
            if self.host.take_back().unwrap_or(false) {
                if egui::Popup::is_any_open(ctx) {
                    egui::Popup::close_all(ctx);
                    return;
                } else if let Some(editor) = &mut session.playback_editor {
                    if editor.back() {
                        session.playback_editor = None;
                    }
                    return;
                } else if std::mem::take(&mut session.syncplay.menu_open)
                    || session.preparing.take().is_some()
                {
                    return;
                } else if session.playback.busy() {
                    session.stop_playback();
                } else if std::mem::take(&mut session.drawer_open)
                    || session.recording.take().is_some()
                {
                    return;
                } else if let Some(dialog) = &session.episode_dialog {
                    if dialog.dismissible() {
                        session.episode_dialog = None;
                    }
                    return;
                } else if let Some(dialog) = &session.list_management {
                    if dialog.can_close() {
                        session.list_management = None;
                    }
                    return;
                } else if !session.home.close_editor()
                    && session.selected.take().is_none()
                    && !session.back(ctx)
                {
                    self.host.finish();
                }
            }
        } else {
            if self.host.take_quick_connect_cancel().unwrap_or(false) {
                self.close_quick_connect();
            }
            if let Ok(Some(server)) = self.host.take_quick_connect_server() {
                if self.settings.access_token.is_none() {
                    self.settings.server.clone_from(&server);
                }
                self.start_quick_connect(ctx, server);
            }
            if let Ok(Some([server, name, password])) = self.host.take_credentials() {
                if self.settings.access_token.is_none() {
                    self.settings.server.clone_from(&server);
                    self.settings.username.clone_from(&name);
                }
                self.connect(ctx, server, name, password);
            }
            if self.host.take_back().unwrap_or(false) {
                if self.quick_connect.is_some() {
                    self.close_quick_connect();
                } else {
                    self.host.finish();
                }
            }
        }
    }
}

impl eframe::App for App {
    #[cfg(target_os = "linux")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        scroll::scale_pixel_scroll(
            &mut input.events,
            ctx.options(|options| options.input_options.zoom_modifier),
            scroll::LINUX_SCROLL_MULTIPLIER,
        );
    }

    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        if self.host.native_video() {
            [0.0; 4]
        } else {
            Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        #[cfg(target_os = "android")]
        let first_update = std::mem::take(&mut self.first_update);
        #[cfg(target_os = "android")]
        if first_update {
            self.host.startup(StartupCheckpoint::FirstUpdate);
        }
        #[cfg(feature = "flow-qa")]
        if let Some(probe) = &self.probe {
            probe.begin();
        }
        #[cfg(target_os = "android")]
        {
            scroll::update(ctx, &self.host);
            self.android_input(ctx);
        }
        let safe = self.host.safe_area(ctx);
        self.poll_quick_connect(ctx);
        self.poll_sign_in(ctx);
        #[cfg(target_os = "android")]
        {
            let owner = if self.settings.access_token.is_some() && !self.show_credentials {
                self.settings.download_owner.as_deref()
            } else {
                None
            };
            self.downloads.retain_owner(owner);
            let client = self.session.as_ref().map(|session| &session.client);
            if self.downloads.update(ctx, &self.host, safe, client) {
                return;
            }
        }
        if let Some(session) = &mut self.session {
            let update = session.playback.poll(
                ctx,
                &session.client,
                &self.host,
                session.segment_preferences,
                #[cfg(target_os = "android")]
                session.home.artwork_cache(),
                #[cfg(not(target_os = "android"))]
                self.settings.player,
            );
            #[cfg(not(target_os = "android"))]
            if let Update::SeekSegment(position) = update {
                session.desktop_transport(ctx, PlaybackIntent::Seek(position));
            }
            if let Update::Ended(ended) = update {
                if !ended.sync {
                    self.message.clone_from(&ended.error);
                }
                session.refresh_after_playback(ctx, &ended.item_id);
                if ended.sync {
                    session.syncplay.ended(&mut session.playback, &ended);
                } else if !session.syncplay.joined() {
                    session.queue.finished(
                        &mut session.playback,
                        ctx,
                        &session.client,
                        ended.completed,
                    );
                }
                #[cfg(target_os = "android")]
                if !session.playback.busy() {
                    self.host.dismiss_player_transition();
                }
            }
            #[cfg(target_os = "linux")]
            session.media_keys(ctx, &self.host);
            session
                .syncplay
                .tick(ctx, &session.client, &mut session.playback);
            #[cfg(not(target_os = "android"))]
            let previous_player = self.settings.player;
            let action = session.draw(
                ctx,
                &self.host,
                safe,
                &mut self.message,
                #[cfg(not(target_os = "android"))]
                &mut self.settings.player,
            );
            #[cfg(target_os = "android")]
            if let Some(item) = session.offline_add.take()
                && let Err(error) = self.downloads.add(&session.client, &item)
            {
                self.message = Some(format!("{error:#}"));
            }
            #[cfg(not(target_os = "android"))]
            let player_changed = self.settings.player != previous_player;
            #[cfg(target_os = "android")]
            let player_changed = false;
            session.syncplay.draw_notice(ctx, &self.host);
            #[cfg(not(target_os = "android"))]
            if let Some(approval) = &mut session.quick_connect_approval
                && approval.draw(ctx, &session.client)
            {
                session.quick_connect_approval = None;
            }
            let account = session.client.account_key();
            let next_up_changed = self
                .settings
                .next_up
                .get(&account)
                .copied()
                .unwrap_or_default()
                != session.home.next_up;
            if next_up_changed {
                self.settings
                    .next_up
                    .insert(account.clone(), session.home.next_up);
            }
            let library_changed = match &action {
                Some(SessionAction::SaveLibraryView { id, view }) => {
                    self.settings
                        .library_views
                        .entry(account.clone())
                        .or_default()
                        .insert(id.clone(), view.clone());
                    true
                }
                _ => false,
            };
            if (next_up_changed || player_changed || library_changed)
                && let Some(path) = &self.settings_path
                && let Err(error) = self.settings.save(path)
            {
                eprintln!("Could not save settings: {error:#}");
            }
            match action {
                Some(SessionAction::SignOut) => {
                    let client = session.client.clone();
                    let token = self.settings.access_token.take();
                    if self.settings_path.is_some()
                        && let Err(error) = self.save_settings()
                    {
                        self.settings.access_token = token;
                        self.message = Some(format!("Could not clear the saved session: {error}"));
                        return;
                    }
                    std::thread::spawn(move || client.sign_out());
                    self.session = None;
                    #[cfg(target_os = "android")]
                    self.downloads.retain_owner(None);
                    self.message = None;
                }
                #[cfg(target_os = "android")]
                Some(SessionAction::Downloads) => {
                    if let Err(error) = self.downloads.open(&session.client.download_owner()) {
                        self.message = Some(format!("{error:#}"));
                    }
                }
                #[cfg(not(target_os = "android"))]
                Some(SessionAction::Feedback) => self.open_feedback(),
                Some(SessionAction::QuickConnect) => {
                    #[cfg(not(target_os = "android"))]
                    {
                        session.quick_connect_approval = Some(quick_connect::Approval::default());
                    }
                    #[cfg(target_os = "android")]
                    if let Err(error) = self.host.prompt_quick_connect_approval() {
                        self.message = Some(error.to_string());
                    }
                }
                Some(SessionAction::SavePlaybackDevicePreferences(quality, segments)) => {
                    let previous = self
                        .settings
                        .playback_quality
                        .insert(account.clone(), quality.id());
                    let previous_segments = self
                        .settings
                        .playback_segments
                        .insert(account.clone(), segments);
                    let saved = self
                        .settings_path
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("App settings storage is unavailable"))
                        .and_then(|path| self.settings.save(path));
                    match saved {
                        Ok(()) => {
                            session.queue.default_quality = quality;
                            session.segment_preferences = segments;
                        }
                        Err(error) => {
                            if let Some(previous) = previous_segments {
                                self.settings
                                    .playback_segments
                                    .insert(account.clone(), previous);
                            } else {
                                self.settings.playback_segments.remove(&account);
                            }
                            if let Some(previous) = previous {
                                self.settings.playback_quality.insert(account, previous);
                            } else {
                                self.settings.playback_quality.remove(&account);
                            }
                            self.message = Some(format!(
                                "Could not save device playback preferences: {error}"
                            ));
                        }
                    }
                }
                Some(SessionAction::SaveLibraryView { .. }) | None => {}
            }
        } else if self.settings.access_token.is_some() && !self.show_credentials {
            self.saved_session_screen(ctx, safe);
        } else {
            self.login_screen(ctx, safe);
        }
        #[cfg(target_os = "linux")]
        self.host.media_keys.update(
            self.session
                .as_ref()
                .and_then(|session| session.playback.now_playing(session.player_tracks())),
        );
        #[cfg(not(target_os = "android"))]
        self.draw_quick_connect(ctx);
        #[cfg(not(target_os = "android"))]
        self.draw_feedback(ctx);
        #[cfg(feature = "flow-qa")]
        if let Some(probe) = &mut self.probe {
            let (screen, title, ready) = match self.session.as_ref() {
                None if self.settings.access_token.is_some() && !self.show_credentials => (
                    if self.sign_in.is_some() {
                        "starting"
                    } else {
                        "reconnect"
                    },
                    String::new(),
                    self.sign_in.is_none(),
                ),
                None => ("login", String::new(), self.sign_in.is_none()),
                Some(session) if session.starting_home => ("starting", String::new(), false),
                Some(session) if let Some((title, started)) = session.playback_label() => {
                    ("playback", title, started)
                }
                Some(session) => {
                    let (screen, ready) = match session.destination() {
                        Destination::Home if session.home.is_favorites() => {
                            ("favorites", session.home.ready())
                        }
                        Destination::Home => ("home", session.home.ready()),
                        Destination::Details(_)
                        | Destination::Series { .. }
                        | Destination::Season { .. } => ("details", session.page.request.is_none()),
                        _ => ("browse", session.page.request.is_none()),
                    };
                    let title = if screen == "favorites" {
                        "Favorites".into()
                    } else {
                        session.page_title()
                    };
                    (screen, title, ready)
                }
            };
            let playback = self
                .session
                .as_ref()
                .and_then(|session| session.playback.position());
            probe.finish(ctx, screen, &title, ready, playback);
        }
        #[cfg(target_os = "android")]
        if first_update {
            self.host.startup(StartupCheckpoint::FirstFrameBuilt);
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(session) = &mut self.session {
            session.playback.close();
        }
    }
}

impl Session {
    #[cfg(all(feature = "flow-qa", not(target_os = "android")))]
    fn playback_label(&self) -> Option<(String, bool)> {
        self.playback
            .label()
            .map(|(title, started)| (title, started && self.player_overlay.has_frame))
            .or_else(|| {
                self.queue
                    .pending(&self.playback, self.client.episode_autoplay())
                    .map(|(item, _)| (item.playback_title(), false))
            })
    }

    #[cfg(all(feature = "flow-qa", target_os = "android"))]
    fn playback_label(&self) -> Option<(String, bool)> {
        self.playback.label()
    }

    fn new(
        ctx: &egui::Context,
        client: Client,
        next_up: NextUpOptions,
        library_views: HashMap<String, LibraryView>,
        mut startup: home::Startup,
        quality: Quality,
        segment_preferences: SegmentPreferences,
    ) -> Self {
        let starting_home = !startup.has_home();
        let artwork = Artwork::new(
            ctx,
            &client,
            startup.cache.clone(),
            std::mem::take(&mut startup.artwork),
        );
        Self {
            artwork,
            home: Home::new(ctx, &client, next_up, startup),
            starting_home,
            client,
            quick_connect_approval: None,
            library_views,
            destination: Destination::Home,
            history: vec![],
            page: Page::new(0),
            changing: None,
            preparing: None,
            queue: Queue::with_default_quality(quality),
            #[cfg(target_os = "android")]
            offline_add: None,
            playback_editor: None,
            search: String::new(),
            search_draft: search::Draft::default(),
            #[cfg(target_os = "android")]
            search_dialog: None,
            selected: None,
            playback: Playback::Idle,
            segment_preferences,
            playback_refresh_page: None,
            #[cfg(target_os = "android")]
            refresh_on_return: false,
            syncplay: syncplay::SyncPlay::default(),
            #[cfg(not(target_os = "android"))]
            player_overlay: player::Overlay::default(),
            #[cfg(target_os = "android")]
            player_tracks: (false, false),
            #[cfg(target_os = "android")]
            player_queue_menu: None,
            next_page_id: 1,
            drawer_open: false,
            #[cfg(not(target_os = "android"))]
            navigation: navigation::Navigation::default(),
            recording: None,
            episode_dialog: None,
            list_management: None,
        }
    }

    fn draw_list_management(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.list_management else {
            return;
        };
        if dialog.page != self.page.id {
            self.list_management = None;
            return;
        }
        let (close, event) = dialog.draw(ctx, &self.client);
        if close {
            self.list_management = None;
        }
        match event {
            Some(list_management::Event::Loaded(item)) => {
                if matches!(&self.destination, Destination::Folder(open) if open.id == item.id) {
                    self.destination = Destination::Folder(item);
                }
            }
            Some(list_management::Event::Changed) => {
                self.home.reload(ctx, &self.client);
                self.invalidate_watch_history();
                self.fetch(ctx, 0);
            }
            Some(list_management::Event::Deleted(id)) => {
                self.home.reload(ctx, &self.client);
                self.history.retain(|(destination, _)| {
                    !matches!(destination, Destination::Folder(item) | Destination::Details(item) if item.id == id)
                });
                self.invalidate_watch_history();
                if !self.back(ctx) {
                    self.navigate(ctx, Destination::Home);
                }
            }
            None => {}
        }
    }

    fn destination(&self) -> &Destination {
        &self.destination
    }

    fn page_title(&self) -> String {
        let item = match self.destination() {
            Destination::Details(_) => self.page.contents.items.first(),
            Destination::Series { .. } | Destination::Season { .. } => self.page.summary.as_ref(),
            _ => None,
        };
        item.map_or_else(|| self.destination().title(), |item| item.name.clone())
    }

    fn is_home(&self) -> bool {
        matches!(self.destination(), Destination::Home)
    }

    fn details_refresh_after_playback(&self, item_id: &str) -> bool {
        matches!(self.destination(), Destination::Details(item) if item.id == item_id)
            || matches!(
                self.destination(),
                Destination::Season { .. } | Destination::Series { .. }
            )
    }

    fn refresh_after_playback(&mut self, ctx: &egui::Context, item_id: &str) {
        self.home.invalidate(None);
        self.invalidate_watch_history();
        let refresh_details = self.details_refresh_after_playback(item_id);
        if refresh_details
            || matches!(
                self.destination(),
                Destination::HomeList(_)
                    | Destination::Folder(_)
                    | Destination::Related { .. }
                    | Destination::Search { .. }
            )
        {
            self.refresh_watch_page(ctx);
        }
        self.playback_refresh_page = (self.is_home() || refresh_details).then_some(self.page.id);
    }

    fn invalidate_watch_history(&mut self) {
        for (_, page) in &mut self.history {
            page.watch_state_stale = true;
        }
    }

    fn refresh_watch_page(&mut self, ctx: &egui::Context) {
        self.page.watch_state_stale = true;
        self.fetch_page(ctx, 0, self.page.contents.items.len());
    }

    fn refreshing_playback(&mut self) -> bool {
        let pending = if self.is_home() {
            !self.home.ready()
        } else {
            self.page.request.is_some()
        };
        self.playback_refresh_page = self
            .playback_refresh_page
            .filter(|&page| page == self.page.id && pending);
        self.playback_refresh_page.is_some()
            || self
                .playback
                .saving_item()
                .is_some_and(|id| self.is_home() || self.details_refresh_after_playback(id))
    }

    fn fetch(&mut self, ctx: &egui::Context, offset: usize) {
        self.fetch_page(ctx, offset, 0);
    }

    fn fetch_page(&mut self, ctx: &egui::Context, offset: usize, minimum_items: usize) {
        let client = self.client.clone();
        let destination = self.destination().clone();
        let options = destination
            .video_library()
            .map_or_else(BrowseOptions::default, |library| {
                self.library_view(&library.id).browse
            });
        if options != self.page.library_options {
            self.page.contents.items.clear();
            self.page.contents.next = None;
            self.page.library_options = options.clone();
        }
        self.page.error = None;
        self.page.offset = offset;
        self.page.request = Some(Job::start(ctx, move || {
            let mut contents = destination.load(&client, offset, &options)?;
            // A background refresh keeps enough results for the current scroll position.
            let mut loaded_offset = offset;
            while contents.items.len() < minimum_items
                && let Some(next) = contents.next.filter(|&next| next > loaded_offset)
            {
                let more = destination.load(&client, next, &options)?;
                contents.items.extend(more.items);
                contents.next = more.next;
                loaded_offset = next;
            }
            let summary = match &destination {
                Destination::Season { season: id, .. } | Destination::Series { id, .. }
                    if offset == 0 =>
                {
                    client.item_details(id).ok()
                }
                _ => None,
            };
            let episode_rail = match &destination {
                Destination::Series { id, .. } if offset == 0 => {
                    client.series_next_up(id).unwrap_or_default()
                }
                Destination::Details(_) => contents
                    .items
                    .first()
                    .filter(|item| item.kind == ItemKind::Episode)
                    .and_then(|item| {
                        client
                            .season_episode_rail(
                                item.series_id.as_deref()?,
                                item.season_id.as_deref()?,
                            )
                            .ok()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            Ok(LoadedPage {
                contents,
                summary,
                episode_rail,
            })
        }));
    }

    fn navigate(&mut self, ctx: &egui::Context, destination: Destination) {
        self.close_search();
        let previous = std::mem::replace(&mut self.destination, destination);
        let page = std::mem::replace(&mut self.page, Page::new(self.next_page_id));
        self.next_page_id += 1;
        self.history.push((previous, page));
        self.fetch(ctx, 0);
    }

    fn library_view(&self, id: &str) -> LibraryView {
        self.library_views.get(id).cloned().unwrap_or_default()
    }

    fn back(&mut self, ctx: &egui::Context) -> bool {
        self.close_search();
        if let Some((destination, page)) = self.history.pop() {
            self.destination = destination;
            self.page = page;
            if self.page.watch_state_stale && !self.is_home() {
                self.refresh_watch_page(ctx);
            } else if let Some(library) = self.destination().video_library() {
                let options = self.library_view(&library.id).browse;
                if self.page.library_options != options
                    || options.played.is_some()
                    || options.favorites
                {
                    self.fetch(ctx, 0);
                }
            }
        } else if self.home.is_favorites() {
            self.home.open_tab(Tab::Home);
        } else {
            return false;
        }
        true
    }

    fn open_search(&mut self, ctx: &egui::Context, term: &str) {
        let term = term.trim();
        if term.is_empty() || self.preparing.is_some() {
            return;
        }
        self.search = term.to_owned();
        if matches!(self.destination(), Destination::Search { .. }) {
            self.back(ctx);
        }
        self.navigate(
            ctx,
            Destination::Search {
                term: term.to_owned(),
                kind: SearchType::All,
            },
        );
    }

    fn open_item(&mut self, ctx: &egui::Context, item: Item) {
        if matches!(
            item.kind,
            ItemKind::Episode | ItemKind::Movie | ItemKind::Video
        ) {
            self.navigate(ctx, Destination::Details(item));
            return;
        }
        if item.playable() {
            if item.resume_ms() > 0 {
                self.selected = Some(item);
            } else {
                self.play_home_item(ctx, item, Play::Beginning);
            }
            return;
        }
        self.browse_item(ctx, item);
    }

    fn open_library(&mut self, ctx: &egui::Context, item: Item) {
        if let Some(catalog) = self.home.landing(&item) {
            self.navigate(ctx, Destination::HomeList(catalog));
        } else {
            self.browse_item(ctx, item);
        }
    }

    fn browse_item(&mut self, ctx: &egui::Context, item: Item) {
        let destination = match item.kind {
            ItemKind::Series => Destination::Series {
                id: item.id,
                name: item.name,
            },
            ItemKind::Season => {
                let series = item.series_id.clone().or_else(|| match self.destination() {
                    Destination::Series { id, .. } => Some(id.clone()),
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
            ItemKind::Person
            | ItemKind::Studio
            | ItemKind::Genre
            | ItemKind::MusicGenre
            | ItemKind::MusicArtist => Destination::Related {
                id: item.id,
                name: item.name,
                kind: item.kind,
            },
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
                Ok(page) if self.page.offset == 0 => {
                    self.page.contents = page.contents;
                    self.page.summary = page.summary;
                    self.page.episode_rail = page.episode_rail;
                    self.page.details = item_details::Panel::default();
                    self.page.watch_state_stale = false;
                }
                Ok(page) => {
                    self.page.contents.items.extend(page.contents.items);
                    self.page.contents.next = page.contents.next;
                }
                Err(error) => self.page.error = Some(format!("{error:#}")),
            }
        }
    }

    fn advance_home_action(&mut self, ctx: &egui::Context, message: &mut Option<String>) {
        if let Some(result) = self.preparing.as_ref().and_then(Job::take) {
            self.preparing = None;
            match result {
                Ok((items, play)) => self.submit_playback(ctx, items, play),
                Err(error) => *message = Some(format!("{error:#}")),
            }
        }
        if let Some(result) = self.changing.as_ref().and_then(Job::take) {
            self.changing = None;
            match result {
                Ok((item_id, change)) => {
                    #[cfg(not(target_os = "android"))]
                    if let Change::Favorite(favorite) = change {
                        self.playback.favorite_changed(&item_id, favorite);
                    }
                    self.home.item_changed(&item_id, change);
                    if matches!(change, Change::Played(_)) {
                        self.invalidate_watch_history();
                        if !self.is_home() {
                            self.refresh_watch_page(ctx);
                        }
                    } else if matches!(self.destination(), Destination::Details(item) if item.id == item_id)
                        || matches!(
                            self.destination(),
                            Destination::HomeList(Catalog::Favorites(_) | Catalog::Live(_))
                                | Destination::Series { .. }
                                | Destination::Season { .. }
                        )
                    {
                        self.fetch(ctx, 0);
                    }
                }
                Err(error) => *message = Some(format!("{error:#}")),
            }
        }
    }

    fn play_home_item(&mut self, ctx: &egui::Context, item: Item, play: Play) {
        let refresh_position = play == Play::Resume
            && self.is_home()
            && !self.home.ready()
            && item.playable()
            && !item.kind.live();
        if refresh_position
            || item.folder()
            || play == Play::InstantMix
            || play.queues_following_episodes(&item)
        {
            let client = self.client.clone();
            self.preparing = Some(Job::start(ctx, move || {
                let item = if refresh_position {
                    client.item_details(&item.id)?
                } else {
                    item
                };
                Ok((play.items(&client, item)?, play))
            }));
        } else if item.playable() {
            self.submit_playback(ctx, vec![item].into(), play);
        } else {
            self.navigate(ctx, Destination::Details(item));
        }
    }

    fn submit_playback(&mut self, ctx: &egui::Context, selection: Selection, play: Play) {
        if self.syncplay.joined() {
            self.queue.clear();
            self.syncplay.submit(&selection, play);
        } else {
            self.queue
                .submit(&mut self.playback, ctx, &self.client, selection, play);
        }
    }

    fn player_tracks(&self) -> (bool, bool) {
        if self.playback.in_sync() {
            (self.syncplay.has_previous(), self.syncplay.has_next())
        } else {
            (self.queue.has_previous(), self.queue.has_next())
        }
    }

    fn skip_playback(&mut self, ctx: &egui::Context, intent: PlaybackIntent) {
        if self.playback.in_sync() {
            self.syncplay.intent(intent, &mut self.playback);
        } else if !self.syncplay.joined() {
            self.queue.skip(
                &mut self.playback,
                ctx,
                &self.client,
                matches!(intent, PlaybackIntent::Next),
            );
        }
    }

    fn local_queue_allowed(&self) -> bool {
        self.playback.busy() && !self.syncplay.joined() && !self.playback.in_sync()
    }

    fn draw_syncplay(&mut self, ctx: &egui::Context, host: &Host) {
        let was_in_sync = self.playback.in_sync();
        self.syncplay
            .draw(ctx, &self.client, &mut self.playback, host);
        self.adopt_detached_playback(was_in_sync);
    }

    fn adopt_detached_playback(&mut self, was_in_sync: bool) {
        if was_in_sync
            && self.local_queue_allowed()
            && let Some(item) = self.playback.active_item()
        {
            self.queue.adopt(item.clone());
        }
    }

    fn edit_queue(&mut self, ctx: &egui::Context, action: play_queue::Action) {
        if self.local_queue_allowed() {
            self.queue
                .act(&mut self.playback, ctx, &self.client, action);
        }
    }

    fn stop_playback(&mut self) {
        if self.playback.in_sync() {
            self.syncplay
                .intent(PlaybackIntent::Stop, &mut self.playback);
        } else {
            self.queue.stop(&mut self.playback);
        }
    }

    #[cfg(not(target_os = "android"))]
    fn desktop_transport(&mut self, ctx: &egui::Context, intent: PlaybackIntent) {
        use crate::platform::PlayerCommand;

        let command = match intent {
            PlaybackIntent::Stop => return self.stop_playback(),
            PlaybackIntent::Next | PlaybackIntent::Previous => {
                return self.skip_playback(ctx, intent);
            }
            PlaybackIntent::Pause(paused) => PlayerCommand::Pause(paused),
            PlaybackIntent::Seek(position) => PlayerCommand::Seek(position),
        };
        if self.playback.in_sync() {
            self.syncplay.intent(intent, &mut self.playback);
        } else if let Some(player) = self.playback.view(None).and_then(|view| view.player) {
            player.command(command);
        }
    }

    #[cfg(target_os = "linux")]
    fn media_keys(&mut self, ctx: &egui::Context, host: &Host) {
        use crate::platform::mpris::Action;

        let Ok(first) = host.media_keys.commands.try_recv() else {
            return;
        };
        let mut now = self.playback.now_playing(self.player_tracks());
        for command in std::iter::once(first).chain(host.media_keys.commands.try_iter()) {
            let Some(media) = now
                .as_mut()
                .filter(|media| command.applies_to(&media.track))
            else {
                continue;
            };
            let intent = match command.action {
                Action::Toggle => PlaybackIntent::Pause(!media.paused),
                Action::Transport(PlaybackIntent::Next) if !media.can_next => continue,
                Action::Transport(PlaybackIntent::Previous) if !media.can_previous => continue,
                Action::Transport(intent) => intent,
            };
            if let PlaybackIntent::Pause(paused) = intent {
                media.paused = paused;
            } else {
                now = None;
            }
            self.desktop_transport(ctx, intent);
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
            HomeAction::Library(item) => self.open_library(ctx, item),
            HomeAction::Open(item) => {
                if matches!(item.kind, ItemKind::Series | ItemKind::Season)
                    || ListKind::from_item(&item).is_some()
                {
                    self.browse_item(ctx, item);
                } else {
                    self.navigate(ctx, Destination::Details(item));
                }
            }
            HomeAction::OpenSeries { id, name } => {
                self.navigate(ctx, Destination::Series { id, name })
            }
            HomeAction::OpenPerson { id, name } => self.navigate(
                ctx,
                Destination::Related {
                    id,
                    name,
                    kind: ItemKind::Person,
                },
            ),
            HomeAction::OpenSeason {
                series,
                season,
                name,
            } => self.navigate(
                ctx,
                Destination::Season {
                    series,
                    season,
                    name,
                },
            ),
            HomeAction::Play(item, play) => self.play_home_item(ctx, item, play),
            HomeAction::Browse(catalog) => self.navigate(ctx, Destination::HomeList(catalog)),
            HomeAction::Select(item) => self.home.select(item),
            HomeAction::EditList(kind, items) => {
                self.home.edit_list(ctx, &self.client, kind, items)
            }
            HomeAction::ConfirmRecording(item, record) => self.recording = Some((item, record)),
            HomeAction::EpisodeDialog(item, kind) => {
                self.episode_dialog = Some(episodes::Dialog::new(ctx, &self.client, item, kind));
            }
            #[cfg(target_os = "android")]
            HomeAction::DownloadOffline(item) => {
                if !self.syncplay.joined() {
                    self.offline_add = Some(item);
                } else {
                    *message = Some("Leave SyncPlay to open Downloads".into());
                }
            }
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
        #[cfg(not(target_os = "android"))] preferences: &mut PlayerPreferences,
    ) -> Option<SessionAction> {
        self.poll_page();
        self.advance_home_action(ctx, message);
        #[cfg(target_os = "android")]
        if self.refresh_on_return
            && !self.playback.busy()
            && self.preparing.is_none()
            && self.changing.is_none()
            && self.episode_dialog.is_none()
        {
            self.refresh_on_return = false;
            if self.is_home() {
                self.home.refresh(ctx, &self.client);
            } else {
                self.fetch_page(ctx, 0, self.page.contents.items.len());
            }
        }
        let tracks = self.player_tracks();
        #[cfg(target_os = "android")]
        if self.player_tracks != tracks {
            self.player_tracks = tracks;
            _host.set_track_availability(tracks.0, tracks.1);
        }
        #[cfg(target_os = "android")]
        if self.player_queue_menu.is_some() {
            let menu = self
                .local_queue_allowed()
                .then(|| self.queue.menu_json())
                .flatten();
            if menu != self.player_queue_menu {
                _host.show_player_queue_menu(menu.as_deref().unwrap_or(""));
                self.player_queue_menu = menu;
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let local_queue = self.local_queue_allowed().then_some(&self.queue);
            let pending = self
                .queue
                .pending(&self.playback, self.client.episode_autoplay());
            if let Some(mut view) = self.playback.view(pending) {
                view.buffering |= self.syncplay.local_buffering();
                let intents = std::cell::RefCell::new(Vec::new());
                let favorite_enabled = view.started && self.changing.is_none();
                let action = self.player_overlay.draw(
                    ctx,
                    view,
                    preferences,
                    favorite_enabled,
                    tracks,
                    local_queue,
                    &|command| intents.borrow_mut().push(command),
                );
                for intent in intents.into_inner() {
                    self.desktop_transport(ctx, intent);
                }
                match action {
                    Some(player::Action::Stop) => self.desktop_transport(ctx, PlaybackIntent::Stop),
                    Some(player::Action::Favorite) => {
                        if let Some(view) = self.playback.view(None) {
                            let item = view.item.clone();
                            let change = Change::Favorite(!item.favorite());
                            self.home_action(ctx, HomeAction::Change(item, change), message);
                        }
                    }
                    Some(player::Action::Skip(intent)) => self.desktop_transport(ctx, intent),
                    Some(player::Action::SyncPlay) => self.syncplay.open_menu(ctx, &self.client),
                    Some(player::Action::Queue(action)) => self.edit_queue(ctx, action),
                    Some(player::Action::Quality(quality)) => {
                        self.playback.change_quality(ctx, &self.client, quality);
                    }
                    None => {}
                }
                self.draw_syncplay(ctx, _host);
                return None;
            }
            self.player_overlay.close(ctx);
        }
        self.home.tick(ctx, &self.client, self.is_home());
        if self.starting_home {
            if !self.home.ready() {
                startup_screen(ctx, safe, "Loading Home…");
                return None;
            }
            self.starting_home = false;
        }
        self.artwork.receive(ctx);
        let mut session_action = None;
        let mut picked_library = None;
        let mut go_home = false;
        let mut go_favorites = false;
        let side = egui::Margin {
            top: 0,
            bottom: 0,
            ..safe
        };
        let width = ctx.screen_rect().width();
        let compact = width
            < if cfg!(target_os = "android") {
                720.0
            } else {
                900.0
            };
        #[cfg(not(target_os = "android"))]
        let mut desktop_nav = None;
        #[cfg(not(target_os = "android"))]
        let mut go_back = false;
        let padding = (width * 0.033).round().clamp(10.0, 60.0) as i8;
        let left = safe.left + padding;
        let right = safe.right + padding;
        let background = Color32::from_gray(16);
        #[cfg(target_os = "android")]
        let selecting = self.is_home() && self.home.has_selection();
        #[cfg(target_os = "android")]
        let mut selected_action = None;
        let navigation = egui::TopBottomPanel::top("navigation")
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
                #[cfg(target_os = "android")]
                if selecting {
                    let painter = ctx.layer_painter(ui.layer_id());
                    let background = painter.add(egui::Shape::Noop);
                    selected_action = self.home.selection_toolbar(ui);
                    let screen = ctx.screen_rect();
                    let bar = egui::Rect::from_min_max(
                        screen.left_top() + egui::vec2(0.0, f32::from(safe.top)),
                        egui::pos2(screen.right(), ui.min_rect().bottom() + 4.0),
                    );
                    painter.set(
                        background,
                        egui::Shape::rect_filled(bar, 0, Color32::from_rgb(0, 164, 220)),
                    );
                    return;
                }
                ui.add_enabled_ui(self.preparing.is_none(), |ui| {
                    ui.horizontal(|ui| {
                        if compact && header_icon(ui, HeaderIcon::Menu).clicked() {
                            self.drawer_open = true;
                        }
                        #[cfg(not(target_os = "android"))]
                        if !self.is_home() && header_icon(ui, HeaderIcon::Back).clicked() {
                            go_back = true;
                        }
                        #[cfg(not(target_os = "android"))]
                        if !compact {
                            let library = navigation::library_id(&self.destination, &self.history);
                            let at_home = self.is_home();
                            desktop_nav = self
                                .navigation
                                .shortcuts(ui, &self.home, width, at_home, library);
                        }
                        #[cfg(target_os = "android")]
                        if !compact {
                            let name = self.home.server_name().unwrap_or(APP_NAME);
                            if flow_qa::control(
                                ui.add_sized(
                                    [72.0, 40.0],
                                    egui::Button::new(RichText::new(name).strong()).frame(false),
                                ),
                                "Home",
                                "navigation",
                                "header",
                            )
                            .on_hover_text("Home")
                            .clicked()
                            {
                                go_home = true;
                            }
                            if flow_qa::control(
                                ui.add(
                                    egui::Button::new(RichText::new("♥  Favorites").color(
                                        if self.is_home() && self.home.is_favorites() {
                                            Color32::from_rgb(0, 164, 220)
                                        } else {
                                            Color32::WHITE
                                        },
                                    ))
                                    .frame(false),
                                ),
                                "Favorites",
                                "navigation",
                                "header",
                            )
                            .clicked()
                            {
                                go_favorites = true;
                            }
                            let max_shortcuts = ((width - 400.0) / 122.0).clamp(1.0, 8.0) as usize;
                            for view in self.home.drawer_items().take(max_shortcuts) {
                                if flow_qa::control(
                                    ui.add(egui::Button::new(view.title()).frame(false).truncate()),
                                    view.title(),
                                    "navigation",
                                    "header",
                                )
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
                            let profile = header_icon(ui, HeaderIcon::Account);
                            egui::Popup::menu(&profile).show(|ui| {
                                #[cfg(target_os = "android")]
                                if ui
                                    .add_enabled(
                                        !self.syncplay.joined(),
                                        egui::Button::new("Downloads"),
                                    )
                                    .clicked()
                                {
                                    session_action = Some(SessionAction::Downloads);
                                    ui.close();
                                }
                                if flow_qa::button(ui, "Playback settings").clicked() {
                                    self.playback_editor = Some(playback_preferences::Editor::new(
                                        ctx,
                                        &self.client,
                                        self.queue.default_quality,
                                        self.segment_preferences,
                                    ));
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(
                                        self.home.can_edit(),
                                        egui::Button::new("Home Settings"),
                                    )
                                    .clicked()
                                {
                                    self.home.edit(ctx, &self.client);
                                    ui.close();
                                }
                                #[cfg(target_os = "android")]
                                if flow_qa::button(ui, "Updates & feedback").clicked() {
                                    let screen = match self.destination() {
                                        Destination::Home if self.home.is_favorites() => {
                                            "favorites"
                                        }
                                        Destination::Home => "home",
                                        Destination::Details(_) => "details",
                                        Destination::Search { .. } => "search",
                                        _ => "browse",
                                    };
                                    if let Err(error) = _host.show_control(screen) {
                                        *message = Some(error.to_string());
                                    }
                                    ui.close();
                                }
                                #[cfg(not(target_os = "android"))]
                                if flow_qa::button(ui, "Feedback").clicked() {
                                    session_action = Some(SessionAction::Feedback);
                                    ui.close();
                                }
                                if flow_qa::button(ui, "Quick Connect").clicked() {
                                    session_action = Some(SessionAction::QuickConnect);
                                    ui.close();
                                }
                                if flow_qa::button(ui, "Sign out").clicked() {
                                    session_action = Some(SessionAction::SignOut);
                                    ui.close();
                                }
                            });
                            #[cfg(target_os = "android")]
                            if header_icon(
                                ui,
                                HeaderIcon::SyncPlay(self.syncplay.group_name().is_some()),
                            )
                            .clicked()
                            {
                                self.syncplay.open_menu(ctx, &self.client);
                            }
                            let search_button = header_icon(ui, HeaderIcon::Search);
                            #[cfg(not(target_os = "android"))]
                            if let Some(action) = self.search_draft.popup(
                                ui,
                                &search_button,
                                &self.client,
                                &mut self.search,
                            ) {
                                self.apply_search(ctx, action);
                                *message = None;
                            }
                            #[cfg(target_os = "android")]
                            if search_button.clicked() {
                                let dialog = Uuid::new_v4().to_string();
                                match _host.show_search(&dialog, &self.search) {
                                    Ok(()) => {
                                        self.search_draft.close();
                                        self.search_dialog = Some((dialog, None));
                                    }
                                    Err(error) => *message = Some(error.to_string()),
                                }
                            }
                            #[cfg(not(target_os = "android"))]
                            if header_icon(
                                ui,
                                HeaderIcon::SyncPlay(self.syncplay.group_name().is_some()),
                            )
                            .clicked()
                            {
                                self.syncplay.open_menu(ctx, &self.client);
                            }
                        });
                    });
                });
            });
        if self.refreshing_playback() {
            paint_playback_refresh(ctx, &navigation.response);
        }
        #[cfg(target_os = "android")]
        if let Some(action) = selected_action {
            self.home_action(ctx, action, message);
        }
        #[cfg(not(target_os = "android"))]
        {
            if go_back {
                self.back(ctx);
                *message = None;
            }
            if !compact && std::mem::take(&mut self.drawer_open) {
                ctx.request_repaint();
            }
            if self.drawer_open {
                let library = navigation::library_id(&self.destination, &self.history);
                let (closed, page) =
                    self.navigation
                        .show(ctx, &self.home, &self.destination, library);
                self.drawer_open = !closed;
                if closed {
                    ctx.request_repaint();
                }
                desktop_nav = page;
            }
            match desktop_nav {
                Some(navigation::Page::Home) => go_home = true,
                Some(navigation::Page::Favorites) => go_favorites = true,
                Some(navigation::Page::Library(view)) => picked_library = Some(*view),
                None => {}
            }
        }
        #[cfg(target_os = "android")]
        if compact && self.drawer_open {
            let screen = ctx.screen_rect();
            let id = egui::Id::new("library-drawer");
            let area =
                egui::Modal::default_area(id).anchor(egui::Align2::LEFT_TOP, egui::Vec2::ZERO);
            let modal = egui::Modal::new(id)
                .area(area)
                .frame(egui::Frame::new().fill(Color32::from_gray(28)))
                .show(ctx, |ui| {
                    let width = (screen.width() - 50.0).clamp(220.0, 320.0);
                    ui.set_min_size(egui::vec2(width, screen.height()));
                    ui.add_space(f32::from(safe.top) + 12.0);
                    ui.horizontal(|ui| {
                        ui.add_space(15.0);
                        ui.heading(self.home.server_name().unwrap_or(APP_NAME));
                    });
                    ui.add_space(12.0);
                    scroll::list(
                        ui,
                        egui::ScrollArea::vertical().max_height(
                            (screen.height() - f32::from(safe.top + safe.bottom) - 65.0).max(100.0),
                        ),
                        "drawer",
                        |ui| {
                            go_home = drawer_link(
                                ui,
                                "Home",
                                width,
                                self.is_home() && !self.home.is_favorites(),
                            );
                            go_favorites = drawer_link(
                                ui,
                                "Favorites",
                                width,
                                self.is_home() && self.home.is_favorites(),
                            );
                            ui.separator();
                            for view in self.home.drawer_items() {
                                if drawer_link(ui, view.title(), width, false) {
                                    picked_library = Some(view.clone());
                                }
                            }
                        },
                    );
                });
            if modal.should_close() || go_home || go_favorites || picked_library.is_some() {
                self.drawer_open = false;
            }
        } else if !compact {
            self.drawer_open = false;
        }
        if go_home || go_favorites {
            self.history.clear();
            self.destination = Destination::Home;
            self.page = Page::new(0);
            self.home.open_tab(if go_favorites {
                Tab::Favorites
            } else {
                Tab::Home
            });
            ctx.request_repaint();
            *message = None;
        }
        if let Some(item) = picked_library {
            self.open_library(ctx, item);
            *message = None;
        }
        if self.is_home()
            && self.preparing.is_none()
            && ctx.input(|input| input.key_pressed(egui::Key::F5))
        {
            self.home.refresh(ctx, &self.client);
        }
        let bottom = safe.bottom;

        let mut action = None;
        let mut clicked = None;
        let mut browse = None;
        let frame = egui::Frame::central_panel(&ctx.style());
        let television = matches!(
            self.destination(),
            Destination::Series { .. } | Destination::Season { .. }
        ) || matches!(self.destination(), Destination::Details(item) if item.kind == ItemKind::Episode);
        let frame = if self.is_home() {
            frame.fill(background).inner_margin(egui::Margin {
                left,
                right: safe.right,
                top: 9,
                bottom,
            })
        } else if television {
            frame
                .fill(background)
                .inner_margin(egui::Margin { bottom, ..side } + 16)
        } else {
            frame.inner_margin(egui::Margin { bottom, ..side } + 16)
        };
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            ui.add_enabled_ui(self.preparing.is_none(), |ui| {
                #[cfg(target_os = "android")]
                if !self.is_home()
                    && flow_qa::control(ui.button("‹  Back"), "Back", "navigation", "header")
                        .clicked()
                {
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
                if !television
                    || (self.page.summary.is_none()
                        && (!matches!(self.destination(), Destination::Details(_))
                            || self.page.contents.items.is_empty()))
                {
                    ui.heading(RichText::new(self.page_title()).size(27.0).strong());
                }
                if let Destination::Search { term, kind } = &mut self.destination {
                    ui.label(term.as_str());
                    if search::types(ui, kind) {
                        self.page = Page::new(self.next_page_id);
                        self.next_page_id += 1;
                        self.fetch(ctx, 0);
                    }
                }
                if let Some(kind) = self.destination().list_section()
                    && (kind == ListKind::Playlist || self.home.can_manage_collections())
                    && flow_qa::button(ui, kind.create_label()).clicked()
                {
                    self.home.edit_list(ctx, &self.client, kind, Vec::new());
                }
                if let Destination::Folder(item) = &self.destination
                    && let Some(kind) = ListKind::from_item(item)
                {
                    ui.horizontal_wrapped(|ui| {
                        if flow_qa::button(ui, "Play all").clicked() {
                            action = Some(HomeAction::Play(item.clone(), Play::Beginning));
                        }
                        let manageable = item.can_manage_list.unwrap_or(
                            kind == ListKind::Playlist || self.home.can_manage_collections(),
                        );
                        if manageable && flow_qa::button(ui, kind.manage_label()).clicked() {
                            self.list_management = Some(list_management::Dialog::new(
                                ctx,
                                &self.client,
                                item,
                                kind,
                                self.home.can_manage_collections(),
                                self.page.id,
                            ));
                        }
                    });
                }
                let mut layout = LibraryLayout::Grid;
                if let Some(library) = self.destination().video_library().cloned() {
                    let previous = self.library_view(&library.id);
                    let mut view = previous.clone();
                    let ready = self.page.request.is_none() && !self.page.contents.items.is_empty();
                    let play = library_controls(
                        ui,
                        &mut view,
                        ready,
                        self.page.contents.items.len() > 1 || self.page.contents.next.is_some(),
                        (&mut self.page.library_facets, &self.client, &library),
                    );
                    layout = view.layout;
                    if view != previous {
                        self.library_views.insert(library.id.clone(), view.clone());
                        session_action = Some(SessionAction::SaveLibraryView {
                            id: library.id.clone(),
                            view: view.clone(),
                        });
                    }
                    if view.browse != previous.browse {
                        self.fetch(ctx, 0);
                    }
                    if let Some(play) = play {
                        let client = self.client.clone();
                        let options = view.browse;
                        self.preparing = Some(Job::start(ctx, move || {
                            let items = client.library_queue(&library, &options)?;
                            Ok((play.selection(items), play))
                        }));
                    }
                }
                ui.add_space(6.0);
                let (_, refresh) =
                    scroll::vertical(ui, self.page.id, self.page.request.is_some(), |ui| {
                        if matches!(self.destination(), Destination::Details(_)) {
                            if let Some(item) = self.page.contents.items.first() {
                                let (selected, open_folder) = draw_details(
                                    ui,
                                    &mut self.artwork,
                                    item,
                                    &self.home,
                                    &mut self.page.playback_options,
                                );
                                action = selected;
                                browse = open_folder.then(|| item.clone());
                                if let Some(selected) = self.page.details.draw(
                                    ui,
                                    &mut self.artwork,
                                    &self.client,
                                    item,
                                ) {
                                    action = Some(selected);
                                }
                                if self.page.episode_rail.len() > 1 {
                                    let title = item.season_name.as_deref().map_or_else(
                                        || "More episodes".into(),
                                        |season| format!("More from {season}"),
                                    );
                                    if let Some(selected) = self.home.episode_rail(
                                        ui,
                                        &mut self.artwork,
                                        &title,
                                        &self.page.episode_rail,
                                    ) {
                                        action = Some(selected);
                                    }
                                }
                            }
                        } else if matches!(
                            self.destination(),
                            Destination::Series { .. } | Destination::Season { .. }
                        ) {
                            if let Some(summary) = &self.page.summary {
                                action = episodes::details(
                                    ui,
                                    &self.home,
                                    &mut self.artwork,
                                    summary,
                                    &mut self.page.playback_options,
                                );
                            }
                            if !self.page.episode_rail.is_empty()
                                && let Some(selected) = self.home.episode_rail(
                                    ui,
                                    &mut self.artwork,
                                    "Next Up",
                                    &self.page.episode_rail,
                                )
                            {
                                action = Some(selected);
                            }
                            let items = &self.page.contents.items;
                            let season = matches!(self.destination(), Destination::Season { .. });
                            if season
                                || items
                                    .first()
                                    .is_some_and(|item| item.kind == ItemKind::Episode)
                            {
                                if !items.is_empty() {
                                    ui.heading("Episodes");
                                    if let Some(selected) =
                                        episodes::rows(ui, &self.home, &mut self.artwork, items)
                                    {
                                        action = Some(selected);
                                    }
                                }
                            } else if !items.is_empty()
                                && let Some(selected) =
                                    self.home.season_rail(ui, &mut self.artwork, items)
                            {
                                action = Some(selected);
                            }
                            if let Some(summary) = &self.page.summary
                                && let Some(selected) = self.page.details.draw(
                                    ui,
                                    &mut self.artwork,
                                    &self.client,
                                    summary,
                                )
                            {
                                action = Some(selected);
                            }
                        } else if layout == LibraryLayout::List {
                            clicked = self.artwork.list(ui, &self.page.contents.items);
                        } else {
                            clicked = self.artwork.grid(ui, &self.page.contents.items);
                        }
                        if self.page.request.is_some() {
                            if self.page.contents.items.is_empty() {
                                ui.spinner();
                            }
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
                if refresh {
                    self.fetch(ctx, 0);
                }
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
        if let Some(picked) = clicked {
            *message = None;
            match picked {
                artwork::BrowseAction::Open(item)
                    if matches!(self.destination(), Destination::HomeList(_)) =>
                {
                    self.home_action(ctx, HomeAction::Open(item), message);
                }
                artwork::BrowseAction::Open(item) => self.open_item(ctx, item),
                artwork::BrowseAction::Play(item) => self.play_home_item(ctx, item, Play::Resume),
            }
        }
        if let Some(item) = browse {
            self.browse_item(ctx, item);
        }
        if let Some(action) = action {
            self.home_action(ctx, action, message);
        }
        self.home.draw_editor(ctx, &self.client);
        if let Some(editor) = &mut self.playback_editor {
            match editor.draw(ctx, &self.client) {
                playback_preferences::Outcome::Open => {}
                playback_preferences::Outcome::Cancelled => self.playback_editor = None,
                playback_preferences::Outcome::Saved(viewer, quality, segments) => {
                    self.client.set_episode_autoplay(&viewer);
                    self.playback_editor = None;
                    if self.queue.default_quality != quality || self.segment_preferences != segments
                    {
                        session_action = Some(SessionAction::SavePlaybackDevicePreferences(
                            quality, segments,
                        ));
                    }
                }
            }
        }
        if let Some(item) = self.home.draw_list_editor(ctx, &self.client) {
            self.open_item(ctx, item);
        }
        self.draw_list_management(ctx);
        self.resume_dialog(ctx);
        self.draw_syncplay(ctx, _host);
        if let Some(dialog) = &mut self.episode_dialog {
            let (close, updated) = dialog.draw(ctx, &self.client, _host);
            if let Some(updated) = updated {
                if let episodes::ItemMutation::Deleted(id) = updated {
                    self.history.retain(|(destination, _)| {
                        !matches!(destination, Destination::Details(item) if item.id == id)
                    });
                    for (_, page) in &mut self.history {
                        page.contents.items.retain(|item| item.id != id);
                        page.episode_rail.retain(|item| item.id != id);
                    }
                    if matches!(self.destination(), Destination::Details(item) if item.id == id)
                        && !self.back(ctx)
                    {
                        self.destination = Destination::Home;
                        self.page = Page::new(self.next_page_id);
                        self.next_page_id += 1;
                    }
                    self.page.contents.items.retain(|item| item.id != id);
                    self.page.episode_rail.retain(|item| item.id != id);
                }
                self.home.invalidate(None);
                if !self.is_home() {
                    self.fetch(ctx, 0);
                }
            }
            if close {
                self.episode_dialog = None;
            }
        }
        if let Some((item, record)) = &self.recording {
            let title = if *record {
                "Record program?"
            } else {
                "Cancel recording?"
            };
            let modal = egui::Modal::new(egui::Id::new("confirm-recording")).show(ctx, |ui| {
                ui.heading(title);
                ui.label(item.title());
                ui.horizontal(|ui| {
                    let confirm = primary_button(
                        ui,
                        if *record {
                            "Record"
                        } else {
                            "Cancel recording"
                        },
                    )
                    .clicked();
                    let close = ui.button("Back").clicked();
                    (confirm, close)
                })
                .inner
            });
            if modal.inner.0 {
                if let Some((item, record)) = self.recording.take() {
                    self.home_action(
                        ctx,
                        HomeAction::Change(item, Change::Recording(record)),
                        message,
                    );
                }
            } else if modal.inner.1 || modal.should_close() {
                self.recording = None;
            }
        }
        session_action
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
            self.play_home_item(
                ctx,
                item,
                if start == 0 {
                    Play::Beginning
                } else {
                    Play::Resume
                },
            );
        } else if modal.inner || modal.should_close() {
            self.selected = None;
        }
    }
}

#[cfg(target_os = "android")]
fn drawer_link(ui: &mut egui::Ui, label: &str, width: f32, active: bool) -> bool {
    ui.add_sized(
        [width, 43.0],
        egui::Button::new(RichText::new(label).size(16.0))
            .right_text(" ")
            .selected(active)
            .frame_when_inactive(false),
    )
    .clicked()
}

enum HeaderIcon {
    Menu,
    #[cfg(not(target_os = "android"))]
    Back,
    Search,
    Account,
    SyncPlay(bool),
}

fn header_icon(ui: &mut egui::Ui, icon: HeaderIcon) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::click());
    let center = rect.center();
    let white = Color32::from_gray(245);
    let stroke = egui::Stroke::new(1.8_f32, white);
    let painter = ui.painter();
    if response.hovered() {
        painter.circle_filled(center, 19.0, Color32::from_white_alpha(18));
    }
    let label = match icon {
        HeaderIcon::Menu => {
            for y in [-5.0, 0.0, 5.0] {
                painter.line_segment(
                    [center + egui::vec2(-8.0, y), center + egui::vec2(8.0, y)],
                    stroke,
                );
            }
            if cfg!(target_os = "android") {
                "Libraries"
            } else {
                "Open Menu"
            }
        }
        #[cfg(not(target_os = "android"))]
        HeaderIcon::Back => {
            painter.line_segment(
                [
                    center + egui::vec2(-7.0, 0.0),
                    center + egui::vec2(7.0, 0.0),
                ],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    center + egui::vec2(-1.0, -6.0),
                    center + egui::vec2(-7.0, 0.0),
                    center + egui::vec2(-1.0, 6.0),
                ],
                stroke,
            ));
            "Back"
        }
        HeaderIcon::Search => {
            painter.circle_stroke(center - egui::Vec2::splat(2.1), 5.8, stroke);
            painter.line_segment(
                [
                    center + egui::Vec2::splat(2.2),
                    center + egui::Vec2::splat(8.0),
                ],
                stroke,
            );
            "Search"
        }
        HeaderIcon::Account => {
            painter.circle_filled(center, 20.0, Color32::from_rgb(0, 113, 151));
            painter.circle_filled(center + egui::vec2(0.0, -5.0), 4.8, white);
            let body =
                egui::Rect::from_center_size(center + egui::vec2(0.0, 6.7), egui::vec2(20.0, 8.0));
            painter.rect_filled(
                body,
                egui::CornerRadius {
                    nw: 7,
                    ne: 7,
                    ..Default::default()
                },
                white,
            );
            "Account"
        }
        HeaderIcon::SyncPlay(active) => {
            let color = if active {
                Color32::from_rgb(0, 164, 220)
            } else {
                white
            };
            for x in [-5.0, 5.0] {
                painter.circle_filled(center + egui::vec2(x, -4.5), 3.5, color);
                painter.rect_filled(
                    egui::Rect::from_center_size(center + egui::vec2(x, 4.2), egui::vec2(8.0, 7.0)),
                    egui::CornerRadius {
                        nw: 4,
                        ne: 4,
                        ..Default::default()
                    },
                    color,
                );
            }
            "SyncPlay"
        }
    };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let role = if matches!(label, "Open Menu" | "Back") {
        "navigation"
    } else {
        "button"
    };
    flow_qa::control(response, label, role, "header").on_hover_text(label)
}

fn library_controls(
    ui: &mut egui::Ui,
    view: &mut LibraryView,
    ready: bool,
    can_shuffle: bool,
    facets: (&mut library_facets::Panel, &Client, &Item),
) -> Option<Play> {
    let mut play = None;
    let options = &mut view.browse;
    ui.horizontal_wrapped(|ui| {
        for (label, choice, enabled) in [
            ("Play All", Play::Beginning, ready),
            ("Shuffle All", Play::Shuffle, ready && can_shuffle),
        ] {
            if flow_qa::control(
                ui.add_enabled(enabled, egui::Button::new(label)),
                label,
                "button",
                "Library",
            )
            .clicked()
            {
                play = Some(choice);
            }
        }
        let sort = flow_qa::button(ui, "Sort");
        egui::Popup::menu(&sort)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                for &(value, label) in LibrarySort::CHOICES {
                    flow_qa::control(
                        ui.radio_value(&mut options.sort, value, label),
                        label,
                        "button",
                        "Sort",
                    );
                }
                ui.separator();
                for (value, label) in [(false, "Ascending"), (true, "Descending")] {
                    flow_qa::control(
                        ui.radio_value(&mut options.descending, value, label),
                        label,
                        "button",
                        "Sort",
                    );
                }
            });
        let filter = flow_qa::button(ui, "Filter");
        let shown = egui::Popup::menu(&filter)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                for (value, label) in [
                    (None, "All titles"),
                    (Some(true), "Played"),
                    (Some(false), "Unplayed"),
                ] {
                    flow_qa::control(
                        ui.radio_value(&mut options.played, value, label),
                        label,
                        "button",
                        "Filter",
                    );
                }
                ui.separator();
                flow_qa::control(
                    ui.checkbox(&mut options.favorites, "Favorites"),
                    "Favorites",
                    "button",
                    "Filter",
                );
                ui.separator();
                facets.0.draw(ui, facets.1, facets.2, &mut options.facets);
            });
        if shown.is_none() {
            facets.0.close();
        }
        let settings = flow_qa::button(ui, "View settings");
        egui::Popup::menu(&settings).show(|ui| {
            for (layout, label) in [
                (LibraryLayout::Grid, "Grid view"),
                (LibraryLayout::List, "List view"),
            ] {
                flow_qa::control(
                    ui.radio_value(&mut view.layout, layout, label),
                    label,
                    "option",
                    "View settings",
                );
            }
        });
        let alphabet = egui::ComboBox::from_id_salt("library-alphabet")
            .selected_text(
                options
                    .alphabet
                    .map_or_else(|| "All letters".into(), |c| c.to_string()),
            )
            .show_ui(ui, |ui| {
                let letters =
                    std::iter::once(None).chain(std::iter::once('#').chain('A'..='Z').map(Some));
                for letter in letters {
                    let label = letter.map_or_else(|| "All letters".into(), |c| c.to_string());
                    flow_qa::control(
                        ui.selectable_value(&mut options.alphabet, letter, &label),
                        &label,
                        "option",
                        "Alphabet",
                    );
                }
            });
        flow_qa::control(alphabet.response, "Alphabet", "select", "Library");
    });
    play
}

fn draw_details(
    ui: &mut egui::Ui,
    artwork: &mut Artwork,
    item: &Item,
    home: &Home,
    playback_options: &mut PlaybackOptions,
) -> (Option<HomeAction>, bool) {
    if matches!(
        item.kind,
        ItemKind::Series | ItemKind::Season | ItemKind::Episode
    ) {
        return (
            episodes::details(ui, home, artwork, item, playback_options),
            false,
        );
    }
    let photo = item.kind == ItemKind::Photo;
    let width = ui.available_width().min(if photo { 720.0 } else { 185.0 });
    if let Some(image) = item.image(photo, false) {
        let ratio = if photo { 0.68 } else { 1.48 };
        let size = egui::vec2(width, width * ratio);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        artwork.paint(ui, rect, Some(image), false);
    }
    let mut action = None;
    let mut browse = false;
    let subtitle = item.subtitle();
    if !subtitle.is_empty() {
        ui.label(subtitle);
    }
    ui.horizontal_wrapped(|ui| {
        if item.playable() || item.folder() {
            let pos = item.resume_ms();
            let label = if pos > 0 {
                format!("Resume at {}", timestamp(pos))
            } else {
                "Play".into()
            };
            if primary_button(ui, &label).clicked() {
                action = Some(HomeAction::Play(item.clone(), Play::Resume));
            }
            if pos > 0 && flow_qa::button(ui, "Play from beginning").clicked() {
                action = Some(HomeAction::Play(item.clone(), Play::Beginning));
            }
        }
        if (item.folder()
            || matches!(
                item.kind,
                ItemKind::Person
                    | ItemKind::Studio
                    | ItemKind::Genre
                    | ItemKind::MusicGenre
                    | ItemKind::MusicArtist
            ))
            && flow_qa::button(ui, "Browse").clicked()
        {
            browse = true;
        }
        if !matches!(
            item.kind,
            ItemKind::Other | ItemKind::Timer | ItemKind::SeriesTimer
        ) && flow_qa::button(
            ui,
            if item.favorite() {
                "Remove from favorites"
            } else {
                "Add to favorites"
            },
        )
        .clicked()
        {
            action = Some(HomeAction::Change(
                item.clone(),
                Change::Favorite(!item.favorite()),
            ));
        }
        if matches!(
            item.kind,
            ItemKind::Movie | ItemKind::Video | ItemKind::BoxSet
        ) && flow_qa::button(
            ui,
            if item.played() {
                "Mark as unplayed"
            } else {
                "Mark as played"
            },
        )
        .clicked()
        {
            action = Some(HomeAction::Change(
                item.clone(),
                Change::Played(!item.played()),
            ));
        }
        if matches!(item.kind, ItemKind::Movie | ItemKind::Video) {
            let more = flow_qa::button(ui, "More");
            if let Some(picked) = home.item_menu(ui, egui::Popup::menu(&more), item) {
                action = Some(picked);
            }
        }
    });
    if home.can_manage_recordings()
        && let Some(recording) = home::recording_action(ui, item)
    {
        action = Some(recording);
    }
    if matches!(item.kind, ItemKind::Movie | ItemKind::Video) {
        let selected = episodes::track_choices(ui, item, playback_options);
        if let Some(HomeAction::Play(item, _)) = &mut action {
            item.playback_options = selected;
        }
    }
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
    flow_qa::control(
        ui.add(
            egui::Button::new(RichText::new(text).strong()).fill(Color32::from_rgb(37, 88, 145)),
        ),
        text,
        "button",
        "",
    )
}

fn paint_playback_refresh(ctx: &egui::Context, navigation: &egui::Response) {
    let mut track = navigation.rect;
    track.min.y = track.max.y - 2.0;
    let length = (track.width() * 0.28).clamp(48.0, 180.0);
    let phase = ctx.input(|input| (input.time / 1.25).fract() as f32);
    let left = egui::lerp((track.left() - length)..=track.right(), phase);
    let mut mesh = egui::Mesh::default();
    for (fraction, color) in [
        (0.0, Color32::TRANSPARENT),
        (0.7, Color32::from_rgba_unmultiplied(0, 164, 220, 152)),
        (1.0, Color32::TRANSPARENT),
    ] {
        let x = left + length * fraction;
        mesh.colored_vertex(egui::pos2(x, track.top()), color);
        mesh.colored_vertex(egui::pos2(x, track.bottom()), color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    mesh.add_triangle(2, 3, 4);
    mesh.add_triangle(3, 4, 5);
    ctx.layer_painter(navigation.layer_id)
        .with_clip_rect(track)
        .add(egui::Shape::mesh(mesh));
    ctx.request_repaint_after(std::time::Duration::from_millis(33));
}

fn startup_screen(ctx: &egui::Context, safe: egui::Margin, label: &str) {
    egui::CentralPanel::default()
        .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(safe + 24))
        .show(ctx, |ui| {
            ui.add_space((ui.available_height() * 0.35).max(24.0));
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(APP_NAME).size(36.0).strong());
                ui.add_space(12.0);
                ui.spinner();
                ui.label(label);
            });
        });
}

fn error_label(ui: &mut egui::Ui, message: &str) {
    ui.colored_label(Color32::from_rgb(255, 168, 157), message);
}
