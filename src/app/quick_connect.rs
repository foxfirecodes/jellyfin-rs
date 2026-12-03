use super::App;
#[cfg(not(target_os = "android"))]
use super::flow_qa;
use crate::{
    jellyfin::{
        Client,
        quick_connect::{Poll, Request},
    },
    job::Job,
};
use anyhow::{Result, bail};
use eframe::egui;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const CODE_LIFETIME: Duration = Duration::from_secs(10 * 60);

pub(super) enum SignIn {
    Starting(Job<Request>),
    Waiting {
        request: Box<Request>,
        expires: Instant,
        check_at: Instant,
        check: Option<Job<Poll>>,
        reconnecting: bool,
    },
}

enum Progress {
    Unchanged,
    Updated,
    Approved(Box<Request>),
}

impl SignIn {
    fn display(&self) -> (&str, &str) {
        match self {
            Self::Starting(_) => ("Requesting a code…", ""),
            Self::Waiting {
                request,
                reconnecting,
                ..
            } => (
                if *reconnecting {
                    "Reconnecting to Jellyfin…"
                } else {
                    "Enter this code in Quick Connect on a signed-in Jellyfin client."
                },
                &request.code,
            ),
        }
    }

    fn tick(&mut self, ctx: &egui::Context) -> Result<Progress> {
        let now = Instant::now();
        let (request, expires, check_at, check, reconnecting) = match self {
            Self::Starting(job) => {
                if let Some(result) = job.take() {
                    *self = Self::Waiting {
                        request: Box::new(result?),
                        expires: now + CODE_LIFETIME,
                        check_at: now,
                        check: None,
                        reconnecting: false,
                    };
                    ctx.request_repaint();
                    return Ok(Progress::Updated);
                }
                return Ok(Progress::Unchanged);
            }
            Self::Waiting {
                request,
                expires,
                check_at,
                check,
                reconnecting,
            } => (request, *expires, check_at, check, reconnecting),
        };
        if now >= expires {
            bail!("This Quick Connect code has expired");
        }
        ctx.request_repaint_after(expires - now);
        if let Some(job) = check {
            if let Some(result) = job.take() {
                *check = None;
                *check_at = now + POLL_INTERVAL;
                ctx.request_repaint_after(POLL_INTERVAL);
                let result = result?;
                if matches!(result, Poll::Approved) {
                    return Ok(Progress::Approved(request.clone()));
                }
                let changed = *reconnecting != matches!(result, Poll::Reconnecting);
                *reconnecting = matches!(result, Poll::Reconnecting);
                if changed {
                    return Ok(Progress::Updated);
                }
            }
        } else if now >= *check_at {
            let request = request.clone();
            *check = Some(Job::start(ctx, move || request.poll()));
        } else {
            ctx.request_repaint_after(*check_at - now);
        }
        Ok(Progress::Unchanged)
    }
}

impl App {
    pub(super) fn start_quick_connect(&mut self, ctx: &egui::Context, server: String) {
        if self.sign_in.is_some() || self.quick_connect.is_some() || self.revoking.is_some() {
            return;
        }
        self.message = None;
        let device = self.settings.device_id;
        self.quick_connect = Some(SignIn::Starting(Job::start(ctx, move || {
            Request::start(&server, device)
        })));
        #[cfg(target_os = "android")]
        self.show_quick_connect();
    }

    pub(super) fn poll_quick_connect(&mut self, ctx: &egui::Context) {
        let Some(request) = &mut self.quick_connect else {
            return;
        };
        match request.tick(ctx) {
            Ok(Progress::Unchanged) => {}
            Ok(Progress::Updated) => {
                #[cfg(target_os = "android")]
                self.show_quick_connect();
            }
            Ok(Progress::Approved(request)) => {
                self.close_quick_connect();
                self.begin_sign_in(ctx, move || request.redeem());
            }
            Err(error) => {
                self.close_quick_connect();
                self.message = Some(format!("{error:#}"));
            }
        }
    }

    pub(super) fn close_quick_connect(&mut self) {
        self.quick_connect = None;
        #[cfg(target_os = "android")]
        self.host.dismiss_quick_connect();
    }

    #[cfg(target_os = "android")]
    fn show_quick_connect(&mut self) {
        if let Some(request) = &self.quick_connect {
            let (message, code) = request.display();
            if let Err(error) = self.host.show_quick_connect(message, code) {
                self.close_quick_connect();
                self.message = Some(error.to_string());
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    pub(super) fn draw_quick_connect(&mut self, ctx: &egui::Context) {
        let Some(request) = &self.quick_connect else {
            return;
        };
        let (message, code) = request.display();
        let modal = egui::Modal::new(egui::Id::new("quick-connect-request")).show(ctx, |ui| {
            ui.set_width(330.0);
            ui.heading("Quick Connect");
            ui.label(message);
            if code.is_empty() {
                ui.spinner();
            } else {
                flow_qa::control(ui.heading(code), code, "text", "quick-connect");
            }
            flow_qa::button(ui, "Cancel").clicked()
        });
        if modal.inner || modal.should_close() {
            self.close_quick_connect();
        }
    }
}

pub(super) fn approve(ctx: &egui::Context, client: &Client, code: String) -> Job<()> {
    let client = client.clone();
    Job::start(ctx, move || client.approve_quick_connect(&code))
}

#[cfg(not(target_os = "android"))]
#[derive(Default)]
pub(super) struct Approval {
    code: String,
    job: Option<Job<()>>,
    result: Option<Result<()>>,
}

#[cfg(not(target_os = "android"))]
impl Approval {
    pub(super) fn draw(&mut self, ctx: &egui::Context, client: &Client) -> bool {
        if let Some(result) = self.job.as_ref().and_then(Job::take) {
            self.job = None;
            self.result = Some(result);
        }
        let modal = egui::Modal::new(egui::Id::new("quick-connect-approval")).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.heading("Quick Connect");
            if matches!(self.result, Some(Ok(()))) {
                flow_qa::control(
                    ui.label("Device approved"),
                    "Device approved",
                    "text",
                    "quick-connect",
                );
                return flow_qa::button(ui, "Done").clicked();
            }
            ui.label("Enter the code shown on the device you want to sign in.");
            let busy = self.job.is_some();
            let submit = ui
                .add_enabled_ui(!busy, |ui| {
                    let field = flow_qa::control(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.code).hint_text("Six-digit code"),
                        ),
                        "Quick Connect code",
                        "textbox",
                        "quick-connect",
                    );
                    flow_qa::button(ui, "Authorize").clicked()
                        || (field.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                })
                .inner;
            if submit {
                self.result = None;
                self.job = Some(approve(ctx, client, self.code.clone()));
            }
            if self.job.is_some() {
                ui.spinner();
            }
            if let Some(Err(error)) = &self.result {
                ui.colored_label(egui::Color32::LIGHT_RED, format!("{error:#}"));
            }
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                flow_qa::button(ui, "Cancel").clicked()
            })
            .inner
        });
        self.job.is_none() && (modal.inner || modal.should_close())
    }
}
