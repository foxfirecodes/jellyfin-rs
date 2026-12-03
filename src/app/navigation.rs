use super::{Catalog, Destination, Home, action_menu::material_glyph, flow_qa, scroll};
use crate::{APP_NAME, jellyfin::Item};
use eframe::egui::{self, Align2, Color32, FontId, Vec2};

#[derive(Default)]
pub(super) struct Navigation {
    logo: Option<egui::TextureHandle>,
}

pub(super) enum Page {
    Home,
    Favorites,
    Library(Box<Item>),
}

impl Navigation {
    fn logo(&mut self, ctx: &egui::Context) -> egui::TextureId {
        self.logo
            .get_or_insert_with(|| {
                let image =
                    image::load_from_memory(include_bytes!("../../assets/appimage/icon.png"))
                        .expect("embedded app icon")
                        .into_rgba8();
                let size = [image.width() as usize, image.height() as usize];
                ctx.load_texture(
                    "navigation-app-icon",
                    egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
                    egui::TextureOptions::LINEAR,
                )
            })
            .id()
    }

    pub(super) fn shortcuts(
        &mut self,
        ui: &mut egui::Ui,
        home: &Home,
        viewport_width: f32,
        at_home: bool,
        library: Option<&str>,
    ) -> Option<Page> {
        let name = home.server_name().unwrap_or(APP_NAME);
        let logo = self.logo(ui.ctx());
        let mut page = None;
        if shortcut(ui, name, "Home", ShortcutIcon::Server(logo), false, 160.0) {
            page = Some(Page::Home);
        }
        if shortcut(
            ui,
            "Favorites",
            "Favorites",
            ShortcutIcon::Material('\u{e87d}'),
            at_home && home.is_favorites(),
            104.0,
        ) {
            page = Some(Page::Favorites);
        }
        let count = home.drawer_items().count();
        let limit = if viewport_width >= 1536.0 {
            8
        } else if viewport_width >= 1200.0 {
            5
        } else {
            3
        };
        let visible = if count > limit + 1 { limit } else { count };
        if visible > 0 {
            let reserved = if visible < count { 216.0 } else { 144.0 };
            let max_width = ((ui.available_width() - reserved) / visible as f32).clamp(36.0, 160.0);
            for view in home.drawer_items().take(visible) {
                if shortcut(
                    ui,
                    view.title(),
                    view.title(),
                    ShortcutIcon::Material(library_icon(view)),
                    library == Some(view.id.as_str()),
                    max_width,
                ) {
                    page = Some(Page::Library(Box::new(view.clone())));
                }
            }
        }
        if visible < count {
            let menu = ui.menu_button("More ⌄", |ui| {
                for view in home.drawer_items().skip(visible) {
                    if row(
                        ui,
                        200.0,
                        view.title(),
                        library_icon(view),
                        library == Some(view.id.as_str()),
                        "header",
                    ) {
                        page = Some(Page::Library(Box::new(view.clone())));
                        ui.close();
                    }
                }
            });
            flow_qa::control(menu.response, "More", "navigation", "header");
        }
        page
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        home: &Home,
        destination: &Destination,
        library: Option<&str>,
    ) -> (bool, Option<Page>) {
        let screen = ctx.screen_rect();
        let id = egui::Id::new("desktop-library-drawer");
        let area = egui::Modal::default_area(id).anchor(Align2::LEFT_TOP, Vec2::ZERO);
        let logo = self.logo(ctx);
        let modal = egui::Modal::new(id)
            .area(area)
            .frame(egui::Frame::new().fill(Color32::from_gray(61)))
            .backdrop_color(Color32::from_black_alpha(128))
            .show(ctx, |ui| {
                let name = home.server_name().unwrap_or(APP_NAME);
                let measure = |text: &str, size| {
                    ui.painter()
                        .layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::WHITE)
                        .size()
                        .x
                };
                let width = home
                    .drawer_items()
                    .map(|view| measure(view.title(), 15.0) + 68.0)
                    .fold(measure(name, 18.0) + 88.0, f32::max)
                    .clamp(170.0, 300.0)
                    .min((screen.width() - 24.0).max(1.0));
                ui.set_min_size(egui::vec2(width, screen.height()));
                ui.spacing_mut().item_spacing.y = 0.0;
                scroll::list(
                    ui,
                    egui::ScrollArea::vertical().max_height(screen.height()),
                    "desktop-drawer",
                    |ui| {
                        let (bounds, response) =
                            ui.allocate_exact_size(egui::vec2(width, 76.0), egui::Sense::click());
                        paint_logo(ui, logo, bounds.left_center() + egui::vec2(34.0, 0.0), 38.0);
                        let version = home
                            .server_version()
                            .map(|v| v.strip_suffix(".0").unwrap_or(v));
                        let center = bounds.left_center() + egui::vec2(72.0, 0.0);
                        paint_label(
                            ui,
                            center - egui::vec2(0.0, if version.is_some() { 8.0 } else { 0.0 }),
                            width - 88.0,
                            name,
                            18.0,
                            Color32::WHITE,
                        );
                        if let Some(version) = version {
                            paint_label(
                                ui,
                                center + egui::vec2(0.0, 16.0),
                                width - 88.0,
                                version,
                                13.0,
                                Color32::from_gray(190),
                            );
                        }
                        let server_clicked = link(ui, response, name, "sidebar");
                        let at_home = matches!(destination, Destination::Home);
                        let home_clicked = row(
                            ui,
                            width,
                            "Home",
                            '\u{e88a}',
                            at_home && !home.is_favorites(),
                            "sidebar",
                        );
                        let favorites_clicked = row(
                            ui,
                            width,
                            "Favorites",
                            '\u{e87d}',
                            at_home && home.is_favorites(),
                            "sidebar",
                        );
                        let mut page = if favorites_clicked {
                            Some(Page::Favorites)
                        } else if server_clicked || home_clicked {
                            Some(Page::Home)
                        } else {
                            None
                        };
                        let (heading, _) =
                            ui.allocate_exact_size(egui::vec2(width, 57.0), egui::Sense::hover());
                        ui.painter().hline(
                            heading.x_range(),
                            heading.top() + 8.0,
                            egui::Stroke::new(1.0_f32, Color32::from_gray(83)),
                        );
                        paint_label(
                            ui,
                            heading.left_center() + egui::vec2(16.0, 5.0),
                            width - 32.0,
                            "Libraries",
                            13.0,
                            Color32::from_gray(190),
                        );
                        for view in home.drawer_items() {
                            if row(
                                ui,
                                width,
                                view.title(),
                                library_icon(view),
                                library == Some(&view.id),
                                "sidebar",
                            ) {
                                page = Some(Page::Library(Box::new(view.clone())));
                            }
                        }
                        page
                    },
                )
            });
        (modal.should_close() || modal.inner.is_some(), modal.inner)
    }
}

pub(super) fn library_id<'a>(
    destination: &'a Destination,
    history: &'a [(Destination, super::Page)],
) -> Option<&'a str> {
    std::iter::once(destination)
        .chain(history.iter().rev().map(|(destination, _)| destination))
        .take_while(|destination| {
            !matches!(destination, Destination::Home | Destination::Search { .. })
        })
        .find_map(|destination| match destination {
            Destination::Folder(view)
                if view.kind == crate::jellyfin::ItemKind::CollectionFolder =>
            {
                Some(view.id.as_str())
            }
            Destination::HomeList(Catalog::Library(view, _)) => Some(view.id.as_str()),
            _ => None,
        })
}

enum ShortcutIcon {
    Server(egui::TextureId),
    Material(char),
}

fn shortcut(
    ui: &mut egui::Ui,
    label: &str,
    name: &str,
    icon: ShortcutIcon,
    selected: bool,
    max_width: f32,
) -> bool {
    let brand = matches!(icon, ShortcutIcon::Server(_));
    let size = if brand { 15.0 } else { 14.0 };
    let inset = if brand { 40.0 } else { 34.0 };
    let text = egui::RichText::new(label).size(size);
    let text = if brand { text.strong() } else { text };
    let galley = egui::WidgetText::from(text.color(Color32::WHITE)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (max_width - inset - 8.0).max(6.0),
        egui::TextStyle::Body,
    );
    let width = inset + galley.size().x + 8.0;
    let (bounds, response) = ui.allocate_exact_size(egui::vec2(width, 40.0), egui::Sense::click());
    if selected || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            bounds,
            4,
            Color32::from_white_alpha(if selected { 32 } else { 16 }),
        );
    }
    let center = bounds.left_center();
    match icon {
        ShortcutIcon::Server(texture) => {
            paint_logo(ui, texture, center + egui::vec2(20.0, 0.0), 28.0)
        }
        ShortcutIcon::Material(glyph) => {
            paint_icon(ui, center + egui::vec2(17.0, 0.0), glyph, 20.0)
        }
    }
    let text_origin = center + egui::vec2(inset, -galley.size().y * 0.5);
    ui.painter().galley(text_origin, galley, Color32::WHITE);
    link(ui, response, name, "header")
}

fn row(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    icon: char,
    selected: bool,
    group: &str,
) -> bool {
    let (bounds, response) = ui.allocate_exact_size(egui::vec2(width, 46.5), egui::Sense::click());
    if selected || response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            bounds,
            0,
            if selected {
                Color32::from_rgb(45, 78, 90)
            } else {
                Color32::from_gray(73)
            },
        );
    }
    let center = bounds.left_center();
    paint_icon(ui, center + egui::vec2(26.0, 0.0), icon, 22.0);
    paint_label(
        ui,
        center + egui::vec2(52.0, 0.0),
        width - 64.0,
        label,
        15.0,
        Color32::WHITE,
    );
    link(ui, response, label, group)
}

fn paint_icon(ui: &egui::Ui, center: egui::Pos2, icon: char, size: f32) {
    let glyph = egui::WidgetText::from(material_glyph(icon, size).color(Color32::WHITE))
        .into_galley(ui, None, size, egui::TextStyle::Body);
    ui.painter()
        .galley(center - glyph.size() * 0.5, glyph, Color32::WHITE);
}

fn paint_logo(ui: &egui::Ui, logo: egui::TextureId, center: egui::Pos2, size: f32) {
    ui.painter().image(
        logo,
        egui::Rect::from_center_size(center, Vec2::splat(size)),
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

fn paint_label(
    ui: &egui::Ui,
    center: egui::Pos2,
    width: f32,
    label: &str,
    size: f32,
    color: Color32,
) {
    let text = egui::RichText::new(label).size(size).color(color);
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width.max(0.0),
        egui::TextStyle::Body,
    );
    ui.painter().galley(
        center - egui::vec2(0.0, galley.size().y * 0.5),
        galley,
        color,
    );
}

fn link(ui: &egui::Ui, response: egui::Response, label: &str, group: &str) -> bool {
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Link, ui.is_enabled(), label));
    flow_qa::control(response, label, "navigation", group)
        .on_hover_text(label)
        .clicked()
}

fn library_icon(view: &Item) -> char {
    match view.collection_type.as_deref() {
        Some("movies") => '\u{e02c}',
        Some("tvshows") => '\u{e333}',
        Some("music") => '\u{e405}',
        Some("homevideos" | "photos") => '\u{e410}',
        Some("livetv") => '\u{e639}',
        Some("trailers") => '\u{e8da}',
        Some("musicvideos") => '\u{e063}',
        Some("books" | "audiobooks") => '\u{e865}',
        Some("boxsets") => '\u{e04a}',
        Some("playlists") => '\u{e03c}',
        Some("channels") => '\u{e04b}',
        _ => '\u{e2c7}',
    }
}
