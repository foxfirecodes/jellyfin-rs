# Client views, systems and behavior

[Parity tracker](README.md) · [Stock Web routes](web-views.md) · [Stock API call sites](stock-client-api.md) · [Rust outbound routes](rust-client-api.md)

**I** implemented, **P** partially implemented, **N** not implemented, **—** not applicable. Web, Desktop and Android under **stock** are the pinned upstream sources. Both stock native clients inherit Web functionality where their bridges, server and role allow it. Rust clients are assessed against a full upstream server unless a row says otherwise. [Stock Web on the Rust backend](web-views.md) has its own assessments. Platform parity and runtime evidence are tracked separately in the [visual QA inventory](../visual/app-parity-inventory.md).

## Connection, settings and navigation

Upstream [Web public and user routes](../../original/jellyfin-web/src/apps/legacy/routes), [connection manager](../../original/jellyfin-web/src/lib/jellyfin-apiclient), [Desktop server finder](../../original/jellyfin-desktop/native/find-webclient.js), [Android setup](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/setup), and [Android app storage](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/data). Rust [app shell, session and destinations](../../src/app.rs), [desktop navigation](../../src/app/navigation.rs), [Quick Connect](../../src/app/quick_connect.rs), [home settings](../../src/app/home/settings.rs), [Android host](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/HostActivity.java), and [settings persistence](../../src/storage.rs).

| ID | View or workflow | Stock Web | Stock Desktop | Stock Android | Rust Desktop | Rust Android | Present behavior and remaining work |
| --- | --- | --- | --- | --- | --- | --- | --- |
| C01 | Enter server URL, connect and reconnect | I | I | I | I | I | Native form accepts server and credentials and restores the last session. Desktop shell and Android host use different input surfaces. |
| C02 | LAN discovery and server suggestions | P | P | I | N | N | Add service discovery, connection validation and candidate selection. Android stock checks candidates in native setup. |
| C03 | Saved server selection and switching | I | P | I | P | P | Rust has one saved session and allows changing server after sign-out. Add saved server directory, switch/remove and connection history. |
| C04 | Multiple identities and fast user switch | I | I | I | P | P | A user can sign out and use a different identity. Add remembered identities, profile selector and safe account switching. |
| C05 | Password login and active-session recovery | I | I | I | I | I | Native login, progress/error and saved-session retry paths. |
| C06 | Public user login tiles and forgot-password/PIN | I | I | I | N | N | Add remote public-user query, chooser and recovery flow. |
| C07 | Quick Connect sign-in and code approval | I | I | I | I | I | Native dialogs, polling, cancel, expiry, redeem and signed-in approval. See [Quick Connect spec](../../specs/quick-connect.md). |
| C08 | User profile, avatar, password and profile editing | I | I | I | N | N | Add account profile/settings view and image/password operations. |
| C09 | Display, theme, localization, date/time and accessibility settings | I | I | I | P | P | Native layout has dark styling, responsive controls and OS behavior. Add UI locale/theme selection, full display prefs and accessibility settings. |
| C10 | User playback and subtitle settings pages | I | I | I | P | P | Existing detail/player menus and select server preferences. Add preference pages for language/forced selection, subtitle styling, bitrate, quality, seek and autoplay settings. |
| C11 | Client remote control settings | I | I | I | N | N | Add remote-control feature controls and permissions with session/device support. |
| C12 | Home button, back stack, drawer/sidebar and library shortcuts | I | I | I | I | I | Native header and sidebar/drawer in their platform layouts. See [desktop navigation spec](../../specs/desktop-navigation.md). |
| C13 | URL/deep-link routing and incoming intents | I | I | P | N | N | Add external item and player deep links where required. Native internal navigation already exists. |
| C14 | Loading, retry, empty state and per-action feedback | I | I | I | I | I | Implemented at app, Home and operation seams. Fault/path-level parity remains a runtime testing task. |
| C15 | PWA install/service worker and browser URL state | I | — | — | — | — | Browser packaging and navigation mechanics. Native destinations and install packaging are covered separately. |

## Home, library and item views

Upstream [legacy controllers](../../original/jellyfin-web/src/apps/legacy/controllers), [modern library tabs](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts), [modern features](../../original/jellyfin-web/src/apps/modern/features), and [Web components](../../original/jellyfin-web/src/components). Rust [Home/feed/selection](../../src/app/home.rs), [Home rail](../../src/app/home/rail.rs), [library query/tab map](../../src/jellyfin/home/library.rs), [details and episode views](../../src/app/episodes.rs), [item DTO/search](../../src/jellyfin.rs), and [Home APIs](../../src/jellyfin/home.rs).

| ID | View or workflow | Stock Web | Stock Desktop | Stock Android | Rust Desktop | Rust Android | Present behavior and remaining work |
| --- | --- | --- | --- | --- | --- | --- | --- |
| C16 | Home My Media cards and quick shortcuts | I | I | I | I | I | Library tiles, home rows and expanded catalog. |
| C17 | Continue Watching and remove progress | I | I | I | I | I | Resume rails, resume playback and explicit removal on upstream via UserData mutation. That endpoint remains absent on the Rust server. |
| C18 | Latest Media and Next Up | I | I | I | I | I | Rows, item navigation, rewatch/max-days/first-episode options and episode image preference. Backend determines available options. |
| C19 | Home settings, row order and per-library defaults | I | I | I | P | P | Native section choices, library order/grouping, visibility, landing screen and Next Up options. Verify remaining behavior and all supported configurations. |
| C20 | Favorites overview and category-specific lists | I | I | I | I | I | Native favorites categories for videos, TV, people, studios, music, playlists, books and collections. Server must return the relevant types. |
| C21 | Search results and result navigation | I | I | I | I | I | Paged term search with an entry point in each shell. |
| C22 | Search hints, typed categories and advanced filtering | I | I | I | P | P | Movie/show/episode suggestions and result types. Term search works without hints. Other hint types, richer grouping and advanced search facets remain open. |
| C23 | Movie library tabs | I | I | I | P | P | Movies, Suggestions, Favorites, Collections, Genres, Studios and Playlists. Suggestions currently uses latest and remaining tab-specific controls are incomplete. |
| C24 | Series library tabs | I | I | I | P | P | Shows, Suggestions, Upcoming, Genres, Studios, Episodes, Collections and Playlists. Add richer recommendations, upcoming filters and broader controls. |
| C25 | Music library tabs | I | I | I | P | P | Albums, Suggestions, Album Artists, Artists, Playlists, Songs, Genres and Collections. Add complete music-first layout, controls and relationship/detail views. |
| C26 | Books library tabs | I | I | I | P | P | Folders, Books, Authors, Suggestions, Genres, Collections and Favorites. Add readers and richer book-specific actions. |
| C27 | Home Videos/Photos library and photo player | I | I | I | P | P | Folders, Photos, Photo Albums and Videos query paths. Add photo viewer/slideshow, zoom and navigation. |
| C28 | Music Videos and mixed libraries | I | I | I | P | P | Native Folders/Suggestions/Videos/Playlists and mixed Media/Collections tabs. Add upstream browsing layouts and filters. |
| C29 | Collections/Box Sets and Playlist library views | I | I | I | P | P | Native library tabs, visible list views and member pages. Dedicated layouts, artwork and non-video parity remain open. |
| C30 | Grid/list, sort direction, alphabetical jump and paging | I | I | I | I | I | Movie/show pages support grid/list, sort, A–Z/Numeric, incremental loading and per-account/library preferences. |
| C31 | Rich filter facets and views across media types | I | I | I | P | P | Movie/show genre, year, audio and subtitle language combine with existing sort, alphabet and watch filters. Studios, tags, parental ratings and other media views remain open. |
| C32 | Movies and generic video details | I | I | I | P | P | Artwork, title, synopsis, transport, version/tracks, watched/favorite, action menu. Add broader credits, provider links, ratings, extras and metadata. |
| C33 | Series, season and episode details | I | I | I | P | P | Show/season/episode navigation, episode strips, Next Up and playback entry. Add missing cast, extras and finer layout/actions. See [episode route](../visual/episode-route.md). |
| C34 | Cast/crew/person, studio, genre, artist and album detail | I | I | I | P | P | Related-item browse by supported kinds. Add complete biography, filmography, relationships and native album/artist metadata. |
| C35 | Trailers, extras, special features, related titles and themes | I | I | I | N | N | Add trailers/extras and recommendations rails, theme media and linked playback. |
| C36 | Video media info and stream/version selection | I | I | I | I | I | Media Info dialog and source/audio/subtitle selectors on video details. Alternate source behavior is server-dependent. |
| C37 | Favorite toggle and played/unplayed mutation | I | I | I | I | I | Native actions update server and refresh local home/library state. |
| C38 | Play All, Shuffle All and multi-item actions | I | I | I | I | P | Play/Shuffle All and queue append/insert. Desktop has multi-item selection toolbar; Android lacks equivalent native multi-select workflow. |
| C39 | Playlist creation and add-to-playlist | I | I | I | I | I | Playlist create/add through the shared native editor against supported Rust and stock servers. |
| C40 | Playlist edit, reorder, removal, sharing and collaborators | I | I | I | P | P | Name, visibility, sharing, reorder, removal and deletion for supported video lists. Native stock declines ambiguous duplicate editing. Drag reorder and broader content remain open. |
| C41 | Create collection and add items | I | I | I | I | I | Shared collection picker and create/add with collection-management authorization. |
| C42 | Edit/delete collection or remove members | I | I | I | P | P | Rename, member removal and record deletion for supported video collections. Other editor fields remain open. |
| C43 | Confirmed item deletion and metadata refresh | I | I | I | I | I | Video delete gated on capability; refresh with mode/image/trickplay flags. Bundled Rust backend supports the refresh subset only. |
| C44 | Manual metadata fields and Identify | I | I | I | P | P | Native admin Identify searches for movies and shows, previews candidate details and artwork, applies a match and refreshes the initiating item. Title and overview editing works with the stock API and Rust's supported fields. Full editor, other item types and metadata manager remain open. See [metadata repair](../../specs/media-server.md#repair-a-movie-or-show). |
| C45 | Item image editor, local files, reorder and remote picker | I | I | I | I | I | Preview, upload/remove, provider search/download and backdrop reorder against supporting upstream. Local picker is platform-specific. |
| C46 | Subtitle editor, local files and provider search | I | I | I | I | I | Search/download, local upload with language/flags and remove external tracks against supporting upstream. Native clients use Rust's managed SRT operations and keep source-owned sidecars read-only. |
| C47 | Single-file download and copy stream URL | I | I | I | I | I | Desktop file picker and Android storage export. Requires upstream download route and applicable item permissions. |
| C48 | Server Dashboard and initial setup wizard | I | I | I | N | N | Native dashboard/wizard views are absent. Rust server deployment hosts stock Web for its supported administration subset. |

## Playback, remote control and Live TV

Upstream [Web playback plugins](../../original/jellyfin-web/src/plugins), [legacy player views](../../original/jellyfin-web/src/apps/legacy/controllers/playback), [Desktop libmpv](../../original/jellyfin-desktop/src/player), and [Android native player](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/player). Rust [playback orchestration](../../src/playback.rs), [protocol types](../../crates/jellyfin-protocol/src/lib.rs), [player UI](../../src/app/player.rs), [queue](../../src/app/play_queue.rs), [Media3 player](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/PlaybackEngine.java), and [Android player controls](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/VideoControls.java).

| ID | View or workflow | Stock Web | Stock Desktop | Stock Android | Rust Desktop | Rust Android | Present behavior and remaining work |
| --- | --- | --- | --- | --- | --- | --- | --- |
| C49 | Video direct play, remux and transcode | I | I | I | I | I | PlaybackInfo negotiation and direct/transcode paths. Desktop mpv/GStreamer and Android Media3 profiles differ. |
| C50 | Audio playback and music queue | I | I | I | P | P | Audio-only playback, queue actions and Instant Mix calls. Add richer dedicated now-playing/music UX and verify Android codec/background variants. |
| C51 | Books, PDFs and comic readers | I | I | I | N | N | Add EPUB/comic/PDF reader modes, paging/position and offline media support. |
| C52 | Lyrics and synced lyrics | I | I | P | N | N | Add lyrics fetch/display for audio playback. |
| C53 | Play/pause, stop, relative seek, scrub and fullscreen/back | I | I | I | I | I | Both platforms support transport, timeline and return/back. See [playback controls spec](../../specs/playback-controls.md). |
| C54 | Next/previous episode, resume or start over, automatic continuation | I | I | I | I | I | Ordered episode queue, next/previous, autoplay policy and resume state. See [Android behavior](../../specs/android-playback.md). |
| C55 | General queue and standalone queue manager | I | I | I | I | I | Native Play queue shows the current item and full order. Select an occurrence, move or remove it, cycle repeat, or toggle shuffle during playback. See [queue behavior](../../specs/playback-controls.md#native-play-queue). |
| C56 | Volume, mute, aspect/zoom, playback speed | I | I | I | I | P | Desktop controls expose volume/mute/aspect/speed. Android has OS volume, lock and speed; add remaining player presentation/volume UX. |
| C57 | In-player audio and subtitle selection | I | I | I | P | P | Menus and supported embedded/external tracks. Full track switching across transcoded streams and all backend/codec combinations still needs coverage. |
| C58 | Subtitle delivery, styling and offsets | I | I | I | P | P | External text/styled ASS and supported embedded/image subtitles vary by backend. Add full style, font fallback and offset controls. |
| C59 | Playback info and diagnostic details | I | I | I | I | I | Overlay/panel shows source, tracks, codec, color and playback method as available. |
| C60 | Playback quality/bitrate picker and live quality changes | I | I | I | I | I | Native video Auto, Original and bitrate cap. Preserves position, play intent and compatible tracks across a stream change. SyncPlay uses the existing group transport. See [quality spec and replay](../../specs/playback-controls.md#native-video-quality). |
| C61 | Chapters, markers, seek thumbnails and trickplay | I | I | I | N | N | Rust server exposes chapter timestamps. Native players need chapter UI, jumps and trickplay thumbnails. |
| C62 | Intro/recap/outro/commercial skip controls | I | I | I | N | N | Add MediaSegments consumption, per-segment preferences, prompt and skip behavior. |
| C63 | Playback reporting and recovery | I | I | I | I | I | Start/progress/stop reporting and playback journal for interruptions. See [playback journal](../../src/playback/journal.rs). |
| C64 | SyncPlay group menu, membership and reconnect | I | I | P | I | I | Native menu, group access, clock sync, reconnect and error handling. Stock Android remote start has an observed limitation. See [SyncPlay spec](../../specs/syncplay.md) and [paired QA](../visual/app-parity-inventory.md). |
| C65 | SyncPlay play, pause, stop, seek and readiness | I | I | P | I | I | Native transport and readiness handling. Android and reconnect behavior varies with player and runtime. |
| C66 | SyncPlay queue editing, repeat and shuffle | I | I | P | P | P | Both clients can replace/append and step through the group queue. Desktop adds a queue list, move and remove. Add Android queue editing, explicit item selection and first-class repeat/shuffle controls. |
| C67 | Device picker and Jellyfin remote playback/transport | I | I | I | N | N | Add session discovery, selection, send/receive commands, offsets, volume and receiver queue state. |
| C68 | Chromecast | P | P | P | N | N | Browser requires supported environment and official Android requires proprietary flavor. Rust needs a sender and compatible receiver integration. |
| C69 | Live TV Programs, On Now, Channels and Recordings | I | I | I | P | P | Live views, item details and playback entry against upstream. Add richer guide timeline, stream lifecycle and remaining filters/details. |
| C70 | Live TV Guide grid, channel navigation and program schedule | I | I | I | P | P | Guide is an ordered list of programs in native clients. Add grid/time-axis, channel/day selection and richer program actions. |
| C71 | DVR create/cancel recording and series rules | I | I | I | P | P | Program recording, cancel and schedule/series list. Add recurring rules, settings/padding and editing. |

## Native shell integrations

Official Desktop [Qt WebEngine shell](../../original/jellyfin-desktop/src/ui/webview.qml), [bridge/plugins](../../original/jellyfin-desktop/native), [input](../../original/jellyfin-desktop/src/input), [display](../../original/jellyfin-desktop/src/display), [power](../../original/jellyfin-desktop/src/power), [settings](../../original/jellyfin-desktop/resources/settings/settings_description.json), [MPRIS](../../original/jellyfin-desktop/src/mpris), [taskbar](../../original/jellyfin-desktop/src/taskbar) and [IPC](../../original/jellyfin-desktop/src/shared). Rust [desktop platform adapters](../../src/platform/desktop), [desktop routing/preferences](../../src/platform/desktop.rs), [MPRIS](../../src/platform/desktop/mpris.rs) and [file picker](../../src/platform/file_picker.rs).

Official Android [manifest](../../original/jellyfin-android/app/src/main/AndroidManifest.xml), [WebView shell](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/webapp), [bridge](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/bridge), [settings](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/settings), [downloads](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/downloads), [media browser](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/sessionbrowser) and [player](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/player). Rust [manifest](../../android/src/main/AndroidManifest.xml), [JNI adapter](../../src/platform/android.rs) and [host Java components](../../android/src/main/java/dev/foxfirecodes/jellyfinrs).

| ID | Native system, view or workflow | Stock Web | Stock Desktop | Stock Android | Rust Desktop | Rust Android | Present behavior and remaining work |
| --- | --- | --- | --- | --- | --- | --- | --- |
| C72 | Desktop native player and embedded windowing | — | I | — | I | — | Embedded desktop player with mpv and Wayland/GStreamer path where built. Paired Linux replay exists in visual QA. |
| C73 | Desktop playback backend selection, codec and HDR preferences | — | I | — | P | — | Rust has backend-specific capabilities and platform selection. Add matching settings for hardware decoding, HDR/tone mapping and platform support. |
| C74 | Desktop audio output recovery, device settings and passthrough | — | I | — | P | — | Linux output recovery is specified and tested by replay. Native device/output config and passthrough UI remain incomplete. See [desktop audio spec](../../specs/desktop-audio.md). |
| C75 | Desktop refresh-rate switch, display modes and window settings | — | I | — | P | — | Fullscreen and embedded display on Rust. Add display/refresh switching and remaining window options. |
| C76 | Desktop keyboard shortcuts and Linux media keys/MPRIS | P | I | — | I | — | Media keys and MPRIS route live playback controls. See [media keys spec](../../specs/desktop-media-keys.md). |
| C77 | Desktop LIRC, CEC, SDL/gamepad, remote layouts and input socket | — | I | — | N | — | Add input adapters and configurable maps as applicable to supported platforms. |
| C78 | Desktop power management, idle inhibition and OS taskbar integrations | — | I | — | N | — | Rust has Linux media controls. Add native idle/sleep inhibition, suspend/reboot and Windows taskbar features where applicable. |
| C79 | Desktop settings modal, per-profile configuration and mpv config exposure | — | I | — | P | — | Native playback preferences and system/paths storage. Add profile-specific settings UI, config behavior and feature switches. |
| C80 | Desktop cross-platform builds and native system integration | — | I | — | P | — | Linux is the primary verified target. Windows/macOS and official bundle/shell integration need separate product and runtime validation. |
| C81 | Desktop release checking and update prompt | — | I | — | N | — | Add native update checking/flow where desired. Distribution-managed updates are independent. |
| C82 | Android app settings / native settings screen | — | — | I | — | P | Rust has Home settings and app update/feedback menu. Add general app settings, preferences and account/server management. |
| C83 | Android player mode switch, Web and external player | — | — | I | — | N | Rust uses its native player. Add Web/external mode selection and intents if wanted. |
| C84 | Android fullscreen rotation, safe areas and system Back | — | — | I | — | I | Rust host handles fullscreen, reverse landscape and UI restoration. |
| C85 | Android MediaSession, notification, audio focus and background playback | — | — | I | — | I | Media3 foreground service, notification actions and playback state restoration. See [Android playback spec](../../specs/android-playback.md). |
| C86 | Android PiP, resume and session handoff | — | — | I | — | I | Native PiP, player wake and fullscreen restoration. Existing replay coverage in [visual QA](../visual/app-parity-inventory.md). |
| C87 | Android playback gestures and screen lock | — | — | I | — | P | Tap to show controls, left/right double-tap seek and lock. Add remaining brightness/volume/zoom gestures if required. |
| C88 | Android managed downloads and offline playback | — | — | I | — | P | Single-file export through Android storage/download plumbing. Add in-app download list, retry/queue, cancel/delete, subtitles/art metadata and offline playback. |
| C89 | Android Auto/media browsing service | — | — | I | — | N | Add media browser tree (library, search, albums, artists, genres, recent, favorites, playlists, audiobooks), service and authentication handoff. |
| C90 | Android store variants, Chromecast flavor and integrations | — | — | I | — | P | Native Android APK release flow exists; upstream proprietary/libre Cast distinction and store-specific behavior are unavailable. |
| C91 | Android self-update and signed release metadata | — | — | — | — | I | Rust control-server release check, confirmation and APK install flow. See [release updater](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ReleaseUpdate.java). |
| C92 | Rust feedback and ticket UI | — | — | — | I | I | Desktop report composer/config and Android update/feedback hub, report, and browser links to tickets against a separate control service. See [desktop feedback](../../src/app/feedback.rs) and [Android control panel](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ControlPanel.java). |
| C93 | Artwork caching, offline cache and persisted local settings | I | I | I | P | P | Async artwork caches and persisted app prefs/session. No general offline library/browser. See [cache](../../src/cache.rs). |
| C94 | Desktop Web embedding, Qt bridge, CSP compatibility and native IPC | — | I | — | — | — | Stock implementation mechanisms. Rust features are tracked above through their app-facing outcomes. |
| C95 | Android WebView bridge, multi-origin navigation and cookie/session persistence | — | — | I | — | — | Stock implementation mechanism. Rust persists native app state and makes direct API calls. |

## Native destination inventory

| Application | Routed screen, native shell view or overlay | Source |
| --- | --- | --- |
| Stock Desktop | Bundled server-finder, connection error/loading, Qt Web shell, Web-injected native settings modal, libmpv audio/video and taskbar/media transport. Shared browsable views and dashboard listed in the Web routing matrix. | [Finder](../../original/jellyfin-desktop/native/find-webclient.html), [shell](../../original/jellyfin-desktop/src/ui/webview.qml), [settings modal](../../original/jellyfin-desktop/native/nativeshell.js), [player](../../original/jellyfin-desktop/src/player) |
| Stock Android | Connect/server selection and suggestions, WebView and error state, Settings, Downloads with remove/options dialogs, native player with track/audio/subtitle/quality/chapter/speed menus and lock, external player Android intent, notification/PiP and Android Auto media-browser tree. Shared browsable views listed in the Web routing matrix. | [App event routing](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/events), [native screens](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/ui/screens), [player UI](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/player/ui), [Car media browser](../../original/jellyfin-android/app/src/main/java/org/jellyfin/mobile/sessionbrowser/page) |
| Rust Desktop | Restore/retry and login, Quick Connect request/approval, Home and Favorites, Home Settings, Library, folder/list, series and season, Details, Related, Search, episode/admin/media dialogs, playlist/collection editor, Live TV views and record confirmation, desktop integrated player with resume and track/settings/info overlays, SyncPlay group/queue, and Feedback. | [Destinations](../../src/app.rs), [navigation](../../src/app/navigation.rs), [Home](../../src/app/home.rs), [episode dialogs](../../src/app/episodes.rs), [player](../../src/app/player.rs), [SyncPlay](../../src/app/syncplay.rs), [Feedback](../../src/app/feedback.rs) |
| Rust Android | Shared browsing destinations and media dialogs, native login/Quick Connect/search, shared Home settings, Android track/speed/info/player and SyncPlay overlays, platform file picker/export, PiP/media notification, updates/feedback menu, browser ticket links and signed update prompts. | [Rust Android glue](../../src/platform/android.rs), [Host](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/HostActivity.java), [SyncPlay menu](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/PlayerSyncMenu.java), [control panel](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ControlPanel.java) |
