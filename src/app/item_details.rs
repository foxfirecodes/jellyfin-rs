use super::{Artwork, artwork::BrowseAction, flow_qa, home::Action, play_queue::Play};
use crate::{
    jellyfin::{Client, Item, ItemKind, details::ExtraKind},
    job::Job,
};
use eframe::egui;

#[derive(Default)]
pub(super) struct Panel {
    similar: ItemRows,
    trailers: ItemRows,
    features: ItemRows,
}

#[derive(Default)]
enum ItemRows {
    #[default]
    Unrequested,
    Loading(Job<Vec<Item>>),
    Ready(Vec<Item>),
}

impl ItemRows {
    fn read(
        &mut self,
        ui: &egui::Ui,
        load: impl FnOnce() -> anyhow::Result<Vec<Item>> + Send + 'static,
    ) -> &[Item] {
        if matches!(self, Self::Unrequested) {
            *self = Self::Loading(Job::start(ui.ctx(), load));
        }
        if let Self::Loading(request) = self
            && let Some(result) = request.take()
        {
            *self = Self::Ready(result.unwrap_or_default());
        }
        match self {
            Self::Ready(items) => items,
            _ => &[],
        }
    }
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
        let mut action = cast(ui, item);
        links(ui, item);
        if matches!(item.kind, ItemKind::Movie | ItemKind::Series) {
            for (rows, count, group, kind) in [
                (
                    &mut self.trailers,
                    item.local_trailer_count,
                    "Trailers",
                    ExtraKind::Trailer,
                ),
                (
                    &mut self.features,
                    item.special_feature_count,
                    "Special features",
                    ExtraKind::SpecialFeature,
                ),
            ] {
                if count.unwrap_or(0) == 0 {
                    continue;
                }
                let (client, id) = (client.clone(), item.id.clone());
                let extras = rows.read(ui, move || client.extras(&id, kind));
                if !extras.is_empty() {
                    ui.add_space(12.0);
                    ui.heading(group);
                    ui.horizontal_wrapped(|ui| {
                        for video in extras.iter().filter(|video| video.playable()) {
                            let name = video.title();
                            if flow_qa::control(ui.button(name), name, "button", group).clicked() {
                                action = Some(Action::Play(video.clone(), Play::Beginning));
                            }
                        }
                    });
                }
            }
            let (client, id) = (client.clone(), item.id.clone());
            let items = self.similar.read(ui, move || client.similar(&id));
            if !items.is_empty() {
                ui.add_space(12.0);
                ui.heading("More like this");
                let similar = artwork.grid(ui, items).map(|action| match action {
                    BrowseAction::Open(item) => Action::Open(item),
                    BrowseAction::Play(item) => Action::Play(item, Play::Resume),
                });
                return action.or(similar);
            }
        }
        action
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
