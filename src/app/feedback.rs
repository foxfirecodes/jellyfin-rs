use super::{error_label, flow_qa};
use crate::{
    control::{self, Kind, Project, Report},
    job::Job,
};
use eframe::egui;
use reqwest::Url;
use uuid::Uuid;

pub(super) struct Dialog {
    address: String,
    pub error: Option<String>,
    view: View,
    report: Report,
    sending: Option<Job<u64>>,
}

#[derive(Clone, Copy)]
enum View {
    Menu,
    Report,
    Sent(u64),
}

pub(super) enum Action {
    Remember(Url),
    Open(Url),
    Close,
}

impl Dialog {
    pub fn new(address: String, screen: &str) -> Self {
        Self {
            address,
            error: None,
            view: View::Menu,
            report: Report {
                submission: Uuid::new_v4(),
                kind: Kind::Bug,
                project: Project::Desktop,
                title: String::new(),
                description: String::new(),
                client_build: env!("CARGO_PKG_VERSION").into(),
                device: std::env::consts::OS.into(),
                screen: screen.into(),
                screenshot: None,
                trace: None,
            },
            sending: None,
        }
    }

    pub fn draw(&mut self, ctx: &egui::Context) -> Option<Action> {
        if let Some(result) = self.sending.as_ref().and_then(Job::take) {
            self.sending = None;
            match result {
                Ok(id) => self.view = View::Sent(id),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        let modal = egui::Modal::new(egui::Id::new("feedback")).show(ctx, |ui| {
            ui.set_width(ui.ctx().screen_rect().width().min(435.0) - 30.0);
            let action = match self.view {
                View::Menu => self.menu(ui),
                View::Report => {
                    self.form(ui);
                    None
                }
                View::Sent(id) => {
                    ui.heading(format!("Report #{id} sent"));
                    if flow_qa::button(ui, "Open ticket").clicked() {
                        control::origin(&self.address)
                            .and_then(|origin| Ok(origin.join(&format!("tickets/{id}"))?))
                            .map(Action::Open)
                            .map_err(|error| self.error = Some(error.to_string()))
                            .ok()
                    } else {
                        None
                    }
                }
            };
            if let Some(error) = &self.error {
                error_label(ui, error);
            }
            if self.sending.is_some() {
                ui.spinner();
                ui.label("Sending…");
            } else if flow_qa::button(ui, "Close").clicked() {
                return Some(Action::Close);
            }
            action
        });
        let close = self.sending.is_none() && modal.should_close();
        modal.inner.or(close.then_some(Action::Close))
    }

    fn menu(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        ui.heading("Feedback");
        ui.label("Control server");
        let field = ui.text_edit_singleline(&mut self.address);
        flow_qa::control(field, "Control server", "textbox", "feedback");
        ui.horizontal_wrapped(|ui| {
            let report = flow_qa::button(ui, "Report a problem").clicked();
            let tickets = flow_qa::button(ui, "View tickets").clicked();
            if !report && !tickets {
                return None;
            }
            let origin = match control::origin(&self.address) {
                Ok(origin) => origin,
                Err(error) => {
                    self.error = Some(error.to_string());
                    return None;
                }
            };
            self.error = None;
            if report {
                self.view = View::Report;
                Some(Action::Remember(origin))
            } else {
                Some(Action::Open(origin))
            }
        })
        .inner
    }

    fn form(&mut self, ui: &mut egui::Ui) {
        ui.heading("Report a problem");
        ui.add_enabled_ui(self.sending.is_none(), |ui| {
            ui.horizontal(|ui| {
                ui.label("Project");
                for (project, label) in [(Project::Desktop, "Desktop"), (Project::Server, "Server")]
                {
                    let option = ui.radio_value(&mut self.report.project, project, label);
                    flow_qa::control(option, label, "radio", "Report project");
                }
            });
            let choices = [
                (Kind::Bug, "Bug"),
                (Kind::Parity, "Parity gap"),
                (Kind::Request, "Feature request"),
            ];
            let kind = match self.report.kind {
                Kind::Bug => "Bug",
                Kind::Parity => "Parity gap",
                Kind::Request => "Feature request",
            };
            egui::ComboBox::from_label("Type")
                .selected_text(kind)
                .show_ui(ui, |ui| {
                    for (kind, label) in choices {
                        ui.selectable_value(&mut self.report.kind, kind, label);
                    }
                });
            ui.label("Title");
            let title = ui.add(egui::TextEdit::singleline(&mut self.report.title).char_limit(140));
            flow_qa::control(title, "Title", "textbox", "feedback");
            ui.label("Description");
            let description = ui.add(
                egui::TextEdit::multiline(&mut self.report.description)
                    .char_limit(8000)
                    .desired_rows(4),
            );
            flow_qa::control(description, "Description", "textbox", "feedback");
            if flow_qa::button(ui, "Send report").clicked() {
                match control::origin(&self.address) {
                    Ok(origin) => {
                        self.error = None;
                        let report = self.report.clone();
                        self.sending = Some(Job::start(ui.ctx(), move || {
                            control::send_report(&origin, report)
                        }));
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
    }
}
