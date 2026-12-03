use crate::jellyfin::timeline::Chapter;
use eframe::egui::{self, Color32, Painter, Response, Stroke, pos2};
use std::ops::RangeInclusive;

pub(super) fn menu(
    button: &Response,
    chapters: &[Chapter],
    position: i64,
    seek: impl Fn(i64),
) -> bool {
    let current = chapters
        .partition_point(|chapter| chapter.millis <= position)
        .checked_sub(1);
    let menu = egui::Popup::menu(button);
    let open = menu.is_open();
    menu.show(|ui| {
        egui::ScrollArea::vertical()
            .max_height(350.0)
            .show(ui, |ui| {
                for (index, chapter) in chapters.iter().enumerate() {
                    let label = format!("{}   {}", super::timestamp(chapter.millis), chapter.name);
                    let option = ui.selectable_label(current == Some(index), label);
                    if super::flow_qa::control(option, &chapter.name, "option", "Chapters")
                        .clicked()
                    {
                        seek(chapter.millis);
                        ui.close();
                    }
                }
            });
    });
    open
}

pub(super) fn markers(
    painter: &Painter,
    track: RangeInclusive<f32>,
    y: f32,
    duration: i64,
    chapters: &[Chapter],
) {
    for chapter in chapters
        .iter()
        .filter(|chapter| (1..duration).contains(&chapter.millis))
    {
        let x = egui::lerp(track.clone(), chapter.millis as f32 / duration as f32);
        painter.line_segment(
            [pos2(x, y - 4.0), pos2(x, y + 4.0)],
            Stroke::new(1.5_f32, Color32::WHITE),
        );
    }
}
