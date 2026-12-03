use crate::{
    jellyfin::timeline::{Tiles, Timeline},
    job::Job,
};
use eframe::egui::{
    self, Color32, ColorImage, FontId, Pos2, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Images {
    pending: Option<(Tiles, u32, Job<ColorImage>)>,
    ready: Option<(Tiles, u32, TextureHandle)>,
    failed: Option<(Tiles, u32, Instant)>,
}

impl Images {
    fn at(&mut self, ctx: &egui::Context, source: &Tiles, index: u32) -> Option<&TextureHandle> {
        if let Some(result) = self.pending.as_ref().and_then(|(_, _, job)| job.take()) {
            let (requested, tile, _) = self.pending.take().expect("the pending tile responded");
            if &requested == source && tile == index {
                match result {
                    Ok(image) => {
                        let handle =
                            ctx.load_texture("seek-preview", image, TextureOptions::LINEAR);
                        self.ready = Some((requested, tile, handle));
                    }
                    Err(_) => self.failed = Some((requested, tile, Instant::now())),
                }
            }
        }
        if let Some((cached, tile, texture)) = &self.ready
            && cached == source
            && *tile == index
        {
            return Some(texture);
        }
        let recovering = self.failed.as_ref().is_some_and(|(failed, tile, at)| {
            failed == source && *tile == index && at.elapsed() < Duration::from_secs(2)
        });
        if self.pending.is_none() && !recovering {
            let request = source.clone();
            self.pending = Some((
                source.clone(),
                index,
                Job::start(ctx, move || request.image(index)),
            ));
        }
        None
    }
}

pub(super) struct Preview<'a> {
    pub duration: i64,
    pub timeline: Option<&'a Timeline>,
    pub images: &'a mut Images,
}

impl Preview<'_> {
    pub fn paint(self, ui: &Ui, anchor: Pos2, millis: i64) {
        let galley = ui.painter().layout_no_wrap(
            super::timestamp(millis),
            FontId::proportional(14.0),
            Color32::WHITE,
        );
        let label_size = galley.size() + vec2(14.0, 8.0);
        let bounds = ui.clip_rect().shrink(2.0);
        let clamp_x = |width: f32| {
            anchor.x.clamp(
                bounds.left() + width / 2.0,
                (bounds.right() - width / 2.0).max(bounds.left() + width / 2.0),
            )
        };
        let mut center_x = clamp_x(label_size.x);
        if let Some(source) = self.timeline.and_then(|timeline| timeline.tiles.as_ref()) {
            let (tile, column, row) = source.layout.location(millis);
            if let Some(texture) = self.images.at(ui.ctx(), source, tile) {
                let size = vec2(
                    160.0,
                    160.0 * source.layout.height as f32 / source.layout.width as f32,
                );
                let size = size * (100.0_f32 / size.y).min(1.0);
                center_x = clamp_x(size.x.max(label_size.x));
                let bottom = anchor.y - label_size.y - 3.0;
                let rect =
                    Rect::from_min_size(pos2(center_x - size.x / 2.0, bottom - size.y), size);
                let (cols, rows) = (
                    source.layout.tile_width as f32,
                    source.layout.tile_height as f32,
                );
                let uv = Rect::from_min_max(
                    pos2(column as f32 / cols, row as f32 / rows),
                    pos2((column + 1) as f32 / cols, (row + 1) as f32 / rows),
                );
                ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
            }
        }
        let label =
            Rect::from_center_size(pos2(center_x, anchor.y - label_size.y / 2.0), label_size);
        ui.painter().rect_filled(label, 4, Color32::from_gray(24));
        ui.painter()
            .galley(label.center() - galley.size() / 2.0, galley, Color32::WHITE);
    }
}
