use super::{Client, Item, ItemKind, ItemPage, PAGE_SIZE, Page, read, send};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

pub mod library;
pub mod lists;

#[derive(Clone, PartialEq, Eq)]
pub struct ItemMetadata {
    pub title: String,
    pub overview: String,
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct ItemImage {
    pub image_type: String,
    pub image_index: Option<i32>,
    pub is_uploaded_override: Option<bool>,
    image_tag: Option<String>,
    path: Option<String>,
    size: Option<u64>,
}

impl ItemMetadata {
    fn from_item(item: &Value) -> Self {
        let text = |field| {
            item.get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Self {
            title: text("Name"),
            overview: text("Overview"),
        }
    }
}

const HOME_PREFS: &[&str] = &["DisplayPreferences", "usersettings"];
pub const HOME_SLOTS: usize = 10;
const IMAGE_FIELDS: &[(&str, &str)] = &[
    ("fields", "PrimaryImageAspectRatio"),
    ("imageTypeLimit", "1"),
    ("enableImageTypes", "Primary,Thumb,Backdrop"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum Section {
    MyMedia,
    LibraryButtons,
    Watching,
    Listening,
    Reading,
    LiveTv,
    NextUp,
    Latest,
    Recordings,
    None,
}

impl Section {
    pub const CHOICES: [Self; 10] = [
        Self::None,
        Self::MyMedia,
        Self::LibraryButtons,
        Self::Watching,
        Self::Listening,
        Self::Reading,
        Self::LiveTv,
        Self::NextUp,
        Self::Latest,
        Self::Recordings,
    ];
    pub const DEFAULT: [Self; HOME_SLOTS] = [
        Self::MyMedia,
        Self::Watching,
        Self::Listening,
        Self::Reading,
        Self::LiveTv,
        Self::NextUp,
        Self::Latest,
        Self::None,
        Self::None,
        Self::None,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::MyMedia => "smalllibrarytiles",
            Self::LibraryButtons => "librarybuttons",
            Self::Watching => "resume",
            Self::Listening => "resumeaudio",
            Self::Reading => "resumebook",
            Self::LiveTv => "livetv",
            Self::NextUp => "nextup",
            Self::Latest => "latestmedia",
            Self::Recordings => "activerecordings",
            Self::None => "none",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MyMedia => "My Media",
            Self::LibraryButtons => "My Media (small)",
            Self::Watching => "Continue Watching",
            Self::Listening => "Continue Listening",
            Self::Reading => "Continue Reading",
            Self::LiveTv => "Live TV",
            Self::NextUp => "Next Up",
            Self::Latest => "Recently Added Media",
            Self::Recordings => "Active Recordings",
            Self::None => "None",
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Watching => "Video",
            Self::Listening => "Audio",
            Self::Reading => "Book",
            _ => unreachable!("only continue sections request resuming items"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LibraryPreferences {
    pub latest_items_excludes: Vec<String>,
    pub my_media_excludes: Vec<String>,
    pub grouped_folders: Vec<String>,
    pub ordered_views: Vec<String>,
    pub hide_played_in_latest: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Preferences {
    pub sections: [Section; HOME_SLOTS],
    pub episode_images: bool,
    pub libraries: LibraryPreferences,
    pub landing_screens: HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct NextUpOptions {
    pub days: u32,
    pub rewatching: bool,
}

impl Default for NextUpOptions {
    fn default() -> Self {
        Self {
            days: 365,
            rewatching: false,
        }
    }
}

impl Preferences {
    fn from_response(display: &Value, user: &Value) -> Result<Self> {
        let custom = &display["CustomPrefs"];
        let sections = std::array::from_fn(|i| {
            let key = format!("homesection{i}");
            match custom[&key].as_str() {
                None | Some("") => Section::DEFAULT[i],
                Some("folders") => Section::MyMedia,
                Some(value) => Section::CHOICES
                    .into_iter()
                    .find(|section| section.key().eq_ignore_ascii_case(value))
                    .unwrap_or(Section::None),
            }
        });
        let libraries = user
            .get("Configuration")
            .context("Jellyfin did not return user settings")?;
        Ok(Self {
            sections,
            episode_images: match &custom["useEpisodeImagesInNextUpAndResume"] {
                Value::Bool(enabled) => *enabled,
                Value::String(value) => value != "false",
                _ => true,
            },
            libraries: serde_json::from_value(libraries.clone())
                .context("Could not read Home library settings")?,
            landing_screens: custom
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| {
                    Some((
                        name.strip_prefix("landing-")?.to_owned(),
                        value.as_str()?.to_owned(),
                    ))
                })
                .collect(),
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct HomeInfo {
    pub server_name: Option<String>,
    #[serde(default)]
    pub server_version: Option<String>,
    pub views: Vec<Item>,
    pub preferences: Preferences,
    pub live_tv: bool,
    pub administrator: bool,
    pub collection_management: bool,
    pub recording_management: bool,
}

impl HomeInfo {
    pub fn show_latest(&self, view: &Item) -> bool {
        !self
            .preferences
            .libraries
            .latest_items_excludes
            .contains(&view.id)
            && !matches!(
                view.collection_type.as_deref(),
                Some("playlists" | "livetv" | "boxsets" | "channels" | "folders")
            )
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Favorite {
    pub label: &'static str,
    pub kind: &'static str,
}

pub const FAVORITES: [Favorite; 17] = [
    Favorite {
        label: "Movies",
        kind: "Movie",
    },
    Favorite {
        label: "Shows",
        kind: "Series",
    },
    Favorite {
        label: "Seasons",
        kind: "Season",
    },
    Favorite {
        label: "Episodes",
        kind: "Episode",
    },
    Favorite {
        label: "Videos",
        kind: "Video",
    },
    Favorite {
        label: "Music Videos",
        kind: "MusicVideo",
    },
    Favorite {
        label: "Collections",
        kind: "BoxSet",
    },
    Favorite {
        label: "Playlists",
        kind: "Playlist",
    },
    Favorite {
        label: "Studios",
        kind: "Studio",
    },
    Favorite {
        label: "People",
        kind: "Person",
    },
    Favorite {
        label: "Artists",
        kind: "MusicArtist",
    },
    Favorite {
        label: "Albums",
        kind: "MusicAlbum",
    },
    Favorite {
        label: "Songs",
        kind: "Audio",
    },
    Favorite {
        label: "Books",
        kind: "Book",
    },
    Favorite {
        label: "Channels",
        kind: "TvChannel",
    },
    Favorite {
        label: "Photo Albums",
        kind: "PhotoAlbum",
    },
    Favorite {
        label: "Photos",
        kind: "Photo",
    },
];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum LiveView {
    Programs,
    Guide,
    Channels,
    Recordings,
    Schedule,
    Series,
    OnNow,
}

impl LiveView {
    pub const SHORTCUTS: [Self; 6] = [
        Self::Programs,
        Self::Guide,
        Self::Channels,
        Self::Recordings,
        Self::Schedule,
        Self::Series,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Programs => "Programs",
            Self::Guide => "Guide",
            Self::Channels => "Channels",
            Self::Recordings => "Recordings",
            Self::Schedule => "Schedule",
            Self::Series => "Series",
            Self::OnNow => "On Now",
        }
    }
}

impl Client {
    pub fn account_key(&self) -> String {
        format!("{}#{}", self.base, self.user_id)
    }

    pub fn related(&self, item: &Item, start: usize) -> Result<ItemPage> {
        let filter = match item.kind {
            ItemKind::Person => "personIds",
            ItemKind::Studio => "studioIds",
            ItemKind::MusicArtist => "artistIds",
            _ => "genreIds",
        };
        self.items(
            self.get(&["Items"]).query(&[
                (filter, item.id.as_str()),
                ("recursive", "true"),
                (
                    "includeItemTypes",
                    "Movie,Series,Video,MusicVideo,MusicAlbum,Book,AudioBook",
                ),
                ("sortBy", "SortName"),
            ]),
            start,
        )
    }

    pub fn playable_children(&self, item: &Item) -> Result<Vec<Item>> {
        let mut start = 0;
        let mut result = Vec::new();
        loop {
            let page = match (item.kind, item.series_id.as_deref()) {
                (ItemKind::Series, _) => self.episodes(&item.id, None, start)?,
                (ItemKind::Season, Some(series)) => self.episodes(series, Some(&item.id), start)?,
                (ItemKind::Playlist, _) => self.playlist_items(&item.id, start)?,
                (kind, _) => {
                    let parent = if kind == ItemKind::MusicArtist {
                        "artistIds"
                    } else {
                        "parentId"
                    };
                    self.items(
                        self.get(&["Items"]).query(&[
                            (parent, item.id.as_str()),
                            ("recursive", "true"),
                            (
                                "includeItemTypes",
                                "Movie,Episode,Video,MusicVideo,Audio,AudioBook",
                            ),
                            ("sortBy", "ParentIndexNumber,IndexNumber,SortName"),
                            ("isMissing", "false"),
                        ]),
                        start,
                    )?
                }
            };
            result.extend(
                page.items
                    .into_iter()
                    .filter(|candidate| candidate.kind.playable()),
            );
            match page.next {
                Some(next) => start = next,
                None => return Ok(result),
            }
        }
    }

    pub fn playlist_items(&self, id: &str, start: usize) -> Result<ItemPage> {
        self.items(self.get(&["Playlists", id, "Items"]), start)
    }

    pub fn instant_mix(&self, item: &Item) -> Result<Vec<Item>> {
        let page: Page = read(
            self.get(&["Items", &item.id, "InstantMix"])
                .query(&[("userId", self.user_id.as_str()), ("limit", "200")]),
        )?;
        Ok(page
            .items
            .into_iter()
            .filter(|item| item.kind.audio())
            .collect())
    }

    pub fn home_info(&self) -> Result<HomeInfo> {
        let user: Value = read(self.get(&["Users", "Me"]))?;
        let display = self.home_display_preferences()?;
        let public_info: Option<Value> = read(self.get(&["System", "Info", "Public"])).ok();
        let page: Page = read(
            self.get(&["UserViews"])
                .query(&[("userId", self.user_id.as_str()), ("includeHidden", "true")])
                .query(IMAGE_FIELDS),
        )?;
        Ok(HomeInfo {
            server_name: public_info
                .as_ref()
                .and_then(|info| info["ServerName"].as_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            server_version: public_info
                .as_ref()
                .and_then(|info| info["Version"].as_str())
                .filter(|version| !version.is_empty())
                .map(str::to_owned),
            views: page.items,
            preferences: Preferences::from_response(&display, &user)?,
            live_tv: user["Policy"]["EnableLiveTvAccess"]
                .as_bool()
                .unwrap_or(false),
            administrator: user["Policy"]["IsAdministrator"].as_bool().unwrap_or(false),
            collection_management: user["Policy"]["EnableCollectionManagement"]
                .as_bool()
                .unwrap_or(false),
            recording_management: user["Policy"]["EnableLiveTvManagement"]
                .as_bool()
                .unwrap_or(false),
        })
    }

    fn home_display_preferences(&self) -> Result<Value> {
        read(
            self.get(HOME_PREFS)
                .query(&[("userId", self.user_id.as_str()), ("client", "emby")]),
        )
    }

    pub fn save_home_preferences(
        &self,
        start: &Preferences,
        preferences: &Preferences,
    ) -> Result<()> {
        if start.sections != preferences.sections
            || start.episode_images != preferences.episode_images
            || start.landing_screens != preferences.landing_screens
        {
            let mut display = self.home_display_preferences()?;
            if !display["CustomPrefs"].is_object() {
                display["CustomPrefs"] = json!({});
            }
            let custom = display["CustomPrefs"]
                .as_object_mut()
                .expect("CustomPrefs is an object");
            for (i, (old, section)) in start.sections.iter().zip(preferences.sections).enumerate() {
                if *old != section {
                    custom.insert(format!("homesection{i}"), json!(section.key()));
                }
            }
            if start.episode_images != preferences.episode_images {
                custom.insert(
                    "useEpisodeImagesInNextUpAndResume".into(),
                    json!(preferences.episode_images.to_string()),
                );
            }
            for (id, value) in &preferences.landing_screens {
                if start.landing_screens.get(id) != Some(value) {
                    custom.insert(format!("landing-{id}"), json!(value));
                }
            }
            send(
                self.post(HOME_PREFS, &display)
                    .query(&[("userId", self.user_id.as_str()), ("client", "emby")]),
            )?;
        }
        if start.libraries != preferences.libraries {
            let user: Value = read(self.get(&["Users", "Me"]))?;
            let mut config = user["Configuration"]
                .as_object()
                .context("Jellyfin did not return user settings")?
                .clone();
            let original = serde_json::to_value(&start.libraries)?;
            let new = serde_json::to_value(&preferences.libraries)?;
            for (key, value) in new
                .as_object()
                .expect("library preferences serialize to an object")
            {
                if original[key] != *value {
                    config.insert(key.clone(), value.clone());
                }
            }
            send(
                self.post(&["Users", "Configuration"], &Value::Object(config))
                    .query(&[("userId", &self.user_id)]),
            )?;
        }
        Ok(())
    }

    pub fn resume_items(&self, section: Section) -> Result<Vec<Item>> {
        let page: Page = read(
            self.get(&["UserItems", "Resume"])
                .query(&[
                    ("userId", self.user_id.as_str()),
                    ("mediaTypes", section.media_type()),
                    ("limit", "12"),
                    ("enableTotalRecordCount", "false"),
                ])
                .query(IMAGE_FIELDS),
        )?;
        Ok(page.items)
    }

    pub fn next_up(&self, options: NextUpOptions, start: usize, limit: usize) -> Result<ItemPage> {
        let cutoff = jiff::Zoned::now()
            .date()
            .checked_sub(jiff::Span::new().days(i64::from(options.days.min(36_500))))?
            .to_string();
        let page: Page = read(
            self.get(&["Shows", "NextUp"])
                .query(&[
                    ("userId", self.user_id.as_str()),
                    ("enableResumable", "false"),
                    (
                        "enableRewatching",
                        if options.rewatching { "true" } else { "false" },
                    ),
                    ("nextUpDateCutoff", &cutoff),
                ])
                .query(IMAGE_FIELDS)
                .query(&[("startIndex", start), ("limit", limit)]),
        )?;
        Ok(page.into_items(start, limit))
    }

    pub fn series_next_up(&self, series: &str) -> Result<Vec<Item>> {
        let page: Page = read(
            self.get(&["Shows", "NextUp"])
                .query(&[("userId", self.user_id.as_str()), ("seriesId", series)])
                .query(IMAGE_FIELDS)
                .timeout(std::time::Duration::from_secs(4)),
        )?;
        Ok(page.items)
    }

    pub fn latest(&self, view: &Item, limit: usize) -> Result<Vec<Item>> {
        let items: Vec<Item> = read(
            self.get(&["Items", "Latest"])
                .query(&[("userId", self.user_id.as_str()), ("parentId", &view.id)])
                .query(IMAGE_FIELDS)
                .query(&[("limit", limit)]),
        )?;
        Ok(items)
    }

    pub fn favorites(&self, favorite: Favorite, start: usize, limit: usize) -> Result<ItemPage> {
        let (path, filter): (&[&str], &[(&str, &str)]) = match favorite.kind {
            "Studio" => (&["Studios"], &[("isFavorite", "true")]),
            "MusicArtist" => (&["Artists"], &[("filters", "IsFavorite")]),
            "Person" => (&["Persons"], &[("filters", "IsFavorite")]),
            kind => (
                &["Items"],
                &[
                    ("filters", "IsFavorite"),
                    ("includeItemTypes", kind),
                    ("recursive", "true"),
                    ("collapseBoxSetItems", "false"),
                    ("excludeLocationTypes", "Virtual"),
                    ("sortBy", "SeriesSortName,SortName"),
                    ("sortOrder", "Ascending"),
                ],
            ),
        };
        let page: Page = read(
            self.get(path)
                .query(&[("userId", &self.user_id)])
                .query(filter)
                .query(IMAGE_FIELDS)
                .query(&[("startIndex", start), ("limit", limit)]),
        )?;
        Ok(page.into_items(start, limit))
    }

    pub fn active_recordings(&self) -> Result<Vec<Item>> {
        let page: Page = read(
            self.get(&["LiveTv", "Recordings"])
                .query(&[
                    ("userId", self.user_id.as_str()),
                    ("isInProgress", "true"),
                    ("limit", "12"),
                ])
                .query(IMAGE_FIELDS),
        )?;
        Ok(page.items)
    }

    pub fn live_items(&self, view: LiveView, start: usize, limit: usize) -> Result<ItemPage> {
        let (path, filter): (&[&str], &[(&str, &str)]) = match view {
            LiveView::OnNow => (
                &["LiveTv", "Programs", "Recommended"],
                &[("isAiring", "true")],
            ),
            LiveView::Programs => (&["LiveTv", "Programs", "Recommended"], &[]),
            LiveView::Guide => (
                &["LiveTv", "Programs"],
                &[("hasAired", "false"), ("sortBy", "StartDate")],
            ),
            LiveView::Channels => (&["LiveTv", "Channels"], &[]),
            LiveView::Recordings => (&["LiveTv", "Recordings"], &[]),
            LiveView::Schedule => (&["LiveTv", "Timers"], &[]),
            LiveView::Series => (&["LiveTv", "SeriesTimers"], &[]),
        };
        let mut page: Page = read(
            self.get(path)
                .query(&[("userId", &self.user_id)])
                .query(filter)
                .query(&[
                    ("fields", "ChannelInfo,PrimaryImageAspectRatio"),
                    ("imageTypeLimit", "1"),
                    ("enableImageTypes", "Primary,Thumb,Backdrop"),
                ])
                .query(&[("startIndex", start), ("limit", limit)]),
        )?;
        if matches!(view, LiveView::Schedule | LiveView::Series) {
            for item in &mut page.items {
                item.kind = if view == LiveView::Series {
                    ItemKind::SeriesTimer
                } else {
                    ItemKind::Timer
                };
            }
            return Ok(ItemPage {
                items: page.items,
                next: None,
            });
        }
        Ok(page.into_items(start, limit))
    }

    pub fn item_details(&self, item_id: &str) -> Result<Item> {
        read(self.get(&["Items", item_id]).query(&[
            ("userId", self.user_id.as_str()),
            ("fields", "CanDelete,MediaSources,MediaStreams"),
        ]))
    }

    pub fn delete_item(&self, item_id: &str) -> Result<()> {
        send(
            self.http
                .delete(self.url(&["Items", item_id]))
                .header(reqwest::header::AUTHORIZATION, &self.authorization),
        )?;
        Ok(())
    }

    pub fn item_images(&self, id: &str) -> Result<Vec<ItemImage>> {
        read(self.get(&["Items", id, "Images"]))
    }

    pub fn image_upload_types(&self, id: &str) -> Result<Option<Vec<String>>> {
        let data: Value = read(self.get(&["Items", id]).query(&[("userId", &self.user_id)]))?;
        data.get("JellyfinRustImageUploadTypes")
            .map(|types| serde_json::from_value(types.clone()))
            .transpose()
            .context("read image upload types")
    }

    pub fn delete_item_image(&self, id: &str, image: &ItemImage) -> Result<()> {
        ensure!(
            self.item_images(id)?.contains(image),
            "The image changed on the server. Reload the editor."
        );
        let mut path = vec!["Items", id, "Images", &image.image_type];
        let index = image.image_index.map(|index| index.to_string());
        if let Some(index) = &index {
            path.push(index);
        }
        send(
            self.http
                .delete(self.url(&path))
                .header(reqwest::header::AUTHORIZATION, &self.authorization),
        )?;
        Ok(())
    }

    pub fn delete_external_subtitle(&self, id: &str, selected: &super::MediaStream) -> Result<()> {
        ensure!(
            selected.can_remove_subtitle != Some(false),
            "The subtitle is a read-only library sidecar"
        );
        let current = self.item_details(id)?;
        ensure!(
            current
                .media_streams
                .unwrap_or_default()
                .iter()
                .any(|track| {
                    track.kind == "Subtitle"
                        && track.is_external == Some(true)
                        && track.can_remove_subtitle != Some(false)
                        && track.index == selected.index
                        && track.path == selected.path
                        && track.codec == selected.codec
                        && track.language == selected.language
                }),
            "The subtitle changed on the server. Reload the editor."
        );
        send(
            self.http
                .delete(self.url(&["Videos", id, "Subtitles", &selected.index.to_string()]))
                .header(reqwest::header::AUTHORIZATION, &self.authorization),
        )?;
        Ok(())
    }

    pub fn item_metadata(&self, id: &str) -> Result<ItemMetadata> {
        let data: Value = read(self.get(&["Items", id]).query(&[("userId", &self.user_id)]))?;
        if let Some(fields) = data["JellyfinRustMetadataFields"].as_array() {
            ensure!(
                !fields.is_empty(),
                "This server supports title and overview edits for movies and shows"
            );
        }
        Ok(ItemMetadata::from_item(&data))
    }

    pub fn update_item_metadata(
        &self,
        id: &str,
        original: &ItemMetadata,
        draft: &ItemMetadata,
    ) -> Result<()> {
        let mut current: Value =
            read(self.get(&["Items", id]).query(&[("userId", &self.user_id)]))?;
        let partial = current["JellyfinRustMetadataFields"].is_array();
        let values = current
            .as_object_mut()
            .context("Jellyfin returned invalid item metadata")?;
        let mut patch = serde_json::Map::new();
        for (field, old, new) in [
            ("Name", &original.title, &draft.title),
            ("Overview", &original.overview, &draft.overview),
        ] {
            if new == old {
                continue;
            }
            let live = values
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default();
            ensure!(
                live == old || live == new,
                "{field} changed on the server. Reopen the editor."
            );
            if partial {
                patch.insert(field.into(), json!(new));
            } else {
                values.insert(field.into(), json!(new));
            }
        }
        if partial {
            current = Value::Object(patch);
        }
        send(self.post(&["Items", id], &current))?;
        Ok(())
    }

    pub fn download_url(&self, item_id: &str) -> reqwest::Url {
        self.url(&["Items", item_id, "Download"])
    }

    pub fn copy_stream_url(&self, item_id: &str) -> reqwest::Url {
        let mut url = self.download_url(item_id);
        url.query_pairs_mut().append_pair("ApiKey", &self.token);
        url
    }

    #[cfg(target_os = "android")]
    pub fn download_authorization(&self) -> &str {
        &self.authorization
    }

    #[cfg(not(target_os = "android"))]
    pub fn download_episode(&self, id: &str, destination: &std::path::Path) -> Result<()> {
        use std::{fs, io};
        let mut response = send(
            self.get(&["Items", id, "Download"])
                .timeout(std::time::Duration::from_secs(6 * 3600)),
        )?;
        ensure!(
            response.status() == reqwest::StatusCode::OK,
            "Jellyfin did not return a media file"
        );
        let temporary = destination.with_extension(format!("{}.part", uuid::Uuid::new_v4()));
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        let copied = io::copy(&mut response, &mut file);
        drop(file);
        let result = copied.and_then(|_| fs::hard_link(&temporary, destination));
        let _ = fs::remove_file(&temporary);
        result?;
        Ok(())
    }

    pub fn refresh_metadata(
        &self,
        item_id: &str,
        full: bool,
        replace_metadata: bool,
        replace_images: bool,
        regenerate_trickplay: bool,
    ) -> Result<()> {
        let mode = if full { "FullRefresh" } else { "Default" };
        send(
            self.post(&["Items", item_id, "Refresh"], &json!({}))
                .query(&[
                    ("Recursive", "true"),
                    ("ImageRefreshMode", mode),
                    ("MetadataRefreshMode", mode),
                    (
                        "ReplaceAllImages",
                        if replace_images { "true" } else { "false" },
                    ),
                    (
                        "RegenerateTrickplay",
                        if regenerate_trickplay {
                            "true"
                        } else {
                            "false"
                        },
                    ),
                    (
                        "ReplaceAllMetadata",
                        if replace_metadata { "true" } else { "false" },
                    ),
                ]),
        )?;
        Ok(())
    }

    pub fn live_item_details(&self, item: &Item) -> Result<Item> {
        let route = match item.kind {
            ItemKind::Program => "Programs",
            ItemKind::TvChannel => "Channels",
            ItemKind::Recording => "Recordings",
            ItemKind::Timer => "Timers",
            ItemKind::SeriesTimer => "SeriesTimers",
            _ => return self.item_details(&item.id),
        };
        let mut result: Item = read(
            self.get(&["LiveTv", route, &item.id])
                .query(&[("userId", &self.user_id)]),
        )?;
        if result.kind == ItemKind::Other {
            result.kind = item.kind;
        }
        Ok(result)
    }

    pub fn change_recording(&self, item: &Item, record: bool) -> Result<()> {
        let request = if record {
            ensure!(
                item.kind == ItemKind::Program,
                "Select a TV program to record"
            );
            let defaults: Value = read(
                self.get(&["LiveTv", "Timers", "Defaults"])
                    .query(&[("programId", &item.id)]),
            )?;
            self.post(&["LiveTv", "Timers"], &defaults)
        } else {
            let route = if item.kind == ItemKind::SeriesTimer {
                "SeriesTimers"
            } else {
                "Timers"
            };
            let id = match item.kind {
                ItemKind::Timer | ItemKind::SeriesTimer => item.id.as_str(),
                _ => item
                    .timer_id
                    .as_deref()
                    .context("Jellyfin did not return the recording timer")?,
            };
            self.http
                .delete(self.url(&["LiveTv", route, id]))
                .header(reqwest::header::AUTHORIZATION, &self.authorization)
        };
        send(request)?;
        Ok(())
    }

    pub fn set_favorite(&self, item_id: &str, favorite: bool) -> Result<()> {
        let path = &["UserFavoriteItems", item_id];
        let request = if favorite {
            self.post(path, &json!({}))
        } else {
            self.http
                .delete(self.url(path))
                .header(reqwest::header::AUTHORIZATION, &self.authorization)
        };
        send(request.query(&[("userId", &self.user_id)]))?;
        Ok(())
    }

    pub fn set_played(&self, item_id: &str, played: bool) -> Result<()> {
        let path = &["UserPlayedItems", item_id];
        let request = if played {
            self.post(path, &json!({}))
        } else {
            self.http
                .delete(self.url(path))
                .header(reqwest::header::AUTHORIZATION, &self.authorization)
        };
        send(request.query(&[("userId", &self.user_id)]))?;
        Ok(())
    }

    pub fn clear_resume(&self, item_id: &str) -> Result<()> {
        send(
            self.post(
                &["UserItems", item_id, "UserData"],
                &json!({"PlaybackPositionTicks": 0}),
            )
            .query(&[("userId", &self.user_id)]),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_preferences_match_web_defaults_and_distinguish_disabled_slots() {
        let user = json!({"Configuration": {"HidePlayedInLatest": true, "LatestItemsExcludes": ["movies"]}});
        let display = json!({"CustomPrefs": {
            "homesection0": "folders",
            "homesection1": "none",
            "homesection3": "activerecordings",
            "homesection4": "future-section",
            "useEpisodeImagesInNextUpAndResume": "true"
        }});
        let prefs = Preferences::from_response(&display, &user).unwrap();
        assert_eq!(
            prefs.sections,
            [
                Section::MyMedia,
                Section::None,
                Section::Listening,
                Section::Recordings,
                Section::None,
                Section::NextUp,
                Section::Latest,
                Section::None,
                Section::None,
                Section::None
            ]
        );
        assert!(prefs.episode_images);
        assert!(prefs.libraries.hide_played_in_latest);
        assert_eq!(prefs.libraries.latest_items_excludes, ["movies"]);
    }

    #[test]
    fn episode_artwork_can_use_the_series_or_the_episode() {
        let mut item: Item = serde_json::from_value(json!({
            "Type":"Episode", "Id":"episode", "Name":"Second episode",
            "ImageTags":{"Primary":"episode-image"},
            "ParentBackdropItemId":"series", "ParentBackdropImageTags":["series-backdrop"],
            "SeriesId":"series", "SeriesPrimaryImageTag":"series-poster"
        }))
        .unwrap();
        assert_eq!(item.image(true, true).unwrap().item_id, "series");
        assert_eq!(item.image(true, false).unwrap().item_id, "episode");
        for wide in [true, false] {
            assert_eq!(
                item.home_episode_image(wide, true).unwrap().tag,
                "episode-image"
            );
            assert_eq!(
                item.home_episode_image(wide, false).unwrap().tag,
                "series-backdrop"
            );
        }
        item.parent_backdrop_image_tags = None;
        assert_eq!(
            item.home_episode_image(true, false).unwrap().tag,
            "series-poster"
        );
        item.series_primary_image_tag = None;
        assert!(item.home_episode_image(true, false).is_none());
        item.series_primary_image_tag = Some("series-poster".into());
        item.image_tags = None;
        assert_eq!(
            item.home_episode_image(true, true).unwrap().tag,
            "series-poster"
        );
    }

    #[test]
    fn episode_artwork_defaults_on_but_preserves_opt_out() {
        let user = json!({"Configuration": {}});
        for (preference, expected) in [
            (Value::Null, true),
            (json!("false"), false),
            (json!(false), false),
        ] {
            let display = json!({"CustomPrefs": {"useEpisodeImagesInNextUpAndResume": preference}});
            assert_eq!(
                Preferences::from_response(&display, &user)
                    .unwrap()
                    .episode_images,
                expected
            );
        }
        assert!(
            Preferences::from_response(&json!({"CustomPrefs": {}}), &user)
                .unwrap()
                .episode_images
        );
    }
}
