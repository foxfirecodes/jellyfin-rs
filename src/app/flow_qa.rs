use eframe::egui::{Response, Ui};

pub fn button(ui: &mut Ui, label: &str) -> Response {
    control(ui.button(label), label, "button", "")
}

pub fn control(response: Response, label: &str, role: &str, group: &str) -> Response {
    #[cfg(target_os = "android")]
    super::tv::focus_shared(&response);
    #[cfg(feature = "flow-qa")]
    active::record(&response, label, role, group);
    #[cfg(not(feature = "flow-qa"))]
    let _ = (label, role, group);
    response
}

#[cfg(feature = "flow-qa")]
pub use active::Probe;

#[cfg(feature = "flow-qa")]
mod active {
    use super::*;
    use crate::jellyfin::PlaybackPosition;
    use eframe::egui;
    use serde::Serialize;
    use std::{cell::RefCell, path::PathBuf};

    thread_local! {
        static FRAME: RefCell<Option<Vec<Widget>>> = const { RefCell::new(None) };
    }

    struct Widget {
        response: Response,
        name: String,
        role: String,
        group: String,
    }

    pub(super) fn record(response: &Response, label: &str, role: &str, group: &str) {
        FRAME.with_borrow_mut(|frame| {
            if let Some(widgets) = frame {
                widgets.push(Widget {
                    response: response.clone(),
                    name: label.into(),
                    role: role.into(),
                    group: group.into(),
                });
            }
        });
    }

    pub struct Probe {
        path: PathBuf,
        last: Vec<u8>,
    }

    #[derive(Serialize)]
    struct Control {
        name: String,
        role: String,
        group: String,
        bounds: [f32; 4],
        point: Option<[f32; 2]>,
        enabled: bool,
        focusable: bool,
    }

    #[derive(Serialize)]
    struct Snapshot<'a> {
        screen: &'a str,
        title: &'a str,
        ready: bool,
        controls: Vec<Control>,
        playback: Option<Transport>,
    }

    #[derive(Serialize)]
    struct Transport {
        position_ms: i64,
        paused: bool,
    }

    impl Probe {
        pub fn from_env() -> Option<Self> {
            let path = std::env::var_os("JELLYFIN_QA_SNAPSHOT").map(PathBuf::from)?;
            Some(Self { path, last: vec![] })
        }

        pub fn begin(&self) {
            FRAME.set(Some(Vec::new()));
        }

        pub fn finish(
            &mut self,
            ctx: &egui::Context,
            screen: &str,
            title: &str,
            ready: bool,
            playback: Option<PlaybackPosition>,
        ) {
            let viewport = ctx.screen_rect();
            let scale = ctx.pixels_per_point();
            let widgets = FRAME.take().unwrap_or_default();
            let rect = |widget: &Widget| widget.response.interact_rect.intersect(viewport);
            let controls = widgets
                .iter()
                .enumerate()
                .filter_map(|(index, widget)| {
                    let clipped = rect(widget);
                    if !clipped.is_positive() {
                        return None;
                    }
                    let candidates = if widget.role == "card" {
                        [(0.22, 0.25), (0.50, 0.50), (0.78, 0.25)]
                    } else {
                        [(0.50, 0.50), (0.22, 0.25), (0.78, 0.25)]
                    };
                    let point = candidates
                        .into_iter()
                        .map(|(x, y)| clipped.min + clipped.size() * egui::vec2(x, y))
                        .find(|&p| {
                            widget.response.enabled()
                                && ctx.layer_id_at(p) == Some(widget.response.layer_id)
                                && !widgets[index + 1..].iter().any(|later| {
                                    later.response.layer_id == widget.response.layer_id
                                        && later.response.enabled()
                                        && later.response.sense.senses_click()
                                        && rect(later).contains(p)
                                })
                        })
                        .map(|p| [p.x * scale, p.y * scale]);
                    Some(Control {
                        name: widget.name.clone(),
                        role: widget.role.clone(),
                        group: widget.group.clone(),
                        bounds: [
                            clipped.min.x * scale,
                            clipped.min.y * scale,
                            clipped.width() * scale,
                            clipped.height() * scale,
                        ],
                        point,
                        enabled: widget.response.enabled(),
                        focusable: widget.response.enabled()
                            && widget.response.sense.is_focusable(),
                    })
                })
                .collect();
            let data = serde_json::to_vec(&Snapshot {
                screen,
                title,
                ready,
                controls,
                playback: playback.map(|position| Transport {
                    position_ms: position.millis,
                    paused: position.paused,
                }),
            })
            .expect("QA snapshots serialize");
            if data == self.last {
                return;
            }
            let staging = self.path.with_extension("tmp");
            match std::fs::write(&staging, &data)
                .and_then(|()| std::fs::rename(staging, &self.path))
            {
                Ok(()) => self.last = data,
                Err(error) => eprintln!("Could not write the QA snapshot: {error}"),
            }
        }
    }
}
