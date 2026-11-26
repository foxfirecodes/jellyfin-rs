use eframe::egui;
use std::hash::Hash;

pub fn vertical<R>(
    ui: &mut egui::Ui,
    id: impl Hash,
    refreshing: bool,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, bool) {
    let scroll = egui::ScrollArea::vertical()
        .id_salt(&id)
        .auto_shrink([false, false]);
    #[cfg(target_os = "android")]
    return touch::vertical(ui, scroll, id, refreshing, contents);
    #[cfg(not(target_os = "android"))]
    {
        let _ = refreshing;
        (scroll.show(ui, contents).inner, false)
    }
}

#[cfg(target_os = "android")]
pub use touch::{horizontal, update};

#[cfg(target_os = "android")]
mod touch {
    use super::*;
    use egui::scroll_area::ScrollSource;
    use egui::{Color32, Context, Event, Id, Pos2, Rect, TouchId, TouchPhase, Vec2};

    const SLOP: f32 = 6.0;
    const REFRESH_DISTANCE: f32 = 64.0;

    #[derive(Clone, Copy, PartialEq)]
    enum Axis {
        Horizontal,
        Vertical,
    }

    #[derive(Clone, Copy)]
    struct Gesture {
        finger: TouchId,
        start: Pos2,
        last: Pos2,
        axis: Option<Axis>,
        delta: Vec2,
        began: bool,
        released: bool,
    }

    impl Gesture {
        fn move_to(&mut self, pos: Pos2) {
            let travel = pos - self.start;
            if self.axis.is_none() && travel.length() >= SLOP {
                self.axis = Some(if travel.x.abs() > travel.y.abs() {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                });
                self.delta = travel;
            } else if self.axis.is_some() {
                self.delta += pos - self.last;
            }
            self.last = pos;
        }
    }

    pub fn update(ctx: &Context) {
        if ctx.current_pass_index() != 0 {
            return;
        }
        let key = Id::new("touch-scroll");
        let mut gesture = current(ctx).filter(|gesture| !gesture.released);
        if let Some(gesture) = &mut gesture {
            gesture.began = false;
            gesture.delta = Vec2::ZERO;
        }
        ctx.input(|input| {
            for event in &input.events {
                let Event::Touch { id, phase, pos, .. } = *event else {
                    continue;
                };
                match phase {
                    TouchPhase::Start => {
                        gesture = gesture.is_none().then_some(Gesture {
                            finger: id,
                            start: pos,
                            last: pos,
                            axis: None,
                            delta: Vec2::ZERO,
                            began: true,
                            released: false,
                        });
                    }
                    TouchPhase::Move | TouchPhase::End => {
                        if let Some(gesture) = &mut gesture
                            && gesture.finger == id
                        {
                            gesture.move_to(pos);
                            gesture.released = phase == TouchPhase::End;
                        }
                    }
                    TouchPhase::Cancel => gesture = None,
                }
            }
        });
        ctx.data_mut(|data| data.insert_temp(key, gesture));
    }

    fn current(ctx: &Context) -> Option<Gesture> {
        ctx.data_mut(|data| data.get_temp(Id::new("touch-scroll")))
            .flatten()
    }

    #[derive(Clone)]
    struct Rail {
        bounds: Rect,
        touched: bool,
        velocity: f32,
    }

    pub fn horizontal<R>(
        ui: &mut egui::Ui,
        scroller: egui::ScrollArea,
        id: Id,
        contents: impl FnOnce(&mut egui::Ui) -> R,
    ) {
        let ctx = ui.ctx().clone();
        let key = id.with("touch-rail");
        let mut rail = ctx
            .data_mut(|data| data.get_temp::<Rail>(key))
            .unwrap_or(Rail {
                bounds: Rect::NOTHING,
                touched: false,
                velocity: 0.0,
            });
        let mut scroll =
            scroller.scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL);
        let offset = egui::scroll_area::State::load(&ctx, id).map_or(0.0, |state| state.offset.x);
        if let Some(gesture) = current(&ctx) {
            if gesture.began {
                rail.touched = rail.bounds.contains(gesture.start)
                    && ui.is_enabled()
                    && !egui::Popup::is_any_open(&ctx);
                rail.velocity = 0.0;
            }
            if rail.touched && gesture.axis == Some(Axis::Horizontal) {
                scroll = scroll.horizontal_scroll_offset((offset - gesture.delta.x).max(0.0));
                if gesture.released {
                    rail.velocity = ctx
                        .input(|input| input.pointer.velocity().x)
                        .clamp(-2400.0, 2400.0);
                    ctx.request_repaint();
                }
            }
        } else if rail.velocity.abs() > 20.0 {
            let dt = ctx.input(|input| input.stable_dt.min(0.05));
            scroll = scroll.horizontal_scroll_offset((offset - rail.velocity * dt).max(0.0));
            rail.velocity *= (-7.0 * dt).exp();
            ctx.request_repaint();
        }
        let output = scroll.show(ui, contents);
        if output.state.offset.x == 0.0 && rail.velocity > 0.0
            || output.state.offset.x >= output.content_size.x - output.inner_rect.width()
                && rail.velocity < 0.0
        {
            rail.velocity = 0.0;
        }
        rail.bounds = Rect::from_min_size(
            output.inner_rect.min,
            egui::vec2(output.inner_rect.width(), output.content_size.y),
        )
        .intersect(ui.clip_rect());
        ctx.data_mut(|data| data.insert_temp(key, rail));
    }

    #[derive(Clone, Default)]
    struct Pull {
        started_at_top: bool,
        showing_refresh: bool,
    }

    pub fn vertical<R>(
        ui: &mut egui::Ui,
        scroll: egui::ScrollArea,
        id: impl Hash,
        refreshing: bool,
        contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> (R, bool) {
        let ctx = ui.ctx().clone();
        let id = ui.make_persistent_id(Id::new(id));
        let key = id.with("pull-to-refresh");
        let gesture = current(&ctx);
        let mut pull = ctx
            .data_mut(|data| data.get_temp::<Pull>(key))
            .unwrap_or_default();
        if let Some(gesture) = gesture.filter(|gesture| gesture.began) {
            pull.started_at_top = ui
                .available_rect_before_wrap()
                .intersect(ui.clip_rect())
                .contains(gesture.start)
                && ui.is_enabled()
                && !egui::Popup::is_any_open(&ctx)
                && !refreshing
                && egui::scroll_area::State::load(&ctx, id)
                    .is_none_or(|state| state.offset.y <= 1.0);
        }
        let distance = gesture
            .filter(|gesture| pull.started_at_top && gesture.axis == Some(Axis::Vertical))
            .map_or(0.0, |gesture| (gesture.last.y - gesture.start.y).max(0.0));
        let refresh = distance >= REFRESH_DISTANCE
            && gesture.is_some_and(|gesture| gesture.released)
            && ctx.current_pass_index() == 0;
        let horizontal = gesture.is_some_and(|gesture| gesture.axis == Some(Axis::Horizontal));
        let output = scroll
            .scroll_source(ScrollSource {
                drag: !horizontal && distance == 0.0,
                ..ScrollSource::ALL
            })
            .show(ui, contents);

        pull.showing_refresh = refresh || (pull.showing_refresh && refreshing);
        if distance > 0.0 || pull.showing_refresh {
            let progress = (distance / REFRESH_DISTANCE).min(1.0);
            let center = Pos2::new(
                output.inner_rect.center().x,
                output.inner_rect.top() + 22.0 + 25.0 * progress,
            );
            let painter = ui.painter();
            painter.circle_filled(center, 17.0, Color32::from_gray(38));
            if pull.showing_refresh {
                egui::Spinner::new()
                    .color(Color32::from_rgb(0, 164, 220))
                    .paint_at(ui, Rect::from_center_size(center, Vec2::splat(24.0)));
            } else {
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    "↻",
                    egui::FontId::proportional(22.0),
                    Color32::from_gray(if progress >= 1.0 { 255 } else { 145 }),
                );
            }
        }
        ctx.data_mut(|data| data.insert_temp(key, pull));
        (output.inner, refresh)
    }
}
