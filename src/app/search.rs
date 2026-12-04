use super::{Session, flow_qa};
use crate::{
    jellyfin::{
        Client,
        search::{SearchHint, SearchType},
    },
    job::Job,
};
use eframe::egui;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Draft {
    query: String,
    revision: u64,
    due: Option<Instant>,
    pending: Option<(u64, Job<Vec<SearchHint>>)>,
    hints: Vec<SearchHint>,
}

pub(super) enum Action {
    Submit(String),
    Open(crate::jellyfin::Item),
}

impl Draft {
    pub(super) fn close(&mut self) {
        if !self.query.is_empty() {
            self.restart("");
        }
    }

    #[cfg(not(target_os = "android"))]
    fn set_query(&mut self, query: &str) {
        if query == self.query {
            return;
        }
        self.restart(query);
    }

    fn restart(&mut self, query: &str) {
        self.query = query.to_owned();
        self.revision += 1;
        self.hints.clear();
        self.due = (!query.trim().is_empty()).then(|| Instant::now() + Duration::from_millis(180));
    }

    fn collect(&mut self) -> bool {
        let Some((revision, result)) = self
            .pending
            .as_ref()
            .and_then(|(revision, job)| job.take().map(|result| (*revision, result)))
        else {
            return false;
        };
        self.pending = None;
        if revision != self.revision {
            return false;
        }
        self.hints = result.unwrap_or_default();
        true
    }

    fn poll(&mut self, ctx: &egui::Context, client: &Client) -> bool {
        let changed = self.collect();
        if self.pending.is_none()
            && let Some(due) = self.due
        {
            let delay = due.saturating_duration_since(Instant::now());
            if delay.is_zero() {
                self.due = None;
                let client = client.clone();
                let query = self.query.trim().to_owned();
                self.pending = Some((
                    self.revision,
                    Job::start(ctx, move || client.search_hints(&query)),
                ));
            } else {
                ctx.request_repaint_after(delay);
            }
        }
        changed
    }

    #[cfg(not(target_os = "android"))]
    pub(super) fn popup(
        &mut self,
        ui: &egui::Ui,
        button: &egui::Response,
        client: &Client,
        term: &mut String,
    ) -> Option<Action> {
        let mut action = None;
        let shown = egui::Popup::menu(button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let field = flow_qa::control(
                    ui.add(
                        egui::TextEdit::singleline(term)
                            .desired_width(230.0)
                            .char_limit(256)
                            .hint_text("Search library"),
                    ),
                    "Search term",
                    "text",
                    "Search",
                );
                if button.clicked() {
                    field.request_focus();
                }
                self.set_query(term);
                self.poll(ui.ctx(), client);
                for hint in &self.hints {
                    let label = format!("{} · {}", hint.item.name, hint.context());
                    if flow_qa::control(ui.button(label), &hint.item.name, "button", "Search hints")
                        .clicked()
                    {
                        action = Some(Action::Open(hint.item.clone()));
                    }
                }
                if flow_qa::control(ui.button("Search"), "Search", "button", "Search").clicked()
                    || (field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                {
                    action = Some(Action::Submit(term.clone()));
                }
                if action.is_some() {
                    ui.close();
                }
            });
        if shown.is_none() || action.is_some() || !egui::Popup::is_any_open(ui.ctx()) {
            self.close();
        }
        action
    }
}

pub(super) fn types(ui: &mut egui::Ui, kind: &mut SearchType) -> bool {
    let previous = *kind;
    ui.horizontal_wrapped(|ui| {
        for (value, label) in SearchType::CHOICES {
            if flow_qa::control(
                ui.selectable_label(*kind == value, label),
                label,
                "button",
                "Search type",
            )
            .clicked()
            {
                *kind = value;
            }
        }
    });
    *kind != previous
}

impl Session {
    #[cfg(target_os = "android")]
    pub(super) fn open_android_search(
        &mut self,
        host: &crate::platform::Host,
    ) -> anyhow::Result<()> {
        let dialog = uuid::Uuid::new_v4().to_string();
        host.show_search(&dialog, &self.search)?;
        self.search_draft.close();
        self.search_dialog = Some((dialog, None));
        Ok(())
    }

    pub(super) fn close_search(&mut self) {
        self.search_draft.close();
        #[cfg(target_os = "android")]
        {
            self.search_dialog = None;
        }
    }

    pub(super) fn apply_search(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Submit(term) => self.open_search(ctx, &term),
            Action::Open(item) => self.open_item(ctx, item),
        }
    }

    #[cfg(target_os = "android")]
    pub(super) fn update_search_dialog(
        &mut self,
        ctx: &egui::Context,
        host: &crate::platform::Host,
    ) {
        #[derive(serde::Deserialize)]
        struct Event {
            dialog: String,
            term: String,
            action: String,
            item: Option<String>,
            revision: u32,
        }

        let event = host.take_search().ok().flatten();
        let Some((dialog, revision)) = &mut self.search_dialog else {
            return;
        };
        let draft = &mut self.search_draft;
        if let Some(event) = event.and_then(|event| serde_json::from_str::<Event>(&event).ok())
            && event.dialog == *dialog
        {
            if event.action == "change" {
                *revision = Some(event.revision);
                draft.restart(&event.term);
            } else {
                let action = match event.action.as_str() {
                    "submit" => Some(Action::Submit(event.term)),
                    "select" if Some(event.revision) == *revision && event.term == draft.query => {
                        draft
                            .hints
                            .iter()
                            .find(|hint| Some(hint.item.id.as_str()) == event.item.as_deref())
                            .map(|hint| Action::Open(hint.item.clone()))
                    }
                    _ => None,
                };
                self.search_dialog = None;
                draft.close();
                if let Some(action) = action {
                    self.apply_search(ctx, action);
                }
                return;
            }
        }
        if draft.poll(ctx, &self.client) {
            let rows: Vec<_> = draft
                .hints
                .iter()
                .map(|hint| {
                    serde_json::json!({
                        "id": hint.item.id,
                        "label": format!("{} · {}", hint.item.name, hint.context()),
                    })
                })
                .collect();
            let _ = host.render_search_hints(
                &serde_json::json!({
                    "dialog": dialog, "term": draft.query, "revision": revision, "rows": rows,
                })
                .to_string(),
            );
        }
        ctx.request_repaint_after(Duration::from_millis(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_hints_are_discarded_after_retyping_or_closing_search() {
        let mut draft = Draft::default();
        for replacement in [Some("Signal"), None] {
            draft.restart("Signal");
            let (send, receive) = std::sync::mpsc::channel();
            draft.pending = Some((draft.revision, Job(receive)));
            if let Some(term) = replacement {
                draft.restart("Arrival");
                draft.restart(term);
            } else {
                draft.close();
            }
            let hint = serde_json::from_value(serde_json::json!({
                "Id": "fixture", "Name": "Signal", "Type": "Movie"
            }))
            .unwrap();
            send.send(Ok(vec![hint])).unwrap();
            assert!(!draft.collect());
            assert!(draft.hints.is_empty());
            assert_eq!(draft.due.is_some(), replacement.is_some());
        }
    }
}
