use super::{Client, Item, Job, egui, error_label};
use crate::app::flow_qa;
use crate::jellyfin::home::lists::ListKind;

pub struct ListEditor {
    kind: ListKind,
    ids: Vec<String>,
    lists: Option<Job<Vec<Item>>>,
    choices: Vec<Item>,
    selected: Option<usize>,
    name: String,
    option: bool,
    saving: Option<Job<Option<Item>>>,
    error: Option<String>,
}

pub enum Outcome {
    Open,
    Closed,
    Added(Option<Box<Item>>),
}

impl ListEditor {
    pub fn new(ctx: &egui::Context, client: &Client, kind: ListKind, items: Vec<Item>) -> Self {
        let lists = (!items.is_empty()).then(|| Self::load(ctx, client, kind));
        Self {
            kind,
            ids: items.into_iter().map(|item| item.id).collect(),
            lists,
            choices: vec![],
            selected: None,
            name: String::new(),
            option: false,
            saving: None,
            error: None,
        }
    }

    fn load(ctx: &egui::Context, client: &Client, kind: ListKind) -> Job<Vec<Item>> {
        let client = client.clone();
        Job::start(ctx, move || client.editable_lists(kind))
    }

    #[cfg(target_os = "android")]
    pub fn can_close(&self) -> bool {
        self.saving.is_none()
    }

    pub fn draw(&mut self, ctx: &egui::Context, client: &Client) -> Outcome {
        if let Some(result) = self.saving.as_ref().and_then(Job::take) {
            self.saving = None;
            match result {
                Ok(item) => return Outcome::Added(item.map(Box::new)),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        if let Some(result) = self.lists.as_ref().and_then(Job::take) {
            self.lists = None;
            match result {
                Ok(lists) => self.choices = lists,
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        let modal = egui::Modal::new(egui::Id::new("add-to-list")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 40.0).clamp(200.0, 385.0));
            ui.heading(if self.ids.is_empty() {
                self.kind.create_label()
            } else {
                self.kind.label()
            });
            if self.saving.is_some() {
                ui.spinner();
                return false;
            }
            if self.lists.is_some() {
                ui.spinner();
            } else {
                if !self.ids.is_empty() {
                    let picker = egui::ComboBox::from_id_salt("list")
                        .width(ui.available_width())
                        .selected_text(self.selected.map_or("New", |i| &self.choices[i].name))
                        .show_ui(ui, |ui| {
                            flow_qa::control(
                                ui.selectable_value(&mut self.selected, None, "New"),
                                "New",
                                "option",
                                "Add to list",
                            );
                            for (i, item) in self.choices.iter().enumerate() {
                                flow_qa::control(
                                    ui.selectable_value(&mut self.selected, Some(i), &item.name),
                                    &item.name,
                                    "option",
                                    "Add to list",
                                );
                            }
                        });
                    flow_qa::control(picker.response, "List", "button", "Add to list");
                }
                if self.selected.is_none() {
                    flow_qa::control(
                        ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("Name")),
                        "Name",
                        "text",
                        "Add to list",
                    );
                    ui.checkbox(
                        &mut self.option,
                        match self.kind {
                            ListKind::Playlist => "Public playlist",
                            ListKind::Collection => "Search for internet metadata",
                        },
                    );
                }
            }
            if let Some(error) = &self.error {
                error_label(ui, error);
                if ui.button("Reload lists").clicked() {
                    self.lists = Some(Self::load(ctx, client, self.kind));
                    self.error = None;
                    self.selected = None;
                }
            }
            ui.horizontal(|ui| {
                if flow_qa::control(
                    ui.add_enabled(
                        self.lists.is_none()
                            && (self.selected.is_some() || !self.name.trim().is_empty()),
                        egui::Button::new("Save").fill(egui::Color32::from_rgb(37, 88, 145)),
                    ),
                    "Save",
                    "button",
                    "Add to list",
                )
                .clicked()
                {
                    let client = client.clone();
                    let kind = self.kind;
                    let ids = self.ids.clone();
                    let existing = self.selected.map(|i| self.choices[i].id.clone());
                    let name = self.name.trim().to_owned();
                    let option = self.option;
                    self.error = None;
                    self.saving = Some(Job::start(ctx, move || {
                        if let Some(id) = existing {
                            client.add_to_list(kind, &id, &ids)?;
                            Ok(None)
                        } else {
                            let id = client.create_list(kind, &name, option, &ids)?;
                            Ok(client.item_details(&id).ok())
                        }
                    }));
                }
                ui.button("Cancel").clicked()
            })
            .inner
        });
        if self.saving.is_none() && (modal.inner || modal.should_close()) {
            Outcome::Closed
        } else {
            Outcome::Open
        }
    }
}
