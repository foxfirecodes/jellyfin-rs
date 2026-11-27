use super::{LINUX_SCROLL_MULTIPLIER, scale_pixel_scroll};
use eframe::egui;

const START: f32 = 3000.0;
const PAGE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/qa/visual/scroll-calibration.html"
);

pub(crate) fn run() -> eframe::Result {
    eframe::run_native(
        "Jellyfin Scroll Calibration",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([520.0, 560.0]),
            ..Default::default()
        },
        Box::new(|_| {
            Ok(Box::new(Calibration {
                multiplier: LINUX_SCROLL_MULTIPLIER,
                position: START,
                reset: true,
                samples: Vec::new(),
            }))
        }),
    )
}

struct Calibration {
    multiplier: f32,
    position: f32,
    reset: bool,
    samples: Vec<f32>,
}

impl Calibration {
    fn summary(&self) -> String {
        let mut sorted = self.samples.clone();
        sorted.sort_by(f32::total_cmp);
        let middle = sorted.len() / 2;
        let median = if sorted.len().is_multiple_of(2) {
            (sorted[middle - 1] + sorted[middle]) / 2.0
        } else {
            sorted[middle]
        };
        let samples = self
            .samples
            .iter()
            .map(|distance| format!("{distance:.0}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "Jellyfin {:.1}× · median {median:.0} px · swipes {samples} px",
            self.multiplier
        )
    }
}

impl eframe::App for Calibration {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        scale_pixel_scroll(
            &mut input.events,
            ctx.options(|options| options.input_options.zoom_modifier),
            self.multiplier,
        );
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::TopBottomPanel::top("calibration-controls").show(ctx, |ui| {
            if ui.button("Open browser test").clicked() {
                let url =
                    reqwest::Url::from_file_path(PAGE).expect("an absolute calibration page path");
                ctx.open_url(egui::OpenUrl::new_tab(url.to_string()));
            }
            ui.label("Swipe over the ruler with two fingers. Save it after scrolling settles.");
            if ui
                .add(
                    egui::Slider::new(&mut self.multiplier, 0.5..=8.0)
                        .step_by(0.1)
                        .suffix("×")
                        .text("Sensitivity"),
                )
                .changed()
            {
                self.samples.clear();
                self.reset = true;
            }

            let distance = (self.position - START).abs();
            ui.horizontal(|ui| {
                ui.label(format!("{distance:.0} px"));
                if ui
                    .add_enabled(distance >= 1.0, egui::Button::new("Save swipe"))
                    .clicked()
                {
                    self.samples.push(distance);
                    self.reset = true;
                }
                if ui.button("Reset").clicked() {
                    self.samples.clear();
                    self.reset = true;
                }
            });
            if !self.samples.is_empty() {
                let summary = self.summary();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copy results").clicked() {
                        ctx.copy_text(summary.clone());
                    }
                    ui.label(summary);
                });
            }
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut area = egui::ScrollArea::vertical()
                .id_salt("calibration-ruler")
                .auto_shrink([false, false]);
            if std::mem::take(&mut self.reset) {
                self.position = START;
                area = area.vertical_scroll_offset(START);
            }
            let result = area.show_rows(ui, 100.0 - ui.spacing().item_spacing.y, 64, |ui, rows| {
                for row in rows {
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 100.0 - ui.spacing().item_spacing.y),
                        egui::Sense::hover(),
                    );
                    ui.painter().line_segment(
                        [rect.left_top(), rect.right_top()],
                        egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
                    );
                    ui.painter().text(
                        rect.left_top() + egui::vec2(8.0, 8.0),
                        egui::Align2::LEFT_TOP,
                        format!("{} px", row * 100),
                        egui::FontId::monospace(15.0),
                        ui.visuals().text_color(),
                    );
                }
            });
            if self.position != result.state.offset.y {
                self.position = result.state.offset.y;
                ctx.request_repaint();
            }
        });
    }
}
