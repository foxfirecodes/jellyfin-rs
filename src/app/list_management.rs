use super::{error_label, flow_qa};
use crate::{
    jellyfin::{
        Client, Item,
        home::lists::{Edit, EditableList, Invitations, ListKind, OrderChanged},
    },
    job::Job,
};
use eframe::egui;
use std::collections::HashMap;

pub(super) enum Event {
    Loaded(Item),
    Changed,
    Deleted(String),
}

enum Result {
    Loaded(EditableList),
    Saved,
    Deleted,
}

pub(super) struct Dialog {
    pub page: u64,
    kind: ListKind,
    id: String,
    can_manage_collections: bool,
    request: Option<Job<Result>>,
    saving: bool,
    data: Option<EditableList>,
    name: String,
    public: bool,
    confirming_delete: bool,
    invite_name: String,
    invite_user: Option<String>,
    invite_edit: bool,
    error: Option<String>,
}

impl Dialog {
    pub fn new(
        ctx: &egui::Context,
        client: &Client,
        item: &Item,
        kind: ListKind,
        can_manage_collections: bool,
        page: u64,
    ) -> Self {
        let mut dialog = Self {
            page,
            kind,
            id: item.id.clone(),
            can_manage_collections,
            request: None,
            saving: false,
            data: None,
            name: item.name.clone(),
            public: false,
            confirming_delete: false,
            invite_name: String::new(),
            invite_user: None,
            invite_edit: false,
            error: None,
        };
        dialog.load(ctx, client);
        dialog
    }

    pub fn can_close(&self) -> bool {
        !self.saving
    }

    fn load(&mut self, ctx: &egui::Context, client: &Client) {
        let client = client.clone();
        let id = self.id.clone();
        let kind = self.kind;
        let can_manage_collections = self.can_manage_collections;
        self.request = Some(Job::start(ctx, move || {
            client
                .load_media_list(&id, kind, can_manage_collections)
                .map(Result::Loaded)
        }));
    }

    fn edit(&mut self, ctx: &egui::Context, client: &Client, edit: Edit) {
        let delete = matches!(edit, Edit::Delete);
        let kind = self.kind;
        let id = self.id.clone();
        let client = client.clone();
        self.saving = true;
        self.error = None;
        self.request = Some(Job::start(ctx, move || {
            client.change_media_list(&id, kind, edit)?;
            Ok(if delete {
                Result::Deleted
            } else {
                Result::Saved
            })
        }));
    }

    pub fn draw(&mut self, ctx: &egui::Context, client: &Client) -> (bool, Option<Event>) {
        let mut event = None;
        if let Some(result) = self.request.as_ref().and_then(Job::take) {
            self.saving = false;
            self.request = None;
            match result {
                Ok(Result::Loaded(data)) => {
                    self.name.clone_from(&data.item.name);
                    self.public = data.public;
                    event = Some(Event::Loaded(data.item.clone()));
                    self.data = Some(data);
                }
                Ok(Result::Saved) => {
                    self.invite_name.clear();
                    self.invite_user = None;
                    self.load(ctx, client);
                    event = Some(Event::Changed);
                }
                Ok(Result::Deleted) => return (true, Some(Event::Deleted(self.id.clone()))),
                Err(error) => {
                    self.error = Some(error.to_string());
                    if error.is::<OrderChanged>() {
                        self.data = None;
                        self.load(ctx, client);
                        event = Some(Event::Changed);
                    }
                }
            }
        }

        let mut edit = None;
        let modal = egui::Modal::new(egui::Id::new(("manage-list", self.page))).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 40.0).clamp(215.0, 430.0));
            ui.heading(self.kind.manage_label());
            if let Some(error) = &self.error {
                error_label(ui, error);
            }
            if self.request.is_some() {
                ui.spinner();
            } else if let Some(data) = &self.data {
                if data.can_edit {
                    flow_qa::control(
                        ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("Name")),
                        "Name",
                        "text",
                        "Manage list",
                    );
                    if self.kind == ListKind::Playlist {
                        flow_qa::control(
                            ui.checkbox(&mut self.public, "Public playlist"),
                            "Public playlist",
                            "option",
                            "Manage list",
                        );
                    }
                    let changed = self.name.trim() != data.item.name || self.public != data.public;
                    if flow_qa::control(
                        ui.add_enabled(
                            changed && !self.name.trim().is_empty(),
                            egui::Button::new("Save changes"),
                        ),
                        "Save changes",
                        "button",
                        "Manage list",
                    )
                    .clicked()
                    {
                        edit = Some(Edit::Settings {
                            name: self.name.trim().to_owned(),
                            public: self.public,
                        });
                    }
                    egui::ScrollArea::vertical()
                        .max_height((ctx.screen_rect().height() * 0.40).max(115.0))
                        .show(ui, |ui| {
                            if let Some(row_edit) = member_controls(ui, data, self.kind) {
                                edit = Some(row_edit);
                            }
                            if let Some((shares, invitations)) = &data.collaborators {
                                ui.separator();
                                ui.label("Collaborators");
                                for share in shares {
                                    let name = share.name.as_deref().unwrap_or(&share.user_id);
                                    ui.push_id(&share.user_id, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(name);
                                            let role =
                                                if share.can_edit { "Editor" } else { "Viewer" };
                                            let label = if share.can_edit {
                                                "Make viewer"
                                            } else {
                                                "Make editor"
                                            };
                                            ui.label(role);
                                            if flow_qa::control(
                                                ui.button(label),
                                                label,
                                                "button",
                                                name,
                                            )
                                            .clicked()
                                            {
                                                edit = Some(Edit::SetShare {
                                                    user: share.user_id.clone(),
                                                    can_edit: !share.can_edit,
                                                });
                                            }
                                            if flow_qa::control(
                                                ui.button("Remove share"),
                                                "Remove share",
                                                "button",
                                                name,
                                            )
                                            .clicked()
                                            {
                                                edit = Some(Edit::RemoveShare {
                                                    user: share.user_id.clone(),
                                                });
                                            }
                                        })
                                    });
                                }
                                let invite = match invitations {
                                    Invitations::ByName => {
                                        flow_qa::control(
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.invite_name)
                                                    .hint_text("Account username"),
                                            ),
                                            "Account username",
                                            "text",
                                            "Manage list",
                                        );
                                        (!self.invite_name.trim().is_empty()).then(|| {
                                            Edit::InviteName {
                                                username: self.invite_name.trim().to_owned(),
                                                can_edit: self.invite_edit,
                                            }
                                        })
                                    }
                                    Invitations::Accounts(accounts) => {
                                        let label = accounts
                                            .iter()
                                            .find(|user| {
                                                Some(&user.id) == self.invite_user.as_ref()
                                            })
                                            .map_or("Choose an account", |user| user.name.as_str());
                                        let select = egui::ComboBox::from_id_salt("list-invite")
                                            .selected_text(label)
                                            .show_ui(ui, |ui| {
                                                for user in accounts {
                                                    flow_qa::control(
                                                        ui.selectable_value(
                                                            &mut self.invite_user,
                                                            Some(user.id.clone()),
                                                            &user.name,
                                                        ),
                                                        &user.name,
                                                        "option",
                                                        "Share with",
                                                    );
                                                }
                                            });
                                        flow_qa::control(
                                            select.response,
                                            "Choose an account",
                                            "select",
                                            "Manage list",
                                        );
                                        self.invite_user.clone().map(|user| Edit::InviteAccount {
                                            user,
                                            can_edit: self.invite_edit,
                                        })
                                    }
                                };
                                ui.horizontal(|ui| {
                                    flow_qa::control(
                                        ui.checkbox(&mut self.invite_edit, "Can edit"),
                                        "Can edit",
                                        "option",
                                        "Manage list",
                                    );
                                    if flow_qa::control(
                                        ui.add_enabled(
                                            invite.is_some(),
                                            egui::Button::new("Share"),
                                        ),
                                        "Share",
                                        "button",
                                        "Manage list",
                                    )
                                    .clicked()
                                    {
                                        edit = invite;
                                    }
                                });
                            }
                        });
                }
                if data.item.can_delete == Some(true) {
                    ui.separator();
                    let label = match self.kind {
                        ListKind::Playlist => "Delete playlist",
                        ListKind::Collection => "Delete collection",
                    };
                    if self.confirming_delete {
                        ui.horizontal_wrapped(|ui| {
                            if flow_qa::control(
                                ui.button("Delete permanently"),
                                "Delete permanently",
                                "button",
                                "Manage list",
                            )
                            .clicked()
                            {
                                edit = Some(Edit::Delete);
                            }
                            if ui.button("Cancel deletion").clicked() {
                                self.confirming_delete = false;
                            }
                        });
                    } else if flow_qa::control(ui.button(label), label, "button", "Manage list")
                        .clicked()
                    {
                        self.confirming_delete = true;
                    }
                }
            } else if ui.button("Reload").clicked() {
                self.error = None;
                self.load(ctx, client);
            }
            flow_qa::control(
                ui.add_enabled(self.can_close(), egui::Button::new("Close")),
                "Close",
                "button",
                "Manage list",
            )
            .clicked()
        });
        if let Some(edit) = edit {
            self.edit(ctx, client, edit);
        }
        (
            self.can_close() && (modal.inner || modal.should_close()),
            event,
        )
    }
}

fn member_controls(ui: &mut egui::Ui, data: &EditableList, kind: ListKind) -> Option<Edit> {
    let mut counts = HashMap::new();
    for item in &data.members {
        if let Some(id) = &item.playlist_item_id {
            *counts.entry(id.as_str()).or_insert(0_u32) += 1;
        }
    }
    let ambiguous = counts.values().any(|&count| count > 1);
    if ambiguous {
        ui.label("This server shares entry IDs for repeated items. You can remove entries with unique IDs.");
    }
    let mut edit = None;
    for (position, item) in data.members.iter().enumerate() {
        let entry = match kind {
            ListKind::Collection => Some(item.id.as_str()),
            ListKind::Playlist => item
                .playlist_item_id
                .as_deref()
                .filter(|id| counts.get(id) == Some(&1)),
        };
        ui.push_id(position, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(&item.name);
                let Some(entry) = entry else { return };
                if kind == ListKind::Playlist && !ambiguous {
                    for (name, symbol, next) in [
                        ("Move up", "↑", position.checked_sub(1)),
                        (
                            "Move down",
                            "↓",
                            (position + 1 < data.members.len()).then_some(position + 1),
                        ),
                    ] {
                        if flow_qa::control(
                            ui.add_enabled(next.is_some(), egui::Button::new(symbol))
                                .on_hover_text(name),
                            name,
                            "button",
                            &item.name,
                        )
                        .clicked()
                        {
                            edit = next.map(|position| Edit::Move {
                                entry: entry.to_owned(),
                                position,
                                order: data.expected_order.clone(),
                            });
                        }
                    }
                }
                if flow_qa::control(ui.button("Remove"), "Remove", "button", &item.name).clicked() {
                    edit = Some(Edit::Remove {
                        entry: entry.to_owned(),
                        order: data.expected_order.clone(),
                    });
                }
            })
        });
    }
    edit
}
