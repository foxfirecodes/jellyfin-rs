use eframe::egui;
use std::hash::Hash;

pub fn vertical<R>(
    ui: &mut egui::Ui,
    id: impl Hash,
    refreshing: bool,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool) {
    let scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
    #[cfg(target_os = "android")]
    return touch::show(
        ui,
        scroll,
        id,
        touch::Axis::Vertical,
        Some(refreshing),
        contents,
    );
    #[cfg(not(target_os = "android"))]
    {
        let _ = refreshing;
        (scroll.id_salt(id).show(ui, contents).inner, false)
    }
}

pub fn list<R>(
    ui: &mut egui::Ui,
    scroll: egui::ScrollArea,
    id: impl Hash,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    #[cfg(target_os = "android")]
    return touch::show(ui, scroll, id, touch::Axis::Vertical, None, contents).0;
    #[cfg(not(target_os = "android"))]
    scroll.id_salt(id).show(ui, contents).inner
}

#[cfg(target_os = "android")]
pub fn horizontal<R>(
    ui: &mut egui::Ui,
    scroll: egui::ScrollArea,
    id: impl Hash,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    touch::show(ui, scroll, id, touch::Axis::Horizontal, None, contents).0
}

#[cfg(target_os = "android")]
pub use touch::update;

#[cfg(target_os = "android")]
mod touch {
    use super::*;
    use crate::platform::Host;
    use egui::scroll_area::ScrollSource;
    use egui::{Color32, Context, Event, Id, Pos2, Rect, TouchId, TouchPhase, Vec2};

    const REFRESH_DISTANCE: f32 = 64.0;

    #[derive(Clone, Copy, PartialEq)]
    pub(super) enum Axis {
        Horizontal,
        Vertical,
    }

    impl Axis {
        fn index(self) -> usize {
            usize::from(self == Self::Vertical)
        }
    }

    #[derive(Clone, Copy)]
    struct Gesture {
        finger: TouchId,
        start: Pos2,
        last: Pos2,
        axis: Option<Axis>,
        delta: f32,
        began: bool,
        released: bool,
    }

    impl Gesture {
        fn move_to(&mut self, pos: Pos2, slop: f32) {
            if let Some(axis) = self.axis {
                self.delta += (pos - self.last)[axis.index()];
            } else {
                let travel = pos - self.start;
                let axis = if travel.x.abs() > travel.y.abs() {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                };
                let distance = travel[axis.index()];
                if distance.abs() > slop {
                    self.axis = Some(axis);
                    self.delta = distance - distance.signum() * slop;
                }
            }
            self.last = pos;
        }
    }

    #[derive(Clone)]
    struct Motion {
        host: Host,
        slop_pixels: f32,
        gesture: Option<Gesture>,
        fling: Option<Id>,
        offset: Option<(Id, f32)>,
    }

    fn key() -> Id {
        Id::new("android-touch-scroll")
    }

    pub fn update(ctx: &Context, host: &Host) {
        if ctx.current_pass_index() != 0 {
            return;
        }
        let mut motion = ctx
            .data_mut(|data| data.get_temp::<Motion>(key()))
            .unwrap_or_else(|| Motion {
                host: host.clone(),
                slop_pixels: host.scroll_touch_slop(),
                gesture: None,
                fling: None,
                offset: None,
            });
        motion.gesture = motion.gesture.filter(|gesture| !gesture.released);
        if let Some(gesture) = &mut motion.gesture {
            gesture.began = false;
            gesture.delta = 0.0;
        }
        let scale = ctx.pixels_per_point();
        ctx.input(|input| {
            for event in &input.events {
                let Event::Touch { id, phase, pos, .. } = *event else {
                    continue;
                };
                let action = match phase {
                    TouchPhase::Start => {
                        motion.fling = None;
                        if motion.gesture.is_some() {
                            motion.gesture = None;
                            continue;
                        }
                        motion.gesture = Some(Gesture {
                            finger: id,
                            start: pos,
                            last: pos,
                            axis: None,
                            delta: 0.0,
                            began: true,
                            released: false,
                        });
                        0 // Android ACTION_DOWN
                    }
                    TouchPhase::Move | TouchPhase::End => {
                        let Some(gesture) = motion
                            .gesture
                            .as_mut()
                            .filter(|gesture| gesture.finger == id)
                        else {
                            continue;
                        };
                        gesture.move_to(pos, motion.slop_pixels / scale);
                        gesture.released = phase == TouchPhase::End;
                        if gesture.released { 1 } else { 2 } // ACTION_UP or ACTION_MOVE
                    }
                    TouchPhase::Cancel => {
                        motion.gesture = None;
                        3 // ACTION_CANCEL
                    }
                };
                motion
                    .host
                    .track_scroll_touch(action, pos.x * scale, pos.y * scale);
            }
        });
        motion.offset = motion.fling.and_then(|id| {
            motion
                .host
                .scroll_fling_position()
                .map(|offset| (id, offset / scale))
        });
        if motion.offset.is_some() {
            ctx.request_repaint();
        } else {
            motion.fling = None;
        }
        ctx.data_mut(|data| data.insert_temp(key(), motion));
    }

    #[derive(Clone)]
    struct Region {
        bounds: Rect,
        limit: f32,
        touched: bool,
        pull_at_top: bool,
        showing_refresh: bool,
    }

    pub(super) fn show<R>(
        ui: &mut egui::Ui,
        scroll: egui::ScrollArea,
        salt: impl Hash,
        axis: Axis,
        refreshing: Option<bool>,
        contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> (R, bool) {
        let ctx = ui.ctx().clone();
        let id = ui.make_persistent_id(Id::new(&salt));
        let region_key = id.with("touch-region");
        let mut region = ctx
            .data_mut(|data| data.get_temp::<Region>(region_key))
            .unwrap_or(Region {
                bounds: Rect::NOTHING,
                limit: 0.0,
                touched: false,
                pull_at_top: false,
                showing_refresh: false,
            });
        let motion = ctx.data_mut(|data| data.get_temp::<Motion>(key()));
        let gesture = motion.as_ref().and_then(|motion| motion.gesture);
        let d = axis.index();
        let mut scroll = scroll
            .id_salt(&salt)
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL);
        let old_offset =
            egui::scroll_area::State::load(&ctx, id).map_or(0.0, |state| state.offset[d]);
        let mut next_offset = motion
            .as_ref()
            .and_then(|motion| motion.offset)
            .filter(|(target, _)| *target == id)
            .map(|(_, offset)| offset);
        if let Some(gesture) = gesture {
            if gesture.began {
                region.touched = ui.is_enabled()
                    && region.bounds.contains(gesture.start)
                    && ctx
                        .layer_id_at(gesture.start)
                        .is_none_or(|layer| layer == ui.layer_id());
                region.pull_at_top =
                    region.touched && refreshing == Some(false) && old_offset <= 1.0;
            }
            if region.touched && gesture.axis == Some(axis) && ctx.current_pass_index() == 0 {
                next_offset = Some((old_offset - gesture.delta).clamp(0.0, region.limit));
            }
        }
        let distance = gesture
            .filter(|gesture| region.pull_at_top && gesture.axis == Some(Axis::Vertical))
            .map_or(0.0, |gesture| (gesture.last.y - gesture.start.y).max(0.0));
        let released = gesture
            .is_some_and(|gesture| gesture.released && gesture.axis == Some(axis))
            && ctx.current_pass_index() == 0
            && region.touched;
        if let Some(offset) = next_offset {
            scroll = match axis {
                Axis::Horizontal => scroll.horizontal_scroll_offset(offset),
                Axis::Vertical => scroll.vertical_scroll_offset(offset),
            };
        }
        let output = scroll.show(ui, contents);
        region.limit = (output.content_size[d] - output.inner_rect.size()[d]).max(0.0);
        let mut bounds = output.inner_rect;
        if axis == Axis::Horizontal {
            bounds.max.y = bounds.min.y + output.content_size.y;
        }
        region.bounds = bounds.intersect(ui.clip_rect());
        let refresh = released && distance >= REFRESH_DISTANCE;
        if released
            && distance == 0.0
            && region.limit > 0.0
            && let Some(mut motion) = motion
        {
            let scale = ctx.pixels_per_point();
            if motion.host.fling_scroll(
                axis == Axis::Horizontal,
                (output.state.offset[d] * scale).round() as i32,
                (region.limit * scale).round() as i32,
            ) {
                motion.fling = Some(id);
                ctx.data_mut(|data| data.insert_temp(key(), motion));
                ctx.request_repaint();
            }
        }
        region.showing_refresh = refresh || (region.showing_refresh && refreshing == Some(true));
        if distance > 0.0 || region.showing_refresh {
            let progress = (distance / REFRESH_DISTANCE).min(1.0);
            let center = Pos2::new(
                output.inner_rect.center().x,
                output.inner_rect.top() + 22.0 + 25.0 * progress,
            );
            ui.painter()
                .circle_filled(center, 17.0, Color32::from_gray(38));
            if region.showing_refresh {
                egui::Spinner::new()
                    .color(Color32::from_rgb(0, 164, 220))
                    .paint_at(ui, Rect::from_center_size(center, Vec2::splat(24.0)));
            } else {
                ui.painter().text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    "↻",
                    egui::FontId::proportional(22.0),
                    Color32::from_gray(if progress >= 1.0 { 255 } else { 145 }),
                );
            }
        }
        ctx.data_mut(|data| data.insert_temp(region_key, region));
        (output.inner, refresh)
    }
}
