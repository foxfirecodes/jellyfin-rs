use super::{assets::Preview, flow_qa};
use crate::{
    jellyfin::{
        Client, Item,
        identify::{ExternalId, SearchMatch},
    },
    job::Job,
};
use anyhow::Error;
use eframe::egui;

pub(super) struct Identify {
    name: String,
    year: String,
    provider_id: String,
    provider: usize,
    providers: Vec<ExternalId>,
    state: State,
    error: Option<Error>,
}

enum State {
    Loading(Job<Vec<ExternalId>>),
    Form,
    Searching(Job<Vec<SearchMatch>>),
    Results(Vec<Candidate>),
    Confirm {
        rows: Vec<Candidate>,
        index: usize,
        replace_images: bool,
    },
    Applying(Job<()>, Vec<Candidate>, usize, bool),
    Applied,
}

struct Candidate {
    choice: SearchMatch,
    preview: Preview,
}

impl Candidate {
    fn draw(&mut self, ui: &mut egui::Ui, client: &Client) {
        ui.horizontal(|ui| {
            if let Some(url) = &self.choice.image_url {
                let client = client.clone();
                let url = url.clone();
                self.preview
                    .draw(ui, move || client.remote_image_preview(&url));
            }
            ui.vertical(|ui| {
                ui.label(egui::RichText::new(self.choice.label()).strong());
                ui.horizontal_wrapped(|ui| {
                    if let Some(year) = self.choice.production_year {
                        ui.weak(year.to_string());
                    }
                    if let Some(provider) = &self.choice.search_provider_name {
                        ui.weak(provider);
                    } else {
                        ui.weak(
                            self.choice
                                .provider_ids
                                .keys()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", "),
                        );
                    }
                });
            });
        });
    }
}

impl Identify {
    pub(super) fn new(ctx: &egui::Context, client: &Client, item: &Item) -> Self {
        let id = item.id.clone();
        let client = client.clone();
        Self {
            name: String::new(),
            year: String::new(),
            provider_id: String::new(),
            provider: 0,
            providers: Vec::new(),
            state: State::Loading(Job::start(ctx, move || client.identification_ids(&id))),
            error: None,
        }
    }

    pub(super) fn applying(&self) -> bool {
        matches!(self.state, State::Applying(..))
    }

    pub(super) fn draw(&mut self, ui: &mut egui::Ui, client: &Client, item: &Item) -> bool {
        let mut updated = false;
        // Both the candidate list and any late result belong to this item dialog.
        match &self.state {
            State::Loading(job) if let Some(result) = job.take() => {
                match result {
                    Ok(providers) => self.providers = providers,
                    Err(error) => self.error = Some(error),
                }
                self.state = State::Form;
            }
            State::Searching(job) if let Some(result) = job.take() => {
                self.state = match result {
                    Ok(choices) => State::Results(
                        choices
                            .into_iter()
                            .map(|choice| Candidate {
                                choice,
                                preview: Preview::Idle,
                            })
                            .collect(),
                    ),
                    Err(error) => {
                        self.error = Some(error);
                        State::Form
                    }
                };
            }
            State::Applying(job, ..) if let Some(result) = job.take() => {
                if let Err(error) = result {
                    self.error = Some(error);
                    if let State::Applying(_, rows, index, replace) =
                        std::mem::replace(&mut self.state, State::Form)
                    {
                        self.state = State::Results(rows);
                        self.confirm(index, replace);
                    }
                } else {
                    self.state = State::Applied;
                    updated = true;
                }
            }
            _ => {}
        }
        if let Some(error) = &self.error {
            super::super::error_label(ui, &format!("{error:#}"));
        }
        match &mut self.state {
            State::Loading(_) | State::Searching(_) | State::Applying(..) => {
                ui.spinner();
            }
            State::Applied => {
                ui.label("Match applied.");
            }
            State::Form => self.draw_form(ui, client, item),
            State::Results(rows) => {
                if flow_qa::button(ui, "Back to search").clicked() {
                    self.state = State::Form;
                    self.error = None;
                    return updated;
                }
                if rows.is_empty() {
                    ui.label("No matches found.");
                }
                let height = (ui.ctx().screen_rect().height() * 0.47).min(330.0);
                let selected = egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        rows.iter_mut().enumerate().find_map(|(index, candidate)| {
                            ui.separator();
                            candidate.draw(ui, client);
                            let response = ui.add_enabled(
                                !candidate.choice.provider_ids.is_empty(),
                                egui::Button::new("Select"),
                            );
                            flow_qa::control(
                                response,
                                &format!("Select {}", candidate.choice.label()),
                                "button",
                                "Identify results",
                            )
                            .clicked()
                            .then_some(index)
                        })
                    })
                    .inner;
                if let Some(index) = selected {
                    self.error = None;
                    self.confirm(index, true);
                }
            }
            State::Confirm {
                rows,
                index,
                replace_images,
            } => {
                let candidate = &mut rows[*index];
                candidate.draw(ui, client);
                if let Some(overview) = &candidate.choice.overview {
                    egui::ScrollArea::vertical()
                        .max_height(110.0)
                        .show(ui, |ui| ui.label(overview));
                }
                ui.checkbox(replace_images, "Replace existing images");
                if flow_qa::button(ui, "Apply match").clicked() {
                    let client = client.clone();
                    let id = item.id.clone();
                    let replace = *replace_images;
                    let index = *index;
                    let choice = candidate.choice.clone();
                    let State::Confirm { rows, .. } =
                        std::mem::replace(&mut self.state, State::Form)
                    else {
                        unreachable!()
                    };
                    self.error = None;
                    self.state = State::Applying(
                        Job::start(ui.ctx(), move || {
                            client.apply_identification(&id, &choice, replace)
                        }),
                        rows,
                        index,
                        replace,
                    );
                } else if flow_qa::button(ui, "Back to results").clicked() {
                    let State::Confirm { rows, .. } =
                        std::mem::replace(&mut self.state, State::Form)
                    else {
                        unreachable!()
                    };
                    self.state = State::Results(rows);
                    self.error = None;
                }
            }
        }
        updated
    }

    fn confirm(&mut self, index: usize, replace_images: bool) {
        if let State::Results(rows) = std::mem::replace(&mut self.state, State::Form) {
            if index < rows.len() {
                self.state = State::Confirm {
                    rows,
                    index,
                    replace_images,
                };
            } else {
                self.state = State::Results(rows);
            }
        }
    }

    fn draw_form(&mut self, ui: &mut egui::Ui, client: &Client, item: &Item) {
        ui.label("Name");
        flow_qa::control(
            ui.text_edit_singleline(&mut self.name),
            "Name",
            "text",
            "Identify",
        );
        ui.label("Year");
        flow_qa::control(
            ui.add(egui::TextEdit::singleline(&mut self.year).desired_width(90.0)),
            "Year",
            "text",
            "Identify",
        );
        if let Some(provider) = self.providers.get(self.provider) {
            egui::ComboBox::from_id_salt("identify-provider")
                .selected_text(&provider.name)
                .show_ui(ui, |ui| {
                    for (index, provider) in self.providers.iter().enumerate() {
                        ui.selectable_value(&mut self.provider, index, &provider.name);
                    }
                });
            ui.label("Provider ID (optional)");
            flow_qa::control(
                ui.text_edit_singleline(&mut self.provider_id),
                "Provider ID",
                "text",
                "Identify",
            );
        }
        let enabled = !self.name.trim().is_empty()
            || (!self.providers.is_empty() && !self.provider_id.trim().is_empty());
        let search = ui.add_enabled(enabled, egui::Button::new("Search"));
        if flow_qa::control(search, "Search", "button", "Identify").clicked() {
            let year = if self.year.trim().is_empty() {
                None
            } else if let Ok(year) = self.year.trim().parse::<u16>() {
                Some(year)
            } else {
                self.error = Some(anyhow::anyhow!("Enter a valid year"));
                return;
            };
            let client = client.clone();
            let id = item.id.clone();
            let kind = item.kind;
            let name = self.name.trim().to_owned();
            let external = self
                .providers
                .get(self.provider)
                .filter(|_| !self.provider_id.trim().is_empty())
                .map(|provider| (provider.key.clone(), self.provider_id.trim().to_owned()));
            self.error = None;
            self.state = State::Searching(Job::start(ui.ctx(), move || {
                client.find_identification(
                    &id,
                    kind,
                    &name,
                    year,
                    external
                        .as_ref()
                        .map(|(key, value)| (key.as_str(), value.as_str())),
                )
            }));
        }
    }
}
