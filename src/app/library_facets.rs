use super::flow_qa;
use crate::{
    jellyfin::{
        Client, Item,
        home::library::{Facets, LibraryFacets},
    },
    job::Job,
};
use eframe::egui;

#[derive(Default)]
pub(super) struct Panel {
    request: Option<Job<LibraryFacets>>,
    options: LibraryFacets,
    error: bool,
    open: bool,
}

impl Panel {
    fn load(&mut self, ctx: &egui::Context, client: &Client, library: &Item) {
        if self.request.is_some() {
            return;
        }
        let client = client.clone();
        let library = library.clone();
        self.request = Some(Job::start(ctx, move || client.library_facets(&library)));
        self.error = false;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
    }

    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        client: &Client,
        library: &Item,
        facets: &mut Facets,
    ) {
        if !std::mem::replace(&mut self.open, true) {
            self.load(ui.ctx(), client, library);
        }
        if let Some(result) = self.request.as_ref().and_then(Job::take) {
            self.request = None;
            match result {
                Ok(options) => self.options = options,
                Err(_) => self.error = true,
            }
        }
        if self.request.is_some() {
            ui.spinner();
        }
        if self.error {
            ui.label("Could not load library filters");
        }
        let options = &self.options;
        ui.set_width(230.0);
        egui::ScrollArea::vertical()
            .max_height(185.0)
            .show(ui, |ui| {
                choices(
                    ui,
                    "Genre",
                    &mut facets.genres,
                    options
                        .genres
                        .iter()
                        .map(|genre| (genre.name.clone(), genre.id.clone())),
                );
                choices(
                    ui,
                    "Year",
                    &mut facets.years,
                    options.years.iter().map(|year| (year.to_string(), *year)),
                );
                choices(
                    ui,
                    "Audio language",
                    &mut facets.audio,
                    options.audio_languages.iter().map(|language| {
                        let (name, value) = language.choice();
                        (name.to_owned(), value.to_owned())
                    }),
                );
                choices(
                    ui,
                    "Subtitle language",
                    &mut facets.subtitles,
                    options.subtitle_languages.iter().map(|language| {
                        let (name, value) = language.choice();
                        (name.to_owned(), value.to_owned())
                    }),
                );
            });
        if *facets != Facets::default()
            && flow_qa::control(
                ui.button("Clear facets"),
                "Clear facets",
                "button",
                "Filter",
            )
            .clicked()
        {
            *facets = Facets::default();
        }
    }
}

fn choices<T: Clone + PartialEq + ToString>(
    ui: &mut egui::Ui,
    group: &str,
    selected: &mut Vec<T>,
    options: impl Iterator<Item = (String, T)>,
) {
    let mut options: Vec<_> = options.collect();
    for value in &*selected {
        if !options.iter().any(|(_, option)| option == value) {
            options.push((value.to_string(), value.clone()));
        }
    }
    if options.is_empty() {
        return;
    }
    let section = egui::CollapsingHeader::new(group).show(ui, |ui| {
        for (label, value) in options {
            let mut checked = selected.contains(&value);
            if flow_qa::control(ui.checkbox(&mut checked, &label), &label, "option", group)
                .changed()
            {
                if checked {
                    selected.push(value);
                } else {
                    selected.retain(|option| *option != value);
                }
            }
        }
    });
    flow_qa::control(section.header_response, group, "button", "Library facets");
}
