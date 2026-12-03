use super::{flow_qa, play_queue, timestamp};
use crate::{
    jellyfin::Quality,
    platform::{
        PlaybackIntent, Player, PlayerCommand as Command, PlayerControls, PlayerPreferences, Track,
    },
    playback::PlayerView,
};
use eframe::egui::{
    self, Align2, Color32, FontId, Id, Key, Pos2, Rect, Response, Sense, Stroke, Ui, pos2, vec2,
};
use std::time::Duration;

mod chapters;
mod icons;
mod queue;
mod seek_preview;
use icons::Icon;

const BLUE: Color32 = Color32::from_rgb(0, 164, 220);
const HIDE_AFTER: f64 = 3.0;
const REWIND_MS: i64 = 10_000;
const FORWARD_MS: i64 = 30_000;

pub enum Action {
    Stop,
    Favorite,
    Skip(PlaybackIntent),
    SyncPlay,
    Queue(play_queue::Action),
    Quality(Quality),
}

#[derive(Default)]
pub struct Overlay {
    item: Option<String>,
    last_activity: f64,
    pending_click: Option<f64>,
    fullscreen: bool,
    menu_open: bool,
    info_open: bool,
    queue_open: bool,
    seek_images: seek_preview::Images,
    pub has_frame: bool,
}

impl Overlay {
    pub fn close(&mut self, ctx: &egui::Context) {
        if self.fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        *self = Self::default();
    }

    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        view: PlayerView<'_>,
        preferences: &mut PlayerPreferences,
        favorite_enabled: bool,
        tracks: (bool, bool),
        local_queue: Option<&play_queue::Queue>,
        transport: &dyn Fn(PlaybackIntent),
    ) -> Option<Action> {
        let native_video = view
            .player
            .as_ref()
            .is_some_and(|player| player.native_video());
        let background = if native_video {
            Color32::TRANSPARENT
        } else {
            Color32::BLACK
        };
        self.queue_open &= local_queue.is_some();
        let queue_was_open = self.queue_open;
        let segment = view.segment_prompt.filter(|_| {
            view.started
                && !view.buffering
                && view
                    .player
                    .as_ref()
                    .is_some_and(|player| player.controls().seekable)
        });
        let action = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(background))
            .show(ctx, |ui| {
                self.draw_video(
                    ui,
                    view,
                    preferences,
                    favorite_enabled,
                    tracks,
                    local_queue.is_some(),
                    transport,
                )
            })
            .inner;
        if let Some(segment) = segment
            && self.has_frame
            && !self.queue_open
            && !self.menu_open
            && !self.info_open
        {
            egui::Area::new(Id::new("skip-segment"))
                .anchor(Align2::RIGHT_BOTTOM, vec2(-24.0, -120.0))
                .show(ctx, |ui| {
                    let label = segment.kind.skip_label();
                    if flow_qa::control(ui.button(label), label, "button", "Playback").clicked() {
                        transport(PlaybackIntent::Seek(segment.end));
                    }
                });
        }
        if self.queue_open
            && let Some(queue) = local_queue
        {
            let (close, edit) = queue::show(ctx, queue, !queue_was_open);
            if close {
                self.queue_open = false;
                self.last_activity = ctx.input(|input| input.time);
            }
            if let Some(edit) = edit {
                return Some(Action::Queue(edit));
            }
        }
        action
    }

    fn draw_video(
        &mut self,
        ui: &mut Ui,
        mut view: PlayerView<'_>,
        preferences: &mut PlayerPreferences,
        favorite_enabled: bool,
        tracks: (bool, bool),
        local_queue: bool,
        transport: &dyn Fn(PlaybackIntent),
    ) -> Option<Action> {
        let rect = ui.max_rect();
        let ctx = ui.ctx().clone();
        let now = ctx.input(|input| input.time);
        if self.item.as_deref() != Some(&view.item.id) {
            self.item = Some(view.item.id.clone());
            self.last_activity = now;
            self.pending_click = None;
            self.has_frame = false;
            self.info_open = false;
        }
        let has_frame = view
            .player
            .as_mut()
            .is_some_and(|player| player.paint(ui, rect));
        if has_frame && !self.has_frame {
            self.last_activity = now;
        }
        self.has_frame = has_frame;
        let controls = view.player.as_ref().map_or_else(
            || PlayerControls::with_preferences(preferences.for_playback(view.sync)),
            |player| player.controls(),
        );
        let current = controls.preferences;
        let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
        let toggle_fullscreen = |overlay: &mut Self| {
            overlay.fullscreen = !fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        };
        let key = |key| ctx.input(|input| input.key_pressed(key));
        if key(Key::Escape) && !self.menu_open && !self.queue_open {
            self.pending_click = None;
            if self.info_open {
                self.info_open = false;
            } else if fullscreen {
                toggle_fullscreen(self);
            } else {
                return Some(Action::Stop);
            }
        }
        if self.info_open
            && let Some(player) = &view.player
        {
            let height = (rect.height() - 145.0).max(60.0);
            egui::Window::new("Playback information")
                .open(&mut self.info_open)
                .anchor(Align2::RIGHT_TOP, vec2(-16.0, 55.0))
                .default_width((rect.width() - 32.0).clamp(180.0, 390.0))
                .default_height(height.min(600.0))
                .max_height(height)
                .resizable(false)
                .collapsible(false)
                .vscroll(true)
                .show(&ctx, |ui| {
                    if let Some((_, method)) = player.details.first() {
                        ui.strong(method);
                    }
                    for (label, value) in
                        controls.details.iter().chain(player.details.iter().skip(1))
                    {
                        ui.horizontal_top(|ui| {
                            ui.label(egui::RichText::new(*label).color(Color32::LIGHT_GRAY));
                            ui.add(
                                egui::Label::new(egui::RichText::new(value).color(Color32::WHITE))
                                    .wrap(),
                            );
                        });
                    }
                });
        }
        let (pointer, moved) = ctx.input(|input| {
            (
                input.pointer.hover_pos(),
                input.pointer.delta() != egui::Vec2::ZERO,
            )
        });
        let transport_key = [
            Key::F,
            Key::K,
            Key::J,
            Key::L,
            Key::M,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::Space,
            Key::Tab,
        ]
        .into_iter()
        .any(key);
        if (view.started && transport_key) || (moved && pointer.is_some_and(|p| rect.contains(p))) {
            self.last_activity = now;
        }
        let visible = !view.started
            || view.audio_only
            || self.menu_open
            || self.queue_open
            || now - self.last_activity < HIDE_AFTER;
        let over_controls =
            pointer.is_some_and(|p| p.y < rect.top() + 48.0 || p.y > rect.bottom() - 106.0);
        if visible && over_controls {
            self.last_activity = now;
        }
        if visible && view.started && !view.audio_only {
            ctx.request_repaint_after(Duration::from_secs_f64(
                (HIDE_AFTER - (now - self.last_activity)).max(0.0),
            ));
        } else if !visible {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }

        // Keep the video click surface below the header and transport hit targets.
        let mut surface = rect;
        if visible {
            surface.min.y += 48.0;
            surface.max.y -= 106.0;
        }
        let surface = ui.interact(surface, Id::new("video-surface"), Sense::click());
        if view.started && !self.queue_open && (surface.double_clicked() || key(Key::F)) {
            self.pending_click = None;
            toggle_fullscreen(self);
        } else if view.started && !self.queue_open && surface.clicked() {
            self.pending_click = Some(now + 0.30);
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        let pause_click = self.pending_click.is_some_and(|click| click <= now);
        if pause_click {
            self.pending_click = None;
            self.last_activity = now;
        }

        if !view.started || view.buffering || (!self.has_frame && !view.audio_only) {
            ui.put(
                Rect::from_center_size(rect.center(), vec2(36.0, 36.0)),
                egui::Spinner::new().size(36.0),
            );
            if view.buffering && view.started {
                text(
                    ui,
                    rect.center() + vec2(0.0, 28.0),
                    Align2::CENTER_TOP,
                    "Buffering…",
                    16.0,
                );
            }
        }
        if let Some(message) = view.quality_notice {
            egui::Area::new(Id::new("playback-quality-notice"))
                .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -110.0))
                .interactable(false)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.label(message);
                    });
                });
        }
        let player = view.player.as_deref();
        let command = |command| match command {
            Command::Pause(paused) => transport(PlaybackIntent::Pause(paused)),
            Command::Seek(position) => transport(PlaybackIntent::Seek(position)),
            other => {
                if let Some(player) = player {
                    player.command(other);
                }
            }
        };
        let position = view.position.millis;
        let paused = view.position.paused;
        let duration = view
            .timeline
            .and_then(|timeline| timeline.duration_ms)
            .or_else(|| view.item.duration_ms())
            .or(controls.duration_ms)
            .filter(|&ms| ms > 0);
        let jump = |offset| {
            if controls.seekable
                && let Some(duration) = duration
            {
                command(Command::Seek(
                    position
                        .saturating_add(offset)
                        .clamp(0, duration.saturating_sub(250)),
                ));
            }
        };
        if view.started && !self.menu_open && !self.queue_open {
            let focused = ctx.memory(|memory| memory.focused());
            let slider_focused = ["Seek", "Volume"]
                .into_iter()
                .any(|slider| focused == Some(Id::new(("playback-slider", slider))));
            let space = key(Key::Space) && (focused.is_none() || slider_focused);
            if pause_click || space || key(Key::K) {
                command(Command::Pause(!paused));
            }
            if key(Key::J) || (!slider_focused && key(Key::ArrowLeft)) {
                jump(-REWIND_MS);
            }
            if key(Key::L) || (!slider_focused && key(Key::ArrowRight)) {
                jump(FORWARD_MS);
            }
            if key(Key::M) {
                preferences.muted = !preferences.muted;
            }
        }
        if !visible {
            return None;
        }
        let chapters = view
            .timeline
            .map_or(&[][..], |timeline| timeline.chapters.as_slice());
        let chapter_button = !chapters.is_empty() && controls.seekable;
        let chapter_x = rect.right() - if local_queue { 176.0 } else { 130.0 };

        gradient(
            ui,
            Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + 112.0)),
            false,
        );
        let back = icon(
            ui,
            pos2(rect.left() + 38.0, rect.top() + 24.0),
            46.0,
            Icon::Back,
            "Back",
            "header",
            true,
            false,
        );
        ui.painter()
            .with_clip_rect(Rect::from_min_max(
                rect.min,
                pos2(
                    if chapter_button {
                        chapter_x - 23.0
                    } else {
                        rect.right() - if local_queue { 153.0 } else { 107.0 }
                    },
                    rect.top() + 48.0,
                ),
            ))
            .text(
                pos2(rect.left() + 62.0, rect.top() + 25.0),
                Align2::LEFT_CENTER,
                view.item.playback_title(),
                FontId::proportional(15.0),
                Color32::WHITE,
            );
        if back.clicked() {
            return Some(Action::Stop);
        }
        if icon(
            ui,
            pos2(rect.right() - 38.0, rect.top() + 24.0),
            46.0,
            Icon::Group,
            "SyncPlay",
            "header",
            true,
            view.sync,
        )
        .clicked()
        {
            return Some(Action::SyncPlay);
        }
        if icon(
            ui,
            pos2(rect.right() - 84.0, rect.top() + 24.0),
            46.0,
            Icon::Info,
            "Playback information",
            "header",
            player.is_some(),
            self.info_open,
        )
        .clicked()
        {
            self.info_open = !self.info_open;
            ctx.request_repaint();
        }
        if local_queue
            && icon(
                ui,
                pos2(rect.right() - 130.0, rect.top() + 24.0),
                46.0,
                Icon::Queue,
                "Play queue",
                "header",
                true,
                self.queue_open,
            )
            .clicked()
        {
            self.info_open = false;
            self.pending_click = None;
            self.queue_open = true;
        }
        let chapter_menu = chapter_button
            && chapters::menu(
                &icon(
                    ui,
                    pos2(chapter_x, rect.top() + 24.0),
                    46.0,
                    Icon::Chapters,
                    "Chapters",
                    "header",
                    view.started && !view.quality_pending,
                    false,
                ),
                chapters,
                position,
                |millis| command(Command::Seek(millis)),
            );

        gradient(
            ui,
            Rect::from_min_max(pos2(rect.left(), rect.bottom() - 208.0), rect.max),
            true,
        );
        let timeline_y = rect.bottom() - 85.0;
        let position_text = timestamp(position);
        text(
            ui,
            pos2(rect.left() + 18.0, timeline_y),
            Align2::LEFT_CENTER,
            &position_text,
            14.0,
        );
        if let Some(duration) = duration {
            let remaining = (duration - position).max(0);
            let remaining_text = format!("-{}", timestamp(remaining));
            let font = FontId::proportional(14.0);
            let text_width = |s: &str| {
                ui.painter()
                    .layout_no_wrap(s.into(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            };
            let left = rect.left() + 31.0 + text_width(&position_text);
            let right = rect.right() - 26.0 - text_width(&remaining_text);
            text(
                ui,
                pos2(rect.right() - 12.0, timeline_y),
                Align2::RIGHT_CENTER,
                &remaining_text,
                14.0,
            );
            if let Some(value) = slider(
                ui,
                "Seek",
                left,
                right,
                timeline_y,
                (position as f64 / duration as f64) as f32,
                controls.seekable,
                [
                    REWIND_MS as f32 / duration as f32,
                    FORWARD_MS as f32 / duration as f32,
                ],
                Some(seek_preview::Preview {
                    duration,
                    timeline: view.timeline,
                    images: &mut self.seek_images,
                }),
            ) {
                command(Command::Seek(seek_position(duration, value)));
            }
        }

        let y = rect.bottom() - 46.7;
        let (previous, next) = tracks;
        let left = rect.left() + 36.9;
        let transport = |ui: &mut Ui, x, glyph, name, enabled| {
            icon(ui, pos2(x, y), 41.4, glyph, name, "", enabled, false)
        };
        let wide = rect.width() >= 760.0;
        if transport(
            ui,
            left,
            Icon::Previous,
            "Skip to previous",
            view.started && previous,
        )
        .clicked()
        {
            return Some(Action::Skip(PlaybackIntent::Previous));
        }
        let middle = left + 53.9;
        if wide && transport(ui, middle, Icon::Rewind, "Rewind", controls.seekable).clicked() {
            jump(-REWIND_MS);
        }
        let pause_x = if wide { middle + 53.9 } else { middle };
        let (glyph, label) = if paused {
            (Icon::Play, "Play")
        } else {
            (Icon::Pause, "Pause")
        };
        if transport(ui, pause_x, glyph, label, view.started).clicked() {
            command(Command::Pause(!paused));
        }
        if wide
            && transport(
                ui,
                pause_x + 53.9,
                Icon::Forward,
                "Fast-forward",
                controls.seekable,
            )
            .clicked()
        {
            jump(FORWARD_MS);
        }
        let next_button = transport(
            ui,
            pause_x + if wide { 107.8 } else { 53.9 },
            Icon::Next,
            "Skip to next",
            view.started && next,
        );
        if next_button.clicked() {
            return Some(Action::Skip(PlaybackIntent::Next));
        }
        if rect.width() >= 1_120.0
            && let Some(duration) = duration
        {
            let remaining = (duration - position).max(0);
            let finish =
                jiff::Timestamp::now().as_millisecond() + (remaining as f64 / current.speed) as i64;
            if let Ok(finish) = jiff::Timestamp::from_millisecond(finish) {
                let finish = finish.to_zoned(jiff::tz::TimeZone::system());
                let time = finish.strftime("%-I:%M %p");
                text(
                    ui,
                    pos2(next_button.rect.right() + 34.0, y),
                    Align2::LEFT_CENTER,
                    format!("Ends at {time}"),
                    14.0,
                );
            }
        }
        if !view.audio_only {
            let (glyph, name) = if fullscreen {
                (Icon::ExitFullscreen, "Exit full screen")
            } else {
                (Icon::Fullscreen, "Full screen")
            };
            if transport(ui, rect.right() - 36.9, glyph, name, true).clicked() {
                toggle_fullscreen(self);
            }
        }
        let settings_x = rect.right() - if view.audio_only { 36.9 } else { 86.9 };
        let settings = transport(ui, settings_x, Icon::Settings, "Settings", view.started);
        let settings = egui::Popup::menu(&settings);
        let mut menu_open = settings.is_open() || chapter_menu;
        let mut quality_change = None;
        if view.started {
            settings.show(|ui| {
                let aspect_ratio =
                    !view.audio_only && player.is_none_or(|player| !player.native_video());
                settings_menu(ui, preferences, aspect_ratio, view.sync);
                if let Some((current, options)) = view.quality {
                    let menu = ui.menu_button("Quality", |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(350.0)
                            .show(ui, |ui| {
                                for &quality in options {
                                    let label = quality.label();
                                    let option = ui.selectable_label(quality == current, &label);
                                    if flow_qa::control(option, &label, "option", "Quality")
                                        .clicked()
                                    {
                                        quality_change = Some(quality);
                                        ui.close();
                                    }
                                }
                            });
                    });
                    flow_qa::control(menu.response, "Quality", "button", "Settings");
                }
            });
        }
        if let Some(quality) = quality_change {
            return Some(Action::Quality(quality));
        }

        let mut right = settings_x - 50.0;
        if rect.width() >= 660.0 {
            let volume_right = settings_x - 49.0;
            let volume_left = volume_right - 118.0;
            let level = if current.muted {
                0.0
            } else {
                (current.volume / 100.0) as f32
            };
            if let Some(value) = slider(
                ui,
                "Volume",
                volume_left,
                volume_right,
                y,
                level,
                view.started,
                [0.05, 0.05],
                None,
            ) {
                preferences.volume = value as f64 * 100.0;
                preferences.muted = false;
            }
            right = volume_left - 33.0;
            let (glyph, name) = if current.muted {
                (Icon::Muted, "Unmute")
            } else {
                (Icon::Volume, "Mute")
            };
            if transport(ui, right, glyph, name, view.started).clicked() {
                preferences.muted = !preferences.muted;
            }
            right -= 54.3;
        }
        if let Some(player) = player {
            if controls.audio.len() > 1 {
                let audio = transport(ui, right, Icon::Audio, "Audio", !view.quality_pending);
                let menu = egui::Popup::menu(&audio);
                menu_open |= menu.is_open();
                menu.show(|ui| track_menu(ui, &controls.audio, controls.audio_id, false, player));
                right -= 50.0;
            }
            if !controls.subtitles.is_empty() {
                let subtitles = transport(
                    ui,
                    right,
                    Icon::Subtitles,
                    "Subtitles",
                    !view.quality_pending,
                );
                let menu = egui::Popup::menu(&subtitles);
                menu_open |= menu.is_open();
                menu.show(|ui| {
                    track_menu(ui, &controls.subtitles, controls.subtitle_id, true, player)
                });
                right -= 50.0;
            }
        }
        self.menu_open = menu_open;

        if rect.width() >= 460.0
            && icon(
                ui,
                pos2(right, y),
                41.4,
                Icon::Favorite,
                "Favorite",
                "",
                favorite_enabled,
                view.item.favorite(),
            )
            .clicked()
        {
            return Some(Action::Favorite);
        }
        None
    }
}

fn text(ui: &Ui, position: Pos2, align: Align2, label: impl ToString, size: f32) {
    ui.painter().text(
        position,
        align,
        label,
        FontId::proportional(size),
        Color32::WHITE,
    );
}

fn gradient(ui: &Ui, rect: Rect, bottom: bool) {
    let solid = Color32::from_rgba_unmultiplied(16, 16, 16, 191);
    let mut mesh = egui::Mesh::default();
    let (top, bottom) = if bottom {
        (Color32::TRANSPARENT, solid)
    } else {
        (solid, Color32::TRANSPARENT)
    };
    for (point, color) in [
        (rect.left_top(), top),
        (rect.right_top(), top),
        (rect.right_bottom(), bottom),
        (rect.left_bottom(), bottom),
    ] {
        mesh.colored_vertex(point, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}

#[allow(clippy::too_many_arguments)]
fn icon(
    ui: &mut Ui,
    center: Pos2,
    size: f32,
    glyph: Icon,
    label: &str,
    group: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    let id = Id::new((
        "playback-button",
        if label == "Play" { "Pause" } else { label },
    ));
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            let rect = Rect::from_center_size(center, vec2(size, size));
            ui.interact(rect, id, Sense::click())
        })
        .inner;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if response.hovered() || response.has_focus() {
        ui.painter()
            .circle_filled(center, size * 0.5, Color32::from_white_alpha(35));
    }
    let color = if selected && matches!(glyph, Icon::Group | Icon::Info | Icon::Queue) {
        BLUE
    } else if selected {
        Color32::from_rgb(212, 78, 78)
    } else if enabled {
        Color32::WHITE
    } else {
        Color32::GRAY
    };
    glyph.paint(ui.painter(), center, color);
    flow_qa::control(response.on_hover_text(label), label, "button", group)
}

#[allow(clippy::too_many_arguments)]
fn slider(
    ui: &mut Ui,
    label: &str,
    left: f32,
    right: f32,
    y: f32,
    value: f32,
    enabled: bool,
    steps: [f32; 2],
    preview: Option<seek_preview::Preview<'_>>,
) -> Option<f32> {
    if left >= right {
        return None;
    }
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            let rect = Rect::from_min_max(pos2(left, y - 13.0), pos2(right, y + 13.0));
            ui.interact(
                rect,
                Id::new(("playback-slider", label)),
                Sense::click_and_drag(),
            )
        })
        .inner;
    response.widget_info(|| egui::WidgetInfo::slider(enabled, value as f64, label));
    let fraction = |p: Pos2| ((p.x - left) / (right - left)).clamp(0.0, 1.0);
    let pointer = response.interact_pointer_pos().map(fraction);
    let current = if response.dragged() {
        pointer.unwrap_or(value)
    } else {
        value
    };
    let knob = egui::lerp(left..=right, current.clamp(0.0, 1.0));
    ui.painter().line_segment(
        [pos2(left, y), pos2(right, y)],
        Stroke::new(2.0_f32, Color32::from_gray(150)),
    );
    ui.painter()
        .line_segment([pos2(left, y), pos2(knob, y)], Stroke::new(2.0_f32, BLUE));
    if let Some(preview) = &preview
        && let Some(timeline) = preview.timeline
    {
        chapters::markers(
            ui.painter(),
            left..=right,
            y,
            preview.duration,
            &timeline.chapters,
        );
    }
    ui.painter().circle_filled(pos2(knob, y), 7.5, BLUE);
    if response.has_focus() {
        ui.painter()
            .circle_stroke(pos2(knob, y), 12.0, Stroke::new(1.0_f32, Color32::WHITE));
    }
    let response = flow_qa::control(response, label, "slider", "");
    let change = if response.clicked() || response.drag_stopped() {
        pointer
    } else if response.has_focus() {
        let delta = ui.input(|input| {
            if input.key_pressed(Key::ArrowLeft) {
                -steps[0]
            } else if input.key_pressed(Key::ArrowRight) {
                steps[1]
            } else {
                0.0
            }
        });
        (delta != 0.0).then(|| (value + delta).clamp(0.0, 1.0))
    } else {
        None
    };
    if let Some(preview) = preview {
        let target = change.or_else(|| {
            if response.dragged() {
                pointer
            } else if response.hovered() {
                ui.input(|input| input.pointer.hover_pos()).map(fraction)
            } else {
                None
            }
        });
        if let Some(target) = target {
            let millis = seek_position(preview.duration, target);
            preview.paint(ui, pos2(egui::lerp(left..=right, target), y - 15.0), millis);
        }
    }
    change
}

fn seek_position(duration: i64, fraction: f32) -> i64 {
    (duration as f64 * fraction as f64).round() as i64
}

fn settings_menu(ui: &mut Ui, preferences: &mut PlayerPreferences, aspect_ratio: bool, sync: bool) {
    if aspect_ratio {
        ui.menu_button("Aspect Ratio", |ui| {
            for (fill, name) in [(false, "Auto"), (true, "Zoom")] {
                if ui
                    .selectable_label(preferences.fill == fill, name)
                    .clicked()
                {
                    preferences.fill = fill;
                    ui.close();
                }
            }
        });
    }
    if !sync {
        ui.menu_button("Playback Speed", |ui| {
            for speed in [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0] {
                if ui
                    .selectable_label(preferences.speed == speed, format!("{speed}×"))
                    .clicked()
                {
                    preferences.speed = speed;
                    ui.close();
                }
            }
        });
    }
}

fn track_menu(
    ui: &mut Ui,
    tracks: &[Track],
    selected: Option<i64>,
    subtitles: bool,
    player: &Player,
) {
    let group = if subtitles { "Subtitles" } else { "Audio" };
    if subtitles {
        let off = flow_qa::control(
            ui.selectable_label(selected.is_none(), "Off"),
            "Off",
            "option",
            group,
        );
        if off.clicked() {
            player.command(Command::Subtitle(None));
            ui.close();
        }
    }
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().screen_rect().height() * 0.55).min(400.0))
        .show(ui, |ui| {
            for track in tracks {
                let response = ui.selectable_label(selected == Some(track.id), &track.label);
                if flow_qa::control(response, &track.label, "option", group).clicked() {
                    player.command(if subtitles {
                        Command::Subtitle(Some(track.id))
                    } else {
                        Command::Audio(track.id)
                    });
                    ui.close();
                }
            }
        });
}
