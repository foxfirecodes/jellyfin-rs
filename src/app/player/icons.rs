use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Back,
    Group,
    Info,
    Queue,
    Chapters,
    MoveUp,
    MoveDown,
    Remove,
    Play,
    Pause,
    Rewind,
    Forward,
    Previous,
    Next,
    Favorite,
    Volume,
    Muted,
    Audio,
    Subtitles,
    Settings,
    Fullscreen,
    ExitFullscreen,
}

impl Icon {
    pub fn paint(self, painter: &Painter, center: Pos2, color: Color32) {
        let point = |(x, y)| center + vec2(x, y);
        let stroke = Stroke::new(1.7_f32, color);
        let line = |points: &[(f32, f32)]| {
            painter.add(Shape::line(
                points.iter().copied().map(point).collect(),
                stroke,
            ));
        };
        let polygon = |points: &[(f32, f32)]| {
            painter.add(Shape::convex_polygon(
                points.iter().copied().map(point).collect(),
                color,
                Stroke::NONE,
            ));
        };
        let fill = |from, to| {
            painter.rect_filled(Rect::from_two_pos(point(from), point(to)), 0.0, color);
        };
        match self {
            Self::Back => {
                line(&[(6.5, 0.0), (-6.5, 0.0)]);
                line(&[(-0.5, -6.0), (-6.5, 0.0), (-0.5, 6.0)]);
            }
            Self::Group => {
                for x in [-5.0, 5.0] {
                    painter.circle_filled(point((x, -4.5)), 3.5, color);
                    painter.rect_filled(
                        Rect::from_center_size(point((x, 4.2)), vec2(8.0, 7.0)),
                        3.0,
                        color,
                    );
                }
            }
            Self::Info => {
                painter.circle_stroke(center, 8.0, stroke);
                painter.circle_filled(point((0.0, -3.8)), 1.0, color);
                line(&[(0.0, -0.7), (0.0, 4.2)]);
            }
            Self::Queue => {
                for y in [-6.0, 0.0, 6.0] {
                    painter.circle_filled(point((-7.5, y)), 1.1, color);
                    line(&[(-3.5, y), (8.0, y)]);
                }
            }
            Self::Chapters => {
                line(&[(-9.0, 0.0), (9.0, 0.0)]);
                for x in [-7.0, 0.0, 7.0] {
                    line(&[(x, -4.0), (x, 4.0)]);
                }
            }
            Self::MoveUp | Self::MoveDown => {
                let direction = if matches!(self, Self::MoveUp) {
                    -1.0
                } else {
                    1.0
                };
                line(&[(0.0, -6.0 * direction), (0.0, 6.0 * direction)]);
                line(&[(-4.0, direction), (0.0, 6.0 * direction), (4.0, direction)]);
            }
            Self::Remove => {
                line(&[(-4.0, -4.0), (4.0, 4.0)]);
                line(&[(-4.0, 4.0), (4.0, -4.0)]);
            }
            Self::Play => polygon(&[(-5.0, -8.0), (8.0, 0.0), (-5.0, 8.0)]),
            Self::Pause => {
                fill((-6.0, -7.0), (-2.0, 7.0));
                fill((2.0, -7.0), (6.0, 7.0));
            }
            Self::Rewind | Self::Forward => {
                let direction = if matches!(self, Self::Forward) {
                    1.0
                } else {
                    -1.0
                };
                for x in [-8.5, 0.5] {
                    polygon(&[
                        (direction * x, -6.0),
                        (direction * (x + 9.0), 0.0),
                        (direction * x, 6.0),
                    ]);
                }
            }
            Self::Previous | Self::Next => {
                let direction = if matches!(self, Self::Next) {
                    1.0
                } else {
                    -1.0
                };
                polygon(&[
                    (-7.0 * direction, -6.0),
                    (3.0 * direction, 0.0),
                    (-7.0 * direction, 6.0),
                ]);
                fill((4.0 * direction, -6.0), (7.0 * direction, 6.0));
            }
            Self::Favorite => {
                painter.circle_filled(point((-4.8, -3.0)), 5.2, color);
                painter.circle_filled(point((4.8, -3.0)), 5.2, color);
                polygon(&[(-9.0, 0.0), (9.0, 0.0), (0.0, 9.3)]);
            }
            Self::Volume | Self::Muted => {
                polygon(&[
                    (-9.0, -3.0),
                    (-5.0, -3.0),
                    (0.0, -8.0),
                    (0.0, 8.0),
                    (-5.0, 3.0),
                    (-9.0, 3.0),
                ]);
                if matches!(self, Self::Muted) {
                    line(&[(3.0, -3.0), (8.0, 3.0)]);
                    line(&[(3.0, 3.0), (8.0, -3.0)]);
                } else {
                    line(&[(3.0, -4.0), (5.0, -2.2), (5.5, 0.0), (5.0, 2.2), (3.0, 4.0)]);
                    line(&[
                        (4.0, -8.0),
                        (7.8, -5.3),
                        (9.3, -2.7),
                        (9.5, 0.0),
                        (9.3, 2.7),
                        (7.8, 5.3),
                        (4.0, 8.0),
                    ]);
                }
            }
            Self::Audio => {
                painter.circle_filled(point((-3.0, 4.0)), 3.75, color);
                fill((0.0, -8.0), (2.3, 4.0));
                fill((0.0, -8.0), (6.5, -5.0));
            }
            Self::Subtitles => {
                line(&[
                    (-9.0, -6.0),
                    (9.0, -6.0),
                    (9.0, 6.0),
                    (-9.0, 6.0),
                    (-9.0, -6.0),
                ]);
                for x in [-4.5, 3.0] {
                    line(&[
                        (x + 2.0, -2.5),
                        (x - 1.5, -2.5),
                        (x - 1.5, 2.5),
                        (x + 2.0, 2.5),
                    ]);
                }
            }
            Self::Settings => {
                painter.circle_stroke(center, 6.2, Stroke::new(4.5_f32, color));
                for index in 0..8 {
                    let angle = index as f32 * std::f32::consts::FRAC_PI_4;
                    let direction = vec2(angle.cos(), angle.sin());
                    painter.line_segment(
                        [center + direction * 7.0, center + direction * 10.8],
                        Stroke::new(3.6_f32, color),
                    );
                }
            }
            Self::Fullscreen | Self::ExitFullscreen => {
                for x in [-1.0, 1.0] {
                    for y in [-1.0, 1.0] {
                        if matches!(self, Self::Fullscreen) {
                            line(&[(x * 3.0, y * 7.0), (x * 7.0, y * 7.0), (x * 7.0, y * 3.0)]);
                        } else {
                            line(&[(x * 2.5, y * 7.0), (x * 2.5, y * 2.5), (x * 7.0, y * 2.5)]);
                        }
                    }
                }
            }
        }
    }
}
