use crate::{
    jellyfin::{Client, MediaStream, home::ItemImage},
    job::Job,
};
use eframe::egui;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Images,
    Subtitles,
}

impl Kind {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Images => "Edit images",
            Self::Subtitles => "Edit subtitles",
        }
    }

    fn list(self, client: &Client, id: &str) -> anyhow::Result<Vec<Asset>> {
        match self {
            Self::Images => Ok(client
                .item_images(id)?
                .into_iter()
                .map(Asset::Image)
                .collect()),
            Self::Subtitles => Ok(client
                .item_details(id)?
                .media_streams
                .unwrap_or_default()
                .into_iter()
                .filter(|track| track.kind == "Subtitle")
                .map(Asset::Subtitle)
                .collect()),
        }
    }
}

#[derive(Clone)]
enum Asset {
    Image(ItemImage),
    Subtitle(MediaStream),
}

impl Asset {
    fn title(&self) -> String {
        match self {
            Self::Image(image) => image.image_index.map_or_else(
                || image.image_type.clone(),
                |index| format!("{} {}", image.image_type, index + 1),
            ),
            Self::Subtitle(track) => super::track_name(track),
        }
    }

    fn removable(&self) -> bool {
        match self {
            Self::Image(_) => true,
            Self::Subtitle(track) => track.is_external == Some(true),
        }
    }

    fn remove(self, client: &Client, id: &str) -> anyhow::Result<()> {
        match self {
            Self::Image(image) => client.delete_item_image(id, &image),
            Self::Subtitle(track) => client.delete_external_subtitle(id, &track),
        }
    }
}

enum State {
    Loading(Job<Vec<Asset>>),
    Ready(Vec<Asset>),
    Confirming(Asset),
    Removing(Job<()>),
    Failed(anyhow::Error),
}

pub(super) struct Editor {
    kind: Kind,
    state: State,
}

impl Editor {
    pub(super) fn new(ctx: &egui::Context, client: &Client, id: &str, kind: Kind) -> Self {
        let client = client.clone();
        let id = id.to_owned();
        Self {
            kind,
            state: State::Loading(Job::start(ctx, move || kind.list(&client, &id))),
        }
    }

    pub(super) fn label(&self) -> &'static str {
        self.kind.label()
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self.state, State::Removing(_))
    }

    pub(super) fn draw(&mut self, ui: &mut egui::Ui, client: &Client, id: &str) -> bool {
        let ctx = ui.ctx().clone();
        let mut updated = false;
        match &self.state {
            State::Loading(job) if let Some(result) = job.take() => {
                self.state = match result {
                    Ok(assets) => State::Ready(assets),
                    Err(error) => State::Failed(error),
                };
            }
            State::Removing(job) if let Some(result) = job.take() => match result {
                Ok(()) => {
                    *self = Self::new(&ctx, client, id, self.kind);
                    updated = true;
                }
                Err(error) => self.state = State::Failed(error),
            },
            _ => {}
        }

        match &self.state {
            State::Loading(_) | State::Removing(_) => {
                ui.spinner();
            }
            State::Ready(assets) => {
                if assets.is_empty() {
                    ui.weak(match self.kind {
                        Kind::Images => "No images",
                        Kind::Subtitles => "No subtitles",
                    });
                }
                let picked = egui::ScrollArea::vertical()
                    .max_height(310.0)
                    .show(ui, |ui| {
                        assets.iter().enumerate().find_map(|(index, asset)| {
                            ui.push_id(index, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let title = asset.title();
                                    ui.label(&title);
                                    if asset.removable() {
                                        let response = ui.button("Remove");
                                        let remove = format!("Remove {title}");
                                        if super::flow_qa::control(response, &remove, "button", "")
                                            .clicked()
                                        {
                                            return Some(asset.clone());
                                        }
                                    } else {
                                        ui.weak("Embedded");
                                    }
                                    None
                                })
                                .inner
                            })
                            .inner
                        })
                    })
                    .inner;
                if let Some(asset) = picked {
                    self.state = State::Confirming(asset);
                }
            }
            State::Confirming(asset) => {
                ui.label(format!("Remove {}?", asset.title()));
                if super::flow_qa::button(ui, "Remove permanently").clicked() {
                    let asset = asset.clone();
                    let client = client.clone();
                    let id = id.to_owned();
                    self.state =
                        State::Removing(Job::start(&ctx, move || asset.remove(&client, &id)));
                } else if super::flow_qa::button(ui, "Cancel").clicked() {
                    *self = Self::new(&ctx, client, id, self.kind);
                }
            }
            State::Failed(err) => {
                super::super::error_label(ui, &format!("{err:#}"));
                if super::flow_qa::button(ui, "Reload").clicked() {
                    *self = Self::new(&ctx, client, id, self.kind);
                }
            }
        }
        updated
    }
}
