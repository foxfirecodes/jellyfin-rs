use super::{Artwork, error_label, primary_button};
use crate::{
    jellyfin::{
        Client, Item, ItemPage, PAGE_SIZE,
        home::{FAVORITES, Favorite, HomeInfo, LiveView, NextUpOptions, Preferences, Section},
    },
    job::Job,
};
use anyhow::Result;
use eframe::egui::{self, RichText};

mod rail;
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
}

impl Catalog {
    pub fn title(&self) -> String {
        match self {
            Self::NextUp(_) => "Next Up".into(),
            Self::Latest(view) => format!("Recently Added in {}", view.name),
            Self::Favorites(favorite) => favorite.label.into(),
            Self::Live(view) => view.label().into(),
        }
    }

    pub fn load(&self, client: &Client, start: usize) -> Result<ItemPage> {
        match self {
            Self::NextUp(options) => client.next_up(*options, start, PAGE_SIZE),
            Self::Latest(view) => Ok(ItemPage {
                items: client.latest(view, 100)?,
                next: None,
            }),
            Self::Favorites(favorite) => client.favorites(*favorite, start, PAGE_SIZE),
            Self::Live(view) => client.live_items(*view, start, PAGE_SIZE),
        }
    }
}

pub enum Action {
    Library(Item),
    Open(Item),
    Play(Item, bool),
    Browse(Catalog),
    Change(Item, Change),
    ManageLibraries,
}

#[derive(Clone, Copy)]
pub enum Change {
    Favorite(bool),
    Played(bool),
    ClearResume,
}

impl Change {
    pub fn send(self, client: &Client, item: &Item) -> Result<()> {
        match self {
            Self::Favorite(value) => client.set_favorite(&item.id, value),
            Self::Played(value) => client.set_played(&item.id, value),
            Self::ClearResume => client.clear_resume(&item.id),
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
    pub next_up: NextUpOptions,
}

struct Row {
    source: Source,
    state: Feed,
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
    Ready(Vec<Item>),
    Failed(String),
}

impl Row {
    fn new(source: Source) -> Self {
        Self {
            source,
            state: Feed::Pending,
        }
    }

    fn libraries(source: Source, items: &[Item]) -> Self {
        Self {
            source,
            state: Feed::Ready(items.to_vec()),
        }
    }
}

impl Source {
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
        let mut style = RailStyle::default();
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
                style.inherit_episode = !prefs.episode_images;
                style.clear_resume = true;
            }
            Self::NextUp => {
                style.inherit_episode = !prefs.episode_images;
                style.series_first = true;
            }
            Self::Latest(view) => {
                style.shape = match view.collection_type.as_deref() {
                    Some("movies" | "tvshows" | "books") => Shape::Portrait,
                    Some("music" | "homevideos") => Shape::Square,
                    _ => Shape::Wide,
                };
                style.count = true;
                style.show_title = view.collection_type.as_deref() != Some("photos");
                style.second_line = matches!(
                    view.collection_type.as_deref(),
                    None | Some("movies" | "tvshows" | "music")
                );
                style.play = style.show_title;
            }
            Self::Favorite(favorite) => {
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
            Self::LiveTv => {}
            Self::Recordings => style.play = false,
        }
        style
    }
}

impl Home {
    pub fn new(ctx: &egui::Context, client: &Client, next_up: NextUpOptions) -> Self {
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
            next_up,
        };
        home.reload(ctx, client);
        home
    }

    pub fn reload(&mut self, ctx: &egui::Context, client: &Client) {
        let client = client.clone();
        self.error = None;
        self.request = Some(Job::start(ctx, move || client.home_info()));
    }

    pub fn invalidate(&mut self, change: Option<Change>) {
        let playback = !matches!(change, Some(Change::Favorite(_)));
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
                if let Feed::Ready(items) = &mut row.state {
                    for item in items.iter_mut().filter(|item| item.id == item_id) {
                        item.user_data
                            .get_or_insert_with(Default::default)
                            .is_favorite = Some(value);
                    }
                }
            }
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

    pub fn can_edit(&self) -> bool {
        self.info.is_some()
    }

    pub fn server_name(&self) -> Option<&str> {
        self.info
            .as_ref()
            .and_then(|info| info.server_name.as_deref())
    }

    pub fn edit(&mut self) {
        if let Some(info) = &self.info {
            self.editor = Some(Editor::new(info, self.next_up));
        }
    }

    #[cfg(target_os = "android")]
    pub fn close_editor(&mut self) -> bool {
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

    pub fn open_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    pub fn tick(&mut self, ctx: &egui::Context, client: &Client, visible: bool) {
        if let Some(result) = self.request.as_ref().and_then(Job::take) {
            self.request = None;
            match result {
                Ok(info) => {
                    self.rows = home_rows(&info);
                    self.info = Some(info);
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        for row in self.rows.iter_mut().chain(self.favorites.iter_mut()) {
            if let Feed::Loading(job) = &row.state
                && let Some(result) = job.take()
            {
                row.state = match result {
                    Ok(items) => Feed::Ready(items),
                    Err(error) => Feed::Failed(format!("{error:#}")),
                };
            }
        }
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

    pub fn draw(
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
        let tab = self.tab;
        let options = self.next_up;
        egui::ScrollArea::vertical()
            .id_salt(("home-vertical", tab))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut action = None;
                let mut loading = false;
                let mut visible = false;
                for (i, row) in rows.iter_mut().enumerate() {
                    match &row.state {
                        Feed::Ready(items) if items.is_empty() => {}
                        Feed::Ready(items) => {
                            visible = true;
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
                                        for item in items {
                                            if ui
                                                .button(format!(
                                                    "{}  {}",
                                                    rail::library_symbol(item),
                                                    item.name
                                                ))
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
                                    row.source.style(&info.preferences),
                                    items,
                                ) {
                                    action = Some(picked);
                                }
                                ui.add_space(24.0);
                            });
                        }
                        Feed::Failed(error) => {
                            visible = true;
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
                        Feed::Loading(_) | Feed::Pending => loading = true,
                    }
                }
                if loading {
                    ui.spinner();
                } else if !visible && tab == Tab::Favorites {
                    ui.vertical_centered(|ui| ui.label("No favorites are currently available."));
                }
                action
            })
            .inner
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
                libraries: LibraryPreferences {
                    latest_items_excludes: vec!["movies".into()],
                    my_media_excludes: vec!["boxes".into()],
                    ..LibraryPreferences::default()
                },
            },
            live_tv: false,
            administrator: false,
        };
        let rows = home_rows(&info);
        assert_eq!(
            rows.iter()
                .map(|row| row.source.title())
                .collect::<Vec<_>>(),
            ["Next Up", "Recently Added in Shows", "My Media"]
        );
        let Feed::Ready(libraries) = &rows[2].state else {
            panic!("library tiles should be loaded")
        };
        assert_eq!(
            libraries
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["Shows", "Movies"]
        );
    }
}
