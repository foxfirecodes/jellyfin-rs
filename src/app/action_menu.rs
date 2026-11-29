use super::flow_qa;
use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Rect, RichText, Vec2};

const MATERIAL_ICONS: &str = "Material Icons";

pub enum Icon {
    Play = 0xe037,
    Queue = 0xe03b,
    Shuffle = 0xe043,
    Mix = 0xe87a,
    Select = 0xe9b7,
    Favorite = 0xe87d,
    Unfavorite = 0xe87e,
    Mark = 0xe5ca,
    Clear = 0xe15c,
    Info = 0xe88e,
    More = 0xe5d4,
    Refresh = 0xe5d5,
    Download = 0xe2c4,
    Copy = 0xe14d,
    Edit = 0xe3c9,
    Delete = 0xe872,
}

pub fn glyph(icon: Icon, size: f32) -> RichText {
    material_glyph(char::from_u32(icon as u32).unwrap(), size)
}

pub(super) fn material_glyph(glyph: char, size: f32) -> RichText {
    RichText::new(glyph.to_string())
        .family(FontFamily::Name(MATERIAL_ICONS.into()))
        .size(size)
}

pub fn install_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        MATERIAL_ICONS.into(),
        egui::FontData::from_static(include_bytes!(
            "../../assets/material-icons/MaterialIcons-Regular.ttf"
        ))
        .into(),
    );
    fonts.families.insert(
        FontFamily::Name(MATERIAL_ICONS.into()),
        vec![MATERIAL_ICONS.into()],
    );
    ctx.set_fonts(fonts);
}

pub fn show<R>(
    popup: egui::Popup<'_>,
    ui: &egui::Ui,
    rows: impl FnOnce(&mut egui::Ui) -> Option<R>,
) -> Option<R> {
    let height = ui.ctx().screen_rect().height() * 0.83;
    let width = (ui.ctx().screen_rect().width() * 0.90).min(306.0);
    let frame = egui::Frame::popup(ui.style())
        .fill(Color32::from_gray(17))
        .stroke(egui::Stroke::NONE)
        .corner_radius(2)
        .inner_margin(egui::Margin::symmetric(0, 6));
    if popup.is_open() {
        ui.ctx()
            .layer_painter(egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new("action-menu-shade"),
            ))
            .rect_filled(ui.ctx().screen_rect(), 0, Color32::from_black_alpha(120));
    }
    let popup = if cfg!(target_os = "android") {
        popup
            .at_position(ui.ctx().screen_rect().center())
            .align(egui::RectAlign::from_align2(Align2::CENTER_CENTER))
            .align_alternatives(&[])
    } else {
        popup
    };
    popup
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(frame)
        .width(width)
        .show(|ui| {
            ui.set_width(width);
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing.y = 0.0;
            let action = super::scroll::list(
                ui,
                egui::ScrollArea::vertical().max_height(height),
                "action-menu",
                rows,
            );
            if action.is_some() {
                ui.close();
            }
            action
        })
        .and_then(|response| response.inner)
}

pub fn row(ui: &mut egui::Ui, icon: Icon, label: &str) -> bool {
    let height = if cfg!(target_os = "android") {
        46.0
    } else {
        37.0
    };
    let (bounds, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::click(),
    );
    let text = Color32::from_gray(186);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(bounds, 0, Color32::from_gray(43));
    }
    let glyph = char::from_u32(icon as u32).expect("Material Icons code point");
    ui.painter().text(
        bounds.left_center() + Vec2::new(28.0, 0.0),
        Align2::CENTER_CENTER,
        glyph,
        FontId::new(24.0, FontFamily::Name(MATERIAL_ICONS.into())),
        text,
    );
    let start = bounds.left_top() + Vec2::new(65.0, 0.0);
    let text_bounds = Rect::from_min_max(start, bounds.right_bottom() - Vec2::new(12.0, 0.0));
    let galley = egui::WidgetText::from(RichText::new(label).size(16.0).color(text)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        text_bounds.width(),
        egui::TextStyle::Body,
    );
    let pos = text_bounds.left_center() - Vec2::new(0.0, galley.size().y * 0.5);
    ui.painter().galley(pos, galley, text);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    flow_qa::control(response, label, "button", "").clicked()
}
