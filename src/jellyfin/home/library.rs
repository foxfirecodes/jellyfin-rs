use super::{Client, Item, ItemKind, ItemPage, LiveView, PAGE_SIZE, read};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct BrowseOptions {
    pub sort: LibrarySort,
    pub descending: bool,
    pub played: Option<bool>,
    pub favorites: bool,
    pub alphabet: Option<char>,
    pub facets: Facets,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Facets {
    pub genres: Vec<String>,
    pub years: Vec<u16>,
    pub audio: Vec<String>,
    pub subtitles: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct GenreFacet {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum LanguageFacet {
    Pair {
        #[serde(rename = "Name")]
        name: String,
        #[serde(rename = "Value")]
        value: String,
    },
    Code(String),
}

impl LanguageFacet {
    pub fn choice(&self) -> (&str, &str) {
        match self {
            Self::Pair { name, value } => (name, value),
            Self::Code(code) => (code, code),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LibraryFacets {
    pub genres: Vec<GenreFacet>,
    pub audio_languages: Vec<LanguageFacet>,
    pub subtitle_languages: Vec<LanguageFacet>,
    pub years: Vec<u16>,
}

#[derive(Deserialize)]
struct LibraryYears {
    #[serde(default, rename = "Years")]
    years: Vec<u16>,
}

fn video_kind(view: &Item) -> Option<&'static str> {
    match view.collection_type.as_deref() {
        Some("movies") => Some("Movie"),
        Some("tvshows") => Some("Series"),
        _ => None,
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum LibrarySort {
    #[default]
    Name,
    DateAdded,
    ReleaseDate,
    Rating,
    Runtime,
}

impl LibrarySort {
    pub const CHOICES: &[(Self, &'static str)] = &[
        (Self::Name, "Name"),
        (Self::DateAdded, "Date added"),
        (Self::ReleaseDate, "Release date"),
        (Self::Rating, "Community rating"),
        (Self::Runtime, "Runtime"),
    ];

    fn field(self) -> &'static str {
        match self {
            Self::Name => "SortName",
            Self::DateAdded => "DateCreated",
            Self::ReleaseDate => "PremiereDate",
            Self::Rating => "CommunityRating",
            Self::Runtime => "Runtime",
        }
    }
}

pub fn is_video_library(view: &Item) -> bool {
    matches!(view.collection_type.as_deref(), Some("movies" | "tvshows"))
}

#[derive(Clone, Copy, Debug)]
pub struct Landing {
    pub key: &'static str,
    pub label: &'static str,
}

const fn tab(key: &'static str, label: &'static str) -> Landing {
    Landing { key, label }
}
const SUGGESTIONS: Landing = tab("suggestions", "Suggestions");
const COLLECTIONS: Landing = tab("collections", "Collections");
const PLAYLISTS: Landing = tab("playlists", "Playlists");
const GENRES: Landing = tab("genres", "Genres");
const STUDIOS: Landing = tab("studios", "Studios");
const FAVORITES: Landing = tab("favorites", "Favorites");
const FOLDERS: Landing = tab("", "Folders");

const MOVIES: &[Landing] = &[
    tab("", "Movies"),
    SUGGESTIONS,
    FAVORITES,
    COLLECTIONS,
    GENRES,
    STUDIOS,
    PLAYLISTS,
];
const SHOWS: &[Landing] = &[
    tab("", "Shows"),
    SUGGESTIONS,
    tab("upcoming", "Upcoming"),
    GENRES,
    STUDIOS,
    tab("episodes", "Episodes"),
    COLLECTIONS,
    PLAYLISTS,
];
const MUSIC: &[Landing] = &[
    tab("", "Albums"),
    SUGGESTIONS,
    tab("albumartists", "Album Artists"),
    tab("artists", "Artists"),
    PLAYLISTS,
    tab("songs", "Songs"),
    GENRES,
    COLLECTIONS,
];
const LIVE_TV: &[Landing] = &[
    tab("", "Programs"),
    tab("guide", "Guide"),
    tab("channels", "Channels"),
    tab("recordings", "Recordings"),
    tab("schedule", "Schedule"),
    tab("seriestimers", "Series"),
];
const HOME_VIDEOS: &[Landing] = &[
    FOLDERS,
    tab("photos", "Photos"),
    tab("photoalbums", "Photo Albums"),
    tab("videos", "Videos"),
];
const MUSIC_VIDEOS: &[Landing] = &[
    FOLDERS,
    SUGGESTIONS,
    tab("musicvideos", "Videos"),
    PLAYLISTS,
];
const BOOKS: &[Landing] = &[
    FOLDERS,
    tab("books", "Books"),
    tab("authors", "Authors"),
    SUGGESTIONS,
    GENRES,
    COLLECTIONS,
    FAVORITES,
];
const MIXED: &[Landing] = &[
    FOLDERS,
    SUGGESTIONS,
    tab("mixed", "Media"),
    COLLECTIONS,
    PLAYLISTS,
];

pub fn choices(view: &Item) -> &'static [Landing] {
    match view.collection_type.as_deref() {
        Some("movies") => MOVIES,
        Some("tvshows") => SHOWS,
        Some("music") => MUSIC,
        Some("livetv") => LIVE_TV,
        Some("homevideos") => HOME_VIDEOS,
        Some("musicvideos") => MUSIC_VIDEOS,
        Some("books") => BOOKS,
        None | Some("mixed") if view.kind == ItemKind::CollectionFolder => MIXED,
        _ => &[],
    }
}

pub fn key(view: &Item) -> &str {
    if view.collection_type.as_deref() == Some("livetv") {
        "livetv"
    } else {
        &view.id
    }
}

impl Client {
    pub fn grouping_options(&self) -> Result<Vec<Item>> {
        read(
            self.get(&["UserViews", "GroupingOptions"])
                .query(&[("userId", &self.user_id)]),
        )
    }

    pub fn library_landing(
        &self,
        view: &Item,
        landing: Landing,
        start: usize,
        options: &BrowseOptions,
    ) -> Result<ItemPage> {
        if view.collection_type.as_deref() == Some("livetv") {
            let context = match landing.key {
                "guide" => LiveView::Guide,
                "channels" => LiveView::Channels,
                "recordings" => LiveView::Recordings,
                "schedule" => LiveView::Schedule,
                "seriestimers" => LiveView::Series,
                _ => LiveView::Programs,
            };
            return self.live_items(context, start, PAGE_SIZE);
        }
        if landing.key.is_empty() {
            return self.library_children(view, start, options);
        }
        if landing.key == "suggestions" {
            return Ok(ItemPage {
                items: self.latest(view, 100)?,
                next: None,
            });
        }
        let kind = match landing.key {
            "episodes" => "Episode",
            "collections" => "BoxSet",
            "playlists" => "Playlist",
            "songs" => "Audio",
            "photos" => "Photo",
            "photoalbums" => "PhotoAlbum",
            "videos" => "Video",
            "musicvideos" => "MusicVideo",
            "books" => "Book,AudioBook",
            _ => "",
        };
        let mut request = match landing.key {
            "upcoming" => self.get(&["Shows", "Upcoming"]),
            "artists" => self.get(&["Artists"]),
            "albumartists" => self.get(&["Artists", "AlbumArtists"]),
            "genres" if view.collection_type.as_deref() == Some("music") => {
                self.get(&["MusicGenres"])
            }
            "genres" => self.get(&["Genres"]),
            "studios" => self.get(&["Studios"]),
            "authors" => self.get(&["Persons"]).query(&[("personTypes", "Author")]),
            "favorites" => self.get(&["Items"]).query(&[("isFavorite", "true")]),
            _ => self.get(&["Items"]).query(&[("includeItemTypes", kind)]),
        };
        if landing.key != "upcoming" {
            request = request.query(&[("sortBy", "SortName"), ("recursive", "true")]);
        }
        self.items(request.query(&[("parentId", &view.id)]), start)
    }

    pub fn library_children(
        &self,
        view: &Item,
        start: usize,
        options: &BrowseOptions,
    ) -> Result<ItemPage> {
        let order = if options.descending {
            "Descending"
        } else {
            "Ascending"
        };
        let mut request = self.get(&["Items"]).query(&[
            ("parentId", view.id.as_str()),
            ("sortBy", options.sort.field()),
            ("sortOrder", order),
        ]);
        if let Some(kind) = video_kind(view) {
            request = request.query(&[("recursive", "true"), ("includeItemTypes", kind)]);
        }
        if let Some(played) = options.played {
            request = request.query(&[("isPlayed", played)]);
        }
        if options.favorites {
            request = request.query(&[("isFavorite", true)]);
        }
        request = match options.alphabet {
            Some('#') => request.query(&[("nameLessThan", "A")]),
            Some(letter) => request.query(&[("nameStartsWith", letter.to_string())]),
            None => request,
        };
        let facets = &options.facets;
        let choices: Vec<_> = [
            ("genreIds", facets.genres.join(",")),
            (
                "years",
                facets
                    .years
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            ("audioLanguages", facets.audio.join(",")),
            ("subtitleLanguages", facets.subtitles.join(",")),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect();
        request = request.query(&choices);
        self.items(request, start)
    }

    pub fn library_facets(&self, view: &Item) -> Result<LibraryFacets> {
        let Some(kind) = video_kind(view) else {
            return Ok(LibraryFacets::default());
        };
        let query = [
            ("parentId", view.id.as_str()),
            ("includeItemTypes", kind),
            ("userId", self.user_id.as_str()),
        ];
        let mut facets: LibraryFacets = read(self.get(&["Items", "Filters2"]).query(&query))?;
        let legacy: LibraryYears = read(self.get(&["Items", "Filters"]).query(&query))?;
        facets.years = legacy.years;
        Ok(facets)
    }

    pub fn library_queue(&self, view: &Item, options: &BrowseOptions) -> Result<Vec<Item>> {
        let mut queue = Vec::new();
        let mut start = 0;
        loop {
            let page = self.library_children(view, start, options)?;
            for item in page.items {
                if item.playable() {
                    queue.push(item);
                } else if item.folder() {
                    queue.extend(self.playable_children(&item)?);
                }
            }
            match page.next {
                Some(next) => start = next,
                None => {
                    ensure!(!queue.is_empty(), "No playable items in this library view");
                    return Ok(queue);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_years_and_both_language_option_shapes() {
        let options: LibraryFacets = serde_json::from_value(serde_json::json!({
            "Genres": [{"Name": "Mystery", "Id": "fixture"}],
            "AudioLanguages": [{"Name": "French (fra)", "Value": "fra"}],
            "SubtitleLanguages": ["deu"]
        }))
        .unwrap();
        assert_eq!(options.audio_languages[0].choice(), ("French (fra)", "fra"));
        assert_eq!(options.subtitle_languages[0].choice(), ("deu", "deu"));
        let legacy: LibraryYears = serde_json::from_value(serde_json::json!({
            "Genres": ["Mystery"], "Years": [2024]
        }))
        .unwrap();
        assert_eq!(legacy.years, vec![2024]);
    }
}
