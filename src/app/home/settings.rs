use super::{
    Client, HomeInfo, Item, Job, NextUpOptions, Preferences, Section, egui, error_label,
    primary_button,
};
use crate::jellyfin::home::library;

pub struct Editor {
    start: Preferences,
    draft: Preferences,
    views: Vec<Item>,
    grouping: Option<Job<Vec<Item>>>,
    groupable: Vec<Item>,
    grouping_error: Option<String>,
    next_up: NextUpOptions,
    saving: Option<Job<()>>,
    error: Option<String>,
}

pub enum Outcome {
    Open,
    Cancelled,
    Saved(NextUpOptions),
}

impl Editor {
    pub fn new(
        ctx: &egui::Context,
        client: &Client,
        info: &HomeInfo,
        next_up: NextUpOptions,
    ) -> Self {
        let client = client.clone();
        Self {
            start: info.preferences.clone(),
            draft: info.preferences.clone(),
            views: info.views.clone(),
            grouping: Some(Job::start(ctx, move || client.grouping_options())),
            groupable: vec![],
            grouping_error: None,
            next_up,
            saving: None,
            error: None,
        }
    }

    #[cfg(target_os = "android")]
    pub fn can_close(&self) -> bool {
        self.saving.is_none()
    }

    pub fn draw(&mut self, ctx: &egui::Context, client: &Client) -> Outcome {
        if let Some(result) = self.saving.as_ref().and_then(Job::take) {
            self.saving = None;
            match result {
                Ok(()) => return Outcome::Saved(self.next_up),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        if let Some(result) = self.grouping.as_ref().and_then(Job::take) {
            self.grouping = None;
            match result {
                Ok(items) => self.groupable = items,
                Err(error) => self.grouping_error = Some(format!("{error:#}")),
            }
        }
        let width = (ctx.screen_rect().width() - 36.0).clamp(240.0, 510.0);
        let height = (ctx.screen_rect().height() - 160.0).max(130.0);
        let modal = egui::Modal::new(egui::Id::new("home-settings")).show(ctx, |ui| {
            ui.set_width(width);
            ui.heading("Home Settings");
            ui.add_enabled_ui(self.saving.is_none(), |ui| {
                super::super::scroll::list(
                    ui,
                    egui::ScrollArea::vertical().max_height(height),
                    "home-settings",
                    |ui| {
                        ui.heading("Home Screen Sections");
                        egui::Grid::new("home-slots").show(ui, |ui| {
                            for (i, section) in self.draft.sections.iter_mut().enumerate() {
                                ui.label(format!("Section {}", i + 1));
                                egui::ComboBox::from_id_salt(i)
                                    .selected_text(section.label())
                                    .show_ui(ui, |ui| {
                                        for option in Section::CHOICES {
                                            ui.selectable_value(section, option, option.label());
                                        }
                                    });
                                ui.end_row();
                            }
                        });
                        ui.add_space(10.0);
                        ui.checkbox(
                            &mut self.draft.libraries.hide_played_in_latest,
                            "Hide watched content from Recently Added Media",
                        );
                        ui.checkbox(
                            &mut self.draft.episode_images,
                            "Use episode images in Next Up and Continue Watching",
                        );
                        ui.checkbox(&mut self.next_up.rewatching, "Enable Rewatching in Next Up");
                        ui.horizontal(|ui| {
                            ui.label("Max days in Next Up");
                            ui.add(egui::DragValue::new(&mut self.next_up.days).range(0..=36_500));
                        });
                        ui.add_space(10.0);
                        ui.heading("Library Order");
                        let mut move_view = None;
                        for (i, view) in self.views.iter().enumerate() {
                            ui.push_id(&view.id, |ui| {
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(i > 0, egui::Button::new("^"))
                                        .on_hover_text("Move up")
                                        .clicked()
                                    {
                                        move_view = Some((i, i - 1));
                                    }
                                    if ui
                                        .add_enabled(
                                            i + 1 < self.views.len(),
                                            egui::Button::new("v"),
                                        )
                                        .on_hover_text("Move down")
                                        .clicked()
                                    {
                                        move_view = Some((i, i + 1));
                                    }
                                    ui.label(&view.name);
                                });
                            });
                        }
                        if let Some((from, to)) = move_view {
                            self.views.swap(from, to);
                            self.draft.libraries.ordered_views =
                                self.views.iter().map(|view| view.id.clone()).collect();
                        }
                        ui.add_space(10.0);
                        if !self.groupable.is_empty()
                            || self.grouping.is_some()
                            || self.grouping_error.is_some()
                        {
                            ui.heading("Group libraries");
                            if self.grouping.is_some() {
                                ui.spinner();
                            }
                            if let Some(error) = &self.grouping_error {
                                error_label(ui, error);
                            }
                            for view in &self.groupable {
                                let grouped = &mut self.draft.libraries.grouped_folders;
                                let mut selected = grouped.contains(&view.id);
                                if ui.checkbox(&mut selected, &view.name).changed() {
                                    if selected {
                                        grouped.push(view.id.clone());
                                    } else {
                                        grouped.retain(|id| id != &view.id);
                                    }
                                }
                            }
                            ui.add_space(10.0);
                        }
                        ui.heading("Libraries");
                        for view in &self.views {
                            ui.push_id((&view.id, "visibility"), |ui| {
                                ui.strong(&view.name);
                                let choices = library::choices(view);
                                if !choices.is_empty() {
                                    let key = library::key(view);
                                    let current = self
                                        .draft
                                        .landing_screens
                                        .get(key)
                                        .map(String::as_str)
                                        .unwrap_or_default();
                                    let selected = choices
                                        .iter()
                                        .find(|choice| choice.key == current)
                                        .unwrap_or(&choices[0]);
                                    let mut picked = None;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label("Default screen");
                                        egui::ComboBox::from_id_salt("landing")
                                            .selected_text(selected.label)
                                            .show_ui(ui, |ui| {
                                                for choice in choices {
                                                    if ui
                                                        .selectable_label(
                                                            selected.key == choice.key,
                                                            choice.label,
                                                        )
                                                        .clicked()
                                                    {
                                                        picked = Some(choice.key);
                                                    }
                                                }
                                            });
                                    });
                                    if let Some(picked) = picked {
                                        self.draft
                                            .landing_screens
                                            .insert(key.to_owned(), picked.to_owned());
                                    }
                                }

                                if view.kind == crate::jellyfin::ItemKind::Channel
                                    || matches!(
                                        view.collection_type.as_deref(),
                                        Some("boxsets" | "playlists")
                                    )
                                {
                                    exclusion(
                                        ui,
                                        &mut self.draft.libraries.my_media_excludes,
                                        &view.id,
                                        "Show in My Media",
                                    );
                                }
                                if !matches!(
                                    view.collection_type.as_deref(),
                                    Some(
                                        "playlists" | "livetv" | "boxsets" | "channels" | "folders"
                                    )
                                ) {
                                    exclusion(
                                        ui,
                                        &mut self.draft.libraries.latest_items_excludes,
                                        &view.id,
                                        "Show in home screen sections",
                                    );
                                }
                            });
                        }
                    },
                );
            });
            if let Some(error) = &self.error {
                error_label(ui, error);
            }
            ui.horizontal(|ui| {
                if self.saving.is_some() {
                    ui.spinner();
                    ui.label("Saving…");
                    return false;
                }
                if primary_button(ui, "Save").clicked() {
                    let (client, start, draft) =
                        (client.clone(), self.start.clone(), self.draft.clone());
                    self.error = None;
                    self.saving = Some(Job::start(ctx, move || {
                        client.save_home_preferences(&start, &draft)
                    }));
                }
                ui.button("Cancel").clicked() && self.saving.is_none()
            })
            .inner
        });
        if self.saving.is_none() && (modal.inner || modal.should_close()) {
            Outcome::Cancelled
        } else {
            Outcome::Open
        }
    }
}

fn exclusion(ui: &mut egui::Ui, exclusions: &mut Vec<String>, id: &str, label: &str) {
    let mut visible = !exclusions.iter().any(|excluded| excluded == id);
    if ui.checkbox(&mut visible, label).changed() {
        if visible {
            exclusions.retain(|excluded| excluded != id);
        } else {
            exclusions.push(id.to_owned());
        }
    }
}
