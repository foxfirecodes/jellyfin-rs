use super::{
    APP_NAME, App, Artwork, Destination, HomeAction, Host, Play, Session, SessionAction, Tab,
};
use super::{
    action_menu::material_glyph,
    home::rail::{self as media, RailStyle, Shape},
};
use crate::jellyfin::{Item, ItemKind};
use eframe::egui::{self, Color32, Id, Key, Rect, RichText, Sense, Ui, Vec2};

const BACKGROUND: Color32 = Color32::from_gray(16);
const BUTTON: Color32 = Color32::from_gray(43);
const SECONDARY: Color32 = Color32::from_gray(183);
const TAB_WIDTH: f32 = 88.0;

// The page owns its focus, so the history restores the actual item when Back
// returns to a rail, even if the server has reordered the feed in the meantime.
#[derive(Default)]
pub(super) struct Focus {
    rows: Vec<Vec<Id>>,
    selected: Option<Id>,
}

pub(super) struct Frame<'a> {
    focus: &'a mut Focus,
    rows: Vec<Vec<Id>>,
    activate: bool,
    scroll: bool,
    reveal: bool,
    first_content: Option<Id>,
    reveal_in_page: Option<Rect>,
    heading_top: Option<f32>,
    seen: bool,
}

impl Focus {
    fn frame(&mut self, ctx: &egui::Context, enabled: bool) -> Frame<'_> {
        let previous = self.selected;
        let activate = enabled
            && ctx.input(|input| {
                for event in &input.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        ..
                    } = event
                    {
                        if *key == Key::Enter && !repeat {
                            return true;
                        }
                        self.move_selection(*key);
                    }
                }
                false
            });
        let reveal = self.selected != previous;
        Frame {
            focus: self,
            rows: Vec::new(),
            activate,
            scroll: false,
            reveal,
            first_content: None,
            reveal_in_page: None,
            heading_top: None,
            seen: false,
        }
    }

    fn move_selection(&mut self, key: Key) {
        if let Some((row, column)) = self.rows.iter().enumerate().find_map(|(row, ids)| {
            ids.iter()
                .position(|id| Some(*id) == self.selected)
                .map(|column| (row, column))
        }) {
            let ids = &self.rows[row];
            let target = match key {
                Key::ArrowLeft => column.checked_sub(1).map(|column| ids[column]),
                Key::ArrowRight => ids.get(column + 1).copied(),
                Key::ArrowUp => self.rows[..row]
                    .iter()
                    .rev()
                    .find_map(|row| nearest(row, column)),
                Key::ArrowDown => self.rows[row + 1..]
                    .iter()
                    .find_map(|row| nearest(row, column)),
                _ => None,
            };
            self.selected = target.or(self.selected);
        }
    }
}

fn nearest(row: &[Id], column: usize) -> Option<Id> {
    row.get(column).or_else(|| row.last()).copied()
}

impl Frame<'_> {
    pub(super) fn row(&mut self, scroll: bool) {
        self.rows.push(Vec::new());
        self.scroll = scroll;
        self.heading_top = None;
    }

    fn target(&mut self, ui: &mut Ui, id: Id, size: Vec2) -> (Rect, bool, bool) {
        self.rows.last_mut().expect("focus row").push(id);
        if self.scroll {
            self.first_content.get_or_insert(id);
            if self.focus.selected.is_none() {
                self.focus.selected = Some(id);
                self.reveal = true;
            }
        }
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let focused = self.focus.selected == Some(id);
        if focused {
            self.seen = true;
            if self.scroll && self.reveal {
                let target = rect.expand(6.0);
                let mut page_target = target;
                if let Some(top) = self.heading_top {
                    page_target.min.y = page_target.top().min(top);
                }
                self.reveal_in_page = Some(page_target);
                if target.left() < ui.clip_rect().left() || target.right() > ui.clip_rect().right()
                {
                    ui.scroll_to_rect(target, None);
                }
            }
        }
        (
            rect,
            focused,
            response.clicked_by(egui::PointerButton::Primary) || (focused && self.activate),
        )
    }

    pub(super) fn button(&mut self, ui: &mut Ui, id: Id, label: &str) -> bool {
        self.paint_button(ui, id, RichText::new(label).size(19.0), None, true)
    }

    fn paint_button(
        &mut self,
        ui: &mut Ui,
        id: Id,
        text: RichText,
        width: Option<f32>,
        filled: bool,
    ) -> bool {
        let text = egui::WidgetText::from(text.color(Color32::WHITE)).into_galley(
            ui,
            None,
            f32::INFINITY,
            egui::TextStyle::Button,
        );
        let size = egui::vec2(width.unwrap_or(text.size().x + 38.0), 46.0);
        let (rect, focused, clicked) = self.target(ui, id, size);
        if focused || filled {
            ui.painter().rect_filled(
                rect,
                23,
                if focused {
                    Color32::from_gray(65)
                } else {
                    BUTTON
                },
            );
        }
        ui.painter()
            .galley(rect.center() - text.size() * 0.5, text, Color32::WHITE);
        clicked
    }

    fn reveal_focus_in_page(&mut self, ui: &Ui) {
        // Horizontal rails consume scroll requests on both axes. Request vertical scrolling
        // from the page after those rails have finished drawing.
        if let Some(target) = self.reveal_in_page.take()
            && (target.top() < ui.clip_rect().top() || target.bottom() > ui.clip_rect().bottom())
        {
            ui.scroll_to_rect(target, None);
        }
    }

    fn finish(self, ctx: &egui::Context, allow_header: bool) {
        if !self.seen {
            let fallback = self.first_content.or_else(|| {
                self.rows
                    .iter()
                    .flatten()
                    .next()
                    .copied()
                    .filter(|_| allow_header)
            });
            if self.focus.selected != fallback {
                self.focus.selected = fallback;
                ctx.request_repaint();
            }
        }
        self.focus.rows = self.rows;
    }
}

fn panel(safe: egui::Margin) -> egui::CentralPanel {
    let margin = egui::Margin::symmetric(44, 26) + safe;
    egui::CentralPanel::default().frame(egui::Frame::new().fill(BACKGROUND).inner_margin(margin))
}

impl App {
    pub(super) fn draw_tv_sign_in(&mut self, ctx: &egui::Context, safe: egui::Margin) {
        let can_connect = self.sign_in.is_none() && self.quick_connect.is_none();
        let saved = self.has_saved_session();
        let mut focus = self.tv_login.frame(ctx, can_connect);
        let mut connect = false;
        let mut retry = false;
        let mut feedback = false;
        panel(safe).show(ctx, |ui| {
            ui.add_space(ui.available_height() * 0.2);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(APP_NAME).size(52.0).strong());
                ui.add_space(18.0);
                if self.sign_in.is_some() {
                    ui.spinner();
                    ui.label("Connecting…");
                    return;
                }
                if let Some(message) = &self.message {
                    super::error_label(ui, message);
                    ui.add_space(12.0);
                }
                if saved {
                    focus.row(true);
                    retry = focus.button(ui, Id::new("retry-session"), "Retry saved session");
                }
                focus.row(true);
                connect = focus.button(ui, Id::new("connect"), "Connect to Jellyfin");
                focus.row(true);
                feedback = focus.button(ui, Id::new("feedback"), "Updates & feedback");
            });
        });
        focus.finish(ctx, false);
        if feedback && let Err(error) = self.host.show_control("login") {
            self.message = Some(error.to_string());
        }
        if retry {
            self.restore(ctx);
        }
        if connect {
            self.show_credentials = true;
            if let Err(error) = self
                .host
                .show_login(&self.login.server, &self.login.username)
            {
                self.message = Some(error.to_string());
            }
        }
    }
}

enum Action {
    HomeTab(Tab),
    Search,
    SyncPlay,
    QuickConnect,
    Feedback,
    SignOut,
    Open(Item),
    Item(HomeAction),
    Fetch(usize),
}

impl Session {
    pub(super) fn draw_tv(
        &mut self,
        ctx: &egui::Context,
        host: &Host,
        safe: egui::Margin,
        message: &mut Option<String>,
    ) -> Option<SessionAction> {
        self.syncplay
            .draw(ctx, &self.client, &mut self.playback, host);
        let is_home = self.is_home();
        let home_tab = is_home.then(|| {
            if self.home.is_favorites() {
                Tab::Favorites
            } else {
                Tab::Home
            }
        });
        let title = self.destination.title();
        let details = matches!(self.destination, Destination::Details(_));
        let summary = if details {
            self.page.contents.items.first()
        } else {
            self.page.summary.as_ref()
        };
        let enabled = !self.playback.busy() && self.preparing.is_none() && !self.syncplay.menu_open;
        let mut focus = self.page.tv_focus.frame(ctx, enabled);
        let mut action = None;
        panel(safe).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(16.0, 12.0);
            let is_search = matches!(self.destination, Destination::Search(_));
            action = header(
                ui,
                &mut focus,
                home_tab,
                is_search,
                self.syncplay.group_name(),
            );
            if !is_home && summary.is_none() {
                ui.heading(RichText::new(&title).size(28.0));
            }
            if let Some(message) = message.as_deref() {
                super::error_label(ui, message);
            }
            if self.preparing.is_some() || self.playback.saving_item().is_some() {
                ui.spinner();
            }
            ui.add_space(14.0);
            egui::ScrollArea::vertical()
                .id_salt((self.page.id, home_tab))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let picked = if is_home {
                        self.home
                            .draw_tv(ui, &mut self.artwork, &mut focus, &self.client)
                            .map(Action::Item)
                    } else {
                        let mut picked = summary.and_then(|item| {
                            detail(ui, &mut self.artwork, &mut focus, item).map(Action::Item)
                        });
                        if !self.page.episode_rail.is_empty() {
                            picked = rail(
                                ui,
                                &mut self.artwork,
                                &mut focus,
                                Id::new("episodes-rail"),
                                if details { "More episodes" } else { "Next Up" },
                                &self.page.episode_rail,
                                RailStyle::default(),
                            )
                            .map(Action::Open)
                            .or(picked);
                        }
                        if !details {
                            if summary.is_some() && !self.page.contents.items.is_empty() {
                                let episodes =
                                    self.page.contents.items[0].kind == ItemKind::Episode;
                                ui.heading(
                                    RichText::new(if episodes { "Episodes" } else { "Seasons" })
                                        .size(23.0),
                                );
                            }
                            picked =
                                grid(ui, &mut self.artwork, &mut focus, &self.page.contents.items)
                                    .map(Action::Open)
                                    .or(picked);
                        }
                        if self.page.request.is_some() {
                            if self.page.contents.items.is_empty() {
                                ui.spinner();
                            }
                        } else if let Some(error) = &self.page.error {
                            super::error_label(ui, error);
                            focus.row(true);
                            if focus.button(ui, Id::new("retry"), "Retry") {
                                picked = Some(Action::Fetch(self.page.offset));
                            }
                        } else if let Some(next) = self.page.contents.next {
                            focus.row(true);
                            if focus.button(ui, Id::new("load-more"), "Load more") {
                                picked = Some(Action::Fetch(next));
                            }
                        } else if self.page.contents.items.is_empty() && summary.is_none() {
                            ui.label("No items found.");
                        }
                        picked
                    };
                    focus.reveal_focus_in_page(ui);
                    action = picked.or(action.take());
                });
        });
        focus.finish(ctx, self.page.request.is_none());
        match action {
            Some(Action::HomeTab(tab)) if home_tab != Some(tab) => {
                self.open_home_tab(ctx, tab);
                self.page.tv_focus.selected = Some(Id::new(("tv-tab", tab)));
                *message = None;
            }
            Some(Action::HomeTab(_)) => {}
            Some(Action::Search) => {
                if let Err(error) = host.show_search(&self.search) {
                    *message = Some(error.to_string());
                }
            }
            Some(Action::SyncPlay) => self.syncplay.open_android_menu(ctx, &self.client),
            Some(Action::Feedback) => {
                let screen = if home_tab == Some(Tab::Favorites) {
                    "favorites"
                } else {
                    "home"
                };
                if let Err(error) = host.show_control(screen) {
                    *message = Some(error.to_string());
                }
            }
            Some(Action::QuickConnect) => return Some(SessionAction::QuickConnect),
            Some(Action::SignOut) => return Some(SessionAction::SignOut),
            Some(Action::Open(item)) => {
                *message = None;
                if item.playable() {
                    self.navigate(ctx, Destination::Details(item));
                } else {
                    self.browse_item(ctx, item);
                }
            }
            Some(Action::Item(action)) => self.home_action(ctx, action, message),
            Some(Action::Fetch(offset)) => self.fetch(ctx, offset),
            None => {}
        }
        None
    }
}

fn header(
    ui: &mut Ui,
    focus: &mut Frame<'_>,
    home_tab: Option<Tab>,
    at_search: bool,
    group_name: Option<&str>,
) -> Option<Action> {
    let (bounds, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 50.0), Sense::hover());
    let tabs = Rect::from_center_size(
        bounds.center(),
        egui::vec2(
            3.0 * TAB_WIDTH + 2.0 * ui.spacing().item_spacing.x,
            bounds.height(),
        ),
    );
    focus.row(false);
    let mut action = None;
    let mut left = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bounds)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    if home_tab.is_some()
        && focus.paint_button(
            &mut left,
            Id::new("sign-out"),
            material_glyph('\u{e9ba}', 24.0),
            Some(46.0),
            false,
        )
    {
        action = Some(Action::SignOut);
    }
    if home_tab.is_some() && focus.button(&mut left, Id::new("feedback"), "Updates & feedback") {
        action = Some(Action::Feedback);
    }
    let mut center = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(tabs)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    for (tab, label) in [(Tab::Home, "Home"), (Tab::Favorites, "Favorites")] {
        if focus.paint_button(
            &mut center,
            Id::new(("tv-tab", tab)),
            RichText::new(label).size(18.0),
            Some(TAB_WIDTH),
            home_tab == Some(tab),
        ) {
            action = Some(Action::HomeTab(tab));
        }
    }
    if focus.paint_button(
        &mut center,
        Id::new("search"),
        RichText::new("Search").size(18.0),
        Some(TAB_WIDTH),
        at_search,
    ) {
        action = Some(Action::Search);
    }
    let gap = ui.spacing().item_spacing.x;
    let sync_width = 46.0;
    let quick_connect_width = 146.0;
    let actions_width = if home_tab.is_some() {
        sync_width + gap + quick_connect_width
    } else {
        sync_width
    };
    let actions = Rect::from_min_max(
        egui::pos2(bounds.right() - actions_width, bounds.top()),
        bounds.max,
    );
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(actions)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    if focus.paint_button(
        &mut right,
        Id::new("syncplay"),
        material_glyph('\u{e7ef}', 24.0),
        Some(sync_width),
        group_name.is_some(),
    ) {
        action = Some(Action::SyncPlay);
    }
    if home_tab.is_some()
        && focus.paint_button(
            &mut right,
            Id::new("quick-connect"),
            RichText::new("Quick Connect").size(18.0),
            Some(quick_connect_width),
            true,
        )
    {
        action = Some(Action::QuickConnect);
    }
    if let Some(group) = group_name {
        let status = Rect::from_min_max(
            egui::pos2(tabs.right() + gap, bounds.top()),
            egui::pos2(actions.left() - gap, bounds.bottom()),
        );
        if status.is_positive() {
            let mut label = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(status)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            label.add(egui::Label::new(RichText::new(group).size(16.0)).truncate());
        }
    }
    action
}

fn detail(
    ui: &mut Ui,
    artwork: &mut Artwork,
    focus: &mut Frame<'_>,
    item: &Item,
) -> Option<HomeAction> {
    let width = ui.available_width();
    ui.horizontal_top(|ui| {
        let action = ui
            .vertical(|ui| {
                ui.set_width((width * 0.53).max(350.0));
                if let Some(series) = &item.series_name {
                    ui.label(RichText::new(series).size(22.0).color(SECONDARY));
                }
                ui.label(RichText::new(item.title()).size(40.0).strong());
                let mut metadata = Vec::new();
                if let Some(year) = item.production_year {
                    metadata.push(year.to_string());
                }
                if let Some(ms) = item.duration_ms().filter(|&ms| ms > 0) {
                    metadata.push(format!("{} min", (ms + 59_999) / 60_000));
                }
                if !metadata.is_empty() {
                    ui.label(
                        RichText::new(metadata.join("  ·  "))
                            .size(17.0)
                            .color(SECONDARY),
                    );
                }
                let mut action = None;
                if item.playable() || item.folder() {
                    let resume = item.resume_ms() > 0;
                    ui.horizontal(|ui| {
                        focus.row(true);
                        let label = if resume {
                            format!("Resume  {}", super::timestamp(item.resume_ms()))
                        } else {
                            "Play".into()
                        };
                        if focus.button(ui, Id::new("play"), &label) {
                            action = Some(HomeAction::Play(item.clone(), Play::Resume));
                        }
                        if resume && focus.button(ui, Id::new("restart"), "Play from beginning") {
                            action = Some(HomeAction::Play(item.clone(), Play::Beginning));
                        }
                    });
                }
                if let Some(overview) = item
                    .overview
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ui.add(
                        egui::Label::new(RichText::new(overview).size(18.0).color(SECONDARY))
                            .wrap(),
                    );
                }
                action
            })
            .inner;
        let image_width = ui.available_width();
        if image_width > 80.0 {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(image_width, image_width * 9.0 / 16.0),
                Sense::hover(),
            );
            if ui.is_rect_visible(rect) {
                artwork.paint(
                    ui,
                    rect,
                    item.image(true, false).or_else(|| item.image(false, false)),
                    true,
                );
            }
        }
        action
    })
    .inner
}

pub(super) fn rail(
    ui: &mut Ui,
    artwork: &mut Artwork,
    focus: &mut Frame<'_>,
    id: Id,
    title: &str,
    items: &[Item],
    style: RailStyle,
) -> Option<Item> {
    let width = card_width(style.shape);
    let heading = ui.label(RichText::new(title).size(23.0));
    focus.row(true);
    focus.heading_top = Some(heading.rect.top());
    egui::ScrollArea::horizontal()
        .id_salt(id)
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut picked = None;
                for item in items {
                    if card(ui, artwork, focus, id.with(&item.id), item, width, style) {
                        picked = Some(item.clone());
                    }
                }
                picked
            })
            .inner
        })
        .inner
}

fn card_width(shape: Shape) -> f32 {
    match shape {
        Shape::Wide => 208.0,
        Shape::Portrait | Shape::Square => 136.0,
    }
}

fn grid(ui: &mut Ui, artwork: &mut Artwork, focus: &mut Frame<'_>, items: &[Item]) -> Option<Item> {
    let shape = if items
        .first()
        .is_some_and(|item| item.kind == ItemKind::Episode)
    {
        Shape::Wide
    } else {
        Shape::Portrait
    };
    let style = RailStyle {
        shape,
        second_line: false,
        ..RailStyle::default()
    };
    let desired = card_width(shape);
    let gap = ui.spacing().item_spacing.x;
    let columns = ((ui.available_width() + gap) / (desired + gap))
        .floor()
        .max(1.0) as usize;
    let mut picked = None;
    for row in items.chunks(columns) {
        focus.row(true);
        ui.horizontal(|ui| {
            for item in row {
                if card(ui, artwork, focus, Id::new(&item.id), item, desired, style) {
                    picked = Some(item.clone());
                }
            }
        });
    }
    picked
}

fn card(
    ui: &mut Ui,
    artwork: &mut Artwork,
    focus: &mut Frame<'_>,
    id: Id,
    item: &Item,
    width: f32,
    style: RailStyle,
) -> bool {
    let image_height = width
        * match style.shape {
            Shape::Wide => 9.0 / 16.0,
            Shape::Portrait => 1.5,
            Shape::Square => 1.0,
        };
    let title_height = if !style.show_title {
        0.0
    } else if style.second_line {
        42.0
    } else {
        25.0
    };
    let (rect, focused, clicked) =
        focus.target(ui, id, egui::vec2(width, image_height + title_height));
    if ui.is_rect_visible(rect) {
        let image = Rect::from_min_size(rect.min, egui::vec2(width, image_height));
        // Reserve the focused artwork's bounds so adjacent cards and captions stay in place.
        let art = if focused {
            image
        } else {
            Rect::from_center_size(image.center(), image.size() / 1.05)
        };
        media::paint_media_image(ui, artwork, item, art, style);
        if style.show_title {
            let title = if style.series_first && item.kind == ItemKind::Episode {
                item.series_name.as_deref().unwrap_or(item.title())
            } else {
                item.title()
            };
            let title_color = if focused { Color32::WHITE } else { SECONDARY };
            media::centered_line(ui, title, image, 5.0, 16.0, title_color);
            if style.second_line {
                media::centered_line(ui, &item.subtitle(), image, 24.0, 13.0, SECONDARY);
            }
        }
    }
    clicked
}
