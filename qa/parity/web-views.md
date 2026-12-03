# Stock Web routing and view matrix

[Parity tracker](README.md) · [Client features and native views](clients.md) · [Server HTTP API](api.md)

73 unique declared Web hash paths, including redirects and fallback paths. Official Desktop and Android render the shared Web routes with platform and role gating. Rust Desktop and Android use native destinations. Their matrix cells describe equivalent screens or flows. The hosted Web column describes the stock UI connected to the Rust server. **I** implemented, **P** partially implemented, **N** not implemented, **—** not applicable. Source assessments include expected backend availability.

| Hash path | Upstream declarations | Rust Desktop | Rust Android | Stock Web on Rust | Equivalent / missing behavior |
| --- | --- | --- | --- | --- | --- |
| `#/` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/routes.tsx#L20), [Modern](../../original/jellyfin-web/src/apps/modern/routes/routes.tsx#L19) | — | — | I | Web redirects to Home. Native applications open Home after login. |
| `#/!/*` | [Root](../../original/jellyfin-web/src/RootAppRouter.tsx#L30) | — | — | I | Legacy hashbang URL migration. |
| `#/*` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/routes.tsx#L46), [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/routes.tsx#L40) | — | — | I | Web fallback handler for unknown hash routes. |
| `#/addserver` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/public.ts#L5), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/public.ts#L5) | P | P | I | Native combined server/login form. Saved server navigation and address validation UX differ. |
| `#/books` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L10) | P | P | N | Native browsing, authors/favorites and audio playback subset. Readers are absent. Rust backend has no books library. |
| `#/boxsets` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L12) | P | P | P | Managed video collections support browse and authorized list edits. Provider collections and broader editor fields remain open. |
| `#/configurationpage` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/routes.tsx#L15) | N | N | N | Plugin-contributed view; requires plugin runtime and Web config page API. |
| `#/dashboard` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L5) | N | N | P | Stock dashboard can show actionable sessions and server basics with gaps in system info and administration. |
| `#/dashboard/activity` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L6) | N | N | N | Activity log backend is missing. |
| `#/dashboard/backups` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L7) | N | N | P | Stock Web creates, lists and inspects default backups on Rust Server. Optional archive sections and server restart restore are unsupported. Rust recovery uses an offline CLI. |
| `#/dashboard/branding` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L8) | N | N | N | Compatibility defaults only. Save and splash assets are missing. |
| `#/dashboard/devices` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L9) | N | N | P | Signed-in devices and revocation work. Device options and richer info are missing. |
| `#/dashboard/keys` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L11) | N | N | I | Stock Web lists, creates and revokes maintenance API keys with a signed-in administrator on Unix. |
| `#/dashboard/libraries` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L12) | N | N | P | Library add, remove, settings, paths and refresh for Movies/Shows. Rename and other media types are missing. |
| `#/dashboard/libraries/display` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L13) | N | N | N | Global display configuration APIs are missing. |
| `#/dashboard/libraries/metadata` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L14) | N | N | N | Global metadata configuration is missing. Per-library provider setup lives on the Libraries page. |
| `#/dashboard/libraries/nfo` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L15) | N | N | N | NFO configuration write/readback is missing. |
| `#/dashboard/livetv` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L16) | N | N | N | TV tuner and listing-provider administration is missing. |
| `#/dashboard/livetv/guide` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_legacyRoutes.ts#L6) | N | N | N | TV guide source configuration is missing. |
| `#/dashboard/livetv/recordings` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L17) | N | N | N | DVR configuration is missing. |
| `#/dashboard/livetv/tuner` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_legacyRoutes.ts#L13) | N | N | N | Tuner configuration is missing. |
| `#/dashboard/logs` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L18) | N | N | N | Log list endpoint is missing. |
| `#/dashboard/logs/:file` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L19) | N | N | N | Log file endpoint is missing. |
| `#/dashboard/networking` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L20) | N | N | N | Fixed partial network response. Editable networking settings are missing. |
| `#/dashboard/playback/resume` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L21) | N | N | N | Server-wide resume thresholds cannot be managed through Web. |
| `#/dashboard/playback/streaming` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L22) | N | N | N | Server-wide streaming configuration is missing. |
| `#/dashboard/playback/transcoding` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L23) | N | N | N | Built-in transcode policies, but no full dashboard encoding settings read/write. |
| `#/dashboard/playback/trickplay` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L24) | N | N | N | Rust generates requested tiles with fixed settings. The dashboard settings are unsupported. |
| `#/dashboard/plugins` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L25) | N | N | N | Plugin catalog and installed plugins backend are missing. |
| `#/dashboard/plugins/:pluginId` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L26) | N | N | N | Plugin details/lifecycle backend is missing. |
| `#/dashboard/plugins/catalog` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/routes.tsx#L31) | — | — | N | Web redirects to the unavailable plugin catalog. |
| `#/dashboard/plugins/repositories` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L27) | N | N | N | Plugin repository backend is missing. |
| `#/dashboard/settings` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L10) | N | N | N | General settings read/write APIs are missing. |
| `#/dashboard/tasks` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L28) | N | N | P | Library Scan task only. |
| `#/dashboard/tasks/:id` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L29) | N | N | P | Library Scan result, cancel and timer settings only. |
| `#/dashboard/users` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L30) | N | N | P | Local account list/delete works; some user policy and filter fields differ. |
| `#/dashboard/users/:userId/:tab` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L32) | N | N | P | Supported local admin, password, library and SyncPlay/transcode policy. Images, detailed parental, schedule and other tabs are incomplete. |
| `#/dashboard/users/add` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/_asyncRoutes.ts#L31) | N | N | I | Create a local user and assign libraries. |
| `#/details` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L5), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L5) | P | P | P | Native movie/show cast links, filmography, provider links, similar titles and local extras. Hosted Web uses the corresponding scoped Rust routes. Person biographies, remote trailers and wider catalog relationships remain partial. |
| `#/forgotpassword` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/asyncRoutes/public.ts#L4), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/public.ts#L4) | N | N | N | Password recovery client and server flow are missing. |
| `#/forgotpasswordpin` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/public.ts#L26), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/public.ts#L26) | N | N | N | Password reset PIN client and server flow are missing. |
| `#/home` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L90), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L5) | P | P | P | Native Home rails and Favorites. Some upstream sections and several data types depend on missing Rust server features. |
| `#/homevideos` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L6) | P | P | N | Native folders, videos, photos and photo album lists. Full photo playback library absent; Rust server has no type. |
| `#/list` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L11), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L11) | P | P | P | Native routed folders, list/grid and subsets of filters and actions. Hosted backend has only supported catalog types/facets. |
| `#/livetv` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L17), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L7) | P | P | N | Native program/list/record actions against upstream. No timeline grid or Rust TV backend. |
| `#/login` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/public.ts#L19), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/public.ts#L19) | P | P | P | Password and Quick Connect are available. Public user sign-in tiles and recovery are missing. |
| `#/lyrics` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L23), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L17) | N | N | N | No lyrics view on native clients or lyrics backend for hosted Web. |
| `#/metadata` | [Dashboard](../../original/jellyfin-web/src/apps/dashboard/routes/routes.tsx#L14) | N | N | N | Full metadata tree/editor requires missing item-update/person endpoints. Limited native item edit is covered under Details. |
| `#/mixed` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L14) | P | P | N | Native mixed-media browsing subset. Rust backend has no mixed type. |
| `#/movies` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L96), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L8) | P | P | P | Movie browse, genres, managed collections and playlists work against Rust. Studios and other tab-specific controls remain open. |
| `#/music` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L29), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L9) | P | P | N | Native audio catalog and queue subset. Rust server has no music library or audio API. |
| `#/musicvideos` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L11) | P | P | N | Native Music Videos tabs share video playback. Rust server has no library type. |
| `#/mypreferencescontrols` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L35), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L23) | N | N | N | No native remote-control settings screen or Rust remote-session system. |
| `#/mypreferencesdisplay` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L41), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L15) | N | N | P | Native appearance has no corresponding preferences page. Stock Web can apply browser-local themes and store display prefs; broader user/config fields are missing. |
| `#/mypreferenceshome` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L47), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L29) | P | P | P | Native equivalent supports Home options. Hosted Web persistence is limited by Rust user configuration and grouping APIs. |
| `#/mypreferencesmenu` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/asyncRoutes/user.ts#L4), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L16) | P | P | P | Native More menus expose a subset of preferences/actions. Hosted preferences menu can open, with multiple dependent pages incomplete. |
| `#/mypreferencesplayback` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L53), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L35) | P | P | P | Native playback controls expose some local options. Hosted Web common user playback preferences work, with remaining server/device fields absent. |
| `#/mypreferencessubtitles` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L59), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L41) | P | P | N | Native track selection and basic playback defaults; no full style settings page. Upstream encoding configuration and full subtitle preferences are absent on Rust. |
| `#/playlists` | [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L13) | P | P | P | Managed video playlists support browse, member changes and reorder. Pinned Web exposes name and visibility editing. Broader media types remain open. |
| `#/queue` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L81), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/user.ts#L47) | P | P | P | Native sequential queue and actions. Full standalone queue editor absent. Hosted queue works for playable items with limited catalog and remote targets. |
| `#/quickconnect` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/asyncRoutes/user.ts#L5), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L17) | I | I | P | Native initiation and approval. Rust backend has no enable/disable switch. |
| `#/search` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/asyncRoutes/user.ts#L6), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L18) | P | P | P | Native paged term search, hosted Rust uses catalog item queries; hints and broader filters/search domains are missing. |
| `#/selectserver` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/public.ts#L12), [Modern](../../original/jellyfin-web/src/apps/modern/routes/legacyRoutes/public.ts#L12) | P | P | P | Native reconnect or change from a single saved session. Web connection manager exists, but Rust lacks discovery/compatibility probes such as Ping. |
| `#/tv` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L65), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L19) | P | P | P | Native Shows, series/season/episode and tabs. Rust backend has Seasons/Episodes/Next Up; upcoming and some tab types are absent. |
| `#/userprofile` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/asyncRoutes/user.ts#L7), [Modern](../../original/jellyfin-web/src/apps/modern/routes/asyncRoutes/user.ts#L20) | N | N | P | No native profile/password/image page. Hosted Web can change supported password fields; profile artwork and other settings are missing. |
| `#/video` | [Legacy](../../original/jellyfin-web/src/apps/legacy/routes/legacyRoutes/user.ts#L71), [Modern](../../original/jellyfin-web/src/apps/modern/routes/routes.tsx#L30) | P | P | P | Native player/transport on both. Hosted video playback includes chapter seeks and trickplay previews for supported movies and episodes. Device and playback segment support remain partial. |
| `#/wizard` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L69) | — | — | P | Pinned first-run flow after explicit one-time browser bootstrap. |
| `#/wizard/finish` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L20) | — | — | I | Retires the one-time setup session, starts indexing, then returns to sign-in. |
| `#/wizard/library` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L28) | — | — | P | Adds Movies and Shows inside the setup scope. Further edits use the dashboard after sign-in. |
| `#/wizard/remoteaccess` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L12) | — | — | P | Wizard proceeds. Operator deployment controls remote exposure. |
| `#/wizard/settings` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L36) | — | — | P | Metadata step uses English/US setup defaults. Durable metadata policy stays operator-configured. |
| `#/wizard/start` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L44) | — | — | P | Starts with the configured server name and the English (US) locale. Change the durable name with CLI. |
| `#/wizard/user` | [Wizard](../../original/jellyfin-web/src/apps/wizard/routes/routes.tsx#L52) | — | — | I | Creates the first password-protected administrator at the User step. |

## Library tabs

54 tab declarations in the modern Web library map.

| Library | Upstream tab | Default | Rust Desktop | Rust Android | Stock Web on Rust | Coverage |
| --- | --- | --- | --- | --- | --- | --- |
| `#/livetv` | [Programs](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L14) | Yes | P | P | N | Native program list and recommendations; Rust backend lacks TV. |
| `#/livetv` | [Guide](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L20) | — | P | P | N | Native program list; timeline/channel grid missing. |
| `#/livetv` | [Channels](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L25) | — | P | P | N | Native channel list/detail and playback entry. Upstream filters differ. |
| `#/livetv` | [Recordings](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L30) | — | P | P | N | Native list and playback; richer grouping and filters are absent. |
| `#/livetv` | [Schedule](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L35) | — | P | P | N | Native timer list and cancellation; rule management missing. |
| `#/livetv` | [Series](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L40) | — | P | P | N | Native series timers list/cancel; create/edit rules missing. |
| `#/books` | [Folders](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L51) | Yes | I | I | N | Native generic folder navigation. |
| `#/books` | [Books](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L57) | — | P | P | N | Native book/audiobook browse, no book reader. |
| `#/books` | [Authors](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L62) | — | P | P | N | Native author browse via Persons query, limited related details. |
| `#/books` | [Suggestions](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L67) | — | P | P | N | Native latest-based suggestions subset. |
| `#/books` | [Genres](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L72) | — | P | P | N | Native category navigation, limited facets and layouts. |
| `#/books` | [Collections](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L77) | — | P | P | N | Native list and collection membership browse. |
| `#/books` | [Favorites](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L82) | — | I | I | N | Native item-type favorites against Stock. |
| `#/boxsets` | [Collections](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L93) | Yes | P | P | P | Managed video collections and accessible member browse. |
| `#/boxsets` | [Favorites](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L99) | — | P | P | N | Native Favorites includes collections as a category. |
| `#/boxsets` | [Genres](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L104) | — | N | N | N | Dedicated collection-library genre mode is absent. |
| `#/movies` | [Movies](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L115) | Yes | I | I | P | Native movie browse; backend query/facet subset. |
| `#/movies` | [Suggestions](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L121) | — | P | P | P | Native latest-based subset; advanced suggestions are missing. |
| `#/movies` | [Favorites](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L126) | — | I | I | I | Native and hosted favorites for movies. |
| `#/movies` | [Collections](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L131) | — | P | P | P | Managed video collections with visible movie members. |
| `#/movies` | [Genres](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L136) | — | P | P | P | Native genre queries and generic related items. Rust backend has video genres only. |
| `#/movies` | [Studios](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L141) | — | P | P | N | Native studio browse against upstream; Rust lists no studios. |
| `#/movies` | [Playlists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L146) | — | P | P | P | Visible playlists with accessible movie members. |
| `#/music` | [Albums](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L157) | Yes | P | P | N | Native album browse, dedicated layout and filters differ. |
| `#/music` | [Suggestions](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L163) | — | P | P | N | Native latest-based suggestions subset. |
| `#/music` | [HeaderAlbumArtists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L168) | — | P | P | N | Native artist query with limited entity/details UI. |
| `#/music` | [Artists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L173) | — | P | P | N | Native artist query with limited entity/details UI. |
| `#/music` | [Playlists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L178) | — | P | P | N | Native playlist browse requires real playlist backend. |
| `#/music` | [Songs](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L183) | — | P | P | N | Native track browse/queue/playback, limited music UI. |
| `#/music` | [Genres](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L188) | — | P | P | N | Native MusicGenres query with generic item navigation. |
| `#/music` | [Collections](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L193) | — | P | P | N | Native collection list and membership browse. |
| `#/tv` | [Shows](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L204) | Yes | I | I | P | Native show browse; Rust backend supports common movie/show queries. |
| `#/tv` | [Suggestions](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L210) | — | P | P | P | Native latest suggestions subset with Next Up available on Home. |
| `#/tv` | [TabUpcoming](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L215) | — | P | P | N | Native Upcoming list against upstream; backend route absent. |
| `#/tv` | [Genres](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L220) | — | P | P | P | Native genre list with limited facets and related-item details. |
| `#/tv` | [TabNetworks](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L225) | — | P | P | N | Native Studios query; Rust backend returns no studios. |
| `#/tv` | [Episodes](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L230) | — | I | I | P | Native episodes browse; Rust covers basic episode catalog queries. |
| `#/tv` | [Collections](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L235) | — | P | P | P | Managed video collections with visible show members. |
| `#/tv` | [Playlists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L240) | — | P | P | P | Visible playlists with accessible episode members. |
| `#/homevideos` | [Folders](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L251) | Yes | I | I | N | Native generic folder navigation. |
| `#/homevideos` | [Photos](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L257) | — | P | P | N | Native list can browse photos. Viewer/slideshow missing. |
| `#/homevideos` | [HeaderPhotoAlbums](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L262) | — | P | P | N | Native album list and folder navigation. Dedicated viewer missing. |
| `#/homevideos` | [HeaderVideos](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L267) | — | I | I | N | Native browse and video playback against upstream library. |
| `#/musicvideos` | [Folders](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L278) | Yes | I | I | N | Native generic folder navigation. |
| `#/musicvideos` | [Suggestions](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L284) | — | P | P | N | Native latest-based suggestions subset. |
| `#/musicvideos` | [HeaderVideos](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L289) | — | P | P | N | Native list/playback; specialized filtering/details differ. |
| `#/musicvideos` | [Playlists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L294) | — | P | P | N | Native list/playlist browse requires upstream backend. |
| `#/playlists` | [Playlists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L305) | Yes | P | P | P | Managed video playlists with role-aware edits and visible members. |
| `#/playlists` | [Favorites](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L311) | — | P | P | N | Native Favorites includes playlist category. |
| `#/mixed` | [Folders](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L322) | Yes | I | I | N | Native generic folder navigation. |
| `#/mixed` | [Suggestions](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L328) | — | P | P | N | Native latest-based suggestions subset. |
| `#/mixed` | [HeaderMedia](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L333) | — | P | P | N | Native generic mixed media list; full per-type behavior differs. |
| `#/mixed` | [Collections](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L338) | — | P | P | N | Native collection list and membership browse. |
| `#/mixed` | [Playlists](../../original/jellyfin-web/src/apps/modern/features/libraries/constants/libraryRoutes.ts#L343) | — | P | P | N | Native list/playlist browse requires upstream backend. |

### Legacy tab sets

These use the behavior rows above where the labels match. Legacy Shows calls the Studios-equivalent tab Networks.

| Path | Tabs in order | Source |
| --- | --- | --- |
| `#/movies` | Movies, Suggestions, Favorites, Collections, Genres | [Movies controller](../../original/jellyfin-web/src/apps/legacy/controllers/movies/moviesrecommended.js) |
| `#/tv` | Shows, Suggestions, Upcoming, Genres, Networks, Episodes | [Shows controller](../../original/jellyfin-web/src/apps/legacy/controllers/shows/tvrecommended.js) |
| `#/music` | Albums, Suggestions, Album Artists, Artists, Playlists, Songs, Genres | [Music controller](../../original/jellyfin-web/src/apps/legacy/controllers/music/musicrecommended.js) |
| `#/livetv` | Programs, Guide, Channels, Recordings, Schedule, Series | [Live TV controller](../../original/jellyfin-web/src/apps/legacy/controllers/livetv/livetvsuggested.js) |

### User administration tabs

All four are absent as native Rust destinations. In stock Web on Rust, Profile and Access are partial, Parental Control lacks backend behavior, and Password supports password changes and reset by an administrator. See S22–S30 in the [server matrix](server.md). [Stock user editor](../../original/jellyfin-web/src/apps/dashboard/routes/users/edit.tsx)
