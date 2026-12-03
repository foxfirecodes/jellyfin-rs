use super::{Artwork, artwork::BrowseAction, flow_qa, home::Action, play_queue::Play};
use crate::{
    jellyfin::{Client, Item, ItemKind},
    job::Job,
};
use eframe::egui;

#[derive(Default)]
pub(super) struct Panel {
    similar: Similar,
}

#[derive(Default)]
enum Similar {
    #[default]
    Unrequested,
    Loading(Job<Vec<Item>>),
    Ready(Vec<Item>),
}

impl Panel {
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        artwork: &mut Artwork,
        client: &Client,
        item: &Item,
    ) -> Option<Action> {
        if !matches!(
            item.kind,
            ItemKind::Movie | ItemKind::Series | ItemKind::Episode
        ) {
            return None;
        }
        let person = cast(ui, item);
        links(ui, item);
        if matches!(item.kind, ItemKind::Movie | ItemKind::Series) {
            if matches!(self.similar, Similar::Unrequested) {
                let (client, id) = (client.clone(), item.id.clone());
                self.similar = Similar::Loading(Job::start(ui.ctx(), move || client.similar(&id)));
            }
            if let Similar::Loading(request) = &self.similar
                && let Some(result) = request.take()
            {
                self.similar = Similar::Ready(result.unwrap_or_default());
            }
            if let Similar::Ready(items) = &self.similar
                && !items.is_empty()
            {
                ui.add_space(12.0);
                ui.heading("More like this");
                let similar = artwork.grid(ui, items).map(|action| match action {
                    BrowseAction::Open(item) => Action::Open(item),
                    BrowseAction::Play(item) => Action::Play(item, Play::Resume),
                });
                return person.or(similar);
            }
        }
        person
    }
}

fn cast(ui: &mut egui::Ui, item: &Item) -> Option<Action> {
    let credits = item.people.as_deref().unwrap_or_default();
    let rows = credits
        .iter()
        .filter_map(|credit| {
            let name = credit
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())?;
            Some((credit, name))
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return None;
    }
    ui.add_space(12.0);
    ui.heading("Cast & crew");
    let mut action = None;
    for (credit, name) in rows {
        ui.horizontal_wrapped(|ui| {
            if let Some(id) = credit.id.as_deref().filter(|id| !id.is_empty()) {
                if flow_qa::control(ui.link(name), name, "link", "Cast & crew").clicked() {
                    action = Some(Action::OpenPerson {
                        id: id.to_owned(),
                        name: name.to_owned(),
                    });
                }
            } else {
                ui.label(name);
            }
            if let Some(role) = credit
                .role
                .as_deref()
                .filter(|role| !role.trim().is_empty())
            {
                ui.weak(role);
            } else if let Some(kind) = credit.kind.as_deref() {
                ui.weak(kind);
            }
        });
    }
    action
}

fn links(ui: &mut egui::Ui, item: &Item) {
    ui.horizontal_wrapped(|ui| {
        for link in item.external_urls.as_deref().unwrap_or_default() {
            if let Some(url) = link.address() {
                let name = link
                    .name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .or(url.host_str())
                    .unwrap_or("External link");
                flow_qa::control(
                    ui.hyperlink_to(name, url.as_str()),
                    name,
                    "link",
                    "External links",
                );
            }
        }
    });
}
