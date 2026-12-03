use super::{error_label, flow_qa, primary_button, scroll};
use crate::{
    jellyfin::{Client, Language, Quality, ViewerPlayback, segments},
    job::Job,
};
use eframe::egui::{self, Id, Ui};

const TITLE: &str = "Playback settings";
const MODES: [(&str, &str); 5] = [
    ("Default", "Default"),
    ("Smart", "Smart"),
    ("OnlyForced", "Only forced subtitles"),
    ("Always", "Always show subtitles"),
    ("None", "Off"),
];

#[derive(Clone, Copy)]
enum Picker {
    Audio,
    Subtitles,
    SubtitleMode,
    Quality,
    Segment(segments::Kind),
}

impl Picker {
    fn label(self) -> &'static str {
        match self {
            Self::Audio => "Preferred audio language",
            Self::Subtitles => "Preferred subtitle language",
            Self::SubtitleMode => "Subtitle mode",
            Self::Quality => "Default video quality on this device",
            Self::Segment(kind) => kind.label(),
        }
    }
}

pub enum Outcome {
    Open,
    Cancelled,
    Saved(ViewerPlayback, Quality, segments::Preferences),
}

struct Form {
    original: ViewerPlayback,
    edited: ViewerPlayback,
    languages: Vec<Language>,
}

pub struct Editor {
    loading: Option<Job<Form>>,
    form: Option<Form>,
    quality: Quality,
    segments: segments::Preferences,
    picker: Option<Picker>,
    saving: Option<Job<ViewerPlayback>>,
    error: Option<String>,
}

impl Editor {
    pub fn new(
        ctx: &egui::Context,
        client: &Client,
        quality: Quality,
        segments: segments::Preferences,
    ) -> Self {
        Self {
            loading: Some(Self::load(ctx, client)),
            form: None,
            quality,
            segments,
            picker: None,
            saving: None,
            error: None,
        }
    }

    fn load(ctx: &egui::Context, client: &Client) -> Job<Form> {
        let client = client.clone();
        Job::start(ctx, move || {
            let original = client.viewer_playback()?;
            let languages = client.languages()?;
            Ok(Form {
                edited: original.clone(),
                original,
                languages,
            })
        })
    }

    fn save(&mut self, ctx: &egui::Context, client: &Client) -> Outcome {
        let Some(form) = &self.form else {
            return Outcome::Open;
        };
        if form.original == form.edited {
            return Outcome::Saved(form.edited.clone(), self.quality, self.segments);
        }
        let original = form.original.clone();
        let edited = form.edited.clone();
        let client = client.clone();
        self.error = None;
        self.saving = Some(Job::start(ctx, move || {
            client.save_viewer_playback(&original, &edited)
        }));
        Outcome::Open
    }

    pub fn back(&mut self) -> bool {
        self.saving.is_none() && self.picker.take().is_none()
    }

    fn draw_picker(&mut self, ui: &mut Ui, picker: Picker, height: f32) {
        ui.heading(picker.label());
        let form = self.form.as_mut().expect("a loaded form opens the chooser");
        let choice = scroll::list(
            ui,
            egui::ScrollArea::vertical().max_height(height),
            ("playback-picker", picker.label()),
            |ui| match picker {
                Picker::Audio | Picker::Subtitles => {
                    let value = match picker {
                        Picker::Audio => &mut form.edited.audio_language_preference,
                        _ => &mut form.edited.subtitle_language_preference,
                    };
                    pick_language(ui, picker, &form.languages, value)
                }
                Picker::SubtitleMode => MODES
                    .into_iter()
                    .find(|(key, label)| {
                        option(
                            ui,
                            picker,
                            label,
                            form.edited.subtitle_mode.as_deref() == Some(key),
                        )
                    })
                    .is_some_and(|(key, _)| {
                        form.edited.subtitle_mode = Some(key.to_owned());
                        true
                    }),
                Picker::Quality => Quality::options()
                    .find(|value| option(ui, picker, &value.label(), *value == self.quality))
                    .is_some_and(|value| {
                        self.quality = value;
                        true
                    }),
                Picker::Segment(kind) => {
                    let action = self.segments.action_mut(kind);
                    segments::Action::ALL
                        .into_iter()
                        .find(|&value| option(ui, picker, value.label(), value == *action))
                        .is_some_and(|value| {
                            *action = value;
                            true
                        })
                }
            },
        );
        ui.separator();
        if choice || flow_qa::control(ui.button("Back"), "Back", "button", picker.label()).clicked()
        {
            self.picker = None;
        }
    }

    pub fn draw(&mut self, ctx: &egui::Context, client: &Client) -> Outcome {
        if let Some(result) = self.saving.as_ref().and_then(Job::take) {
            self.saving = None;
            match result {
                Ok(viewer) => return Outcome::Saved(viewer, self.quality, self.segments),
                Err(error) => {
                    self.error = Some(format!("Could not save playback settings: {error:#}"))
                }
            }
        }
        if let Some(result) = self.loading.as_ref().and_then(Job::take) {
            self.loading = None;
            match result {
                Ok(form) => self.form = Some(form),
                Err(error) => {
                    self.error = Some(format!("Could not load playback settings: {error:#}"))
                }
            }
        }
        let screen = ctx.screen_rect();
        let modal = egui::Modal::new(Id::new("playback-preferences")).show(ctx, |ui| {
            ui.set_width((screen.width() - 36.0).clamp(220.0, 450.0));
            if let Some(picker) = self.picker {
                self.draw_picker(ui, picker, (screen.height() - 160.0).clamp(125.0, 540.0));
                return Outcome::Open;
            }
            ui.heading(TITLE);
            if let Some(error) = &self.error {
                error_label(ui, error);
            }
            if self.loading.is_some() {
                ui.spinner();
            } else if let Some(form) = &mut self.form {
                ui.add_enabled_ui(self.saving.is_none(), |ui| {
                    scroll::list(
                        ui,
                        egui::ScrollArea::vertical()
                            .max_height((screen.height() - 160.0).max(125.0)),
                        "playback-preference-fields",
                        |ui| {
                            if setting(
                                ui,
                                Picker::Audio,
                                language_name(
                                    &form.languages,
                                    &form.edited.audio_language_preference,
                                ),
                            ) {
                                self.picker = Some(Picker::Audio);
                            }
                            checkbox(
                                ui,
                                "Prefer the file’s default audio track",
                                &mut form.edited.play_default_audio_track,
                                true,
                            );
                            ui.add_space(8.0);
                            if setting(
                                ui,
                                Picker::Subtitles,
                                language_name(
                                    &form.languages,
                                    &form.edited.subtitle_language_preference,
                                ),
                            ) {
                                self.picker = Some(Picker::Subtitles);
                            }
                            let mode = form.edited.subtitle_mode.as_deref().map_or(
                                "Server default",
                                |value| {
                                    MODES
                                        .iter()
                                        .find(|(key, _)| *key == value)
                                        .map_or(value, |(_, label)| label)
                                },
                            );
                            if setting(ui, Picker::SubtitleMode, mode) {
                                self.picker = Some(Picker::SubtitleMode);
                            }
                            ui.add_space(8.0);
                            checkbox(
                                ui,
                                "Play next episode automatically",
                                &mut form.edited.enable_next_episode_auto_play,
                                true,
                            );
                            if setting(ui, Picker::Quality, &self.quality.label()) {
                                self.picker = Some(Picker::Quality);
                            }
                            ui.separator();
                            ui.strong("Media segments");
                            for kind in segments::Kind::ALL {
                                let picker = Picker::Segment(kind);
                                if setting(ui, picker, self.segments.action(kind).label()) {
                                    self.picker = Some(picker);
                                }
                            }
                        },
                    );
                });
            } else if flow_qa::button(ui, "Retry").clicked() {
                self.error = None;
                self.loading = Some(Self::load(ctx, client));
            }
            ui.separator();
            ui.horizontal(|ui| {
                if self.saving.is_some() {
                    ui.spinner();
                } else if self.form.is_some()
                    && flow_qa::control(primary_button(ui, "Save"), "Save", "button", TITLE)
                        .clicked()
                {
                    return self.save(ctx, client);
                }
                let cancel = ui.add_enabled(self.saving.is_none(), egui::Button::new("Cancel"));
                if flow_qa::control(cancel, "Cancel", "button", TITLE).clicked() {
                    return Outcome::Cancelled;
                }
                Outcome::Open
            })
            .inner
        });
        if modal.should_close() && self.back() {
            Outcome::Cancelled
        } else {
            modal.inner
        }
    }
}

fn language_name<'a>(languages: &'a [Language], value: &'a Option<String>) -> &'a str {
    let code = value.as_deref().unwrap_or("");
    if code.is_empty() {
        "Any language"
    } else if code.eq_ignore_ascii_case("OriginalLanguage") {
        "Original language"
    } else {
        languages
            .iter()
            .find(|lang| lang.matches(code))
            .map_or(code, |lang| lang.display_name.as_str())
    }
}

fn pick_language(
    ui: &mut Ui,
    picker: Picker,
    languages: &[Language],
    value: &mut Option<String>,
) -> bool {
    if option(
        ui,
        picker,
        "Any language",
        value.as_deref().unwrap_or("").is_empty(),
    ) {
        *value = Some(String::new());
        return true;
    }
    languages
        .iter()
        .find(|language| {
            let selected = value.as_deref().is_some_and(|code| language.matches(code));
            option(ui, picker, &language.display_name, selected)
        })
        .is_some_and(|language| {
            *value = language.code().map(str::to_owned);
            true
        })
}

fn option(ui: &mut Ui, picker: Picker, label: &str, selected: bool) -> bool {
    let response = ui.add(egui::Button::selectable(selected, label).truncate());
    flow_qa::control(response, label, "option", picker.label())
        .on_hover_text(label)
        .clicked()
}

fn setting(ui: &mut Ui, picker: Picker, value: &str) -> bool {
    let label = picker.label();
    ui.label(label);
    let response = ui.add_sized(
        [ui.available_width().min(310.0), 32.0],
        egui::Button::new(value).truncate(),
    );
    flow_qa::control(response, label, "button", TITLE).clicked()
}

fn checkbox(ui: &mut Ui, label: &str, value: &mut Option<bool>, default: bool) {
    let mut checked = value.unwrap_or(default);
    let response = ui.checkbox(&mut checked, label);
    if flow_qa::control(response, label, "checkbox", TITLE).changed() {
        *value = Some(checked);
    }
}
