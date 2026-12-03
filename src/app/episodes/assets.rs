use crate::{
    jellyfin::{
        Client, MediaStream,
        assets::{
            Culture, IMAGE_TYPES, ImageProvider, RemoteImage, RemoteSubtitle, SubtitleManagement,
        },
        home::ItemImage,
    },
    job::Job,
    platform::{
        Host,
        file_picker::{FilePicker, SelectedFile},
    },
};
use anyhow::Result;
use eframe::egui;
use std::path::Path;

const RESULTS_PER_PAGE: usize = 12;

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

    fn load(self, client: &Client, id: &str) -> Result<Inventory> {
        let (assets, filters): (Vec<Asset>, _) = match self {
            Self::Images => (
                client
                    .item_images(id)?
                    .into_iter()
                    .map(Asset::Image)
                    .collect(),
                {
                    let upload_types = client.image_upload_types(id)?;
                    Filters::Images {
                        providers: client.image_providers(id)?,
                        image_type: upload_types
                            .as_ref()
                            .and_then(|types| types.first())
                            .map_or(IMAGE_TYPES[0], String::as_str)
                            .into(),
                        upload_types,
                        provider: String::new(),
                        all_languages: false,
                    }
                },
            ),
            Self::Subtitles => {
                let item = client.item_details(id)?;
                let tracks = item.media_streams.unwrap_or_default();
                let languages = client.subtitle_languages()?;
                let language = languages
                    .iter()
                    .find(|language| language.code == "eng")
                    .or_else(|| languages.first())
                    .map(|language| language.code.clone())
                    .unwrap_or_default();
                (
                    tracks
                        .into_iter()
                        .filter(|track| track.kind == "Subtitle")
                        .map(Asset::Subtitle)
                        .collect(),
                    Filters::Subtitles {
                        management: item.subtitle_management,
                        languages,
                        language,
                        filter: String::new(),
                        choosing_language: false,
                        perfect: false,
                    },
                )
            }
        };
        Ok(Inventory {
            assets: assets
                .into_iter()
                .map(|asset| (asset, Preview::Idle))
                .collect(),
            filters,
            view: View::Local,
        })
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

    fn remove(self, client: &Client, id: &str) -> Result<()> {
        match self {
            Self::Image(image) => client.delete_item_image(id, &image),
            Self::Subtitle(track) => client.delete_external_subtitle(id, &track),
        }
    }
}

enum Mutation {
    Remove(Asset),
    Reorder(ItemImage, i32),
    DownloadImage(String, RemoteImage),
    DownloadSubtitle(String),
    UploadImage(String, SelectedFile),
    UploadSubtitle {
        language: String,
        file: SelectedFile,
        forced: bool,
        hearing_impaired: bool,
    },
}

impl Mutation {
    fn apply(self, client: &Client, id: &str) -> Result<()> {
        match self {
            Self::Remove(asset) => asset.remove(client, id),
            Self::Reorder(image, index) => client.reorder_item_image(id, &image, index),
            Self::DownloadImage(kind, image) => client.download_item_image(id, &kind, &image),
            Self::DownloadSubtitle(subtitle) => client.download_subtitle(id, &subtitle),
            Self::UploadImage(kind, file) => client.upload_item_image(id, &kind, &file.bytes),
            Self::UploadSubtitle {
                language,
                file,
                forced,
                hearing_impaired,
            } => {
                let extension = Path::new(&file.name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                client.upload_subtitle(
                    id,
                    &extension,
                    &language,
                    forced,
                    hearing_impaired,
                    &file.bytes,
                )
            }
        }
    }
}

enum State {
    Loading(Job<Inventory>),
    Ready(Box<Inventory>),
    Saving(Job<()>),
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
            state: State::Loading(Job::start(ctx, move || kind.load(&client, &id))),
        }
    }

    pub(super) fn label(&self) -> &'static str {
        self.kind.label()
    }

    pub(super) fn busy(&self) -> bool {
        match &self.state {
            State::Saving(_) => true,
            State::Ready(data) => matches!(data.view, View::Picking(_)),
            _ => false,
        }
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        client: &Client,
        id: &str,
        host: &Host,
    ) -> bool {
        let ctx = ui.ctx().clone();
        match &self.state {
            State::Loading(job) if let Some(result) = job.take() => {
                self.state = match result {
                    Ok(data) => State::Ready(Box::new(data)),
                    Err(error) => State::Failed(error),
                };
            }
            State::Saving(job) if let Some(result) = job.take() => match result {
                Ok(()) => {
                    *self = Self::new(&ctx, client, id, self.kind);
                    return true;
                }
                Err(error) => self.state = State::Failed(error),
            },
            _ => {}
        }

        match &mut self.state {
            State::Loading(_) | State::Saving(_) => {
                ui.spinner();
            }
            State::Ready(data) => match data.draw(ui, client, id, host) {
                Ok(Some(mutation)) => {
                    let client = client.clone();
                    let id = id.to_owned();
                    self.state =
                        State::Saving(Job::start(&ctx, move || mutation.apply(&client, &id)));
                }
                Ok(None) => {}
                Err(error) => self.state = State::Failed(error),
            },
            State::Failed(error) => {
                super::super::error_label(ui, &format!("{error:#}"));
                if button(ui, "Reload").clicked() {
                    *self = Self::new(&ctx, client, id, self.kind);
                }
            }
        }
        false
    }
}

use super::flow_qa::{button, control};

struct Inventory {
    assets: Vec<(Asset, Preview)>,
    filters: Filters,
    view: View,
}

enum View {
    Local,
    Picking(FilePicker),
    Upload {
        file: SelectedFile,
        forced: bool,
        hearing_impaired: bool,
    },
    Confirm(Asset),
    Searching(Job<Matches>),
    Results(Matches),
}

enum Matches {
    Images {
        rows: Vec<(RemoteImage, Preview)>,
        offset: usize,
        total: usize,
    },
    Subtitles(Vec<RemoteSubtitle>),
}

enum Filters {
    Images {
        providers: Vec<ImageProvider>,
        upload_types: Option<Vec<String>>,
        image_type: String,
        provider: String,
        all_languages: bool,
    },
    Subtitles {
        management: Option<SubtitleManagement>,
        languages: Vec<Culture>,
        language: String,
        filter: String,
        choosing_language: bool,
        perfect: bool,
    },
}

impl Filters {
    fn can_search(&self) -> bool {
        match self {
            Self::Images {
                upload_types: Some(_),
                providers,
                ..
            } => !providers.is_empty(),
            Self::Subtitles {
                management: Some(management),
                ..
            } => management.can_search,
            _ => true,
        }
    }

    fn can_upload(&self) -> bool {
        match self {
            Self::Images {
                upload_types: Some(types),
                ..
            } => !types.is_empty(),
            Self::Subtitles {
                management: Some(management),
                ..
            } => !management.upload_formats.is_empty(),
            _ => true,
        }
    }

    fn search(&self, ctx: &egui::Context, client: &Client, id: &str, offset: usize) -> View {
        let client = client.clone();
        let id = id.to_owned();
        let job = match self {
            Self::Images {
                image_type,
                provider,
                all_languages,
                ..
            } => {
                let (image_type, provider, all_languages) =
                    (image_type.clone(), provider.clone(), *all_languages);
                Job::start(ctx, move || {
                    let result = client.search_images(
                        &id,
                        &image_type,
                        &provider,
                        all_languages,
                        offset,
                        RESULTS_PER_PAGE,
                    )?;
                    Ok(Matches::Images {
                        rows: result
                            .images
                            .into_iter()
                            .map(|image| (image, Preview::Idle))
                            .collect(),
                        offset,
                        total: result.total_record_count,
                    })
                })
            }
            Self::Subtitles {
                language, perfect, ..
            } => {
                let (language, perfect) = (language.clone(), *perfect);
                Job::start(ctx, move || {
                    Ok(Matches::Subtitles(
                        client.search_subtitles(&id, &language, perfect)?,
                    ))
                })
            }
        };
        View::Searching(job)
    }

    fn draw(&mut self, ui: &mut egui::Ui, uploading: bool) -> bool {
        if !uploading && !self.can_search() {
            return false;
        }
        match self {
            Self::Images {
                providers,
                upload_types,
                image_type,
                provider,
                all_languages,
            } => {
                let previous = image_type.clone();
                select(
                    ui,
                    "Image type",
                    image_type,
                    IMAGE_TYPES
                        .iter()
                        .copied()
                        .filter(|kind| {
                            !uploading
                                || upload_types
                                    .as_ref()
                                    .is_none_or(|types| types.iter().any(|value| value == kind))
                        })
                        .map(|kind| (kind, kind)),
                );
                if previous != *image_type {
                    provider.clear();
                }
                if !uploading {
                    select(
                        ui,
                        "Provider",
                        provider,
                        std::iter::once(("All providers", "")).chain(
                            providers
                                .iter()
                                .filter(|provider| provider.supported_images.contains(image_type))
                                .map(|provider| (provider.name.as_str(), provider.name.as_str())),
                        ),
                    );
                    ui.checkbox(all_languages, "All languages");
                }
            }
            Self::Subtitles {
                languages,
                language,
                filter,
                choosing_language,
                perfect,
                ..
            } => {
                let label = languages
                    .iter()
                    .find(|entry| entry.code == *language)
                    .map_or("Language", |entry| entry.display_name.as_str());
                if control(ui.button(label), "Language", "select", "").clicked() {
                    *choosing_language = !*choosing_language;
                    filter.clear();
                }
                if *choosing_language {
                    let response = ui.add(
                        egui::TextEdit::singleline(filter)
                            .hint_text("Filter languages")
                            .desired_width(170.0),
                    );
                    control(response, "Filter languages", "text", "Language");
                    let needle = filter.trim().to_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt("asset-languages")
                        .max_height(list_height(ui, 200.0))
                        .auto_shrink([true, false])
                        .show(ui, |ui| {
                            for entry in languages
                                .iter()
                                .filter(|entry| entry.display_name.to_lowercase().contains(&needle))
                            {
                                let response = ui.selectable_value(
                                    language,
                                    entry.code.clone(),
                                    &entry.display_name,
                                );
                                if control(response, &entry.display_name, "option", "Language")
                                    .clicked()
                                {
                                    *choosing_language = false;
                                    filter.clear();
                                }
                            }
                        });
                    return true;
                }
                if !uploading {
                    ui.checkbox(perfect, "Perfect match");
                }
            }
        }
        false
    }
}

fn select<'a>(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    entries: impl Iterator<Item = (&'a str, &'a str)>,
) {
    let combo = egui::ComboBox::from_id_salt(label)
        .selected_text(if value.is_empty() {
            "All providers"
        } else {
            value.as_str()
        })
        .show_ui(ui, |ui| {
            for (name, choice) in entries {
                control(
                    ui.selectable_value(value, choice.into(), name),
                    name,
                    "option",
                    label,
                );
            }
        });
    control(combo.response, label, "select", "");
}

impl Inventory {
    fn draw(
        &mut self,
        ui: &mut egui::Ui,
        client: &Client,
        id: &str,
        host: &Host,
    ) -> Result<Option<Mutation>> {
        let ctx = ui.ctx().clone();
        match &self.view {
            View::Picking(picker) if let Some(result) = picker.take(&ctx) => {
                self.view = result?.map_or(View::Local, |file| View::Upload {
                    file,
                    forced: false,
                    hearing_impaired: false,
                });
            }
            View::Searching(job) if let Some(result) = job.take() => {
                self.view = View::Results(result?)
            }
            _ => {}
        }

        match &mut self.view {
            View::Local => {
                if self.filters.draw(ui, false) {
                    return Ok(None);
                }
                ui.horizontal(|ui| {
                    if self.filters.can_search() && button(ui, "Search").clicked() {
                        self.view = self.filters.search(&ctx, client, id, 0);
                    }
                    if self.filters.can_upload() && button(ui, "Choose file").clicked() {
                        self.view = match FilePicker::open(
                            &ctx,
                            host,
                            matches!(self.filters, Filters::Images { .. }),
                        ) {
                            Ok(picker) => View::Picking(picker),
                            Err(error) => return Err(error),
                        };
                    }
                    Ok(())
                })
                .inner?;
                if matches!(self.view, View::Local) {
                    return self.draw_local(ui, client, id);
                }
            }
            View::Picking(_) | View::Searching(_) => {
                ui.spinner();
            }
            View::Upload {
                file,
                forced,
                hearing_impaired,
            } => {
                ui.label(&file.name);
                if self.filters.draw(ui, true) {
                    return Ok(None);
                }
                if matches!(self.filters, Filters::Subtitles { .. }) {
                    ui.checkbox(forced, "Forced");
                    ui.checkbox(hearing_impaired, "Hearing impaired");
                }
                let enabled = if let Filters::Subtitles {
                    management: Some(management),
                    ..
                } = &self.filters
                {
                    let format = Path::new(&file.name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or_default();
                    let supported = management
                        .upload_formats
                        .iter()
                        .any(|allowed| allowed.eq_ignore_ascii_case(format));
                    if !supported {
                        ui.label(format!(
                            "Select a {} subtitle",
                            management.upload_formats.join(", ").to_uppercase()
                        ));
                    }
                    supported
                } else {
                    true
                };
                if control(
                    ui.add_enabled(enabled, egui::Button::new("Upload")),
                    "Upload",
                    "button",
                    "",
                )
                .clicked()
                    && let View::Upload {
                        file,
                        forced,
                        hearing_impaired,
                    } = std::mem::replace(&mut self.view, View::Local)
                {
                    return Ok(Some(match &self.filters {
                        Filters::Images { image_type, .. } => {
                            Mutation::UploadImage(image_type.clone(), file)
                        }
                        Filters::Subtitles { language, .. } => Mutation::UploadSubtitle {
                            language: language.clone(),
                            file,
                            forced,
                            hearing_impaired,
                        },
                    }));
                }
                if button(ui, "Cancel").clicked() {
                    self.view = View::Local;
                }
            }
            View::Confirm(asset) => {
                ui.label(format!("Remove {}?", asset.title()));
                if button(ui, "Remove permanently").clicked() {
                    return Ok(Some(Mutation::Remove(asset.clone())));
                }
                if button(ui, "Cancel").clicked() {
                    self.view = View::Local;
                }
            }
            View::Results(results) => {
                if button(ui, "Back to editor").clicked() {
                    self.view = View::Local;
                    return Ok(None);
                }
                let (mutation, page) = match results {
                    Matches::Images {
                        rows,
                        offset,
                        total,
                    } => {
                        let Filters::Images { image_type, .. } = &self.filters else {
                            unreachable!()
                        };
                        let page = ui
                            .horizontal(|ui| {
                                if *offset > 0 && button(ui, "Previous results").clicked() {
                                    return Some(offset.saturating_sub(RESULTS_PER_PAGE));
                                }
                                if *offset + rows.len() < *total
                                    && button(ui, "Next results").clicked()
                                {
                                    return Some(*offset + RESULTS_PER_PAGE);
                                }
                                None
                            })
                            .inner;
                        let mutation = result_rows(ui, rows, |ui, (image, preview)| {
                            let url = image.thumbnail_url.as_ref().unwrap_or(&image.url).clone();
                            let client = client.clone();
                            preview.draw(ui, move || client.remote_image_preview(&url));
                            ui.label(&image.provider_name);
                            if let (Some(width), Some(height)) = (image.width, image.height) {
                                ui.weak(format!("{width} × {height}"));
                            }
                            control(
                                ui.button("Download"),
                                &format!("Download {}", image.provider_name),
                                "button",
                                "",
                            )
                            .clicked()
                            .then(|| Mutation::DownloadImage(image_type.clone(), image.clone()))
                        });
                        (mutation, page)
                    }
                    Matches::Subtitles(rows) => {
                        let mutation = result_rows(ui, rows, |ui, subtitle| {
                            ui.label(&subtitle.name);
                            ui.weak(&subtitle.provider_name);
                            if let Some(format) = &subtitle.format {
                                ui.weak(format);
                            }
                            if let Some(author) = &subtitle.author {
                                ui.weak(author);
                            }
                            if subtitle.is_hash_match == Some(true) {
                                ui.weak("Perfect match");
                            }
                            if subtitle.forced == Some(true) {
                                ui.weak("Forced");
                            }
                            if subtitle.hearing_impaired == Some(true) {
                                ui.weak("Hearing impaired");
                            }
                            control(
                                ui.button("Download"),
                                &format!("Download {}", subtitle.name),
                                "button",
                                "",
                            )
                            .clicked()
                            .then(|| Mutation::DownloadSubtitle(subtitle.id.clone()))
                        });
                        (mutation, None)
                    }
                };
                if let Some(page) = page {
                    self.view = self.filters.search(&ctx, client, id, page);
                }
                return Ok(mutation);
            }
        }
        Ok(None)
    }

    fn draw_local(
        &mut self,
        ui: &mut egui::Ui,
        client: &Client,
        id: &str,
    ) -> Result<Option<Mutation>> {
        if self.assets.is_empty() {
            ui.weak(match self.filters {
                Filters::Images { .. } => "No images",
                Filters::Subtitles { .. } => "No subtitles",
            });
        }
        let backdrops = self
            .assets
            .iter()
            .filter(|(asset, _)| {
                matches!(asset, Asset::Image(image)
            if image.image_type == "Backdrop")
            })
            .count() as i32;
        let mut remove = None;
        let mutation = egui::ScrollArea::vertical().max_height(list_height(ui, 250.0)).show(ui, |ui| {
            self.assets.iter_mut().enumerate().find_map(|(index, (asset, preview))| {
                ui.push_id(index, |ui| ui.horizontal_wrapped(|ui| {
                    if let Asset::Image(image) = asset {
                        let (client, id, image) = (client.clone(), id.to_owned(), image.clone());
                        preview.draw(ui, move || client.existing_image_preview(&id, &image));
                    }
                    let title = asset.title();
                    ui.label(&title);
                    if matches!(asset, Asset::Subtitle(track) if track.is_external != Some(true)) {
                        ui.weak("Embedded");
                        return None;
                    }
                    if matches!(asset, Asset::Subtitle(track) if track.can_remove_subtitle == Some(false)) {
                        ui.weak("Read-only library sidecar");
                        return None;
                    }
                    if !matches!(asset, Asset::Image(image) if image.is_uploaded_override == Some(false))
                        && control(ui.button("Remove"), &format!("Remove {title}"), "button", "").clicked()
                    {
                        remove = Some(asset.clone());
                    }
                    if let Asset::Image(image) = asset
                        && image.is_uploaded_override.is_none()
                        && image.image_type == "Backdrop"
                        && let Some(index) = image.image_index
                    {
                        if index > 0 && button(ui, "Move left").clicked() {
                            return Some(Mutation::Reorder(image.clone(), index - 1));
                        }
                        if index + 1 < backdrops && button(ui, "Move right").clicked() {
                            return Some(Mutation::Reorder(image.clone(), index + 1));
                        }
                    }
                    None
                }).inner).inner
            })
        }).inner;
        if let Some(asset) = remove {
            self.view = View::Confirm(asset);
        }
        Ok(mutation)
    }
}

fn result_rows<T>(
    ui: &mut egui::Ui,
    rows: &mut [T],
    mut draw: impl FnMut(&mut egui::Ui, &mut T) -> Option<Mutation>,
) -> Option<Mutation> {
    if rows.is_empty() {
        ui.weak("No results");
    }
    egui::ScrollArea::vertical()
        .max_height(list_height(ui, 310.0))
        .show(ui, |ui| {
            rows.iter_mut().enumerate().find_map(|(index, row)| {
                ui.push_id(index, |ui| ui.horizontal_wrapped(|ui| draw(ui, row)).inner)
                    .inner
            })
        })
        .inner
}

fn list_height(ui: &egui::Ui, maximum: f32) -> f32 {
    (ui.ctx().screen_rect().height() - 224.0).clamp(54.0, maximum)
}

pub(super) enum Preview {
    Idle,
    Loading(Job<egui::ColorImage>),
    Ready(egui::TextureHandle),
    Failed,
}

impl Preview {
    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        load: impl FnOnce() -> Result<Vec<u8>> + Send + 'static,
    ) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(90.0, 58.0), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        if matches!(self, Self::Idle) {
            *self = Self::Loading(Job::start(ui.ctx(), move || {
                let bytes = load()?;
                let mut reader =
                    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(4096);
                limits.max_image_height = Some(4096);
                limits.max_alloc = Some(64 * 1024 * 1024);
                reader.limits(limits);
                let rgba = reader.decode()?.thumbnail(180, 116).into_rgba8();
                Ok(egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                ))
            }));
        }
        if let Self::Loading(job) = self
            && let Some(result) = job.take()
        {
            *self = match result {
                Ok(image) => Self::Ready(ui.ctx().load_texture(
                    "artwork preview",
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                Err(_) => Self::Failed,
            };
        }
        if let Self::Ready(texture) = self {
            let size = texture.size_vec2();
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            ui.painter().image(
                texture.id(),
                egui::Rect::from_center_size(rect.center(), size * scale),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
    }
}
