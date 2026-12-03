use super::{
    action_menu::{Icon, glyph},
    artwork::Artwork,
    flow_qa,
    home::{Action, Change, Home},
    play_queue::Play,
};
use crate::{
    jellyfin::{
        Client, Item, ItemKind, ItemMediaSource, MediaStream, PlaybackOptions, home::ItemMetadata,
    },
    job::Job,
    platform::Host,
};
use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Rect, Sense, pos2, vec2};

mod assets;
mod identify;

const GROUP: &str = "Episodes";

pub(super) enum DialogKind {
    MediaInfo,
    RefreshMetadata,
    Download,
    CopyStreamUrl,
    EditMetadata,
    Identify,
    EditImages,
    EditSubtitles,
    Delete,
}

pub(super) enum ItemMutation {
    Updated,
    Deleted(String),
}

pub(super) struct Dialog {
    item: Item,
    contents: DialogContents,
}

enum DialogContents {
    Info(Job<Item>),
    InfoReady(anyhow::Result<Box<Item>>),
    RefreshForm {
        mode: RefreshMode,
        replace_images: bool,
        regenerate_trickplay: bool,
    },
    Refreshing(Job<()>),
    Refreshed(anyhow::Result<()>),
    Download,
    #[cfg(not(target_os = "android"))]
    Downloading(Job<std::path::PathBuf>),
    #[cfg(not(target_os = "android"))]
    Downloaded(anyhow::Result<std::path::PathBuf>),
    CopyStreamUrl,
    Copied(anyhow::Result<()>),
    MetadataLoading(Job<ItemMetadata>),
    MetadataForm {
        original: ItemMetadata,
        draft: ItemMetadata,
    },
    MetadataSaving(Job<()>),
    MetadataSaved(anyhow::Result<()>),
    Identify(identify::Identify),
    Assets(assets::Editor),
    DeleteConfirm,
    Deleting(Job<()>),
    DeleteFailed(anyhow::Error),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefreshMode {
    Scan,
    Missing,
    Replace,
}

impl Dialog {
    pub(super) fn dismissible(&self) -> bool {
        match &self.contents {
            DialogContents::Deleting(_) | DialogContents::MetadataSaving(_) => false,
            DialogContents::Identify(editor) => !editor.applying(),
            DialogContents::Assets(editor) => !editor.busy(),
            _ => true,
        }
    }

    pub(super) fn new(ctx: &egui::Context, client: &Client, item: Item, kind: DialogKind) -> Self {
        let contents = match kind {
            DialogKind::MediaInfo => {
                let client = client.clone();
                let id = item.id.clone();
                DialogContents::Info(Job::start(ctx, move || client.item_details(&id)))
            }
            DialogKind::RefreshMetadata => DialogContents::RefreshForm {
                mode: RefreshMode::Scan,
                replace_images: false,
                regenerate_trickplay: false,
            },
            DialogKind::Download => DialogContents::Download,
            DialogKind::CopyStreamUrl => DialogContents::CopyStreamUrl,
            DialogKind::EditMetadata => {
                let client = client.clone();
                let id = item.id.clone();
                DialogContents::MetadataLoading(Job::start(ctx, move || client.item_metadata(&id)))
            }
            DialogKind::Identify => {
                DialogContents::Identify(identify::Identify::new(ctx, client, &item))
            }
            DialogKind::Delete => DialogContents::DeleteConfirm,
            DialogKind::EditImages | DialogKind::EditSubtitles => {
                let asset = match kind {
                    DialogKind::EditImages => assets::Kind::Images,
                    _ => assets::Kind::Subtitles,
                };
                DialogContents::Assets(assets::Editor::new(ctx, client, &item.id, asset))
            }
        };
        Self { item, contents }
    }

    pub(super) fn draw(
        &mut self,
        ctx: &egui::Context,
        client: &Client,
        _host: &Host,
    ) -> (bool, Option<ItemMutation>) {
        let mut updated = None;
        match &self.contents {
            DialogContents::Info(job) if let Some(result) = job.take() => {
                self.contents = DialogContents::InfoReady(result.map(Box::new));
            }
            DialogContents::Refreshing(job) if let Some(result) = job.take() => {
                self.contents = DialogContents::Refreshed(result);
            }
            DialogContents::MetadataLoading(job) if let Some(result) = job.take() => {
                self.contents = match result {
                    Ok(original) => DialogContents::MetadataForm {
                        draft: original.clone(),
                        original,
                    },
                    Err(error) => DialogContents::MetadataSaved(Err(error)),
                };
            }
            DialogContents::MetadataSaving(job) if let Some(result) = job.take() => {
                updated = result.is_ok().then_some(ItemMutation::Updated);
                self.contents = DialogContents::MetadataSaved(result);
            }
            DialogContents::Deleting(job) if let Some(result) = job.take() => match result {
                Ok(()) => return (true, Some(ItemMutation::Deleted(self.item.id.clone()))),
                Err(error) => self.contents = DialogContents::DeleteFailed(error),
            },
            #[cfg(not(target_os = "android"))]
            DialogContents::Downloading(job) if let Some(result) = job.take() => {
                self.contents = DialogContents::Downloaded(result);
            }
            _ => {}
        }
        let modal = egui::Modal::new(egui::Id::new("episode-dialog")).show(ctx, |ui| {
            let width = (ctx.screen_rect().width() - 48.0).clamp(220.0, 420.0);
            ui.set_width(width);
            ui.heading(match &self.contents {
                DialogContents::Info(_) | DialogContents::InfoReady(_) => "Media Info",
                DialogContents::CopyStreamUrl | DialogContents::Copied(_) => "Copy Stream URL",
                DialogContents::Download => "Download",
                DialogContents::MetadataLoading(_)
                | DialogContents::MetadataForm { .. }
                | DialogContents::MetadataSaving(_)
                | DialogContents::MetadataSaved(_) => "Edit metadata",
                DialogContents::Identify(_) => "Identify",
                DialogContents::Assets(editor) => editor.label(),
                DialogContents::DeleteConfirm
                | DialogContents::Deleting(_)
                | DialogContents::DeleteFailed(_) => "Delete media?",
                #[cfg(not(target_os = "android"))]
                DialogContents::Downloading(_) | DialogContents::Downloaded(_) => "Download",
                _ => "Refresh metadata",
            });
            ui.label(self.item.title());
            match &mut self.contents {
                DialogContents::Info(_)
                | DialogContents::Refreshing(_)
                | DialogContents::MetadataLoading(_)
                | DialogContents::MetadataSaving(_)
                | DialogContents::Deleting(_) => {
                    ui.spinner();
                }
                DialogContents::InfoReady(Ok(item)) => {
                    if let Some(runtime) = item.duration_ms() {
                        ui.label(super::timestamp(runtime));
                    }
                    let streams = item.media_streams.as_deref().unwrap_or_default();
                    if streams.is_empty() {
                        ui.label("No stream information available.");
                    }
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            for track in streams {
                                ui.horizontal_wrapped(|ui| {
                                    ui.weak(&track.kind);
                                    ui.label(
                                        track
                                            .display_title
                                            .as_deref()
                                            .or(track.codec.as_deref())
                                            .unwrap_or("Unknown format"),
                                    );
                                });
                            }
                        });
                }
                DialogContents::InfoReady(Err(error)) | DialogContents::Refreshed(Err(error)) => {
                    super::error_label(ui, &format!("{error:#}"));
                }
                DialogContents::Download => {
                    if flow_qa::button(ui, "Save").clicked() {
                        let filename = download_name(&self.item);
                        #[cfg(target_os = "android")]
                        {
                            let url = client.download_url(&self.item.id);
                            return _host
                                .save_media(
                                    url.as_str(),
                                    client.download_authorization(),
                                    &filename,
                                )
                                .is_ok();
                        }
                        #[cfg(not(target_os = "android"))]
                        {
                            let client = client.clone();
                            let id = self.item.id.clone();
                            self.contents =
                                DialogContents::Downloading(Job::start(ctx, move || {
                                    use anyhow::Context;
                                    let user = directories::UserDirs::new()
                                        .context("Could not find your Downloads folder")?;
                                    let directory = user
                                        .download_dir()
                                        .map(std::path::Path::to_owned)
                                        .unwrap_or_else(|| user.home_dir().join("Downloads"));
                                    std::fs::create_dir_all(&directory)?;
                                    let destination = directory.join(filename);
                                    client.download_episode(&id, &destination)?;
                                    Ok(destination)
                                }));
                        }
                    }
                }
                #[cfg(not(target_os = "android"))]
                DialogContents::Downloading(_) => {
                    ui.spinner();
                }
                #[cfg(not(target_os = "android"))]
                DialogContents::Downloaded(result) => match result {
                    Ok(path) => {
                        ui.label(format!("Saved to {}", path.display()));
                    }
                    Err(error) => super::error_label(ui, &format!("{error:#}")),
                },
                DialogContents::CopyStreamUrl => {
                    if flow_qa::button(ui, "Copy").clicked() {
                        let url = client.copy_stream_url(&self.item.id);
                        #[cfg(target_os = "android")]
                        let result = _host.copy_media_link(url.as_str());
                        #[cfg(not(target_os = "android"))]
                        let result = {
                            ctx.copy_text(url.into());
                            Ok(())
                        };
                        self.contents = DialogContents::Copied(result);
                    }
                }
                DialogContents::Copied(result) => match result {
                    Ok(()) => {
                        ui.label("Stream URL copied.");
                    }
                    Err(error) => super::error_label(ui, &format!("{error:#}")),
                },
                DialogContents::Refreshed(Ok(())) => {
                    ui.label("Refresh queued.");
                }
                DialogContents::MetadataSaved(Ok(())) => {
                    ui.label("Metadata saved.");
                }
                DialogContents::MetadataSaved(Err(error)) => {
                    super::error_label(ui, &format!("{error:#}"));
                }
                DialogContents::DeleteConfirm => {
                    ui.label("This permanently deletes the media file from your Jellyfin server.");
                    if flow_qa::button(ui, "Delete").clicked() {
                        let id = self.item.id.clone();
                        let client = client.clone();
                        self.contents = DialogContents::Deleting(Job::start(ctx, move || {
                            client.delete_item(&id)
                        }));
                    }
                }
                DialogContents::DeleteFailed(error) => {
                    super::error_label(ui, &format!("{error:#}"));
                }
                DialogContents::Assets(editor) => {
                    if editor.draw(ui, client, &self.item.id, _host) {
                        updated = Some(ItemMutation::Updated);
                    }
                }
                DialogContents::Identify(editor) => {
                    if editor.draw(ui, client, &self.item) {
                        updated = Some(ItemMutation::Updated);
                    }
                }
                DialogContents::MetadataForm { original, draft } => {
                    ui.label("Title");
                    flow_qa::control(
                        ui.text_edit_singleline(&mut draft.title),
                        "Title",
                        "text",
                        "",
                    );
                    ui.label("Overview");
                    let overview = ui.add(
                        egui::TextEdit::multiline(&mut draft.overview)
                            .desired_width(width)
                            .desired_rows(3),
                    );
                    flow_qa::control(overview, "Overview", "text", "");
                    let save = ui.add_enabled(
                        original != draft && !draft.title.trim().is_empty(),
                        egui::Button::new("Save"),
                    );
                    if flow_qa::control(save, "Save", "button", "").clicked() {
                        let id = self.item.id.clone();
                        let client = client.clone();
                        let (original, draft) = (original.clone(), draft.clone());
                        self.contents =
                            DialogContents::MetadataSaving(Job::start(ctx, move || {
                                client.update_item_metadata(&id, &original, &draft)
                            }));
                    }
                }
                DialogContents::RefreshForm {
                    mode,
                    replace_images,
                    regenerate_trickplay,
                } => {
                    ui.radio_value(mode, RefreshMode::Scan, "Scan for new and updated files");
                    ui.radio_value(mode, RefreshMode::Missing, "Search for missing metadata");
                    ui.radio_value(mode, RefreshMode::Replace, "Replace all metadata");
                    ui.add_enabled_ui(*mode != RefreshMode::Scan, |ui| {
                        ui.checkbox(replace_images, "Replace existing images");
                        ui.checkbox(regenerate_trickplay, "Regenerate trickplay images");
                    });
                    if flow_qa::button(ui, "Refresh").clicked() {
                        let client = client.clone();
                        let id = self.item.id.clone();
                        let full = *mode != RefreshMode::Scan;
                        let replace = *mode == RefreshMode::Replace;
                        let images = full && *replace_images;
                        let trickplay = full && *regenerate_trickplay;
                        self.contents = DialogContents::Refreshing(Job::start(ctx, move || {
                            client.refresh_metadata(&id, full, replace, images, trickplay)
                        }));
                    }
                }
            }
            let label = if matches!(&self.contents, DialogContents::DeleteConfirm) {
                "Cancel"
            } else {
                "Close"
            };
            self.dismissible() && flow_qa::button(ui, label).clicked()
        });
        let close = self.dismissible() && (modal.inner || modal.should_close());
        (close, updated)
    }
}

fn download_name(item: &Item) -> String {
    let title: String = item
        .playback_title()
        .chars()
        .take(100)
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let container = item.container.as_deref().unwrap_or_default();
    let extension = if container.split(',').any(|value| value == "mp4") {
        "mp4"
    } else {
        container
            .split(',')
            .next()
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 12
                    && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .map(|value| if value == "matroska" { "mkv" } else { value })
            .unwrap_or("video")
    };
    let prefix = if item.kind == ItemKind::Episode {
        "Episode - "
    } else {
        ""
    };
    format!("{prefix}{}.{extension}", title.trim_matches([' ', '.']))
}

pub(super) fn details(
    ui: &mut egui::Ui,
    home: &Home,
    artwork: &mut Artwork,
    item: &Item,
    playback_options: &mut PlaybackOptions,
) -> Option<Action> {
    let episode = item.kind == ItemKind::Episode;
    let width = ui.available_width();
    let compact = width < 650.0;
    let backdrop_height = (width * 0.36)
        .min(ui.clip_rect().height() * 0.30)
        .clamp(55.0, 145.0);
    let (backdrop, _) = ui.allocate_exact_size(vec2(width, backdrop_height), Sense::hover());
    if artwork.paint(ui, backdrop, item.image(true, true), true) && !compact {
        ui.painter()
            .rect_filled(backdrop, 0.0, Color32::from_black_alpha(155));
    }
    let mut action = None;
    ui.horizontal_top(|ui| {
        let width = if compact {
            (width * 0.29).max(72.0)
        } else {
            185.0
        };
        let height = width * if episode { 9.0 / 16.0 } else { 1.48 };
        let (cover, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        artwork.paint(ui, cover, item.image(episode, false), true);
        ui.vertical(|ui| {
            let parent = item.series_id.as_ref().zip(item.series_name.as_ref());
            if let Some((id, name)) = parent
                && flow_qa::control(
                    ui.link(egui::RichText::new(name).size(26.0).strong()),
                    name,
                    "link",
                    "Parents",
                )
                .clicked()
            {
                action = Some(Action::OpenSeries {
                    id: id.clone(),
                    name: name.clone(),
                });
            }
            ui.horizontal_wrapped(|ui| {
                if episode
                    && let Some((series, _)) = parent
                    && let Some((season, name)) =
                        item.season_id.as_ref().zip(item.season_name.as_ref())
                    && flow_qa::control(ui.link(name), name, "link", "Parents").clicked()
                {
                    action = Some(Action::OpenSeason {
                        series: series.clone(),
                        season: season.clone(),
                        name: name.clone(),
                    });
                }
                ui.label(
                    egui::RichText::new(item.title())
                        .size(if parent.is_some() { 20.0 } else { 27.0 })
                        .strong(),
                );
            });
            if let Some(duration) = item.duration_ms().filter(|duration| *duration > 0) {
                ui.weak(format!("{}m", (duration + 59_999) / 60_000));
            } else if let Some(year) = item.production_year {
                ui.weak(year.to_string());
            }
            if !compact {
                action = details_actions(ui, home, item).or(action.take());
            }
        });
    });
    if compact {
        action = details_actions(ui, home, item).or(action);
    }
    if episode {
        let selected = track_choices(ui, item, playback_options);
        if let Some(Action::Play(item, _)) = &mut action {
            item.playback_options = selected;
        }
    }
    ui.add_space(14.0);
    action
}

fn details_actions(ui: &mut egui::Ui, home: &Home, item: &Item) -> Option<Action> {
    let mut action = None;
    let button = |ui: &mut egui::Ui, icon, label: &str| {
        let response = ui.add_sized(
            [42.0, 42.0],
            egui::Button::new(glyph(icon, 22.0)).frame(false),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
        });
        flow_qa::control(response, label, "button", "Details actions").on_hover_text(label)
    };
    ui.horizontal_wrapped(|ui| {
        let resume = item.resume_ms() > 0;
        if (item.playable() || item.folder())
            && button(ui, Icon::Play, if resume { "Resume" } else { "Play" }).clicked()
        {
            action = Some(Action::Play(item.clone(), Play::Resume));
        }
        if resume && button(ui, Icon::Play, "Play from beginning").clicked() {
            action = Some(Action::Play(item.clone(), Play::Beginning));
        }
        if item.kind != ItemKind::Episode && button(ui, Icon::Shuffle, "Shuffle").clicked() {
            action = Some(Action::Play(item.clone(), Play::Shuffle));
        }
        let watched = item.played();
        if button(
            ui,
            Icon::Mark,
            if watched { "Watched" } else { "Mark played" },
        )
        .clicked()
        {
            action = Some(Action::Change(item.clone(), Change::Played(!watched)));
        }
        let favorite = item.favorite();
        if button(
            ui,
            if favorite {
                Icon::Favorite
            } else {
                Icon::Unfavorite
            },
            if favorite {
                "Favorite"
            } else {
                "Add to favorites"
            },
        )
        .clicked()
        {
            action = Some(Action::Change(item.clone(), Change::Favorite(!favorite)));
        }
        let more = button(ui, Icon::More, "More");
        if let Some(picked) = home.item_menu(ui, egui::Popup::menu(&more), item) {
            action = Some(picked);
        }
    });
    if let Some(overview) = &item.overview {
        ui.label(overview);
    }
    action
}

pub(super) fn track_choices(
    ui: &mut egui::Ui,
    item: &Item,
    choices: &mut PlaybackOptions,
) -> PlaybackOptions {
    let sources = item.media_sources.as_deref().unwrap_or_default();
    let previously_selected = choices.source.clone();
    if sources.len() > 1 {
        let selected = choices
            .source
            .as_ref()
            .and_then(|id| sources.iter().find(|source| &source.id == id));
        ui.horizontal(|ui| {
            ui.weak("Version");
            let selector = egui::ComboBox::from_id_salt("media-version")
                .selected_text(
                    selected
                        .and_then(|source| source.name.as_deref())
                        .unwrap_or("Default"),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut choices.source, None, "Default");
                    for source in sources {
                        let name = source.name.as_deref().unwrap_or("Unnamed version");
                        flow_qa::control(
                            ui.selectable_value(&mut choices.source, Some(source.id.clone()), name),
                            name,
                            "option",
                            "Version",
                        );
                    }
                });
            flow_qa::control(selector.response, "Version", "select", "Playback options");
        });
    }
    if choices.source != previously_selected {
        choices.audio = None;
        choices.subtitle = None;
    }
    let source = choices
        .source
        .as_ref()
        .and_then(|id| sources.iter().find(|source| &source.id == id))
        .or_else(|| sources.first());
    let streams = source.map_or_else(
        || item.media_streams.as_deref().unwrap_or_default(),
        |source| &source.media_streams,
    );
    if let Some(video) = streams.iter().find(|track| track.kind == "Video") {
        ui.horizontal_wrapped(|ui| {
            ui.weak("Video");
            ui.label(track_name(video));
        });
    }
    if let Some(source) = source {
        let audio = streams
            .iter()
            .filter(|track| track.kind == "Audio")
            .collect::<Vec<_>>();
        let subtitles = streams
            .iter()
            .filter(|track| track.kind == "Subtitle")
            .collect::<Vec<_>>();
        if audio.len() > 1 {
            track_selector(ui, "Audio", &audio, &mut choices.audio, false, None);
        }
        if !subtitles.is_empty() {
            #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
            let hdr = (Host::native_video_requested()
                && choices.audio.is_none()
                && streams.iter().any(|track| {
                    track.kind == "Video" && track.video_range.as_deref() == Some("HDR")
                }))
            .then_some(source);
            #[cfg(not(all(target_os = "linux", feature = "gstreamer-player")))]
            let hdr = None;
            track_selector(
                ui,
                "Subtitles",
                &subtitles,
                &mut choices.subtitle,
                true,
                hdr,
            );
        }
        let mut playback = choices.clone();
        if playback.audio.is_some() || playback.subtitle.is_some() {
            playback.source = Some(source.id.clone());
        }
        return playback;
    }
    PlaybackOptions::default()
}

fn track_name(track: &MediaStream) -> String {
    track.display_title.clone().unwrap_or_else(|| {
        track
            .codec
            .as_deref()
            .map_or_else(|| format!("Track {}", track.index), str::to_uppercase)
    })
}

fn track_selector(
    ui: &mut egui::Ui,
    label: &str,
    tracks: &[&MediaStream],
    index: &mut Option<i32>,
    off: bool,
    hdr: Option<&ItemMediaSource>,
) {
    let selected = match *index {
        Some(-1) => "Off".to_owned(),
        Some(index) => tracks
            .iter()
            .find(|track| track.index == index)
            .map_or_else(|| "Default".into(), |track| track_name(track)),
        None => "Default".to_owned(),
    };
    let selected_hdr = subtitle_preserves_hdr(hdr, *index);
    ui.horizontal(|ui| {
        ui.weak(label);
        let mut combo = egui::ComboBox::from_id_salt(label);
        if off {
            combo = combo.height((ui.ctx().screen_rect().height() * 0.45).min(360.0));
        }
        let selector = combo
            .selected_text(track_option_text(ui, &selected, selected_hdr))
            .show_ui(ui, |ui| {
                let mut option = |ui: &mut egui::Ui, choice, name: &str| {
                    let preserves_hdr = subtitle_preserves_hdr(hdr, choice);
                    let response = ui.selectable_value(
                        index,
                        choice,
                        track_option_text(ui, name, preserves_hdr),
                    );
                    let response = flow_qa::control(response, name, "option", label);
                    if preserves_hdr == Some(true) {
                        response.on_hover_text(hdr_option_tooltip());
                    }
                };
                option(ui, None, "Default");
                if off {
                    option(ui, Some(-1), "Off");
                }
                for track in tracks {
                    option(ui, Some(track.index), &track_name(track));
                }
            });
        let response = flow_qa::control(selector.response, label, "select", "Playback options");
        if selected_hdr == Some(true) {
            response.on_hover_text(hdr_option_tooltip());
        }
    });
}

fn subtitle_preserves_hdr(source: Option<&ItemMediaSource>, choice: Option<i32>) -> Option<bool> {
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    {
        let source = source?;
        let index = choice.or(source.default_subtitle_stream_index)?;
        if index == -1 {
            return Some(true);
        }
        let track = source
            .media_streams
            .iter()
            .find(|track| track.kind == "Subtitle" && track.index == index)?;
        track.codec.as_ref()?;
        (crate::jellyfin::wayland_subtitle_extension(track).is_some()
            || (track.is_external != Some(true)
                && track
                    .codec
                    .as_deref()
                    .is_some_and(|codec| codec.eq_ignore_ascii_case("dvbsub"))))
        .then_some(true)
    }
    #[cfg(not(all(target_os = "linux", feature = "gstreamer-player")))]
    {
        let _ = (source, choice);
        None
    }
}

fn track_option_text(ui: &egui::Ui, name: &str, preserves_hdr: Option<bool>) -> egui::WidgetText {
    if preserves_hdr != Some(true) {
        return name.into();
    }
    let mut text = egui::text::LayoutJob::default();
    egui::RichText::new(name).append_to(
        &mut text,
        ui.style(),
        egui::FontSelection::Default,
        egui::Align::Center,
    );
    egui::RichText::new("   HDR")
        .size(11.0)
        .strong()
        .color(ui.visuals().hyperlink_color)
        .append_to(
            &mut text,
            ui.style(),
            egui::FontSelection::Default,
            egui::Align::Center,
        );
    text.into()
}

fn hdr_option_tooltip() -> &'static str {
    "Keeps HDR when the video can Direct Play"
}

pub(super) fn rows(
    ui: &mut egui::Ui,
    home: &Home,
    artwork: &mut Artwork,
    items: &[Item],
) -> Option<Action> {
    let mut picked = None;
    for item in items {
        ui.push_id(&item.id, |ui| {
            if let Some(action) = row(ui, home, artwork, item) {
                picked = Some(action);
            }
        });
    }
    picked
}

fn row(ui: &mut egui::Ui, home: &Home, artwork: &mut Artwork, item: &Item) -> Option<Action> {
    let width = ui.available_width();
    let thumbnail_width = (0.34 * width).min(155.0);
    let thumbnail_height = thumbnail_width * 9.0 / 16.0;
    let height = thumbnail_height.max(72.0) + 12.0;
    let (rect, layout) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let thumbnail = Rect::from_min_size(
        rect.left_center() - vec2(0.0, thumbnail_height * 0.5),
        vec2(thumbnail_width, thumbnail_height),
    );
    let artwork_target = flow_qa::control(
        ui.interact(thumbnail, layout.id.with("artwork"), Sense::click()),
        item.title(),
        "card",
        GROUP,
    );
    let play_size = thumbnail.height().min(42.0);
    let play = ui.interact(
        Rect::from_center_size(thumbnail.center(), vec2(play_size, play_size)),
        layout.id.with("play"),
        if item.playable() {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let play_label = if item.resume_ms() > 0 {
        "Resume"
    } else {
        "Play"
    };
    let play = flow_qa::control(
        play,
        &format!("{play_label} · {}", item.title()),
        "button",
        GROUP,
    );
    ui.painter()
        .rect_filled(thumbnail, 4.0, Color32::from_gray(39));
    artwork.paint(ui, thumbnail, item.image(true, false), true);
    if item.played() {
        let center = thumbnail.right_top() + vec2(-10.0, 10.0);
        ui.painter()
            .circle_filled(center, 8.0, Color32::from_rgb(0, 164, 220));
        ui.painter().line(
            vec![
                center + vec2(-3.0, 0.5),
                center + vec2(-0.5, 3.0),
                center + vec2(4.0, -2.5),
            ],
            egui::Stroke::new(1.5_f32, Color32::WHITE),
        );
    }
    if item.playable() {
        let center = thumbnail.center();
        ui.painter()
            .circle_filled(center, 17.0, Color32::from_black_alpha(180));
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            char::from_u32(Icon::Play as u32).unwrap(),
            FontId::new(23.0, FontFamily::Name("Material Icons".into())),
            Color32::WHITE,
        );
    }
    if let Some(duration) = item.duration_ms().filter(|duration| *duration > 0)
        && item.resume_ms() > 0
    {
        let progress = (item.resume_ms() as f32 / duration as f32).clamp(0.0, 1.0);
        ui.painter().rect_filled(
            Rect::from_min_size(
                thumbnail.left_bottom() - vec2(0.0, 3.0),
                vec2(thumbnail_width * progress, 3.0),
            ),
            0.0,
            Color32::from_rgb(0, 164, 220),
        );
    }

    let button = |ui: &mut egui::Ui, x, label: &str, icon| {
        flow_qa::control(
            ui.put(
                Rect::from_center_size(pos2(x, rect.center().y), vec2(40.0, 42.0)),
                egui::Button::new(glyph(icon, 20.0)).frame(false),
            ),
            &format!("{label} · {}", item.title()),
            "button",
            GROUP,
        )
        .on_hover_text(label)
    };
    let more = button(ui, rect.right() - 20.0, "More", Icon::More);
    let desktop = !cfg!(target_os = "android") && width > 500.0;
    let text_right = rect.right() - if desktop { 163.0 } else { 84.0 };
    let text = Rect::from_min_max(
        thumbnail.right_top() + vec2(13.0, 0.0),
        pos2(text_right, thumbnail.bottom() + 4.0),
    );
    let mut action = artwork_target.clicked().then(|| Action::Open(item.clone()));
    if text.is_positive() {
        ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(text));
            let title = item.index_number.map_or_else(
                || item.title().into(),
                |index| format!("{index}. {}", item.title()),
            );
            let title = egui::Label::new(egui::RichText::new(title).size(17.0)).truncate();
            if desktop {
                ui.add(title);
            } else {
                let title = ui.add(title.sense(Sense::click()));
                if flow_qa::control(title, item.title(), "link", GROUP).clicked() {
                    action = Some(Action::Open(item.clone()));
                }
            }
            if let Some(duration) = item.duration_ms().filter(|duration| *duration > 0) {
                let runtime = egui::Label::new(
                    egui::RichText::new(format!("{}m", (duration + 59_999) / 60_000)).weak(),
                );
                if ui
                    .add(if desktop {
                        runtime
                    } else {
                        runtime.sense(Sense::click())
                    })
                    .clicked()
                {
                    action = Some(Action::Open(item.clone()));
                }
            }
            if let Some(overview) = item
                .overview
                .as_ref()
                .filter(|overview| !overview.is_empty())
            {
                let body = egui::Label::new(egui::RichText::new(overview).weak()).truncate();
                if ui
                    .add(if desktop {
                        body
                    } else {
                        body.sense(Sense::click())
                    })
                    .clicked()
                {
                    action = Some(Action::Open(item.clone()));
                }
            }
        });
    }
    if desktop {
        if button(ui, rect.right() - 140.0, "Info", Icon::Info).clicked() {
            action = Some(Action::Open(item.clone()));
        }
        let label = if item.played() {
            "Mark as unplayed"
        } else {
            "Mark as played"
        };
        let mark = button(ui, rect.right() - 100.0, label, Icon::Mark);
        if item.played() {
            ui.painter().circle_stroke(
                mark.rect.center(),
                13.0,
                egui::Stroke::new(1.0_f32, Color32::from_rgb(0, 164, 220)),
            );
        }
        if mark.clicked() {
            action = Some(Action::Change(item.clone(), Change::Played(!item.played())));
        }
    }
    let favorite = item.favorite();
    let (label, icon) = if favorite {
        ("Remove from favorites", Icon::Favorite)
    } else {
        ("Add to favorites", Icon::Unfavorite)
    };
    if button(ui, rect.right() - 60.0, label, icon).clicked() {
        action = Some(Action::Change(item.clone(), Change::Favorite(!favorite)));
    }
    home.item_menu(ui, egui::Popup::menu(&more), item)
        .or_else(|| {
            play.clicked()
                .then(|| Action::Play(item.clone(), Play::Resume))
        })
        .or(action)
}
