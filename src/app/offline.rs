use super::{artwork, error_label, flow_qa, primary_button, scroll, timestamp};
use crate::{
    cache::account_directory,
    jellyfin::{
        Client, Item, PlaybackPosition,
        downloads::{ARTWORK, Downloaded, Progress, VIDEO},
    },
    job::Job,
    platform::{Host, PlaybackIntent, Player, PlayerStatus},
    storage,
};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, TextureHandle};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use uuid::Uuid;

pub(super) struct Downloads {
    root: Option<PathBuf>,
    shelf: Option<Shelf>,
}

impl Downloads {
    pub fn new(settings: Option<&Path>) -> Self {
        let root = settings
            .and_then(Path::parent)
            .map(|path| path.join("downloads-v1"));
        if let Some(root) = &root {
            let _ = remove_directory(&root.join("incomplete"));
        }
        Self { root, shelf: None }
    }

    pub fn retain_owner(&mut self, owner: Option<&str>) {
        if self
            .shelf
            .as_ref()
            .is_some_and(|shelf| Some(shelf.owner.as_str()) != owner)
        {
            self.shelf = None;
        }
    }

    pub fn open(&mut self, owner: &str) -> Result<()> {
        self.shelf_for(owner)?.visible = true;
        Ok(())
    }

    pub fn add(&mut self, client: &Client, item: &Item) -> Result<()> {
        let shelf = self.shelf_for(&client.download_owner())?;
        if !shelf.entries.iter().any(|entry| entry.item_id == item.id) {
            shelf.entries.push(Entry {
                id: Uuid::new_v4(),
                item_id: item.id.clone(),
                title: item.playback_title(),
                state: State::Queued,
                resume_ms: 0,
            });
            if let Err(error) = shelf.save() {
                shelf.entries.pop();
                return Err(error);
            }
        }
        shelf.visible = true;
        Ok(())
    }

    fn shelf_for(&mut self, owner: &str) -> Result<&mut Shelf> {
        self.retain_owner(Some(owner));
        if self.shelf.is_none() {
            let root = self
                .root
                .as_deref()
                .context("Download storage is unavailable")?;
            self.shelf = Some(Shelf::open(root, owner)?);
        }
        Ok(self.shelf.as_mut().unwrap())
    }

    pub fn input(&mut self, host: &Host) -> bool {
        let Some(shelf) = self.shelf.as_mut().filter(|shelf| shelf.visible) else {
            return false;
        };
        while let Ok(Some(intent)) = host.take_playback_intent() {
            if matches!(intent, PlaybackIntent::Stop) {
                shelf.stop();
            }
        }
        if host.take_back().unwrap_or(false) {
            if shelf.player.is_some() {
                shelf.stop();
            } else {
                shelf.visible = false;
            }
        }
        true
    }

    pub fn update(
        &mut self,
        ctx: &egui::Context,
        host: &Host,
        safe: egui::Margin,
        client: Option<&Client>,
    ) -> bool {
        let Some(shelf) = self.shelf.as_mut() else {
            return false;
        };
        shelf.poll(ctx, client);
        let visible = shelf.visible;
        if visible {
            shelf.draw(ctx, host, safe, client.is_some());
        }
        visible
    }
}

#[derive(Deserialize, Serialize)]
struct Entry {
    id: Uuid,
    item_id: String,
    title: String,
    state: State,
    #[serde(skip)]
    resume_ms: i64,
}

#[derive(Deserialize, Serialize)]
enum State {
    Queued,
    Cancelled,
    Interrupted,
    Failed(String),
    Ready(Box<Downloaded>),
}

struct Transfer {
    id: Uuid,
    cancel: Option<oneshot::Sender<()>>,
    progress: Arc<Mutex<Progress>>,
    result: Job<(Staging, Downloaded)>,
}

// The worker owns incomplete media until the shelf accepts the result.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = remove_directory(&self.0);
    }
}

struct Shelf {
    owner: String,
    folder: PathBuf,
    incomplete: PathBuf,
    entries: Vec<Entry>,
    posters: HashMap<Uuid, Option<TextureHandle>>,
    transfer: Option<Transfer>,
    player: Option<LocalPlayer>,
    visible: bool,
    message: Option<String>,
}

impl Shelf {
    fn open(root: &Path, owner: &str) -> Result<Self> {
        let folder = root.join(account_directory(owner));
        let entries_path = folder.join("entries.json");
        let entries = match fs::read(entries_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Could not read your downloads")?,
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        let mut shelf = Self {
            owner: owner.to_owned(),
            folder,
            incomplete: root.join("incomplete"),
            entries,
            posters: HashMap::new(),
            transfer: None,
            player: None,
            visible: false,
            message: None,
        };
        let mut changed = false;
        for entry in &mut shelf.entries {
            if matches!(entry.state, State::Queued) {
                entry.state = State::Interrupted;
                changed = true;
            }
            let path = shelf.folder.join(entry.id.to_string());
            if matches!(entry.state, State::Ready(_)) && !path.join(VIDEO).is_file() {
                entry.state = State::Failed("Downloaded video could not be found".into());
                changed = true;
            }
            if !matches!(entry.state, State::Ready(_)) {
                remove_directory(&path)?;
            } else {
                entry.resume_ms = read_position(&path.join("resume.json"));
            }
        }
        if changed {
            shelf.save()?;
        }
        Ok(shelf)
    }

    fn save(&self) -> Result<()> {
        storage::write_json(&self.folder.join("entries.json"), &self.entries)
            .context("Could not save downloads")
    }

    fn poll(&mut self, ctx: &egui::Context, client: Option<&Client>) {
        if let Some(player) = &self.player {
            match player.player.status() {
                PlayerStatus::Playing { position, .. } => player.capture(position, false),
                PlayerStatus::Finished {
                    position,
                    completed,
                    error,
                } => {
                    let id = player.id;
                    player.capture(
                        if completed {
                            PlaybackPosition {
                                millis: 0,
                                paused: true,
                            }
                        } else {
                            position
                        },
                        true,
                    );
                    self.player = None;
                    if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                        entry.resume_ms =
                            read_position(&self.folder.join(id.to_string()).join("resume.json"));
                    }
                    self.message = error;
                }
                PlayerStatus::Loading => {}
            }
        }
        if let Some(result) = self
            .transfer
            .as_ref()
            .and_then(|active| active.result.take())
        {
            let active = self.transfer.take().unwrap();
            if active.cancel.is_some() {
                if let Err(error) = self.finish_transfer(active.id, result) {
                    self.message = Some(format!("{error:#}"));
                }
            }
        }
        if self.transfer.is_none()
            && let Some(client) = client.filter(|client| client.download_owner() == self.owner)
            && let Some(entry) = self
                .entries
                .iter()
                .find(|entry| matches!(entry.state, State::Queued))
        {
            let id = entry.id;
            let item_id = entry.item_id.clone();
            let path = self.incomplete.join(Uuid::new_v4().to_string());
            let client = client.clone();
            let (cancel, cancelled) = oneshot::channel();
            let progress = Arc::new(Mutex::new(Progress::default()));
            let result = Job::start(ctx, {
                let progress = progress.clone();
                move || {
                    fs::create_dir_all(&path)?;
                    let staging = Staging(path);
                    let downloaded =
                        client.download_offline(&item_id, &staging.0, &progress, cancelled)?;
                    Ok((staging, downloaded))
                }
            });
            self.transfer = Some(Transfer {
                id,
                cancel: Some(cancel),
                progress,
                result,
            });
        }
    }

    fn finish_transfer(&mut self, id: Uuid, result: Result<(Staging, Downloaded)>) -> Result<()> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .context("Downloaded item was removed")?;
        let destination = self.folder.join(id.to_string());
        self.entries[index].state = match result.and_then(|(stage, metadata)| {
            fs::rename(&stage.0, &destination)?;
            Ok(metadata)
        }) {
            Ok(metadata) => {
                self.entries[index].title = metadata.item.playback_title();
                State::Ready(Box::new(metadata))
            }
            Err(error) => State::Failed(format!("{error:#}")),
        };
        if let Err(error) = self.save() {
            self.entries[index].state = State::Failed(error.to_string());
            remove_directory(&destination)?;
            return Err(error);
        }
        Ok(())
    }

    fn play(&mut self, host: &Host, index: usize) -> Result<()> {
        let entry = &self.entries[index];
        let State::Ready(download) = &entry.state else {
            return Ok(());
        };
        let path = self.folder.join(entry.id.to_string());
        ensure!(
            path.join(VIDEO).is_file(),
            "Downloaded video could not be found"
        );
        let url = local_url(&path.join(VIDEO))?;
        let subtitles: Vec<_> = download
            .subtitles
            .iter()
            .filter_map(|subtitle| {
                let file = path.join(subtitle.filename());
                file.is_file().then(|| local_url(&file).ok()).flatten().map(|url| json!({
                "id": subtitle.filename(), "url": url,
                "mime": subtitle.mime, "label": subtitle.label, "language": subtitle.language,
            }))
            })
            .collect();
        let selected = download
            .subtitle
            .map(|index| format!("subtitle-{index}"))
            .filter(|id| {
                subtitles
                    .iter()
                    .any(|track| track["id"].as_str() == Some(id))
            });
        let embedded = if selected.is_some() {
            None
        } else if download.subtitle == Some(-1) {
            Some(-1)
        } else {
            download
                .embedded_subtitle
                .and_then(|ordinal| i32::try_from(ordinal).ok())
        };
        let options = json!({
            "subtitles": subtitles, "audio": download.audio, "subtitle": embedded, "sidecar": selected.unwrap_or_default(),
        });
        let resume = path.join("resume.json");
        let position = read_position(&resume);
        let artwork = fs::read(path.join(ARTWORK)).ok();
        let player = Player::show_download(
            host,
            &download.item,
            &url,
            &options.to_string(),
            artwork.as_deref(),
            position,
        )?;
        let key = player.checkpoint_key();
        *POSITION.lock().unwrap() = Some(LocalPosition {
            key,
            resume,
            last: position,
        });
        self.player = Some(LocalPlayer {
            player,
            key,
            id: entry.id,
        });
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(player) = &self.player {
            if let PlayerStatus::Playing { position, .. } = player.player.status() {
                player.capture(position, true);
            }
            player.player.stop();
        }
    }

    fn draw(&mut self, ctx: &egui::Context, host: &Host, safe: egui::Margin, online: bool) {
        enum Action {
            Play(usize),
            Retry(usize),
            Cancel(usize),
            Delete(usize),
        }
        let mut action = None;
        let margin = egui::Margin {
            left: 18,
            right: 18,
            top: 10,
            bottom: 10,
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(safe + margin))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if flow_qa::button(ui, "Back").clicked() {
                        self.visible = false;
                    }
                    ui.heading("Downloads");
                });
                if let Some(message) = &self.message {
                    error_label(ui, message);
                }
                if self.entries.is_empty() {
                    ui.label("No downloaded videos");
                }
                scroll::list(
                    ui,
                    egui::ScrollArea::vertical(),
                    "offline-downloads",
                    |ui| {
                        for (index, entry) in self.entries.iter().enumerate() {
                            let path = self.folder.join(entry.id.to_string());
                            let active = self
                                .transfer
                                .as_ref()
                                .filter(|active| active.id == entry.id);
                            ui.horizontal_top(|ui| {
                                if matches!(&entry.state, State::Ready(_)) {
                                    let poster =
                                        self.posters.entry(entry.id).or_insert_with(|| {
                                            let bytes = fs::read(path.join(ARTWORK)).ok()?;
                                            let image = artwork::decode(&bytes)?;
                                            let size =
                                                [image.width() as usize, image.height() as usize];
                                            Some(ctx.load_texture(
                                                format!("offline-poster-{}", entry.id),
                                                egui::ColorImage::from_rgba_unmultiplied(
                                                    size,
                                                    image.as_raw(),
                                                ),
                                                egui::TextureOptions::LINEAR,
                                            ))
                                        });
                                    if let Some(poster) = poster {
                                        ui.add(
                                            egui::Image::new((poster.id(), poster.size_vec2()))
                                                .max_size(egui::vec2(55.0, 83.0)),
                                        );
                                    }
                                }
                                ui.vertical(|ui| {
                                    ui.strong(&entry.title);
                                    match &entry.state {
                                        State::Queued => {
                                            if let Some(active) = active {
                                                let progress = *active.progress.lock().unwrap();
                                                let mib = progress.bytes as f64 / (1024.0 * 1024.0);
                                                if let Some(total) =
                                                    progress.total.filter(|&total| total != 0)
                                                {
                                                    ui.add(
                                                        egui::ProgressBar::new(
                                                            (progress.bytes as f32 / total as f32)
                                                                .min(1.0),
                                                        )
                                                        .show_percentage(),
                                                    );
                                                } else if progress.bytes > 0 {
                                                    ui.weak(format!("{mib:.1} MiB downloaded"));
                                                } else {
                                                    ui.weak("Preparing download…");
                                                }
                                            } else {
                                                ui.weak("Queued");
                                            }
                                        }
                                        State::Cancelled => {
                                            ui.label("Cancelled");
                                        }
                                        State::Interrupted => {
                                            ui.label("Interrupted");
                                        }
                                        State::Failed(error) => {
                                            error_label(ui, error);
                                        }
                                        State::Ready(data) if data.missing_assets => {
                                            ui.label("Downloaded · some extras unavailable");
                                        }
                                        State::Ready(_) => {
                                            ui.label("Downloaded");
                                        }
                                    }
                                    ui.horizontal_wrapped(|ui| {
                                        if matches!(&entry.state, State::Ready(_)) {
                                            let position = entry.resume_ms;
                                            let name = if position > 0 {
                                                format!("Resume at {}", timestamp(position))
                                            } else {
                                                "Play".into()
                                            };
                                            if primary_button(ui, &name).clicked() {
                                                action = Some(Action::Play(index));
                                            }
                                        } else if matches!(&entry.state, State::Queued) {
                                            if flow_qa::button(ui, "Cancel").clicked() {
                                                action = Some(Action::Cancel(index));
                                            }
                                        } else if ui
                                            .add_enabled(
                                                online && active.is_none(),
                                                egui::Button::new("Retry"),
                                            )
                                            .clicked()
                                        {
                                            action = Some(Action::Retry(index));
                                        }
                                        if active.is_none()
                                            && flow_qa::button(ui, "Delete").clicked()
                                        {
                                            action = Some(Action::Delete(index));
                                        }
                                    });
                                });
                            });
                            ui.separator();
                        }
                    },
                );
            });
        let result = match action {
            Some(Action::Play(index)) => self.play(host, index),
            Some(Action::Retry(index)) => {
                let previous = std::mem::replace(&mut self.entries[index].state, State::Queued);
                let saved = self.save();
                if saved.is_err() {
                    self.entries[index].state = previous;
                }
                saved
            }
            Some(Action::Cancel(index)) => {
                if let Some(active) = &mut self.transfer
                    && active.id == self.entries[index].id
                    && let Some(cancel) = active.cancel.take()
                {
                    let _ = cancel.send(());
                }
                self.entries[index].state = State::Cancelled;
                self.save()
            }
            Some(Action::Delete(index)) => {
                let id = self.entries[index].id;
                remove_directory(&self.folder.join(id.to_string()))
                    .map_err(anyhow::Error::from)
                    .and_then(|()| {
                        self.entries.remove(index);
                        self.posters.remove(&id);
                        self.save()
                    })
            }
            None => return,
        };
        self.message = result.err().map(|error| format!("{error:#}"));
    }
}

fn local_url(path: &Path) -> Result<String> {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|()| anyhow::anyhow!("Could not open the downloaded media"))
}

fn remove_directory(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn read_position(path: &Path) -> i64 {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<i64>(&bytes).ok())
        .unwrap_or(0)
        .max(0)
}

struct LocalPlayer {
    player: Player,
    key: i64,
    id: Uuid,
}

impl LocalPlayer {
    fn capture(&self, position: PlaybackPosition, force: bool) {
        record_position(self.key, position.millis, force);
    }
}

impl Drop for LocalPlayer {
    fn drop(&mut self) {
        self.player.stop();
        let mut slot = POSITION.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|position| position.key == self.key)
        {
            *slot = None;
        }
    }
}

struct LocalPosition {
    key: i64,
    resume: PathBuf,
    last: i64,
}

static POSITION: Mutex<Option<LocalPosition>> = Mutex::new(None);

pub(crate) fn record_position(key: i64, millis: i64, force: bool) -> bool {
    let mut slot = POSITION.lock().unwrap();
    let Some(position) = slot.as_mut().filter(|position| position.key == key) else {
        return false;
    };
    if millis >= 0
        && (force || position.last.abs_diff(millis) >= 2000)
        && storage::write_json(&position.resume, &millis).is_ok()
    {
        position.last = millis;
    }
    true
}
