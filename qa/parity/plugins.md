# Stock plugin parity

[Parity tracker](README.md) · [Server systems](server.md) · [Client features](clients.md)

The official **stable** catalog had **36 entries** when retrieved on **2026-12-03**. Every listed minimum ABI is at or below stock Server 12.4. That is the catalog filter, so a version can appear eligible without installation or runtime verification. The labeled version below is the highest catalog version admitted by that filter. [Official stable catalog](https://repo.jellyfin.org/files/plugin/manifest.json), [Jellyfin plugin documentation](https://jellyfin.org/docs/general/server/plugins/), [12.4 repository filter](../../original/jellyfin/Emby.Server.Implementations/Updates/InstallationManager.cs).

**I** implemented, **P** partially implemented, **N** not implemented, **—** not applicable. Plugin package compatibility and feature equivalence are tracked separately. Rust Server has no upstream .NET plugin loader (S18). A native implementation of a provider can therefore be usable even when the stock package cannot be installed. Rust clients inherit server-only plugin results from a stock server where the result uses an API they consume. Plugin-provided Web config pages are covered in the [Web route matrix](web-views.md).

## Server plugins bundled in the stock source

Stock classes are instantiated through [PluginManager](../../original/jellyfin/Emby.Server.Implementations/Plugins/PluginManager.cs). These six are the built-in plugins declared in [MediaBrowser.Providers](../../original/jellyfin/MediaBrowser.Providers/Plugins). The [core route matrix](api.md) includes the bundled TMDb controller. Rust equivalents are configured through the Rust server and its supported stock Web admin surfaces.

| ID | Built-in plugin | Stock capability | Rust equivalent | Remaining behavior |
| --- | --- | --- | --- | --- |
| P01 | [TMDb](../../original/jellyfin/MediaBrowser.Providers/Plugins/Tmdb) | I | P | Rust supports movies/TV, matching, cache and artwork. Add the broader people, box-set, other provider scopes and configuration endpoints (S54, S57). |
| P02 | [OMDb](../../original/jellyfin/MediaBrowser.Providers/Plugins/Omdb) | I | N | OMDb metadata, ratings and configuration. |
| P03 | [MusicBrainz](../../original/jellyfin/MediaBrowser.Providers/Plugins/MusicBrainz) | I | N | Artist and release metadata and MusicBrainz IDs (S44). |
| P04 | [TheAudioDB](../../original/jellyfin/MediaBrowser.Providers/Plugins/AudioDb) | I | N | Audio artist and album metadata/images (S44). |
| P05 | [Studio Images](../../original/jellyfin/MediaBrowser.Providers/Plugins/StudioImages) | I | N | Studio logos/provider configuration (S50, S59). |
| P06 | [ListenBrainz](../../original/jellyfin/MediaBrowser.Providers/Plugins/ListenBrainz) | I | N | External music listening integration (S44). |

## Official stable repository packages

The reviewed manifest SHA-256 is `c1d1bb0c37d91708ee771176ee7f6151040baac284913fc2d41eea834aa6c555`. Names, package versions and minimum ABIs are from the [manifest](https://repo.jellyfin.org/files/plugin/manifest.json). Rust equivalence is assessed against the matching server system. Each package can contribute its own configuration, schedules, HTTP routes and UI when installed. This list inventories the packages and their capabilities. Package-specific route contracts depend on the installed builds and are outside the core API count.

| ID | Package | Catalog version / min ABI | Stock | Rust loads package | Rust equivalent | Capability and gap |
| --- | --- | --- | --- | --- | --- | --- |
| P07 | AniDB | `13.0.0.0` / `12.0.0.0` | I | N | N | Anime metadata from AniDB (S56). |
| P08 | AniList | `15.0.0.0` / `12.1.0.0` | I | N | P | Rust has native opt-in AniList series metadata and Identify with an anime episode crosswalk. Standalone provider scope and stock settings are incomplete (S55). |
| P09 | AniSearch | `6.0.0.0` / `10.11.0.0` | I | N | N | Anime metadata from AniSearch (S56). |
| P10 | Artwork | `3.0.0.0` / `12.0.0.0` | I | N | P | Rust fetches selected metadata-provider artwork and accepts Primary uploads. Add this artwork repository and broader image types (S59–S60). |
| P11 | Bookshelf | `13.0.0.0` / `10.11.0.0` | I | N | N | Book organization and providers (S45–S56). |
| P12 | Chapter Segments Provider | `5.0.0.0` / `12.0.0.0` | I | N | N | Derive skip segments from identified chapters. Rust reads pre-authored sidecars and has no chapter-derived segment generation (S74–S76). |
| P13 | Comic Vine | `2.0.0.0` / `12.0.0.0` | I | N | N | Comic metadata and artwork provider (S45). |
| P14 | Cover Art Archive | `10.0.0.0` / `12.0.0.0` | I | N | N | MusicBrainz-linked release artwork (S44). |
| P15 | Discogs | `3.0.0.0` / `12.0.0.0` | I | N | N | Discogs music metadata (S44). |
| P16 | DLNA | `14.0.0.0` / `12.1.0.0` | I | N | N | UPnP/DLNA discovery, content directory, device profiles and media delivery (S07, S34). |
| P17 | Fanart | `15.0.0.0` / `12.0.0.0` | I | N | N | Movie, TV and artist artwork from fanart.tv (S59–S60). |
| P18 | Folio | `1.0.0.0` / `10.12.0.0` | I | N | N | Assemble book series into collections (S45, S51). |
| P19 | Google Books | `3.0.0.0` / `12.1.0.0` | I | N | N | Google Books metadata and covers (S45). |
| P20 | IMVDb | `7.0.0.0` / `12.1.0.0` | I | N | N | Music video provider (S45). |
| P21 | Kitsu | `8.0.0.0` / `12.0.0.0` | I | N | N | Anime metadata from Kitsu (S56). |
| P22 | Kodi Sync Queue | `16.0.0.0` / `12.0.0.0` | I | N | N | Durable offline change queue and Kodi integration. Rust emits live library events (S35, S39). |
| P23 | LDAP Authentication | `24.0.0.0` / `12.0.0.0` | I | N | N | Directory authentication, matching and automatic users (S24). |
| P24 | Local Intros | `5.0.0.0` / `12.0.0.0` | I | N | N | Local pre-roll videos, selection and settings (S52). |
| P25 | LrcLib Lyrics | `5.0.0.0` / `12.0.0.0` | I | N | N | Lyric source and lyrics integration (S77). |
| P26 | NextPVR | `15.0.0.0` / `12.1.0.0` | I | N | N | External tuner, guide and recordings integration (S79–S82). |
| P27 | OPDS | `8.0.0.0` / `12.0.0.0` | I | N | N | OPDS book catalog feed and access (S45). |
| P28 | Open Subtitles | `25.0.0.0` / `12.0.0.0` | I | N | P | Rust includes opt-in manual search and managed SRT download using an operator API key and account. Plugin configuration UI, automated tasks and other formats remain open (S73, C46). |
| P29 | OpenLibrary | `2.0.0.0` / `12.2.0.0` | I | N | N | Book, series and author metadata (S45). |
| P30 | Playback Reporting | `19.0.0.0` / `12.0.0.0` | I | N | P | Rust tracks active/recent playback diagnostics and durable watch state. Add historical playback analytics, reports, retention and queries (S20, S31, S33). |
| P31 | Reports | `20.0.0.0` / `12.2.0.0` | I | N | P | Rust has indexing diagnostics and error reports. Add configurable library reports and exports (S20). |
| P32 | Session Cleaner | `6.0.0.0` / `12.0.0.0` | I | N | P | Rust supports explicit device revocation. Add configurable age-based cleanup (S26). |
| P33 | Simkl | `10.0.0.0` / `12.2.0.0` | I | N | N | External watch scrobbling and sync (S31–S32). |
| P34 | Subtitle Extract | `8.0.0.0` / `12.0.0.0` | I | N | P | Rust extracts supported tracks on demand. Add scheduled extraction/export and caching of broader formats (S72). |
| P35 | TheTVDB | `24.0.0.0` / `12.0.0.0` | I | N | P | Rust supports opt-in series/episode enrichment and provider matching, including AniBridge anime mappings. Add remaining provider scopes and official config equivalents (S55). |
| P36 | TMDb Box Sets | `15.0.0.0` / `12.1.0.0` | I | N | N | Automatic movie grouping from TMDb collection IDs and recurring refresh (S51, S54). |
| P37 | Trakt | `33.0.0.0` / `12.1.0.0` | I | N | N | External media scrobbling, import/export and sync (S31–S32). |
| P38 | Transcode Killer | `5.0.0.0` / `12.0.0.0` | I | N | P | Rust supports cancellation, capacity and offer cleanup. Add configurable load-based job termination (S71). |
| P39 | TVHeadend | `15.0.0.0` / `12.0.0.0` | I | N | N | TVHeadend services, guide and DVR integration (S79–S82). |
| P40 | TVmaze | `14.0.0.0` / `12.0.0.0` | I | N | N | TV metadata from TVmaze (S56). |
| P41 | VGMdb | `6.0.0.0` / `12.0.0.0` | I | N | N | Video-game music metadata and artwork (S44). |
| P42 | Webhook | `22.0.0.0` / `12.0.0.0` | I | N | N | Configurable event dispatch, templates, destinations and retry (S35). |

## Plugins shipped inside stock Web

These are in-tree client modules. The stock native shells inherit eligible modules from Web and can override the player or bridge. The Rust native columns record equivalent functionality against a fully capable stock server. The hosted Web column uses the Rust media server and assesses how much of each module remains reachable.

| ID | Stock Web module | Rust Desktop | Rust Android | Stock Web on Rust | Capability and gap |
| --- | --- | --- | --- | --- | --- |
| P43 | [Backdrop screensaver](../../original/jellyfin-web/src/plugins/backdropScreensaver) | N | N | P | Built-in idle backdrop carousel. Hosted sources depend on supported catalog items and artwork. |
| P44 | [Book player](../../original/jellyfin-web/src/plugins/bookPlayer) | N | N | N | EPUB reader needs a books catalog and file download (C51). |
| P45 | [Chromecast player](../../original/jellyfin-web/src/plugins/chromecastPlayer) | N | N | P | Stock Web sender availability depends on environment. Rust server playback/session capabilities are limited (C68, S26, S34). |
| P46 | [Comics player](../../original/jellyfin-web/src/plugins/comicsPlayer) | N | N | N | Comic archive reading and download (C51). |
| P47 | [Experimental playback warnings](../../original/jellyfin-web/src/plugins/experimentalWarnings) | P | P | I | Rust has playback error and retry UX. The specific Web warning prompts remain Web-only. |
| P48 | [HTML audio player](../../original/jellyfin-web/src/plugins/htmlAudioPlayer) | P | P | N | Native audio playback subset exists against stock. Rust server has no audio streaming catalog (C50, S64). |
| P49 | [HTML video player](../../original/jellyfin-web/src/plugins/htmlVideoPlayer) | P | P | P | Native video playback exists, with gaps in quality, chapter/segment/trickplay UI and remote interaction (C49–C68). |
| P50 | [Logo screensaver](../../original/jellyfin-web/src/plugins/logoScreensaver) | N | N | I | Stock Web idle animation works locally. |
| P51 | [PDF player](../../original/jellyfin-web/src/plugins/pdfPlayer) | N | N | N | Browser PDF viewer needs catalog and download (C51). |
| P52 | [Photo player](../../original/jellyfin-web/src/plugins/photoPlayer) | N | N | N | Libraries can browse photos natively against stock. Slideshow/full viewer and Rust photo catalog are missing (C27, S45). |
| P53 | [Play access validation](../../original/jellyfin-web/src/plugins/playAccessValidation) | I | I | I | Media/play access gating. Server enforces its supported policy (S28–S29). |
| P54 | [Session player](../../original/jellyfin-web/src/plugins/sessionPlayer) | N | N | N | Remote control, targets and commands (C67, S34). |
| P55 | [Still Watching](../../original/jellyfin-web/src/plugins/stillWatching) | N | N | I | Web inactivity prompt before continued playback. Rust clients need equivalent idle behavior. |
| P56 | [SyncPlay](../../original/jellyfin-web/src/plugins/syncPlay) | P | P | P | Native and server group lifecycle/transport exist. Repeat/shuffle and some queue commands differ (C64–C66, S36–S37). |
| P57 | [YouTube player](../../original/jellyfin-web/src/plugins/youtubePlayer) | N | N | N | Stock supports remote YouTube items/trailers. Rust lacks a matching catalog flow and player (C35, S52). |

Stock Desktop adds [mpv video/audio, input and update modules](../../original/jellyfin-desktop/native). Stock Android supplies a [native WebView bridge](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/bridge), [player stack](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/player) and optional Cast flavor. See C72–C95 for their corresponding Rust status.
