# Rust client outbound HTTP and WebSocket routes

[Parity tracker](README.md) · [Client feature matrix](clients.md) · [Rust server compatibility](api.md)

Desktop and Android share the Jellyfin HTTP client in `src/jellyfin*`. They consume a media server rather than expose a local HTTP API. A brace represents a path parameter. Multiple methods or concrete paths in a row represent separate wire operations. Case follows the client source where possible.

## Identity, discovery, browsing and user state

| Method | Path | Used by |
| --- | --- | --- |
| GET | `/System/Info/Public` | Server context, e.g. display of version/name and Home capabilities. [Home API](../../src/jellyfin/home.rs) |
| POST | `/Users/AuthenticateByName` | Password sign-in. [Session API](../../src/jellyfin.rs) |
| GET | `/Users/Me` | Session restore, policy/defaults and configuration reads. [Session API](../../src/jellyfin.rs), [Home API](../../src/jellyfin/home.rs) |
| POST | `/Sessions/Logout` | Sign out. [Session API](../../src/jellyfin.rs) |
| GET | `/QuickConnect/Enabled` | Availability check. [Quick Connect API](../../src/jellyfin/quick_connect.rs) |
| POST | `/QuickConnect/Initiate` | Issue code. [Quick Connect API](../../src/jellyfin/quick_connect.rs) |
| GET | `/QuickConnect/Connect` | Poll pending or approved status. [Quick Connect API](../../src/jellyfin/quick_connect.rs) |
| POST | `/QuickConnect/Authorize` | Approve a code as signed-in viewer. [Quick Connect API](../../src/jellyfin/quick_connect.rs) |
| POST | `/Users/AuthenticateWithQuickConnect` | Redeem approved request. [Quick Connect API](../../src/jellyfin/quick_connect.rs) |
| GET | `/UserViews` | Build visible library navigation and Home. [Home API](../../src/jellyfin/home.rs) |
| GET | `/UserViews/GroupingOptions` | Home settings library grouping. [Library API](../../src/jellyfin/home/library.rs) |
| GET, POST | `/DisplayPreferences/usersettings` | Load/save stock-compatible Home settings. [Home API](../../src/jellyfin/home.rs) |
| POST | `/Users/Configuration` | Persist library or playback settings through the authenticated viewer's user configuration. [Home API](../../src/jellyfin/home.rs), [playback preferences API](../../src/jellyfin/playback_preferences.rs) |
| GET | `/Localization/Cultures` | Load the server's supported languages for preferred audio and subtitles. [Playback preferences API](../../src/jellyfin/playback_preferences.rs) |
| GET | `/Items` | Children, search, libraries, favorites, related and ID batch queries. [Client API](../../src/jellyfin.rs), [Home API](../../src/jellyfin/home.rs), [Library API](../../src/jellyfin/home/library.rs) |
| GET | `/Search/Hints` | Movie, show and episode suggestions for the active search. [Search API](../../src/jellyfin/search.rs) |
| GET | `/Items/Filters2`, `/Items/Filters` | Library genres and language choices, and production years. [Library API](../../src/jellyfin/home/library.rs) |
| GET | `/Items/{id}` | Details and fresh metadata before mutations. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Items/Latest` | Latest Media and native library suggestions. [Home API](../../src/jellyfin/home.rs) |
| GET | `/UserItems/Resume` | Continue Watching. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Shows/NextUp` | Home and series-specific Next Up. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Shows/{series}/Seasons` | Series seasons. [Client API](../../src/jellyfin.rs) |
| GET | `/Shows/{series}/Episodes` | Episodes, extra detail rails and sequential queue. [Client API](../../src/jellyfin.rs) |
| GET | `/Shows/Upcoming` | Shows Upcoming tab. [Library API](../../src/jellyfin/home/library.rs) |
| GET | `/Artists`, `/Artists/AlbumArtists`, `/Genres`, `/MusicGenres`, `/Persons`, `/Studios` | Entity lists, facets, library tabs, favorites and authors. [Library API](../../src/jellyfin/home/library.rs), [Home API](../../src/jellyfin/home.rs) |
| GET | `/Items/{id}/InstantMix` | Build music queue. [Home API](../../src/jellyfin/home.rs) |
| POST, DELETE | `/UserFavoriteItems/{id}`, `/UserPlayedItems/{id}` | Toggle favorites and watched state. [Home API](../../src/jellyfin/home.rs) |
| POST | `/UserItems/{id}/UserData` | Clear resume position. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Playlists/{id}/Items`, `/Playlists/{id}/Users/{userId}` | List playlist items and test edit permission. [Home API](../../src/jellyfin/home.rs), [list APIs](../../src/jellyfin/home/lists.rs) |
| POST | `/Playlists`, `/Collections`, `/Playlists/{id}/Items`, `/Collections/{id}/Items` | Create and add items to editable lists. [List APIs](../../src/jellyfin/home/lists.rs) |
| GET, POST | `/Playlists/{id}` | Playlist visibility, name and stock owner sharing updates. [List management](../../src/jellyfin/home/lists/manage.rs) |
| GET | `/Playlists/{id}/Users`, `/Users` | Playlist collaborators and stock owner account picker. [List management](../../src/jellyfin/home/lists/manage.rs) |
| POST, DELETE | `/Playlists/{id}/Users/{userId}` | Set and revoke playlist collaborator permissions. [List management](../../src/jellyfin/home/lists/manage.rs) |
| POST | `/Playlists/{id}/Share`, `/Playlists/{id}/Items/{entryId}/Move/{index}` | Rust owner invite by name and playlist reorder. [List management](../../src/jellyfin/home/lists/manage.rs) |
| DELETE | `/Playlists/{id}/Items`, `/Collections/{id}/Items`, `/Items/{id}` | Remove a member or delete a list record. [List management](../../src/jellyfin/home/lists/manage.rs) |

## Assets and item administration

| Method | Path | Used by |
| --- | --- | --- |
| GET | `/Items/{id}/Images`, `/Items/{id}/Images/{type}`, `/Items/{id}/Images/{type}/{index}` | Image enumeration, artwork cards and previews. [Client API](../../src/jellyfin.rs), [asset APIs](../../src/jellyfin/assets.rs) |
| GET | `/Items/{id}/RemoteImages`, `/Items/{id}/RemoteImages/Providers` | Search remote artwork. [Asset APIs](../../src/jellyfin/assets.rs) |
| GET | Provider-supplied artwork preview URL | Bounded preview fetch. [Asset APIs](../../src/jellyfin/assets.rs) |
| POST | `/Items/{id}/RemoteImages/Download`, `/Items/{id}/Images/{type}`, `/Items/{id}/Images/{type}/{index}/Index` | Fetch selected remote artwork server-side, upload local image, reorder. [Asset APIs](../../src/jellyfin/assets.rs) |
| DELETE | `/Items/{id}/Images/{type}`, `/Items/{id}/Images/{type}/{index}` | Remove item artwork. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Localization/Cultures`, `/Items/{id}/RemoteSearch/Subtitles/{language}` | Subtitle language list and provider search. [Asset APIs](../../src/jellyfin/assets.rs) |
| POST | `/Items/{id}/RemoteSearch/Subtitles/{subtitleId}`, `/Videos/{id}/Subtitles` | Download provider subtitle or upload a local file. [Asset APIs](../../src/jellyfin/assets.rs) |
| DELETE | `/Videos/{id}/Subtitles/{index}` | Remove selected external subtitle. [Home API](../../src/jellyfin/home.rs) |
| POST | `/Items/{id}`, `/Items/{id}/Refresh` | Edit title/overview, queue metadata refresh. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Items/{id}/ExternalIdInfos` | Discover the provider ID fields for Identify. [Identify API](../../src/jellyfin/identify.rs) |
| POST | `/Items/RemoteSearch/Movie`, `/Items/RemoteSearch/Series`, `/Items/RemoteSearch/Apply/{id}` | Search for and apply a movie or series match. [Identify API](../../src/jellyfin/identify.rs) |
| DELETE | `/Items/{id}` | Delete authorized item. [Home API](../../src/jellyfin/home.rs) |
| GET | `/Items/{id}/Download` | Desktop save, Android export and private offline downloads, and the URL copied from the item menu. [Home API](../../src/jellyfin/home.rs), [Android downloads](../../src/jellyfin/downloads.rs) |

## Streaming, reporting, SyncPlay and TV

| Method | Path | Used by |
| --- | --- | --- |
| POST | `/Items/{id}/PlaybackInfo` | Negotiate client profile, source, stream indexes, direct/transcode and live stream. [Playback API](../../src/jellyfin.rs) |
| GET | `/System/Endpoint`, `/Playback/BitrateTest` | Classify the connection and measure remote throughput for native Auto video quality. [Quality negotiation](../../src/jellyfin/quality.rs) |
| GET | `/Videos/{id}/stream`, `/Audio/{id}/stream` | Native direct video/audio. [Playback API](../../src/jellyfin.rs) |
| GET | Server-supplied `TranscodingUrl` and its playlist, segments or initialization assets | Native engines follow the negotiated URL and manifest. [Playback API](../../src/jellyfin.rs), [Rust HLS handlers](../../server/src/api/hls.rs) |
| GET | `/Videos/{id}/{source}/Subtitles/{index}/Stream.{format}` | Supported external subtitle and renderer paths. [Playback API](../../src/jellyfin.rs) |
| DELETE | `/Videos/ActiveEncodings` | Close superseded or abandoned encoding offers by play session ID. [Playback API](../../src/jellyfin.rs) |
| POST | `/Sessions/Playing`, `/Sessions/Playing/Progress`, `/Sessions/Playing/Stopped` | Start, progress/seek and terminal reporting, including journal recovery. [Playback API](../../src/jellyfin.rs), [playback journal](../../src/playback/journal.rs) |
| GET | `/GetUtcTime`, `/SyncPlay/List` | Measure group clock and list visible groups. [SyncPlay API](../../src/jellyfin/syncplay.rs) |
| GET | `/Sessions?ControllableByUserId={viewer}` | Discover advertised same-account video receivers. [Play To API](../../src/jellyfin/remote.rs) |
| POST | `/Sessions/Capabilities/Full`, `/Sessions/{id}/Playing`, `/Sessions/{id}/Playing/{command}` | Advertise the receiver and send Play Now, Pause, Unpause, Stop or Seek. [Play To API](../../src/jellyfin/remote.rs) |
| WS | `/socket` | Authenticated SyncPlay, Play To and keepalive messages. [Session socket](../../src/jellyfin/syncplay.rs) |
| POST | `/SyncPlay/New`, `/SyncPlay/Join`, `/SyncPlay/Leave` | Group lifecycle. [SyncPlay controller](../../src/app/syncplay.rs) |
| POST | `/SyncPlay/SetNewQueue`, `/SyncPlay/Queue`, `/SyncPlay/MovePlaylistItem`, `/SyncPlay/RemoveFromPlaylist`, `/SyncPlay/NextItem`, `/SyncPlay/PreviousItem` | Group queue operations. [SyncPlay controller](../../src/app/syncplay.rs) |
| POST | `/SyncPlay/Pause`, `/SyncPlay/Unpause`, `/SyncPlay/Stop`, `/SyncPlay/Seek`, `/SyncPlay/Ready`, `/SyncPlay/Buffering`, `/SyncPlay/SetIgnoreWait`, `/SyncPlay/Ping` | Transport, buffer readiness and clock synchronization. [SyncPlay controller](../../src/app/syncplay.rs) |
| GET | `/LiveTv/Programs`, `/LiveTv/Programs/Recommended`, `/LiveTv/Channels`, `/LiveTv/Recordings`, `/LiveTv/Timers`, `/LiveTv/SeriesTimers` | Guide/programs/channels/recordings/scheduling lists. [Home API](../../src/jellyfin/home.rs) |
| GET | `/LiveTv/Programs/{id}`, `/LiveTv/Channels/{id}`, `/LiveTv/Recordings/{id}`, `/LiveTv/Timers/{id}`, `/LiveTv/SeriesTimers/{id}`, `/LiveTv/Timers/Defaults` | Details and recording defaults. [Home API](../../src/jellyfin/home.rs) |
| POST | `/LiveTv/Timers` | Record a TV program. [Home API](../../src/jellyfin/home.rs) |
| DELETE | `/LiveTv/Timers/{id}`, `/LiveTv/SeriesTimers/{id}` | Cancel recording or series rule. [Home API](../../src/jellyfin/home.rs) |

## Rust control service calls

The separate control service provides app feedback and release checks. These routes are shown as integrations of the Rust clients. They are outside the media-server matrix.

| Clients | Method | Path | Purpose |
| --- | --- | --- | --- |
| Desktop, Android | POST | `/api/reports` | Send report with optional user-authorized evidence. [Control API](../../src/control.rs), [Android feedback](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ControlPanel.java) |
| Android | GET | `/api/releases/android` | Check signed release metadata. [Release updater](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ReleaseUpdate.java) |
| Android | GET | `/downloads/android/{versionCode}.apk` | Download selected release. [Release updater](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ReleaseUpdate.java) |
| Android | Browser launch | `/`, `/tickets/{id}` | Open control service ticket list or a submitted ticket. [Control panel](../../android/src/main/java/dev/foxfirecodes/jellyfinrs/ControlPanel.java) |
