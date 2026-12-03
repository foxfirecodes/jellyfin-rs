use super::{
    flow_qa,
    icons::Icon,
    play_queue::{Action, Queue},
};
use eframe::egui::{
    self, Align, Button, Id, Layout, RichText, Sense, Ui, WidgetInfo, WidgetType, vec2,
};

const TITLE: &str = "Play queue";
const ROW_HEIGHT: f32 = 34.0;
const BUTTON_WIDTH: f32 = 34.0;

pub fn show(ctx: &egui::Context, queue: &Queue, opening: bool) -> (bool, Option<Action>) {
    let mut action = None;
    let modal = egui::Modal::new(Id::new("player-queue")).show(ctx, |ui| {
        let screen = ctx.screen_rect();
        let width = (screen.width() - 36.0).clamp(200.0, 510.0);
        ui.set_width(width);
        ui.horizontal(|ui| {
            ui.heading(TITLE);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, "Close", "Close queue").clicked() {
                    ui.close();
                }
            });
        });
        ui.horizontal(|ui| {
            let repeat = queue.repeat_label();
            if button(ui, repeat, repeat).clicked() {
                action = Some(Action::CycleRepeat);
            }
            let shuffle = queue.shuffle_label();
            if button(ui, shuffle, shuffle).clicked() {
                action = Some(Action::ToggleShuffle);
            }
        });
        ui.separator();

        let count = queue.entries().len();
        if count == 0 {
            ui.label("The queue is empty");
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("queue-entries")
            .auto_shrink([false, true])
            .max_height((screen.height() - 148.0).clamp(58.0, 460.0));
        if opening && let Some(index) = queue.entries().position(|(_, _, status)| status.is_some())
        {
            scroll = scroll
                .vertical_scroll_offset(index as f32 * (ROW_HEIGHT + ui.spacing().item_spacing.y));
        }
        scroll.show_rows(ui, ROW_HEIGHT, count, |ui, rows| {
            let title_width = (ui.available_width()
                - 3.0 * (BUTTON_WIDTH + ui.spacing().item_spacing.x))
                .max(64.0);
            for (index, (id, item, status)) in queue
                .entries()
                .enumerate()
                .skip(rows.start)
                .take(rows.len())
            {
                let title = item.playback_title();
                ui.push_id(id, |ui| {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(title_width, ROW_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.set_width(title_width);
                                if let Some(status) = status {
                                    let label = format!("{status} · {title}");
                                    let response = ui.add(
                                        egui::Label::new(RichText::new(&label).strong()).truncate(),
                                    );
                                    flow_qa::control(response, &label, "label", TITLE)
                                        .on_hover_text(label);
                                } else {
                                    let response = ui.add(
                                        egui::Label::new(&title).sense(Sense::click()).truncate(),
                                    );
                                    response.widget_info(|| {
                                        WidgetInfo::labeled(WidgetType::Button, true, &title)
                                    });
                                    if flow_qa::control(response, &title, "button", TITLE)
                                        .on_hover_text(&title)
                                        .clicked()
                                    {
                                        action = Some(Action::Jump(id));
                                        ui.close();
                                    }
                                }
                            },
                        );
                        for (glyph, label, enabled, edit) in [
                            (Icon::MoveUp, "Move up", index > 0, Action::MoveUp(id)),
                            (
                                Icon::MoveDown,
                                "Move down",
                                index + 1 < count,
                                Action::MoveDown(id),
                            ),
                            (Icon::Remove, "Remove", status.is_none(), Action::Remove(id)),
                        ] {
                            if matches!(glyph, Icon::Remove) && !enabled {
                                ui.allocate_space(vec2(BUTTON_WIDTH, ROW_HEIGHT));
                                continue;
                            }
                            let label = format!("{label} {title}");
                            if row_button(ui, glyph, &label, enabled).clicked() {
                                action = Some(edit);
                            }
                        }
                    });
                });
            }
        });
    });
    (modal.should_close(), action)
}

fn button(ui: &mut egui::Ui, text: &str, label: &str) -> egui::Response {
    flow_qa::control(ui.button(text), label, "button", TITLE)
}

fn row_button(ui: &mut Ui, glyph: Icon, label: &str, enabled: bool) -> egui::Response {
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            ui.add_sized(vec2(BUTTON_WIDTH, ROW_HEIGHT), Button::new(""))
        })
        .inner;
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    glyph.paint(
        ui.painter(),
        response.rect.center(),
        ui.style().interact(&response).fg_stroke.color,
    );
    flow_qa::control(response, label, "button", TITLE).on_hover_text(label)
}
