use super::{Client, Item, ItemKind, ItemPage, Page, read, send};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const HOME_PREFS: &[&str] = &["DisplayPreferences", "usersettings"];
pub const HOME_SLOTS: usize = 10;
const IMAGE_FIELDS: &[(&str, &str)] = &[
    ("fields", "PrimaryImageAspectRatio"),
    ("imageTypeLimit", "1"),
    ("enableImageTypes", "Primary,Thumb,Backdrop"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub sections: [Section; HOME_SLOTS],
    pub episode_images: bool,
    pub libraries: LibraryPreferences,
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
            episode_images: custom["useEpisodeImagesInNextUpAndResume"].as_str() == Some("true"),
            libraries: serde_json::from_value(libraries.clone())
                .context("Could not read Home library settings")?,
        })
    }
}

pub struct HomeInfo {
    pub server_name: Option<String>,
    pub views: Vec<Item>,
    pub preferences: Preferences,
    pub live_tv: bool,
    pub administrator: bool,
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
        let filter = if item.kind == ItemKind::Person {
            "personIds"
        } else {
            "studioIds"
        };
        self.items(
            self.get(&["Items"]).query(&[
                (filter, item.id.as_str()),
                ("recursive", "true"),
                ("includeItemTypes", "Movie,Series,Episode,Video,MusicVideo"),
                ("sortBy", "SortName"),
            ]),
            start,
        )
    }

    pub fn first_playable(&self, item: &Item, resume: bool) -> Result<Item> {
        let mut start = 0;
        let mut first = None;
        loop {
            let page = match (item.kind, item.series_id.as_deref()) {
                (ItemKind::Series, _) => self.episodes(&item.id, None, start)?,
                (ItemKind::Season, Some(series)) => self.episodes(series, Some(&item.id), start)?,
                (ItemKind::Playlist, _) => {
                    self.items(self.get(&["Playlists", &item.id, "Items"]), start)?
                }
                _ => self.items(
                    self.get(&["Items"]).query(&[
                        ("parentId", item.id.as_str()),
                        ("recursive", "true"),
                        (
                            "includeItemTypes",
                            "Movie,Episode,Video,MusicVideo,Audio,AudioBook",
                        ),
                        ("sortBy", "ParentIndexNumber,IndexNumber,SortName"),
                    ]),
                    start,
                )?,
            };
            for candidate in page
                .items
                .into_iter()
                .filter(|candidate| candidate.kind.playable())
            {
                if !resume
                    || !matches!(item.kind, ItemKind::Series | ItemKind::Season)
                    || !candidate.played()
                {
                    return Ok(candidate);
                }
                if first.is_none() {
                    first = Some(candidate);
                }
            }
            let Some(next) = page.next else {
                break;
            };
            start = next;
        }
        if let Some(first) = first {
            return Ok(first);
        }
        bail!("No playable items are available in {}", item.name)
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
            views: page.items,
            preferences: Preferences::from_response(&display, &user)?,
            live_tv: user["Policy"]["EnableLiveTvAccess"]
                .as_bool()
                .unwrap_or(false),
            administrator: user["Policy"]["IsAdministrator"].as_bool().unwrap_or(false),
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
                &[("isAiring", "true"), ("sortBy", "StartDate")],
            ),
            LiveView::Channels => (&["LiveTv", "Channels"], &[]),
            LiveView::Recordings => (&["LiveTv", "Recordings"], &[]),
            LiveView::Schedule => (&["LiveTv", "Timers"], &[]),
            LiveView::Series => (&["LiveTv", "SeriesTimers"], &[]),
        };
        let page: Page = read(
            self.get(path)
                .query(&[("userId", &self.user_id)])
                .query(filter)
                .query(IMAGE_FIELDS)
                .query(&[("startIndex", start), ("limit", limit)]),
        )?;
        if matches!(view, LiveView::Schedule | LiveView::Series) {
            return Ok(ItemPage {
                items: page.items,
                next: None,
            });
        }
        Ok(page.into_items(start, limit))
    }

    pub fn item_details(&self, item_id: &str) -> Result<Item> {
        read(
            self.get(&["Items", item_id])
                .query(&[("userId", &self.user_id)]),
        )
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
        let item: Item = serde_json::from_value(json!({
            "Type":"Episode", "Id":"episode", "Name":"Second episode",
            "ImageTags":{"Primary":"episode-image"},
            "ParentBackdropItemId":"series", "ParentBackdropImageTags":["series-backdrop"]
        }))
        .unwrap();
        assert_eq!(item.image(true, true).unwrap().item_id, "series");
        assert_eq!(item.image(true, false).unwrap().item_id, "episode");
    }
}
