use super::{Client, Item, ItemKind, ItemPage, LiveView, PAGE_SIZE, read};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct BrowseOptions {
    pub sort: LibrarySort,
    pub descending: bool,
    pub played: Option<bool>,
    pub favorites: bool,
    pub alphabet: Option<char>,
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
        options: BrowseOptions,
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
            return self.library_children(&view.id, start, options);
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
        id: &str,
        start: usize,
        options: BrowseOptions,
    ) -> Result<ItemPage> {
        let order = if options.descending {
            "Descending"
        } else {
            "Ascending"
        };
        let mut request = self.get(&["Items"]).query(&[
            ("parentId", id),
            ("sortBy", options.sort.field()),
            ("sortOrder", order),
        ]);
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
        self.items(request, start)
    }

    pub fn library_queue(&self, id: &str, options: BrowseOptions) -> Result<Vec<Item>> {
        let mut queue = Vec::new();
        let mut start = 0;
        loop {
            let page = self.library_children(id, start, options)?;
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
