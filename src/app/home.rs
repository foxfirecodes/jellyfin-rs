use super::{Artwork, Play, action_menu, artwork, error_label, primary_button};
use crate::{
    cache::Cache,
    jellyfin::{
        Client, Item, ItemKind, ItemPage, PAGE_SIZE,
        home::{
            FAVORITES, Favorite, HomeInfo, LiveView, NextUpOptions, Preferences, Section,
            library::{self, BrowseOptions, Landing},
            lists::ListKind,
        },
    },
    job::Job,
};
use anyhow::Result;
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

mod list_editor;
pub(super) mod rail;
use list_editor::ListEditor;
mod settings;
use rail::{RailStyle, Shape};
use settings::Editor;

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Home,
    Favorites,
}

#[derive(Clone)]
pub enum Catalog {
    NextUp(NextUpOptions),
    Latest(Box<Item>),
    Favorites(Favorite),
    Live(LiveView),
    Library(Box<Item>, Landing),
}

impl Catalog {
    pub fn title(&self) -> String {
        match self {
            Self::NextUp(_) => "Next Up".into(),
            Self::Latest(view) => format!("Recently Added in {}", view.name),
            Self::Favorites(favorite) => favorite.label.into(),
            Self::Live(view) => view.label().into(),
            Self::Library(view, landing) => format!("{} · {}", view.name, landing.label),
        }
    }

    pub fn load(&self, client: &Client, start: usize, options: &BrowseOptions) -> Result<ItemPage> {
        match self {
            Self::NextUp(options) => client.next_up(*options, start, PAGE_SIZE),
            Self::Latest(view) => Ok(ItemPage {
                items: client.latest(view, 100)?,
                next: None,
            }),
            Self::Favorites(favorite) => client.favorites(*favorite, start, PAGE_SIZE),
            Self::Live(view) => client.live_items(*view, start, PAGE_SIZE),
            Self::Library(view, landing) => client.library_landing(view, *landing, start, options),
        }
    }
}

pub enum Action {
    Library(Item),
    Open(Item),
    OpenPerson {
        id: String,
        name: String,
    },
    OpenSeries {
        id: String,
        name: String,
    },
    OpenSeason {
        series: String,
        season: String,
        name: String,
    },
    Play(Item, Play),
    Browse(Catalog),
    Change(Item, Change),
    ManageLibraries,
    Select(Item),
    EditList(ListKind, Vec<Item>),
    ConfirmRecording(Item, bool),
    EpisodeDialog(Item, super::episodes::DialogKind),
    #[cfg(target_os = "android")]
    DownloadOffline(Item),
}

#[derive(Clone, Copy)]
pub enum Change {
    Favorite(bool),
    Played(bool),
    ClearResume,
    Recording(bool),
}

impl Change {
    pub fn send(self, client: &Client, item: &Item) -> Result<()> {
        match self {
            Self::Favorite(value) => client.set_favorite(&item.id, value),
            Self::Played(value) => client.set_played(&item.id, value),
            Self::ClearResume => client.clear_resume(&item.id),
            Self::Recording(record) => client.change_recording(item, record),
        }
    }
}

pub struct Home {
    tab: Tab,
    info: Option<HomeInfo>,
    request: Option<Job<HomeInfo>>,
    error: Option<String>,
    rows: Vec<Row>,
    favorites: Vec<Row>,
    editor: Option<Editor>,
    list_editor: Option<ListEditor>,
    selection: Vec<Item>,
    pub next_up: NextUpOptions,
    cache: Option<Arc<Cache>>,
    cache_dirty: bool,
    cache_write: Option<Job<()>>,
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    info: HomeInfo,
    feeds: HashMap<String, Vec<Item>>,
    next_up: NextUpOptions,
}

pub(super) struct Startup {
    pub cache: Option<Arc<Cache>>,
    snapshot: Option<Snapshot>,
    pub artwork: Vec<artwork::CachedImage>,
}

impl Startup {
    pub fn load(root: Option<&Path>, client: &Client) -> Self {
        let cache = root.map(|root| Arc::new(Cache::new(root, &client.account_key())));
        let snapshot: Option<Snapshot> = cache.as_ref().and_then(|cache| cache.load_home());
        let mut artwork = Vec::new();
        if let (Some(cache), Some(snapshot)) = (&cache, &snapshot) {
            let mut seen = HashSet::new();
            'rows: for row in home_rows(&snapshot.info) {
                if matches!(row.source, Source::LibraryButtons) {
                    continue;
                }
                let style = row.source.style(&snapshot.info.preferences);
                let items = row
                    .items
                    .as_deref()
                    .or_else(|| {
                        snapshot
                            .feeds
                            .get(&row.source.cache_key()?)
                            .map(Vec::as_slice)
                    })
                    .unwrap_or_default();
                for image in items
                    .iter()
                    .take(8)
                    .filter_map(|item| rail::image_for(item, style))
                {
                    if artwork.len() >= 24 || seen.len() >= 64 {
                        break 'rows;
                    }
                    if seen.insert(image.clone())
                        && let Some(decoded) = artwork::cached(cache, &image)
                    {
                        artwork.push((image, decoded));
                    }
                }
            }
        }
        Self {
            cache,
            snapshot,
            artwork,
        }
    }

    pub fn has_home(&self) -> bool {
        self.snapshot.is_some()
    }
}

struct Row {
    source: Source,
    state: Feed,
    items: Option<Vec<Item>>,
}

#[derive(Clone)]
enum Source {
    LibraryTiles,
    LibraryButtons,
    Resume(Section),
    NextUp,
    Latest(Box<Item>),
    Favorite(Favorite),
    LiveTv,
    Recordings,
}

enum Feed {
    Pending,
    Loading(Job<Vec<Item>>),
    Ready,
    Failed(String),
}

impl Row {
    fn new(source: Source) -> Self {
        Self {
            source,
            state: Feed::Pending,
            items: None,
        }
    }

    fn libraries(source: Source, items: &[Item]) -> Self {
        Self {
            source,
            state: Feed::Ready,
            items: Some(items.to_vec()),
        }
    }
}

impl Source {
    fn cache_key(&self) -> Option<String> {
        match self {
            Self::Resume(section) => Some(format!("resume-{}", section.media_type())),
            Self::NextUp => Some("next-up".into()),
            Self::Latest(view) => Some(format!("latest-{}", view.id)),
            _ => None,
        }
    }

    fn title(&self) -> String {
        match self {
            Self::LibraryTiles | Self::LibraryButtons => "My Media".into(),
            Self::Resume(section) => section.label().into(),
            Self::NextUp => Section::NextUp.label().into(),
            Self::Latest(view) => format!("Recently Added in {}", view.name),
            Self::Favorite(favorite) => favorite.label.into(),
            Self::LiveTv => "On Now".into(),
            Self::Recordings => Section::Recordings.label().into(),
        }
    }

    fn fetch(&self, client: &Client, options: NextUpOptions) -> Result<Vec<Item>> {
        match self {
            Self::LibraryTiles | Self::LibraryButtons => {
                unreachable!("the library rows are set from HomeInfo")
            }
            Self::Resume(section) => client.resume_items(*section),
            Self::NextUp => Ok(client.next_up(options, 0, 24)?.items),
            Self::Latest(view) => client.latest(
                view,
                if view.collection_type.as_deref() == Some("music") {
                    30
                } else {
                    16
                },
            ),
            Self::Favorite(favorite) => Ok(client.favorites(*favorite, 0, 20)?.items),
            Self::LiveTv => Ok(client.live_items(LiveView::OnNow, 0, 24)?.items),
            Self::Recordings => client.active_recordings(),
        }
    }

    fn catalog(&self, next_up: NextUpOptions) -> Option<Catalog> {
        match self {
            Self::NextUp => Some(Catalog::NextUp(next_up)),
            Self::Latest(view) => Some(Catalog::Latest(view.clone())),
            Self::Favorite(favorite) => Some(Catalog::Favorites(*favorite)),
            Self::LiveTv => Some(Catalog::Live(LiveView::OnNow)),
            _ => None,
        }
    }

    fn style(&self, prefs: &Preferences) -> RailStyle {
        let mut style = RailStyle {
            home_episode_images: Some(prefs.episode_images),
            ..RailStyle::default()
        };
        match self {
            Self::LibraryTiles | Self::LibraryButtons => {
                style.library = true;
                style.second_line = false;
            }
            Self::Resume(section) => {
                style.series_first = *section == Section::Watching;
                style.shape = if *section == Section::Reading {
                    Shape::Portrait
                } else {
                    Shape::Wide
                };
                style.clear_resume = true;
            }
            Self::NextUp => {
                style.series_first = true;
            }
            Self::Latest(view) => {
                style.shape = match view.collection_type.as_deref() {
                    Some("movies" | "tvshows" | "books") => Shape::Portrait,
                    Some("music" | "homevideos") => Shape::Square,
                    _ => Shape::Wide,
                };
                style.count = true;
                style.series_first = view.collection_type.as_deref() == Some("tvshows");
                style.show_title = view.collection_type.as_deref() != Some("photos");
                style.second_line = matches!(
                    view.collection_type.as_deref(),
                    None | Some("movies" | "tvshows" | "music")
                );
                style.play = style.show_title;
            }
            Self::Favorite(favorite) => {
                style.series_first = favorite.kind == "Episode";
                style.instant_mix = favorite.kind == "Audio";
                style.shape = match favorite.kind {
                    "Movie" | "Series" | "Season" | "BoxSet" | "Person" | "Book" => Shape::Portrait,
                    "Playlist" | "MusicArtist" | "MusicAlbum" | "Audio" => Shape::Square,
                    _ => Shape::Wide,
                };
                style.second_line = matches!(
                    favorite.kind,
                    "Movie" | "Series" | "Season" | "Episode" | "MusicAlbum" | "Audio" | "Book"
                );
            }
            Self::LiveTv => style.auto_shape = true,
            Self::Recordings => {
                style.play = false;
                style.auto_shape = true;
            }
        }
        style
    }
}

impl Home {
    #[cfg(target_os = "android")]
    pub(super) fn draw_tv(
        &mut self,
        ui: &mut egui::Ui,
        artwork: &mut Artwork,
        focus: &mut super::tv::Frame<'_>,
        client: &Client,
    ) -> Option<Action> {
        let mut action = None;
        if let Some(error) = &self.error {
            error_label(ui, error);
            focus.row(true);
            if focus.button(ui, egui::Id::new("retry-home"), "Retry Home") {
                self.reload(ui.ctx(), client);
            }
        }
        let Some(info) = &self.info else {
            return None;
        };
        let rows = if self.tab == Tab::Favorites {
            if self
                .favorites
                .iter()
                .all(|row| row.items.as_ref().is_none_or(Vec::is_empty))
            {
                if self
                    .favorites
                    .iter()
                    .any(|row| matches!(row.state, Feed::Pending | Feed::Loading(_)))
                {
                    ui.spinner();
                } else if self
                    .favorites
                    .iter()
                    .all(|row| matches!(row.state, Feed::Ready))
                {
                    ui.label("No favorites yet.");
                }
            }
            &mut self.favorites
        } else {
            &mut self.rows
        };
        for (index, row) in rows.iter_mut().enumerate() {
            let id = egui::Id::new(("home-rail", index));
            let libraries = matches!(row.source, Source::LibraryTiles | Source::LibraryButtons);
            if let Some(items) = row.items.as_deref().filter(|items| !items.is_empty()) {
                let mut style = row.source.style(&info.preferences);
                if matches!(row.source, Source::Resume(Section::Watching)) {
                    style.shape = Shape::Portrait;
                    style.parent_poster = true;
                }
                ui.label(RichText::new(row.source.title()).size(23.0));
                if let Some(item) = super::tv::rail(ui, artwork, focus, id, items, style) {
                    action = Some(if libraries {
                        Action::Library(item)
                    } else {
                        Action::Open(item)
                    });
                }
                ui.add_space(10.0);
            }
            if let Feed::Failed(error) = &row.state {
                error_label(ui, error);
                focus.row(true);
                if focus.button(
                    ui,
                    id.with("retry"),
                    &format!("Retry {}", row.source.title()),
                ) {
                    row.state = Feed::Pending;
                    ui.ctx().request_repaint();
                }
            }
        }
        action
    }

    #[cfg(target_os = "android")]
    pub(super) fn artwork_cache(&self) -> Option<&Arc<Cache>> {
        self.cache.as_ref()
    }

    pub(super) fn item_menu(
        &self,
        ui: &egui::Ui,
        popup: egui::Popup<'_>,
        item: &Item,
    ) -> Option<Action> {
        let style = self.details_style();
        super::action_menu::show(popup, ui, |ui| {
            let video = matches!(
                item.kind,
                ItemKind::Episode | ItemKind::Movie | ItemKind::Video
            );
            if video && item.can_download == Some(true) {
                #[cfg(target_os = "android")]
                if crate::jellyfin::downloads::supported(item)
                    && action_menu::row(
                        ui,
                        action_menu::Icon::Download,
                        "Download for offline playback",
                    )
                {
                    return Some(Action::DownloadOffline(item.clone()));
                }
                if action_menu::row(ui, action_menu::Icon::Download, "Download") {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::Download,
                    ));
                }
                if action_menu::row(ui, action_menu::Icon::Copy, "Copy Stream URL") {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::CopyStreamUrl,
                    ));
                }
            }
            if video && action_menu::row(ui, action_menu::Icon::Info, "Media Info") {
                return Some(Action::EpisodeDialog(
                    item.clone(),
                    super::episodes::DialogKind::MediaInfo,
                ));
            }
            if video
                && item.can_delete == Some(true)
                && action_menu::row(ui, action_menu::Icon::Delete, "Delete media")
            {
                return Some(Action::EpisodeDialog(
                    item.clone(),
                    super::episodes::DialogKind::Delete,
                ));
            }
            if self.info.as_ref().is_some_and(|info| info.administrator)
                && (video || matches!(item.kind, ItemKind::Series | ItemKind::Season))
            {
                if matches!(item.kind, ItemKind::Movie | ItemKind::Series)
                    && action_menu::row(ui, action_menu::Icon::Info, "Identify")
                {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::Identify,
                    ));
                }
                if (video || matches!(item.kind, ItemKind::Series))
                    && action_menu::row(ui, action_menu::Icon::Edit, "Edit metadata")
                {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::EditMetadata,
                    ));
                }
                if action_menu::row(ui, action_menu::Icon::Edit, "Edit images") {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::EditImages,
                    ));
                }
                if video && action_menu::row(ui, action_menu::Icon::Edit, "Edit subtitles") {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::EditSubtitles,
                    ));
                }
                if action_menu::row(ui, action_menu::Icon::Refresh, "Refresh metadata") {
                    return Some(Action::EpisodeDialog(
                        item.clone(),
                        super::episodes::DialogKind::RefreshMetadata,
                    ));
                }
            }
            rail::menu(ui, item, style, false)
        })
    }

    pub(super) fn episode_rail(
        &self,
        ui: &mut egui::Ui,
        artwork: &mut Artwork,
        title: &str,
        items: &[Item],
    ) -> Option<Action> {
        ui.push_id(title, |ui| {
            rail::draw(ui, artwork, title, None, self.details_style(), items, &[])
        })
        .inner
    }

    pub(super) fn season_rail(
        &self,
        ui: &mut egui::Ui,
        artwork: &mut Artwork,
        items: &[Item],
    ) -> Option<Action> {
        let style = RailStyle {
            shape: Shape::Portrait,
            second_line: false,
            ..self.details_style()
        };
        ui.push_id("seasons", |ui| {
            rail::draw(ui, artwork, "Seasons", None, style, items, &[])
        })
        .inner
    }

    fn details_style(&self) -> RailStyle {
        RailStyle {
            selectable: false,
            can_manage_collections: self
                .info
                .as_ref()
                .is_some_and(|info| info.administrator || info.collection_management),
            can_manage_recordings: self.can_manage_recordings(),
            ..RailStyle::default()
        }
    }
    pub fn new(
        ctx: &egui::Context,
        client: &Client,
        next_up: NextUpOptions,
        startup: Startup,
    ) -> Self {
        let mut home = Self {
            tab: Tab::Home,
            info: None,
            request: None,
            error: None,
            rows: vec![],
            favorites: FAVORITES
                .into_iter()
                .map(|favorite| Row::new(Source::Favorite(favorite)))
                .collect(),
            editor: None,
            list_editor: None,
            selection: Vec::new(),
            next_up,
            cache: startup.cache,
            cache_dirty: false,
            cache_write: None,
        };
        if let Some(snapshot) = startup.snapshot {
            let mut feeds = snapshot.feeds;
            if snapshot.next_up != next_up {
                feeds.remove("next-up");
            }
            home.rows = home_rows(&snapshot.info);
            Self::restore_feeds(&mut home.rows, &feeds);
            home.info = Some(snapshot.info);
        }
        home.reload(ctx, client);
        home
    }

    pub fn reload(&mut self, ctx: &egui::Context, client: &Client) {
        let client = client.clone();
        self.error = None;
        self.request = Some(Job::start(ctx, move || client.home_info()));
    }

    pub fn refresh(&mut self, ctx: &egui::Context, client: &Client) {
        for row in &mut self.favorites {
            row.state = Feed::Pending;
        }
        self.reload(ctx, client);
    }

    pub fn invalidate(&mut self, change: Option<Change>) {
        let playback = !matches!(change, Some(Change::Favorite(_)));
        if matches!(change, Some(Change::Recording(_))) {
            for row in &mut self.rows {
                if matches!(row.source, Source::LiveTv | Source::Recordings) {
                    row.state = Feed::Pending;
                }
            }
        }
        if playback {
            for row in &mut self.rows {
                if matches!(
                    row.source,
                    Source::Resume(_) | Source::NextUp | Source::Latest(_)
                ) {
                    row.state = Feed::Pending;
                }
            }
        }
        if matches!(change, Some(Change::Favorite(_))) || playback {
            for row in &mut self.favorites {
                row.state = Feed::Pending;
            }
        }
    }

    pub fn item_changed(&mut self, item_id: &str, change: Change) {
        if let Change::Favorite(value) = change {
            for row in &mut self.rows {
                for item in row
                    .items
                    .iter_mut()
                    .flatten()
                    .filter(|item| item.id == item_id)
                {
                    item.user_data
                        .get_or_insert_with(Default::default)
                        .is_favorite = Some(value);
                }
            }
            self.cache_dirty = true;
        }
        self.invalidate(Some(change));
    }

    pub fn drawer_items(&self) -> impl Iterator<Item = &Item> {
        self.info.iter().flat_map(|info| {
            info.views.iter().filter(|view| {
                !info
                    .preferences
                    .libraries
                    .my_media_excludes
                    .contains(&view.id)
            })
        })
    }

    pub fn landing(&self, view: &Item) -> Option<Catalog> {
        let preferences = &self.info.as_ref()?.preferences;
        let key = preferences.landing_screens.get(library::key(view))?;
        library::choices(view)
            .iter()
            .find(|landing| landing.key == key && !key.is_empty())
            .map(|landing| Catalog::Library(Box::new(view.clone()), *landing))
    }

    pub fn can_manage_recordings(&self) -> bool {
        self.info
            .as_ref()
            .is_some_and(|info| info.recording_management)
    }

    pub fn can_edit(&self) -> bool {
        self.info.is_some()
    }

    pub fn server_name(&self) -> Option<&str> {
        self.info
            .as_ref()
            .and_then(|info| info.server_name.as_deref())
    }

    #[cfg(not(target_os = "android"))]
    pub fn server_version(&self) -> Option<&str> {
        self.info.as_ref()?.server_version.as_deref()
    }

    pub fn edit(&mut self, ctx: &egui::Context, client: &Client) {
        if let Some(info) = &self.info {
            self.editor = Some(Editor::new(ctx, client, info, self.next_up));
        }
    }

    #[cfg(target_os = "android")]
    pub fn close_editor(&mut self) -> bool {
        if let Some(editor) = &self.list_editor {
            if editor.can_close() {
                self.list_editor = None;
            }
            return true;
        }
        if !self.selection.is_empty() {
            self.selection.clear();
            return true;
        }
        if self.editor.as_ref().is_some_and(Editor::can_close) {
            self.editor = None;
            true
        } else {
            self.editor.is_some()
        }
    }

    pub fn draw_editor(&mut self, ctx: &egui::Context, client: &Client) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        match editor.draw(ctx, client) {
            settings::Outcome::Open => {}
            settings::Outcome::Cancelled => self.editor = None,
            settings::Outcome::Saved(next_up) => {
                self.editor = None;
                self.next_up = next_up;
                self.rows.clear();
                self.reload(ctx, client);
            }
        }
    }

    pub fn select(&mut self, item: Item) {
        if let Some(i) = self.selection.iter().position(|entry| entry.id == item.id) {
            self.selection.remove(i);
        } else {
            self.selection.push(item);
        }
    }

    #[cfg(target_os = "android")]
    pub fn has_selection(&self) -> bool {
        !self.selection.is_empty()
    }

    #[cfg(target_os = "android")]
    pub fn selection_toolbar(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        use super::{action_menu, flow_qa};
        let info = self.info.as_ref()?;
        let can_manage_collections = info.administrator || info.collection_management;
        let mut close = false;
        let action = ui
            .horizontal(|ui| {
                let cancel = ui.add_sized(
                    [45.0, 44.0],
                    egui::Button::new(RichText::new("×").size(29.0).color(egui::Color32::BLACK))
                        .frame(false),
                );
                close =
                    flow_qa::control(cancel, "Cancel selection", "button", "Selection").clicked();
                ui.label(
                    RichText::new(self.selection.len().to_string())
                        .size(24.0)
                        .color(egui::Color32::BLACK),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (bounds, more) =
                        ui.allocate_exact_size(egui::vec2(45.0, 44.0), egui::Sense::click());
                    for dy in [-5.0, 0.0, 5.0] {
                        ui.painter().circle_filled(
                            bounds.center() + egui::vec2(0.0, dy),
                            1.25,
                            egui::Color32::BLACK,
                        );
                    }
                    let more = flow_qa::control(more, "More", "button", "Selection");
                    action_menu::show(egui::Popup::menu(&more), ui, |ui| {
                        if let [item] = self.selection.as_slice() {
                            return rail::menu(
                                ui,
                                item,
                                RailStyle {
                                    clear_resume: item.resume_ms() > 0,
                                    can_manage_collections,
                                    can_manage_recordings: info.recording_management,
                                    ..RailStyle::default()
                                },
                                false,
                            );
                        }
                        for kind in [ListKind::Collection, ListKind::Playlist] {
                            if (kind != ListKind::Collection || can_manage_collections)
                                && self.selection.iter().all(|item| kind.accepts(item))
                                && action_menu::row(ui, action_menu::Icon::Queue, kind.label())
                            {
                                return Some(Action::EditList(kind, self.selection.clone()));
                            }
                        }
                        None
                    })
                })
                .inner
            })
            .inner;
        if close || action.is_some() {
            self.selection.clear();
        }
        action
    }

    pub fn can_manage_collections(&self) -> bool {
        self.info
            .as_ref()
            .is_some_and(|info| info.administrator || info.collection_management)
    }

    pub fn edit_list(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        kind: ListKind,
        items: Vec<Item>,
    ) {
        self.list_editor = Some(ListEditor::new(ctx, client, kind, items));
    }

    pub fn draw_list_editor(&mut self, ctx: &egui::Context, client: &Client) -> Option<Item> {
        match self.list_editor.as_mut()?.draw(ctx, client) {
            list_editor::Outcome::Open => None,
            list_editor::Outcome::Closed => {
                self.list_editor = None;
                None
            }
            list_editor::Outcome::Added(item) => {
                self.list_editor = None;
                self.selection.clear();
                self.reload(ctx, client);
                item.map(|item| *item)
            }
        }
    }

    pub fn open_tab(&mut self, tab: Tab) {
        self.selection.clear();
        self.tab = tab;
    }

    pub fn ready(&self) -> bool {
        let rows = if self.is_favorites() {
            &self.favorites
        } else {
            &self.rows
        };
        self.request.is_none()
            && rows
                .iter()
                .all(|row| matches!(row.state, Feed::Ready | Feed::Failed(_)))
    }

    pub fn is_favorites(&self) -> bool {
        self.tab == Tab::Favorites
    }

    pub fn tick(&mut self, ctx: &egui::Context, client: &Client, visible: bool) {
        if let Some(result) = self.request.as_ref().and_then(Job::take) {
            self.request = None;
            match result {
                Ok(info) => {
                    let feeds = self
                        .rows
                        .iter_mut()
                        .filter_map(|row| Some((row.source.cache_key()?, row.items.take()?)))
                        .collect();
                    self.rows = home_rows(&info);
                    Self::restore_feeds(&mut self.rows, &feeds);
                    self.info = Some(info);
                    self.cache_dirty = true;
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        for (row, home) in self
            .rows
            .iter_mut()
            .map(|row| (row, true))
            .chain(self.favorites.iter_mut().map(|row| (row, false)))
        {
            if let Feed::Loading(job) = &row.state
                && let Some(result) = job.take()
            {
                row.state = match result {
                    Ok(items) => {
                        row.items = Some(items);
                        self.cache_dirty |= home;
                        Feed::Ready
                    }
                    Err(error) => Feed::Failed(format!("{error:#}")),
                };
            }
        }
        self.save_cache(ctx);
        if !visible || self.info.is_none() || self.request.is_some() {
            return;
        }
        let loading = self
            .rows
            .iter()
            .chain(&self.favorites)
            .filter(|row| matches!(row.state, Feed::Loading(_)))
            .count();
        let rows = match self.tab {
            Tab::Home => &mut self.rows,
            Tab::Favorites => &mut self.favorites,
        };
        for row in rows
            .iter_mut()
            .filter(|row| matches!(row.state, Feed::Pending))
            .take(4_usize.saturating_sub(loading))
        {
            let client = client.clone();
            let source = row.source.clone();
            let options = self.next_up;
            row.state = Feed::Loading(Job::start(ctx, move || source.fetch(&client, options)));
        }
    }

    fn restore_feeds(rows: &mut [Row], feeds: &HashMap<String, Vec<Item>>) {
        for row in rows {
            if let Some(key) = row.source.cache_key() {
                row.items = feeds.get(&key).cloned();
            }
        }
    }

    fn save_cache(&mut self, ctx: &egui::Context) {
        if self.cache_write.as_ref().and_then(Job::take).is_some() {
            self.cache_write = None;
        }
        let Some(cache) = self.cache.clone() else {
            return;
        };
        let Some(info) = self.info.as_ref() else {
            return;
        };
        if !self.cache_dirty
            || self.cache_write.is_some()
            || self.request.is_some()
            || self.rows.iter().any(|row| {
                matches!(row.state, Feed::Pending | Feed::Loading(_))
                    && row.source.cache_key().is_some()
            })
        {
            return;
        }
        let snapshot = Snapshot {
            info: info.clone(),
            feeds: self
                .rows
                .iter()
                .filter_map(|row| Some((row.source.cache_key()?, row.items.clone()?)))
                .collect(),
            next_up: self.next_up,
        };
        self.cache_dirty = false;
        self.cache_write = Some(Job::start(ctx, move || cache.save_home(&snapshot)));
    }

    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        artwork: &mut Artwork,
        client: &Client,
    ) -> Option<Action> {
        let (action, refresh) = super::scroll::vertical(
            ui,
            ("home-vertical", self.tab),
            self.request.is_some(),
            |ui| self.draw_contents(ui, artwork, client),
        );
        if refresh {
            self.refresh(ui.ctx(), client);
        }
        action
    }

    fn draw_contents(
        &mut self,
        ui: &mut egui::Ui,
        artwork: &mut Artwork,
        client: &Client,
    ) -> Option<Action> {
        if let Some(error) = &self.error {
            error_label(ui, error);
            if ui.button("Retry").clicked() {
                self.reload(ui.ctx(), client);
            }
        }
        let Some(info) = &self.info else {
            if self.request.is_some() {
                ui.spinner();
            }
            return None;
        };
        if self.tab == Tab::Home && self.drawer_items().next().is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(48.0);
                ui.heading("Nothing here");
                if info.administrator {
                    ui.label("You haven’t created any libraries yet.");
                } else {
                    ui.label("Ask your administrator to create or share a library.");
                }
            });
            return (info.administrator
                && ui
                    .vertical_centered(|ui| primary_button(ui, "Create a library").clicked())
                    .inner)
                .then_some(Action::ManageLibraries);
        }
        let rows = match self.tab {
            Tab::Home => &mut self.rows,
            Tab::Favorites => &mut self.favorites,
        };
        let can_manage_collections = info.administrator || info.collection_management;
        if !cfg!(target_os = "android") && !self.selection.is_empty() {
            let mut action = None;
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("{} selected", self.selection.len()));
                for kind in [ListKind::Playlist, ListKind::Collection] {
                    if (kind != ListKind::Collection || can_manage_collections)
                        && self.selection.iter().all(|item| kind.accepts(item))
                        && ui.button(kind.label()).clicked()
                    {
                        action = Some(Action::EditList(kind, self.selection.clone()));
                    }
                }
                if ui.button("Cancel").clicked() {
                    self.selection.clear();
                }
            });
            if action.is_some() {
                return action;
            }
        }
        let options = self.next_up;
        let mut action = None;
        let mut loading = false;
        for (i, row) in rows.iter_mut().enumerate() {
            let items = row.items.as_deref().unwrap_or_default();
            if !items.is_empty() {
                ui.push_id(i, |ui| {
                    if matches!(row.source, Source::LiveTv) {
                        ui.heading(
                            RichText::new("Live TV")
                                .size(23.0)
                                .color(egui::Color32::from_gray(182)),
                        );
                        ui.horizontal_wrapped(|ui| {
                            for view in LiveView::SHORTCUTS {
                                if ui.button(view.label()).clicked() {
                                    action = Some(Action::Browse(Catalog::Live(view)));
                                }
                            }
                        });
                        ui.add_space(16.0);
                    }
                    let title = row.source.title();
                    if matches!(row.source, Source::LibraryButtons) {
                        ui.heading(RichText::new(title).size(24.0));
                        ui.horizontal_wrapped(|ui| {
                            let screen = ui.ctx().screen_rect().width();
                            let columns = if screen <= 288.0 {
                                1.0
                            } else if screen <= 800.0 {
                                2.0
                            } else {
                                5.0
                            };
                            let gap = 14.0;
                            let usable = ui.available_width() - screen * 0.033;
                            let width = (usable - (columns - 1.0) * gap) / columns;
                            ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                            for item in items {
                                let label =
                                    format!("{}  {}", rail::library_symbol(item), item.name);
                                if ui
                                    .add_sized(
                                        [width, 46.0],
                                        egui::Button::new(RichText::new(label).strong())
                                            .right_text(" ")
                                            .truncate(),
                                    )
                                    .clicked()
                                {
                                    action = Some(Action::Library(item.clone()));
                                }
                            }
                        });
                    } else if let Some(picked) = rail::draw(
                        ui,
                        artwork,
                        &title,
                        row.source.catalog(options),
                        rail::RailStyle {
                            can_manage_collections,
                            can_manage_recordings: info.recording_management,
                            ..row.source.style(&info.preferences)
                        },
                        items,
                        &self.selection,
                    ) {
                        action = Some(picked);
                    }
                    ui.add_space(if cfg!(target_os = "android") {
                        18.0
                    } else {
                        30.0
                    });
                });
            }
            match &row.state {
                Feed::Failed(error) => {
                    let retry = ui
                        .horizontal_wrapped(|ui| {
                            ui.label(row.source.title());
                            error_label(ui, error);
                            ui.button("Retry").clicked()
                        })
                        .inner;
                    if retry {
                        row.state = Feed::Pending;
                        ui.ctx().request_repaint();
                    }
                }
                Feed::Loading(_) | Feed::Pending => loading |= row.items.is_none(),
                Feed::Ready => {}
            }
        }
        if loading {
            ui.spinner();
        }
        action
    }
}

fn home_rows(info: &HomeInfo) -> Vec<Row> {
    let views: Vec<_> = info
        .views
        .iter()
        .filter(|view| {
            !info
                .preferences
                .libraries
                .my_media_excludes
                .contains(&view.id)
        })
        .cloned()
        .collect();
    let mut rows = Vec::new();
    for section in info.preferences.sections {
        match section {
            Section::MyMedia => rows.push(Row::libraries(Source::LibraryTiles, &views)),
            Section::LibraryButtons => rows.push(Row::libraries(Source::LibraryButtons, &views)),
            Section::Watching | Section::Listening | Section::Reading => {
                rows.push(Row::new(Source::Resume(section)))
            }
            Section::NextUp => rows.push(Row::new(Source::NextUp)),
            Section::Latest => rows.extend(
                views
                    .iter()
                    .filter(|view| info.show_latest(view))
                    .cloned()
                    .map(|view| Row::new(Source::Latest(Box::new(view)))),
            ),
            Section::LiveTv if info.live_tv => rows.push(Row::new(Source::LiveTv)),
            Section::Recordings if info.live_tv => rows.push(Row::new(Source::Recordings)),
            Section::LiveTv | Section::Recordings | Section::None => {}
        }
    }
    rows
}

pub fn recording_action(ui: &mut egui::Ui, item: &Item) -> Option<Action> {
    let record = match item.kind {
        ItemKind::Program => item.timer_id.is_none(),
        ItemKind::Recording
            if item.status.as_deref() == Some("InProgress") && item.timer_id.is_some() =>
        {
            false
        }
        ItemKind::Timer | ItemKind::SeriesTimer => false,
        _ => return None,
    };
    let label = if record {
        "Record"
    } else if item.kind == ItemKind::SeriesTimer {
        "Cancel series recording"
    } else {
        "Cancel recording"
    };
    ui.button(label)
        .clicked()
        .then(|| Action::ConfirmRecording(item.clone(), record))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::home::LibraryPreferences;
    use serde_json::json;

    #[test]
    fn configured_rows_use_server_order_and_skip_excluded_libraries() {
        let view = |id: &str, name: &str, collection_type: &str| {
            serde_json::from_value(json!({
            "Id": id, "Name": name, "Type": "CollectionFolder", "CollectionType": collection_type
        })).unwrap()
        };
        let info = HomeInfo {
            server_name: None,
            server_version: None,
            views: vec![
                view("shows", "Shows", "tvshows"),
                view("movies", "Movies", "movies"),
                view("boxes", "Collections", "boxsets"),
            ],
            preferences: Preferences {
                sections: [
                    Section::NextUp,
                    Section::Latest,
                    Section::MyMedia,
                    Section::LiveTv,
                    Section::None,
                    Section::None,
                    Section::None,
                    Section::None,
                    Section::None,
                    Section::None,
                ],
                episode_images: false,
                landing_screens: Default::default(),
                libraries: LibraryPreferences {
                    latest_items_excludes: vec!["movies".into()],
                    my_media_excludes: vec!["boxes".into()],
                    ..LibraryPreferences::default()
                },
            },
            live_tv: false,
            administrator: false,
            collection_management: false,
            recording_management: false,
        };
        let rows = home_rows(&info);
        assert_eq!(
            rows.iter()
                .map(|row| row.source.title())
                .collect::<Vec<_>>(),
            ["Next Up", "Recently Added in Shows", "My Media"]
        );
        assert!(matches!(rows[2].state, Feed::Ready));
        assert_eq!(
            rows[2]
                .items
                .iter()
                .flatten()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["Shows", "Movies"]
        );
    }
}
