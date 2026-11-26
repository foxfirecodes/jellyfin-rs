use super::{Action, Catalog, Change};
use crate::{
    app::Artwork,
    jellyfin::{Item, ItemKind},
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
    pub series_first: bool,
    pub count: bool,
    pub play: bool,
    pub clear_resume: bool,
}

impl Default for RailStyle {
    fn default() -> Self {
        Self {
            shape: Shape::Wide,
            library: false,
            show_title: true,
            second_line: true,
            inherit_episode: false,
            series_first: false,
            count: false,
            play: true,
            clear_resume: false,
        }
    }
}

impl Shape {
    fn size(self, available: f32) -> Vec2 {
        let compact = available < 560.0;
        match self {
            Self::Wide => {
                let width = (available * 0.232).max(280.0);
                egui::vec2(width, width * 9.0 / 16.0)
            }
            Self::Portrait => {
                let width = if compact {
                    available * 0.37
                } else {
                    (available / 7.0 - 10.0).clamp(124.0, 210.0)
                };
                egui::vec2(width, width * 1.5)
            }
            Self::Square => {
                let width = if compact {
                    available * 0.39
                } else {
                    (available / 6.0 - 10.0).clamp(143.0, 210.0)
                };
                egui::Vec2::splat(width)
            }
        }
    }
}

pub fn draw(
    ui: &mut egui::Ui,
    artwork: &mut Artwork,
    title: &str,
    catalog: Option<Catalog>,
    style: RailStyle,
    items: &[Item],
) -> Option<Action> {
    let mut action = None;
    let available = ui.available_width();
    let size = style.shape.size(available);
    let gap = 18.0;
    let width = size.x + gap;
    let max_offset = (items.len() as f32 * width - gap - available).max(0.0);
    let scroll_id = ui.make_persistent_id("items");
    let offset = egui::scroll_area::State::load(ui.ctx(), scroll_id).map_or(0.0, |s| s.offset.x);
    let mut requested = None;
    ui.horizontal(|ui| {
        if let Some(catalog) = catalog {
            if ui
                .add(
                    egui::Button::new(RichText::new(format!("{title}  ›")).size(23.0)).frame(false),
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
    ui.add_space(4.0);
    let mut scroller = egui::ScrollArea::horizontal()
        .id_salt("items")
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    if let Some(offset) = requested {
        scroller = scroller.horizontal_scroll_offset(offset);
    }
    scroller.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for item in items {
                if let Some(picked) = card(ui, artwork, item, size, style) {
                    action = Some(picked);
                }
            }
        });
    });
    action
}

fn card(
    ui: &mut egui::Ui,
    artwork: &mut Artwork,
    item: &Item,
    size: Vec2,
    style: RailStyle,
) -> Option<Action> {
    let title_height = if !style.show_title {
        0.0
    } else if style.second_line {
        44.0
    } else {
        26.0
    };
    let (full, response) =
        ui.allocate_exact_size(size + egui::vec2(0.0, title_height), egui::Sense::click());
    if !ui.is_rect_visible(full) {
        return None;
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), item.title())
    });
    let rect = Rect::from_min_size(full.min, size);
    ui.painter()
        .rect_filled(rect, 3, Color32::from_rgb(41, 45, 52));
    if !artwork.paint(
        ui,
        rect,
        item.image(matches!(style.shape, Shape::Wide), style.inherit_episode),
        true,
    ) {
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
        badge(ui, rect, &count.to_string());
    } else if !style.library && item.played() {
        badge(ui, rect, "✓");
    } else if !style.library
        && !style.count
        && item.kind == ItemKind::Series
        && let Some(count) = item
            .user_data
            .as_ref()
            .and_then(|data| data.unplayed_item_count)
            .filter(|count| *count > 0)
    {
        badge(ui, rect, &count.to_string());
    }
    if style.show_title {
        let series = style.series_first && item.kind == ItemKind::Episode;
        let title = if series {
            item.series_name.as_deref().unwrap_or(item.title())
        } else {
            item.title()
        };
        centered_line(ui, title, rect, 8.0, 15.0, Color32::from_gray(182));
        if style.second_line {
            let subtitle = if series {
                episode_title(item)
            } else {
                item.subtitle()
            };
            centered_line(ui, &subtitle, rect, 28.0, 13.0, Color32::from_gray(182));
        }
    }

    let mut action = response.clicked().then(|| {
        if style.library {
            Action::Library(item.clone())
        } else {
            Action::Open(item.clone())
        }
    });
    if !style.library {
        response.context_menu(|ui| {
            if let Some(picked) = menu(ui, item, style.play, style.clear_resume) {
                action = Some(picked);
                ui.close();
            }
        });
        let hovered = response.has_focus() || ui.rect_contains_pointer(full);
        if hovered && ui.is_enabled() {
            ui.painter()
                .rect_filled(rect, 3, Color32::from_black_alpha(95));
            if style.play && (item.kind.playable() || item.folder()) {
                let button = ui.put(
                    Rect::from_center_size(rect.center(), Vec2::splat(44.0)),
                    egui::Button::new(RichText::new("▶").size(19.0)).corner_radius(22),
                );
                if button
                    .on_hover_text(if item.resume_ms() > 0 {
                        "Resume"
                    } else {
                        "Play"
                    })
                    .clicked()
                {
                    action = Some(Action::Play(item.clone(), true));
                }
            }
        }
        if (hovered || cfg!(target_os = "android")) && ui.is_enabled() {
            let menu_rect = Rect::from_min_size(
                rect.right_bottom() - egui::vec2(39.0, 36.0),
                egui::vec2(34.0, 30.0),
            );
            let more = ui
                .put(menu_rect, egui::Button::new("⋮"))
                .on_hover_text("More");
            egui::Popup::menu(&more).show(|ui| {
                if let Some(picked) = menu(ui, item, style.play, style.clear_resume) {
                    action = Some(picked);
                    ui.close();
                }
            });
        }
    }
    action
}

pub fn menu(ui: &mut egui::Ui, item: &Item, play: bool, clear_resume: bool) -> Option<Action> {
    if play && (item.kind.playable() || item.folder()) {
        if item.resume_ms() > 0 && ui.button("Resume").clicked() {
            return Some(Action::Play(item.clone(), true));
        }
        if ui
            .button(if item.resume_ms() > 0 {
                "Play from beginning"
            } else {
                "Play"
            })
            .clicked()
        {
            return Some(Action::Play(item.clone(), false));
        }
    }
    if ui
        .button(if item.favorite() {
            "Remove from favorites"
        } else {
            "Add to favorites"
        })
        .clicked()
    {
        return Some(Action::Change(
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
        return Some(Action::Change(item.clone(), Change::Played(!item.played())));
    }
    if clear_resume && item.resume_ms() > 0 && ui.button("Remove from Continue Watching").clicked()
    {
        return Some(Action::Change(item.clone(), Change::ClearResume));
    }
    ui.button("Open details")
        .clicked()
        .then(|| Action::Open(item.clone()))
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

fn badge(ui: &egui::Ui, rect: Rect, value: &str) {
    let center = rect.right_top() + egui::vec2(-14.0, 14.0);
    ui.painter()
        .circle_filled(center, 11.0, Color32::from_rgb(0, 164, 220));
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        value,
        FontId::proportional(12.0),
        Color32::WHITE,
    );
}

fn centered_line(ui: &egui::Ui, text: &str, rect: Rect, y: f32, size: f32, color: Color32) {
    if text.is_empty() {
        return;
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
    ui.painter().galley(pos, galley, color);
}

fn episode_title(item: &Item) -> String {
    match (item.parent_index_number, item.index_number) {
        (Some(season), Some(episode)) => format!("S{season}:E{episode} - {}", item.name),
        _ => item.name.clone(),
    }
}
