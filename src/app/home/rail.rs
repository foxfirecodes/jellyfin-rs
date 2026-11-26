use super::{Action, Catalog, Change, Play};
use crate::{
    app::{
        Artwork,
        action_menu::{self, Icon, row},
        flow_qa,
    },
    jellyfin::{ImageRef, Item, ItemKind, home::lists::ListKind},
};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Vec2};

#[derive(Clone, Copy)]
pub enum Shape {
    Wide,
    Portrait,
    Square,
}

#[derive(Clone, Copy)]
pub struct RailStyle {
    pub shape: Shape,
    pub library: bool,
    pub show_title: bool,
    pub second_line: bool,
    pub inherit_episode: bool,
    pub parent_poster: bool,
    pub series_first: bool,
    pub instant_mix: bool,
    pub count: bool,
    pub play: bool,
    pub clear_resume: bool,
    pub can_manage_collections: bool,
    pub can_manage_recordings: bool,
    pub auto_shape: bool,
    pub selectable: bool,
}

impl Default for RailStyle {
    fn default() -> Self {
        Self {
            shape: Shape::Wide,
            library: false,
            show_title: true,
            second_line: true,
            inherit_episode: false,
            parent_poster: false,
            series_first: false,
            instant_mix: false,
            count: false,
            play: true,
            clear_resume: false,
            can_manage_collections: false,
            can_manage_recordings: false,
            auto_shape: false,
            selectable: true,
        }
    }
}

impl Shape {
    fn size(self, viewport: Vec2) -> Vec2 {
        let width = viewport.x;
        let landscape = width > viewport.y;
        let fraction = match self {
            Self::Wide if width >= 2500.0 => 0.156,
            Self::Wide if width >= 1600.0 => 0.187,
            Self::Wide if width >= 1200.0 || (landscape && width >= 770.0) => 0.231,
            Self::Wide if width >= 770.0 || landscape => 0.30,
            Self::Wide if width >= 560.0 => 0.455,
            Self::Wide => 0.72,
            _ if width >= 2100.0 => 0.093,
            _ if width >= 1920.0 => 0.1041,
            _ if width >= 1600.0 => 0.116,
            _ if width >= 1400.0 => 0.133,
            _ if width >= 1200.0 => 0.155,
            _ if width >= 800.0 => 0.185,
            _ if width >= 700.0 || landscape => 0.231,
            Self::Portrait if width >= 400.0 => 0.312,
            Self::Square if width >= 560.0 => 0.312,
            _ => 0.40,
        };
        let width = (viewport.x * fraction - 18.0).max(90.0);
        let height = width
            * match self {
                Self::Wide => 9.0 / 16.0,
                Self::Portrait => 1.5,
                Self::Square => 1.0,
            };
        egui::vec2(width, height)
    }
}

pub fn draw(
    ui: &mut egui::Ui,
    artwork: &mut Artwork,
    title: &str,
    catalog: Option<Catalog>,
    style: RailStyle,
    items: &[Item],
    selection: &[Item],
) -> Option<Action> {
    let mut action = None;
    let available = ui.available_width();
    let viewport = ui.ctx().screen_rect().size();
    let size = |item: &Item| {
        let shape = match item.primary_image_aspect_ratio.filter(|_| style.auto_shape) {
            Some(ratio) if ratio < 0.9 => Shape::Portrait,
            Some(ratio) if ratio < 1.3 => Shape::Square,
            _ => style.shape,
        };
        shape.size(viewport)
    };
    let gap = 18.0;
    let width = style.shape.size(viewport).x + gap;
    let content_width = items.iter().map(|item| size(item).x + gap).sum::<f32>() - gap;
    let max_offset = (content_width - available).max(0.0);
    let scroll_id = ui.make_persistent_id(egui::Id::new("items"));
    let offset = egui::scroll_area::State::load(ui.ctx(), scroll_id).map_or(0.0, |s| s.offset.x);
    let mut requested = None;
    ui.horizontal(|ui| {
        if let Some(catalog) = catalog {
            if flow_qa::control(
                ui.add(
                    egui::Button::new(RichText::new(format!("{title}  ›")).size(23.0)).frame(false),
                ),
                title,
                "link",
                title,
            )
            .clicked()
            {
                action = Some(Action::Browse(catalog));
            }
        } else {
            ui.heading(
                RichText::new(title)
                    .size(23.0)
                    .color(Color32::from_gray(182)),
            );
        }
        if max_offset > 1.0 && !cfg!(target_os = "android") {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(offset + 1.0 < max_offset, egui::Button::new("›"))
                    .on_hover_text("Scroll right")
                    .clicked()
                {
                    requested = Some((offset + available - width).min(max_offset));
                }
                if ui
                    .add_enabled(offset > 1.0, egui::Button::new("‹"))
                    .on_hover_text("Scroll left")
                    .clicked()
                {
                    requested = Some((offset - available + width).max(0.0));
                }
            });
        }
    });
    ui.add_space(if cfg!(target_os = "android") {
        4.0
    } else {
        8.0
    });
    let mut scroller = egui::ScrollArea::horizontal()
        .id_salt("items")
        .auto_shrink([false, true])
        .scroll_bar_visibility(if cfg!(target_os = "android") {
            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
        } else {
            egui::scroll_area::ScrollBarVisibility::AlwaysHidden
        });
    if let Some(offset) = requested {
        scroller = scroller.horizontal_scroll_offset(offset);
    }
    let contents = |ui: &mut egui::Ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for item in items {
                let selected = (!selection.is_empty() && !style.library)
                    .then(|| selection.iter().any(|entry| entry.id == item.id));
                if let Some(picked) = card(ui, artwork, item, size(item), style, selected, title) {
                    action = Some(picked);
                }
            }
        });
    };
    #[cfg(target_os = "android")]
    super::super::scroll::horizontal(ui, scroller, "items", contents);
    #[cfg(not(target_os = "android"))]
    scroller.show(ui, contents);
    action
}

pub(super) fn image_for(item: &Item, style: RailStyle) -> Option<ImageRef> {
    (style.parent_poster && item.kind == ItemKind::Episode)
        .then(|| item.series_poster())
        .flatten()
        .or_else(|| item.image(matches!(style.shape, Shape::Wide), style.inherit_episode))
}

fn card(
    ui: &mut egui::Ui,
    artwork: &mut Artwork,
    item: &Item,
    size: Vec2,
    style: RailStyle,
    selected: Option<bool>,
    group: &str,
) -> Option<Action> {
    let title_height = if !style.show_title {
        0.0
    } else if style.second_line {
        44.0
    } else {
        26.0
    };
    let (full, layout) =
        ui.allocate_exact_size(size + egui::vec2(0.0, title_height), egui::Sense::hover());
    if !ui.is_rect_visible(full) {
        return None;
    }
    let rect = Rect::from_min_size(full.min, size);
    let separate_titles = selected.is_none() && !style.library && !style.instant_mix;
    let response = ui.interact(
        if separate_titles { rect } else { full },
        layout.id.with("artwork"),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), item.title())
    });
    let response = flow_qa::control(
        response,
        item.title(),
        if style.instant_mix || selected.is_some() {
            "button"
        } else {
            "card"
        },
        group,
    );
    let mobile = cfg!(target_os = "android");
    ui.painter()
        .rect_filled(rect, 3, Color32::from_rgb(41, 45, 52));
    if !artwork.paint(ui, rect, image_for(item, style), true) {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            library_symbol(item),
            FontId::proportional(36.0),
            Color32::from_rgb(181, 190, 202),
        );
    }
    if let Some(duration) = item
        .duration_ms()
        .filter(|duration| *duration > 0 && item.resume_ms() > 0)
    {
        let fraction = (item.resume_ms() as f32 / duration as f32).clamp(0.0, 1.0);
        let strip = Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - 4.0),
            rect.right_bottom(),
        );
        ui.painter()
            .rect_filled(strip, 0, Color32::from_black_alpha(152));
        ui.painter().rect_filled(
            Rect::from_min_size(strip.min, egui::vec2(strip.width() * fraction, 4.0)),
            0,
            Color32::from_rgb(0, 164, 220),
        );
    }
    if style.count
        && let Some(count) = item.child_count.filter(|count| *count > 1)
    {
        badge(ui, rect, Some(count));
    } else if !style.library && item.played() {
        badge(ui, rect, None);
    } else if !style.library
        && !style.count
        && item.kind == ItemKind::Series
        && let Some(count) = item
            .user_data
            .as_ref()
            .and_then(|data| data.unplayed_item_count)
            .filter(|count| *count > 0)
    {
        badge(ui, rect, Some(count));
    }
    let mut title_action = None;
    if style.show_title {
        let series = style.series_first && item.kind == ItemKind::Episode;
        let title = if series {
            item.series_name.as_deref().unwrap_or(item.title())
        } else {
            item.title()
        };
        if let Some(bounds) = centered_line(ui, title, rect, 8.0, 15.0, Color32::from_gray(182))
            && separate_titles
            && title_link(ui, bounds, response.id.with("title"), title, group)
        {
            title_action = Some(match &item.series_id {
                Some(id) if series => Action::OpenSeries {
                    id: id.clone(),
                    name: title.to_owned(),
                },
                _ => Action::Open(item.clone()),
            });
        }
        if style.second_line {
            let subtitle = if series {
                episode_title(item)
            } else {
                item.subtitle()
            };
            if let Some(bounds) =
                centered_line(ui, &subtitle, rect, 28.0, 13.0, Color32::from_gray(182))
                && separate_titles
                && series
                && title_link(
                    ui,
                    bounds,
                    response.id.with("episode-title"),
                    &subtitle,
                    group,
                )
            {
                title_action = Some(Action::Open(item.clone()));
            }
        }
    }

    if let Some(selected) = selected {
        let outline = if selected {
            Color32::from_rgb(0, 164, 220)
        } else {
            Color32::from_gray(115)
        };
        ui.painter().rect_stroke(
            rect,
            3,
            egui::Stroke::new(if selected { 3.0_f32 } else { 1.0_f32 }, outline),
            egui::StrokeKind::Inside,
        );
        if mobile {
            let checkbox =
                Rect::from_min_size(rect.left_top() + Vec2::splat(2.0), Vec2::splat(25.0));
            if selected {
                ui.painter().rect_filled(checkbox, 0, outline);
                check_mark(ui, checkbox.center(), Color32::WHITE);
            } else {
                ui.painter().rect_stroke(
                    checkbox,
                    0,
                    egui::Stroke::new(2.0_f32, outline),
                    egui::StrokeKind::Inside,
                );
            }
        } else if selected {
            badge(ui, rect, None);
        }
        return (response.clicked() || mobile && response.long_touched())
            .then(|| Action::Select(item.clone()));
    }
    if mobile && style.selectable && !style.library && response.long_touched() {
        return Some(Action::Select(item.clone()));
    }
    let mut action = title_action.or_else(|| {
        response.clicked().then(|| {
            if style.library {
                Action::Library(item.clone())
            } else if style.instant_mix {
                Action::Play(item.clone(), Play::InstantMix)
            } else {
                Action::Open(item.clone())
            }
        })
    });
    if !style.library {
        if !mobile
            && let Some(picked) =
                action_menu::show(egui::Popup::context_menu(&response), ui, |ui| {
                    menu(ui, item, style, style.selectable)
                })
        {
            action = Some(picked);
        }
        let hovered = response.has_focus() || ui.rect_contains_pointer(full);
        let playable = style.play && (item.playable() || item.folder());
        if hovered && ui.is_enabled() && !mobile {
            ui.painter()
                .rect_filled(rect, 3, Color32::from_black_alpha(95));
        }
        if (mobile || hovered) && playable && ui.is_enabled() {
            let center = if mobile {
                rect.right_bottom() - egui::vec2(25.0, 25.0)
            } else {
                rect.center()
            };
            let button_rect =
                Rect::from_center_size(center, Vec2::splat(if mobile { 34.0 } else { 44.0 }));
            let button = ui.interact(button_rect, response.id.with("play"), egui::Sense::click());
            let label = if item.resume_ms() > 0 {
                "Resume"
            } else {
                "Play"
            };
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
            });
            let button = flow_qa::control(button, label, "button", group);
            let center = button_rect.center();
            ui.painter().circle_filled(
                center,
                if mobile { 17.0 } else { 21.0 },
                Color32::from_black_alpha(if button.hovered() { 225 } else { 165 }),
            );
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    center + egui::vec2(-5.0, -8.0),
                    center + egui::vec2(8.0, 0.0),
                    center + egui::vec2(-5.0, 8.0),
                ],
                Color32::WHITE,
                egui::Stroke::NONE,
            ));
            if mobile && style.selectable && button.long_touched() {
                action = Some(Action::Select(item.clone()));
            } else if button.clicked() {
                action = Some(Action::Play(item.clone(), Play::Resume));
            }
            button.on_hover_text(label);
        }
        if hovered && !cfg!(target_os = "android") && ui.is_enabled() {
            let favorite = item.favorite();
            let favorite_label = if favorite {
                "Remove from favorites"
            } else {
                "Add to favorites"
            };
            let favorite_button = card_button(ui, rect, response.id, 1, favorite_label);
            ui.painter().text(
                favorite_button.rect.center(),
                Align2::CENTER_CENTER,
                if favorite { "♥" } else { "♡" },
                FontId::proportional(19.0),
                if favorite {
                    Color32::from_rgb(255, 106, 116)
                } else {
                    Color32::WHITE
                },
            );
            if favorite_button.clicked() {
                action = Some(Action::Change(item.clone(), Change::Favorite(!favorite)));
            }
            if shows_watched(item) {
                let watched = item.played();
                let label = if watched {
                    "Mark as unplayed"
                } else {
                    "Mark as played"
                };
                let button = card_button(ui, rect, response.id, 2, label);
                check_mark(
                    ui,
                    button.rect.center(),
                    if watched {
                        Color32::from_rgb(0, 164, 220)
                    } else {
                        Color32::WHITE
                    },
                );
                if button.clicked() {
                    action = Some(Action::Change(item.clone(), Change::Played(!watched)));
                }
            }
        }
        let more_popup_id = response.id.with(("action", 0_u8)).with("popup");
        if !mobile
            && (hovered || egui::Popup::is_id_open(ui.ctx(), more_popup_id))
            && ui.is_enabled()
        {
            let more = card_button(ui, rect, response.id, 0, "More");
            for dy in [-5.0, 0.0, 5.0] {
                ui.painter().circle_filled(
                    more.rect.center() + egui::vec2(0.0, dy),
                    1.5,
                    Color32::WHITE,
                );
            }
            if let Some(picked) = action_menu::show(egui::Popup::menu(&more), ui, |ui| {
                menu(ui, item, style, style.selectable)
            }) {
                action = Some(picked);
            }
        }
    }
    action
}

pub(super) fn menu(
    ui: &mut egui::Ui,
    item: &Item,
    style: RailStyle,
    allow_select: bool,
) -> Option<Action> {
    if style.play && (item.playable() || item.folder()) {
        if item.resume_ms() > 0 && row(ui, Icon::Play, "Resume") {
            return Some(Action::Play(item.clone(), Play::Resume));
        }
        if row(
            ui,
            Icon::Play,
            if item.resume_ms() > 0 {
                "Play from beginning"
            } else {
                "Play"
            },
        ) {
            return Some(Action::Play(item.clone(), Play::Beginning));
        }
        if !item.kind.live() {
            if row(ui, Icon::Queue, "Add to play queue") {
                return Some(Action::Play(item.clone(), Play::Append));
            }
            if row(ui, Icon::Queue, "Play next") {
                return Some(Action::Play(item.clone(), Play::Next));
            }
        }
        if item.folder() && row(ui, Icon::Shuffle, "Shuffle") {
            return Some(Action::Play(item.clone(), Play::Shuffle));
        }
        if (item.kind.audio() || matches!(item.kind, ItemKind::MusicAlbum | ItemKind::MusicArtist))
            && row(ui, Icon::Mix, "Instant Mix")
        {
            return Some(Action::Play(item.clone(), Play::InstantMix));
        }
        ui.separator();
    }
    if style.can_manage_recordings
        && let Some(action) = super::recording_action(ui, item)
    {
        return Some(action);
    }
    if allow_select && row(ui, Icon::Select, "Select") {
        return Some(Action::Select(item.clone()));
    }
    for kind in [ListKind::Collection, ListKind::Playlist] {
        if (kind != ListKind::Collection || style.can_manage_collections)
            && kind.accepts(item)
            && row(ui, Icon::Queue, kind.label())
        {
            return Some(Action::EditList(kind, vec![item.clone()]));
        }
    }
    if row(
        ui,
        if item.favorite() {
            Icon::Unfavorite
        } else {
            Icon::Favorite
        },
        if item.favorite() {
            "Remove from favorites"
        } else {
            "Add to favorites"
        },
    ) {
        return Some(Action::Change(
            item.clone(),
            Change::Favorite(!item.favorite()),
        ));
    }
    if shows_watched(item)
        && row(
            ui,
            Icon::Mark,
            if item.played() {
                "Mark as unplayed"
            } else {
                "Mark as played"
            },
        )
    {
        return Some(Action::Change(item.clone(), Change::Played(!item.played())));
    }
    if style.clear_resume
        && item.resume_ms() > 0
        && row(ui, Icon::Clear, "Remove from Continue Watching")
    {
        return Some(Action::Change(item.clone(), Change::ClearResume));
    }
    row(ui, Icon::Info, "Open details").then(|| Action::Open(item.clone()))
}

pub fn library_symbol(item: &Item) -> &'static str {
    match item.collection_type.as_deref() {
        Some("music" | "musicvideos") => "♫",
        Some("books" | "playlists") => "≡",
        Some("photos" | "homevideos") => "▧",
        Some("tvshows" | "livetv") => "▣",
        Some("movies") => "▶",
        _ => match item.kind {
            ItemKind::Audio
            | ItemKind::AudioBook
            | ItemKind::MusicAlbum
            | ItemKind::MusicArtist => "♫",
            ItemKind::Book => "≡",
            ItemKind::Photo | ItemKind::PhotoAlbum => "▧",
            _ => "▣",
        },
    }
}

fn shows_watched(item: &Item) -> bool {
    matches!(
        item.kind,
        ItemKind::Movie
            | ItemKind::Episode
            | ItemKind::Series
            | ItemKind::Season
            | ItemKind::Video
            | ItemKind::BoxSet
    )
}

fn card_button(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    index: u8,
    label: &str,
) -> egui::Response {
    let bounds = Rect::from_min_size(
        rect.right_bottom() - egui::vec2(35.0 + 34.0 * f32::from(index), 33.0),
        egui::vec2(30.0, 28.0),
    );
    let response = ui.interact(bounds, id.with(("action", index)), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    ui.painter().rect_filled(
        bounds,
        3,
        Color32::from_black_alpha(if response.hovered() { 230 } else { 150 }),
    );
    flow_qa::control(response, label, "button", "").on_hover_text(label)
}

fn check_mark(ui: &egui::Ui, center: Pos2, color: Color32) {
    ui.painter().add(egui::Shape::line(
        vec![
            center + egui::vec2(-5.0, 0.0),
            center + egui::vec2(-1.0, 4.0),
            center + egui::vec2(5.0, -4.0),
        ],
        egui::Stroke::new(1.75_f32, color),
    ));
}

fn badge(ui: &egui::Ui, rect: Rect, count: Option<u32>) {
    let center = rect.right_top() + egui::vec2(-14.0, 14.0);
    ui.painter()
        .circle_filled(center, 11.0, Color32::from_rgb(0, 164, 220));
    if let Some(count) = count {
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            count.to_string(),
            FontId::proportional(12.0),
            Color32::WHITE,
        );
    } else {
        check_mark(ui, center, Color32::WHITE);
    }
}

fn centered_line(
    ui: &egui::Ui,
    text: &str,
    rect: Rect,
    y: f32,
    size: f32,
    color: Color32,
) -> Option<Rect> {
    if text.is_empty() {
        return None;
    }
    let mut layout = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::proportional(size),
        color,
    );
    layout.wrap.max_width = rect.width();
    layout.wrap.max_rows = 1;
    layout.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(layout);
    let pos = Pos2::new(rect.center().x - galley.size().x * 0.5, rect.bottom() + y);
    let bounds = Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, color);
    Some(bounds)
}

fn title_link(ui: &mut egui::Ui, bounds: Rect, id: egui::Id, title: &str, group: &str) -> bool {
    let response = ui.interact(
        bounds.expand2(egui::vec2(4.0, 2.0)),
        id,
        egui::Sense::click(),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Link, ui.is_enabled(), title));
    flow_qa::control(response, title, "link", group)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn episode_title(item: &Item) -> String {
    match (item.parent_index_number, item.index_number) {
        (Some(season), Some(episode)) => format!("S{season}:E{episode} - {}", item.name),
        _ => item.name.clone(),
    }
}
