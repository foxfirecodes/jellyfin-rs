use crate::cache::Cache;
use crate::jellyfin::{Client, ImageRef, Item, ItemKind};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, StrokeKind, TextureHandle, Vec2};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
};

const TEXTURE_LIMIT: usize = 144;
type Image = (ImageRef, Option<image::RgbaImage>);
pub(super) type CachedImage = (ImageRef, image::RgbaImage);

pub(super) enum BrowseAction {
    Open(Item),
    Play(Item),
}

#[derive(Debug, PartialEq, Eq)]
enum WatchBadge {
    Unwatched(u32),
    Watched,
}

impl WatchBadge {
    fn for_item(item: &Item) -> Option<Self> {
        let data = item.user_data.as_ref()?;
        let video = item.media_type.as_deref() == Some("Video")
            && !matches!(item.kind, ItemKind::TvChannel | ItemKind::Program);
        if !(video
            || matches!(
                item.kind,
                ItemKind::Movie
                    | ItemKind::Episode
                    | ItemKind::Video
                    | ItemKind::Series
                    | ItemKind::Season
                    | ItemKind::BoxSet
                    | ItemKind::Folder
                    | ItemKind::AudioBook
                    | ItemKind::Book
            ))
        {
            return None;
        }
        if let Some(count) = data.unplayed_item_count.filter(|&count| count > 0) {
            Some(Self::Unwatched(count))
        } else if item.played() || data.played_percentage.is_some_and(|value| value >= 100.0) {
            Some(Self::Watched)
        } else {
            None
        }
    }
}

pub(super) fn watch_badge(ui: &egui::Ui, poster: Rect, item: &Item) {
    match WatchBadge::for_item(item) {
        Some(WatchBadge::Unwatched(count)) => badge(ui, poster, Some(count)),
        Some(WatchBadge::Watched) => badge(ui, poster, None),
        None => {}
    }
}

pub(super) fn check_mark(ui: &egui::Ui, center: Pos2, color: Color32) {
    ui.painter().add(egui::Shape::line(
        vec![
            center + egui::vec2(-5.0, 0.0),
            center + egui::vec2(-1.0, 4.0),
            center + egui::vec2(5.0, -4.0),
        ],
        Stroke::new(1.75_f32, color),
    ));
}

pub(super) fn badge(ui: &egui::Ui, poster: Rect, count: Option<u32>) {
    let center = poster.right_top() + egui::vec2(-14.0, 14.0);
    ui.painter()
        .circle_filled(center, 11.0, Color32::from_rgb(0, 164, 220));
    if let Some(count) = count {
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            if count >= 100 {
                "99+".into()
            } else {
                count.to_string()
            },
            egui::FontId::proportional(12.0),
            Color32::WHITE,
        );
    } else {
        check_mark(ui, center, Color32::WHITE);
    }
}

pub struct Artwork {
    request: mpsc::SyncSender<ImageRef>,
    result: mpsc::Receiver<Image>,
    entries: HashMap<ImageRef, Entry>,
    frame: u64,
}

struct Entry {
    texture: Option<TextureHandle>,
    last_seen: u64,
}

impl Artwork {
    pub fn new(
        ctx: &egui::Context,
        client: &Client,
        cache: Option<Arc<Cache>>,
        warmed: Vec<CachedImage>,
    ) -> Self {
        let (request, work) = mpsc::sync_channel::<ImageRef>(40);
        let (send, result) = mpsc::channel();
        let work = Arc::new(Mutex::new(work));
        for _ in 0..3 {
            let (work, send, ctx, client, cache) = (
                work.clone(),
                send.clone(),
                ctx.clone(),
                client.clone(),
                cache.clone(),
            );
            std::thread::spawn(move || {
                loop {
                    let next = work.lock().unwrap().recv();
                    let Ok(image) = next else {
                        break;
                    };
                    let decoded = cache
                        .as_deref()
                        .and_then(|cache| cached(cache, &image))
                        .or_else(|| {
                            let bytes = client.artwork(&image).ok()?;
                            let decoded = decode(&bytes)?;
                            if let Some(cache) = &cache {
                                cache.save_artwork(&image, &bytes);
                            }
                            Some(decoded)
                        });
                    if send.send((image, decoded)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self {
            request,
            result,
            entries: warmed
                .into_iter()
                .map(|(id, image)| {
                    let texture = Some(texture(ctx, &id, image));
                    (
                        id,
                        Entry {
                            texture,
                            last_seen: 0,
                        },
                    )
                })
                .collect(),
            frame: 0,
        }
    }

    pub fn receive(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        for (id, image) in self.result.try_iter() {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.texture = image.map(|image| texture(ctx, &id, image));
            }
        }
        if self.entries.len() > TEXTURE_LIMIT {
            let mut seen: Vec<_> = self
                .entries
                .iter()
                .map(|(id, entry)| (entry.last_seen, id.clone()))
                .collect();
            seen.sort_unstable_by_key(|(frame, _)| *frame);
            for (_, id) in seen.into_iter().take(self.entries.len() - TEXTURE_LIMIT) {
                self.entries.remove(&id);
            }
        }
    }

    pub fn grid(&mut self, ui: &mut egui::Ui, items: &[Item]) -> Option<BrowseAction> {
        let mut clicked = None;
        let width = ui.available_width();
        let spacing = ui.spacing().item_spacing.x;
        let columns = ((width + spacing) / 156.0).floor().max(1.0) as usize;
        let card_width = ((width - (columns - 1) as f32 * spacing) / columns as f32).min(215.0);
        let card_height = card_width * 1.38 + 52.0;
        for row in items.chunks(columns) {
            ui.horizontal(|ui| {
                for item in row {
                    let (rect, response) = ui.allocate_exact_size(
                        Vec2::new(card_width, card_height),
                        egui::Sense::click(),
                    );
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    if let Some(action) = self.card(ui, rect, response, item) {
                        clicked = Some(action);
                    }
                }
            });
        }
        clicked
    }

    fn card(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        response: egui::Response,
        item: &Item,
    ) -> Option<BrowseAction> {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), item.title())
        });
        let response = super::flow_qa::control(response, item.title(), "card", "Items");
        let poster = Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.bottom() - 52.0));
        let painter = ui.painter();
        painter.rect_filled(poster, 6, Color32::from_rgb(35, 44, 63));
        if !self.paint(ui, poster, item.image(false, false), false) {
            let initials: String = item
                .title()
                .split_whitespace()
                .take(2)
                .filter_map(|word| word.chars().next())
                .collect();
            painter.text(
                poster.center(),
                egui::Align2::CENTER_CENTER,
                initials,
                egui::FontId::proportional(37.0),
                Color32::from_rgb(136, 156, 189),
            );
        }
        if item.resume_ms() > 0
            && let Some(duration) = item.duration_ms().filter(|duration| *duration > 0)
        {
            let progress = (item.resume_ms() as f32 / duration as f32).clamp(0.0, 1.0);
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(poster.left(), poster.bottom() - 4.0),
                    Pos2::new(poster.left() + progress * poster.width(), poster.bottom()),
                ),
                0,
                Color32::from_rgb(89, 173, 243),
            );
        }
        if response.hovered() || response.has_focus() {
            painter.rect_stroke(
                poster,
                6,
                Stroke::new(2.0_f32, Color32::from_rgb(100, 176, 240)),
                StrokeKind::Inside,
            );
        }
        watch_badge(ui, poster, item);
        let play = Self::play_button(
            ui,
            poster.right_bottom() - Vec2::splat(21.0),
            &response,
            item,
        );
        let subtitle = item.subtitle();
        for (text, size, offset, color) in [
            (item.title(), 16.0, 7.0, ui.visuals().text_color()),
            (
                subtitle.as_str(),
                13.0,
                28.0,
                Color32::from_rgb(174, 187, 211),
            ),
        ] {
            if text.is_empty() {
                continue;
            }
            Self::text(
                ui,
                Pos2::new(rect.left(), poster.bottom() + offset),
                rect.width(),
                text,
                size,
                color,
            );
        }
        let clicked = response.clicked();
        response.on_hover_text(item.title());
        if play {
            Some(BrowseAction::Play(item.clone()))
        } else {
            clicked.then(|| BrowseAction::Open(item.clone()))
        }
    }

    pub fn list(&mut self, ui: &mut egui::Ui, items: &[Item]) -> Option<BrowseAction> {
        let mut picked = None;
        for item in items {
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), egui::Sense::click());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let response = super::flow_qa::control(response, item.title(), "card", "Items");
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), item.title())
            });
            let visual = ui.style().interact(&response);
            if response.hovered() || response.has_focus() {
                ui.painter()
                    .rect_filled(rect, visual.corner_radius, visual.bg_fill);
            }
            let poster = Rect::from_min_size(rect.min + Vec2::new(6.0, 4.0), Vec2::new(38.0, 56.0));
            ui.painter()
                .rect_filled(poster, 3, Color32::from_rgb(35, 44, 63));
            self.paint(ui, poster, item.image(false, false), true);
            watch_badge(ui, poster, item);
            let left = poster.right() + 12.0;
            let width = (rect.right() - left - 48.0).max(0.0);
            Self::text(
                ui,
                Pos2::new(left, rect.top() + 10.0),
                width,
                item.title(),
                16.0,
                ui.visuals().text_color(),
            );
            Self::text(
                ui,
                Pos2::new(left, rect.top() + 34.0),
                width,
                &item.subtitle(),
                13.0,
                ui.visuals().weak_text_color(),
            );
            ui.painter().hline(
                rect.x_range(),
                rect.bottom(),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            if Self::play_button(
                ui,
                Pos2::new(rect.right() - 23.0, rect.center().y),
                &response,
                item,
            ) {
                picked = Some(BrowseAction::Play(item.clone()));
            } else if response.clicked() {
                picked = Some(BrowseAction::Open(item.clone()));
            }
            response.on_hover_text(item.title());
        }
        picked
    }

    fn text(ui: &egui::Ui, position: Pos2, width: f32, text: &str, size: f32, color: Color32) {
        let painter = ui.painter();
        let mut layout = egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            egui::FontId::proportional(size),
            color,
        );
        layout.wrap.max_width = width;
        layout.wrap.max_rows = 1;
        layout.wrap.break_anywhere = true;
        painter.galley(position, painter.layout_job(layout), color);
    }

    fn play_button(ui: &egui::Ui, center: Pos2, response: &egui::Response, item: &Item) -> bool {
        let painter = ui.painter();
        if matches!(
            item.kind,
            crate::jellyfin::ItemKind::Movie | crate::jellyfin::ItemKind::Video
        ) {
            let rect = Rect::from_center_size(center, Vec2::splat(36.0));
            let play = ui.interact(rect, response.id.with("play"), egui::Sense::click());
            let label = format!("Play {}", item.title());
            let play = super::flow_qa::control(play, &label, "button", "Items");
            play.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label)
            });
            painter.circle_filled(
                center,
                18.0,
                Color32::from_black_alpha(if play.hovered() { 240 } else { 180 }),
            );
            painter.add(egui::Shape::convex_polygon(
                vec![
                    center + Vec2::new(-4.0, -7.0),
                    center + Vec2::new(7.0, 0.0),
                    center + Vec2::new(-4.0, 7.0),
                ],
                Color32::WHITE,
                Stroke::NONE,
            ));
            play.clicked()
        } else {
            false
        }
    }

    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        image: Option<ImageRef>,
        cover: bool,
    ) -> bool {
        let Some(image) = image else {
            return false;
        };
        if !self.entries.contains_key(&image) {
            if self.request.try_send(image.clone()).is_err() {
                return false;
            }
            self.entries.insert(
                image.clone(),
                Entry {
                    texture: None,
                    last_seen: self.frame,
                },
            );
        }
        let entry = self.entries.get_mut(&image).expect("image is queued");
        entry.last_seen = self.frame;
        let Some(texture) = &entry.texture else {
            return false;
        };
        let source = texture.size_vec2();
        let scale_x = rect.width() / source.x;
        let scale_y = rect.height() / source.y;
        if cover {
            let visible = rect.size() / (source * scale_x.max(scale_y));
            let uv = Rect::from_center_size(Pos2::new(0.5, 0.5), visible);
            ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
        } else {
            let fitted = Rect::from_center_size(rect.center(), source * scale_x.min(scale_y));
            ui.painter().image(
                texture.id(),
                fitted,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        true
    }
}

pub(super) fn cached(cache: &Cache, image: &ImageRef) -> Option<image::RgbaImage> {
    decode(&cache.load_artwork(image)?)
}

pub(super) fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

fn texture(ctx: &egui::Context, id: &ImageRef, image: image::RgbaImage) -> TextureHandle {
    let size = [image.width() as usize, image.height() as usize];
    ctx.load_texture(
        format!("{}:{}", id.item_id, id.kind),
        egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
        egui::TextureOptions::LINEAR,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn indicator(kind: &str, data: Value) -> Option<WatchBadge> {
        let item = serde_json::from_value(json!({
            "Id": "fixture", "Name": "Signal", "Type": kind, "UserData": data,
        }))
        .unwrap();
        WatchBadge::for_item(&item)
    }

    #[test]
    fn movie_badge_requires_completed_watch_state() {
        assert_eq!(indicator("Movie", Value::Null), None);
        assert_eq!(indicator("Movie", json!({"PlayedPercentage": 50})), None);
        assert_eq!(
            indicator("Movie", json!({"Played": true})),
            Some(WatchBadge::Watched)
        );
        assert_eq!(
            indicator("Movie", json!({"PlayedPercentage": 100})),
            Some(WatchBadge::Watched)
        );
    }

    #[test]
    fn series_and_seasons_show_unwatched_counts_then_a_checkmark() {
        for kind in ["Series", "Season"] {
            assert_eq!(
                indicator(kind, json!({"Played": true, "UnplayedItemCount": 2})),
                Some(WatchBadge::Unwatched(2))
            );
            assert_eq!(
                indicator(kind, json!({"Played": true, "UnplayedItemCount": 0})),
                Some(WatchBadge::Watched)
            );
            assert_eq!(indicator(kind, json!({"UnplayedItemCount": 0})), None);
        }
    }
}
