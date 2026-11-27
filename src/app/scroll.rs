use eframe::egui;
use std::hash::Hash;

#[cfg(target_os = "linux")]
pub(super) const LINUX_SCROLL_MULTIPLIER: f32 = 3.0;

#[cfg(all(target_os = "linux", feature = "flow-qa"))]
pub(super) mod calibration;

#[cfg(target_os = "linux")]
pub(super) fn scale_pixel_scroll(
    events: &mut [egui::Event],
    zoom_modifier: egui::Modifiers,
    multiplier: f32,
) {
    for event in events {
        if let egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers,
        } = event
            && !modifiers.matches_any(zoom_modifier)
        {
            // Wayland touchpad deltas otherwise move only one UI point per input unit.
            *delta *= multiplier;
        }
    }
}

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

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;
    use egui::{Event, Modifiers, MouseWheelUnit, RawInput, vec2};

    #[test]
    fn small_touchpad_movements_scroll_a_page_three_times_farther() {
        fn distance(scale: bool) -> f32 {
            let ctx = egui::Context::default();
            let mut offset = 0.0;
            for frame in 0..12 {
                let mut input = RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(480.0, 360.0),
                    )),
                    events: vec![
                        Event::PointerMoved(egui::pos2(50.0, 100.0)),
                        Event::MouseWheel {
                            unit: MouseWheelUnit::Point,
                            delta: vec2(0.0, -2.0),
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                if scale {
                    scale_pixel_scroll(
                        &mut input.events,
                        Modifiers::COMMAND,
                        LINUX_SCROLL_MULTIPLIER,
                    );
                }
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        offset = egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| ui.allocate_space(vec2(100.0, 2000.0)))
                            .state
                            .offset
                            .y;
                    });
                });
            }
            offset
        }

        let baseline = distance(false);
        assert!(baseline > 0.0);
        assert_eq!(distance(true), baseline * 3.0);
    }

    #[test]
    fn discrete_wheel_steps_and_scroll_zoom_keep_their_sensitivity() {
        let mut events = [
            Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, -1.0),
                modifiers: Modifiers::NONE,
            },
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, -3.0),
                modifiers: Modifiers::COMMAND,
            },
        ];
        let before = events.clone();
        scale_pixel_scroll(&mut events, Modifiers::COMMAND, LINUX_SCROLL_MULTIPLIER);
        assert_eq!(events, before);
    }
}

#[cfg(any(target_os = "android", test))]
mod velocity {
    use super::egui::{Pos2, Vec2};

    #[derive(Clone, Copy)]
    pub(super) struct Samples([(f64, Pos2); 6]);

    impl Samples {
        pub(super) fn new(time: f64, position: Pos2) -> Self {
            Self([(time, position); 6])
        }

        pub(super) fn record(&mut self, time: f64, position: Pos2) -> Vec2 {
            // Egui timestamps each frame, including any touch events it delivered together.
            // Use one position per frame and keep the recent approach to the point of release.
            let velocity = self
                .0
                .iter()
                .rev()
                .find_map(|&(prior, start)| {
                    let elapsed = time - prior;
                    (0.008..=0.1)
                        .contains(&elapsed)
                        .then(|| (position - start) / elapsed as f32)
                })
                .unwrap_or_default();
            self.0.rotate_right(1);
            self.0[0] = (time, position);
            velocity
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn recent_travel_sets_the_fling_speed() {
            let mut samples = Samples::new(0.0, Pos2::ZERO);
            samples.record(0.02, Pos2::new(0.0, -40.0));
            assert_eq!(samples.record(0.05, Pos2::new(0.0, -100.0)).y, -2_000.0);
        }

        #[test]
        fn releasing_after_holding_still_discards_old_momentum() {
            let mut samples = Samples::new(0.0, Pos2::ZERO);
            let end = Pos2::new(0.0, -100.0);
            samples.record(0.05, end);
            assert_eq!(samples.record(0.20, end), Vec2::ZERO);
        }
    }
}

#[cfg(target_os = "android")]
mod touch {
    use super::velocity::Samples;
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
        samples: Samples,
        speed: Vec2,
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
            let mut moved = false;
            for event in &input.events {
                let Event::Touch { id, phase, pos, .. } = *event else {
                    continue;
                };
                match phase {
                    TouchPhase::Start => {
                        motion.fling = None;
                        moved = false;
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
                            samples: Samples::new(input.time - f64::from(input.predicted_dt), pos),
                            speed: Vec2::ZERO,
                        });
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
                        moved = true;
                    }
                    TouchPhase::Cancel => motion.gesture = None,
                }
            }
            if moved && let Some(gesture) = &mut motion.gesture {
                gesture.speed = gesture.samples.record(input.time, gesture.last);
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
        let release = gesture.filter(|gesture| {
            gesture.released
                && gesture.axis == Some(axis)
                && ctx.current_pass_index() == 0
                && region.touched
        });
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
        let refresh = release.is_some() && distance >= REFRESH_DISTANCE;
        if let Some(gesture) = release
            && distance == 0.0
            && region.limit > 0.0
            && let Some(mut motion) = motion
        {
            let scale = ctx.pixels_per_point();
            if motion.host.fling_scroll(
                (-gesture.speed[d] * scale).round() as i32,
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
