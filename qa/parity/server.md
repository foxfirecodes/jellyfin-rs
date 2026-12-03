# Server systems and behavior

[Parity tracker](README.md) · [HTTP route matrix](api.md) · [Web views](web-views.md)

Each row is a server capability. **I** implemented, **P** partially implemented, **N** not implemented, **—** not applicable to the named implementation. Stock Web can expose controls for an upstream feature even when the Rust backend lacks the corresponding behavior. The code and QA links point to verification entry points. This audit did not run the scenarios.

## Host, administration and persistence

Upstream sources span [host startup](../../original/jellyfin/Jellyfin.Server), [database and migrations](../../original/jellyfin/src/Jellyfin.Database), [networking](../../original/jellyfin/src/Jellyfin.Networking), [operational services](../../original/jellyfin/Emby.Server.Implementations), and [activity, backups and storage](../../original/jellyfin/Jellyfin.Server.Implementations). Rust sources include [CLI and host](../../server/src/main.rs), [router](../../server/src/api.rs), [database](../../server/src/store.rs), [durable catalog](../../server/src/catalog/durable.rs), and the [deployment walkthrough](../../server/README.md).

| ID | Feature / backend system | Stock | Rust | Present behavior and remaining work |
| --- | --- | --- | --- | --- |
| S01 | HTTP listener, startup, graceful shutdown | I | I | Axum listener, health of catalog tracked separately, cancellation/drain on shutdown. See [async startup QA](../server/async_startup.py). |
| S02 | Host stock Web assets and default redirect | I | I | Optional `--web-dir` and bundled stock Web in Docker. See [image QA](../server/docker_image.py). |
| S03 | Public system info and connectivity probes | I | P | Public identity and endpoint classification; add `/System/Ping`, storage/system info, and health readiness endpoint. |
| S04 | Base URL and host routing | I | P | Deployable at root or behind a rewriting proxy. Add configurable self-hosted prefix and generated links/redirects. |
| S05 | HTTPS, forwarded headers, trusted networks, remote access and IP filters | I | P | Reverse-proxy HTTPS is documented; direct TLS configuration, trusted proxy policy, LAN ranges and address-level access settings are absent. |
| S06 | CORS, response compression and request localization | I | P | Permissive CORS and supported response serialization; upstream policy, response compression and server locale selection are absent. |
| S07 | LAN server discovery | I | N | Add discovery responder and advertised endpoint configuration. See upstream [startup services](../../original/jellyfin/Jellyfin.Server/Startup.cs). |
| S08 | Browser first-run wizard and administrative bootstrap | I | P | CLI `add-user --admin` creates the first account; setup state is always complete. Add first-run setup, locale, initial library, and remote access workflow. |
| S09 | General server, metadata, playback, network and named configuration | I | P | CLI/env setup and selected library/player data. Dashboard writes and most named configuration keys are missing. |
| S10 | Runtime info, server logs, restart/shutdown, updates | I | P | Process logs and OS/container lifecycle. Add detailed info, downloadable logs, dashboard lifecycle and version/maintenance workflow. |
| S11 | OpenAPI, Swagger/ReDoc and Prometheus metrics | I | N | Add machine-readable API docs and metrics endpoints if wanted. |
| S12 | SQLite persistence, schema migrations and catalog recovery | I | I | Rust persists users, devices, watch state, libraries and catalog snapshots in its own schema. See [durable catalog QA](../server/durable_catalogue.py). |
| S13 | Importing an existing upstream database and configuration | — | P | Offline pinned 12.4 SQLite import resolves indexed Movies/Shows paths and existing Rust accounts. Transfers file-level watched state, resume, favorites, counts and dates with a read-only preview and target-wins retries. Library/account creation, other settings and version-group migration are open. See [import workflow](../../specs/media-server.md#import-stock-jellyfin-watch-state) and [pinned replay](../server/stock_import.py). |
| S14 | Managed backups, restore, inspection and retention | I | P | Admin online SQLite and uploaded-artwork archives, stock Web create/list/details, API download, and verified CLI restore into a fresh data directory. Optional sections, in-place Web restore, retention/scheduling, and moved-root recovery are out of scope. See [backup spec](../../specs/media-server.md#managed-backups-and-restore) and [recovery QA](../server/backups.py). |
| S15 | Persisted activity log and client logs | I | N | Add activity stream/storage and client logging API. |
| S16 | Scheduled task listing, progress, cancellation and results | I | P | Library scan task only, with timer scheduling, run history and cancellation. Add general task registry, upstream triggers and other jobs. See [schedule QA](../server/scan_schedule.py). |
| S17 | Maintenance tasks | I | P | Catalog reconciliation and transcode scratch lifecycle are present. Missing broad periodic cache/log cleanup, optimize database, chapter image extraction, keyframe/trickplay jobs, plugin update and people validation. |
| S18 | Plugin runtime, repositories, packages, updates and config pages | I | N | Add extension lifecycle/contracts if parity requires them. Built-in providers are covered below. |
| S19 | Branding, CSS, splash screen and login disclaimer | I | N | Fixed defaults for branding/CSS. Add durable settings and assets. |
| S20 | Administrator playback and indexing diagnostics | P | I | Stock has logs, activity, tasks and sessions. Rust has a dedicated diagnostics page, playback/error history and item-level indexing attention. See [diagnostics UI](../../server/src/api/diagnostics.html), [dashboard QA](../server/playback_dashboard.py), and [attention QA](../server/attention.py). |

## Accounts, devices and shared state

Upstream [Users](../../original/jellyfin/Jellyfin.Server.Implementations/Users), [Security](../../original/jellyfin/Jellyfin.Server.Implementations/Security), [Devices](../../original/jellyfin/Jellyfin.Server.Implementations/Devices), [Quick Connect](../../original/jellyfin/Emby.Server.Implementations/QuickConnect) and [Session](../../original/jellyfin/Emby.Server.Implementations/Session). Rust [accounts](../../server/src/api/accounts.rs), [Quick Connect](../../server/src/api/quick_connect.rs), [playback sessions](../../server/src/api/playback_sessions.rs), [WebSocket](../../server/src/api/tasks.rs) and [store](../../server/src/store.rs).

| ID | Feature / backend system | Stock | Rust | Present behavior and remaining work |
| --- | --- | --- | --- | --- |
| S21 | Local login, token issuance, session restore and logout | I | I | Password hashes, per-device token persistence and revocation. See [accounts QA](../server/accounts.py). |
| S22 | List, create, rename, disable and delete local users | I | I | Administrator policy, account CRUD and last-admin protection. See [accounts QA](../server/accounts.py). |
| S23 | Public sign-in user visibility and password recovery | I | N | User list always empty publicly; add visibility policy, known/unknown user recovery and PIN flow. |
| S24 | Password management and authentication providers | I | P | Change/reset by administrator and password change by user. Add pluggable authentication/reset providers and related provider policies. |
| S25 | API keys | I | N | Add API key listing, creation, authentication and revocation. |
| S26 | Device listing, capabilities, access rules and revocation | I | P | Lists and revokes signed-in devices. Add device details/options, restricted device policy and meaningful capability registration. See [devices QA](../server/devices.py). |
| S27 | Quick Connect | I | P | Initiation, approval, polling, expiry and redemption. Add administrator enable/disable. See [Quick Connect QA](../server/quick_connect.py). |
| S28 | Library and transcoding access policy | I | I | Per-user library and remux, audio/video transcode access enforced on requests and active work. See [library access QA](../server/library_access.py) and [policy QA](../server/transcode_policy.py). |
| S29 | Parental controls, access schedules, remote/Live TV permissions and lockouts | I | N | Add the remaining upstream account policy and enforce each setting at its owning surface. |
| S30 | Display preferences and per-viewer playback defaults | I | P | DisplayPreferences storage and viewer audio, subtitle and autoplay fields serve stock Web and native settings. Add remaining display, remote bandwidth, user permissions and server-wide defaults. See [autoplay QA](../server/autoplay.py) and [native defaults](../../specs/playback-controls.md#native-playback-defaults). |
| S31 | Favorites, played/unplayed, resume and progress | I | I | Persistent per-user state and change events for supported items. See [user-data QA](../server/user_data.py). |
| S32 | Other user-data fields and NFO user-data export | I | P | Playback and favorites data maintained in SQLite. Add arbitrary user-data editing, remaining fields and NFO export. |
| S33 | Playback sessions, now playing and reporting | I | P | Authenticated self-playback, recent errors and administrator dashboard sessions. Add rich session/capability state, viewing updates and additional session users. |
| S34 | Remote playback and session commands | I | N | Add target selection/capability reporting, Play To, transport, general/system commands and messages. |
| S35 | WebSocket subscriptions, keepalive and notifications | I | P | Keepalive, library/task changes, user-data changes and SyncPlay. Add remaining session, activity, refresh, series/recording and other upstream event contracts. |
| S36 | SyncPlay membership, time, transport and readiness | I | I | Create/list/join/leave, group detail and clock; start/pause/unpause/stop/seek, buffering/ready and reconnect handling. See [SyncPlay spec](../../specs/syncplay.md) and [WAN replay](../server/syncplay_wan.py). |
| S37 | SyncPlay queue editing, repeat and shuffle | I | P | Set/append/move/remove/select/next/previous are implemented. Add server repeat and shuffle actions. |

## Library, discovery and metadata

Upstream [Library](../../original/jellyfin/Emby.Server.Implementations/Library), [naming and resolvers](../../original/jellyfin/Emby.Naming), [providers](../../original/jellyfin/MediaBrowser.Providers), [NFO](../../original/jellyfin/MediaBrowser.XbmcMetadata), [local metadata](../../original/jellyfin/MediaBrowser.LocalMetadata), [collections](../../original/jellyfin/Emby.Server.Implementations/Collections), [playlists](../../original/jellyfin/Emby.Server.Implementations/Playlists), [images](../../original/jellyfin/Emby.Server.Implementations/Images) and [DTOs](../../original/jellyfin/Emby.Server.Implementations/Dto). Rust [catalog](../../server/src/catalog.rs), [library queries](../../server/src/api/library.rs), [library administration](../../server/src/api/library_admin.rs), [provider and naming modules](../../server/src/catalog), [Identify](../../server/src/api/identify.rs) and [artwork](../../server/src/api/artwork.rs).

| ID | Feature / backend system | Stock | Rust | Present behavior and remaining work |
| --- | --- | --- | --- | --- |
| S38 | Named libraries, multiple roots, path admin and scanning | I | P | Movies/Shows, nested content, path validation, add/remove roots, scoped/full scan, and progress/cancel. Add rename, update/move path and remaining library types/settings. See [locations QA](../server/library_locations.py) and [refresh QA](../server/library_refresh.py). |
| S39 | Incremental index, probe reuse and startup reconciliation | I | I | Stable IDs, persistent file/probe snapshots, changed/deleted path reconciliation, progressive publish, shutdown drain and notification. See [durable catalog QA](../server/durable_catalogue.py). |
| S40 | Real-time filesystem monitoring | I | I | Persisted per-library switch, native recursive watcher, 60-second quiet window and automatic scoped reconciliation through the existing scan gate. Scheduled reconciliation covers unsupported mounts. See [monitoring spec and Linux QA](../../specs/media-server.md#real-time-library-monitoring). |
| S41 | Movie scanning, naming and embedded stream metadata | I | I | Movie detection, date/name recovery, FFprobe cache and multiple container types. See [long movie name QA](../server/long_movie_names.py). |
| S42 | TV series, seasons, episodes, specials and multi-episode naming | I | I | Series/season container inference, numbered and compound episodes, specials, release names, NFO precedence and metadata enrichment. See [episode parser](../../server/src/catalog/episode_name.rs) and [episodes QA](../server/episodes.py). |
| S43 | Movie versions, multipart video and merge/split operations | I | P | Catalogs named movie alternatives and selects media variants; no multipart APIs or manual merge/split. See [versions QA](../server/movie_versions.py). |
| S44 | Music albums, artists and songs | I | N | Add scanning, audio probes, relationships, tag metadata, artist/genre APIs and audio streaming. `/Artists` is a placeholder. |
| S45 | Books/audiobooks/comics, photos/albums, music videos, home videos and mixed libraries | I | N | Add individual media kinds, libraries, scanners, metadata and delivery. Movies/Shows ingest may recognize a video file without the upstream type-specific behavior. |
| S46 | Browse tree, parent/child, list, sort, pagination and alphabet | I | P | Real movie/show library tree, item lookup, paging, supported sorting and filtering. Add remaining query shapes, filters and media types. See [browse QA](../server/library_browse.py). |
| S47 | Home/user views, grouping, latest, resume and Next Up | I | P | Named views and real feeds for the supported movie/show catalog. Add grouping options, broader virtual views, media types and recommendations. |
| S48 | Item search, hints, suggestions and similar titles | I | P | `/Items` search term for catalog items. Add `/Search/Hints`, recommendations, similar items and richer suggestions. |
| S49 | Genre, person, credits and filmography | I | P | Video genre/person lists and credits; remaining relationship filters, entity details and person/genre metadata are missing. See [credits QA](../server/credits_genres.py). |
| S50 | Studios, years, music genres, tags and parental rating facets | I | P | Production years and limited facets in filter results. Add named entity APIs and complete facets. `/Studios` is a placeholder. |
| S51 | Collections/box sets and playlists | I | N | Add owner/sharing-aware playlist CRUD, item edits, reorder, collection CRUD and memberships. |
| S52 | Intros, extras, special features, trailers and themes | I | N | Shape-only compatibility endpoints exist for some tabs. Add indexing and delivery of side content and theme media. |
| S53 | Local NFO metadata and sidecar precedence | I | P | Reads supported local movie/TV NFO fields and honors local precedence. Add remaining entity parsers, provider IDs, settings and writing/saving. See [NFO QA](../server/movie_nfo.py). |
| S54 | TMDb metadata and artwork | I | P | Optional token, cache, movie/TV title/year matching, refresh, season/episode metadata and artwork. Upstream has broader media/provider configuration. See [TMDb QA](../server/tmdb_refresh.py). |
| S55 | AniList + TheTVDB series and mapped anime episodes | — | I | Opt-in provider ordering, Identify IDs, name/country/coverage matching and bundled AniBridge aired mapping. See [server spec](../../specs/media-server.md#thetvdb-and-anilist-for-shows). |
| S56 | Other metadata, image and subtitle plugin providers | I | N | Add provider extension/loading and other upstream provider implementations such as OMDb, MusicBrainz and AudioDB or equivalents. |
| S57 | Identify, provider choice and refresh | I | P | Movie/series provider search and durable match selection through stock Web and the native clients. Local NFO and manual text take precedence. Other media kinds, additional providers, advanced refresh modes and trickplay regeneration remain open. |
| S58 | Administrative metadata edit/delete, accessors and advanced manager | I | P | Admin movie/series title and overview updates and partial stock editor configuration. Other fields, bulk changes, item deletion and the editable metadata tree remain open. |
| S59 | Artwork discovery, serve, resize, fill, cache and format | I | P | Primary, thumb and backdrops from local files/caches/providers with size/fill controls. Add remaining types, named-entity images, image enhancement and upstream query flags. See [fill QA](../server/artwork_fill.py). |
| S60 | Artwork management, ordering and remote selection | I | P | Admin uploads or removes a Primary poster and one Backdrop override for movies and shows, including on read-only media. Indexed artwork reappears after removal. Multi-image reordering, alternate image types and remote browsing/download remain open. See [artwork spec](../../specs/media-server.md#uploaded-artwork). |
| S61 | Localization and ratings data | I | P | Language cultures present; add countries, rating catalogs, language options and server UI/metadata localization configuration. |

## Streaming, transcode and television

Upstream [media encoding](../../original/jellyfin/MediaBrowser.MediaEncoding), [HLS](../../original/jellyfin/src/Jellyfin.MediaEncoding.Hls), [keyframes](../../original/jellyfin/src/Jellyfin.MediaEncoding.Keyframes), [Live TV](../../original/jellyfin/src/Jellyfin.LiveTv), [chapter images](../../original/jellyfin/Emby.Server.Implementations/Chapters), [trickplay](../../original/jellyfin/Jellyfin.Server.Implementations/Trickplay) and [segments](../../original/jellyfin/Jellyfin.Server.Implementations/MediaSegments). Rust [negotiation and file routes](../../server/src/api.rs), [file serving](../../server/src/files.rs), [HLS](../../server/src/api/hls.rs), [remux/transcode](../../server/src/remux.rs), [packet index](../../server/src/remux/index.rs), [growing sources](../../server/src/remux/live.rs), and [media server spec](../../specs/media-server.md#hls-playback).

| ID | Feature / backend system | Stock | Rust | Present behavior and remaining work |
| --- | --- | --- | --- | --- |
| S62 | PlaybackInfo negotiation and per-device profiles | I | P | Selects direct/remux/transcode, source version, tracks and bandwidth. Native video handoffs can progress from one offer to the next without another play count. Add remaining profile types, fields and clients. |
| S63 | Static video Direct Play, ranges and HEAD | I | I | Auth-scoped static media, byte ranges and container matching. See [smoke QA](../server/smoke.py). |
| S64 | Native/direct and universal audio endpoints, normalization and instant mix | I | N | Add audio playback/HLS, normalization, instant-mix and audio device profile handling. Audio tracks within video are already supported. |
| S65 | Dynamic HLS playlists, segments, init, seek, cancellation and remux | I | P | Video stream copy, TS/fMP4 plans, indexed keyframes, segment generation and seek. Add remaining HLS URLs, general playlist/container variants and capabilities. See [remux QA](../server/remux.py) and [HLS TS QA](../server/hls_ts.py). |
| S66 | Adaptive HLS and bitrate selection | I | P | Bundled Web adaptive rungs and native Auto, Original and fixed bitrate limits. Add wider HLS adaptation, policy settings and format coverage. See [adaptive QA](../server/adaptive_quality.py) and [native quality](../server/native_quality.py). |
| S67 | Software video encode and resolution/FPS controls | I | P | H.264, opt-in AV1, controlled scaling and supported color/cadence paths. Other codecs, settings and input matrices are missing. See [transcode matrix](../server/transcode_matrix.py). |
| S68 | Audio copy, AAC conversion and multichannel/downmix | I | P | Supported audio copy/AAC plans and E-AC-3/TrueHD cases; remaining codecs, surround mappings and quality controls are unverified or absent. See [audio QA](../server/audio_conversion.py). |
| S69 | Hardware decode/encode and tone mapping | I | P | Linux VA-API render-node path and runtime probes with software fallback. Add broader QSV, NVIDIA, AMF, VideoToolbox and other upstream hardware paths. |
| S70 | HDR, Dolby Vision, high frame rate and deinterlace | I | P | Tested scenario definitions cover Main10, HDR10, HLG, Dolby Vision, VP9/AV1, cadence and broadcast MPEG-2/AVC. Remaining source/output combinations need individual compatibility evidence. See [media replay catalog](../../specs/media-server.md#high-frame-rate-software-playback-replay). |
| S71 | Per-playback FFmpeg workers, cache and diagnostics | I | P | Offers, cancellation, limits, segment/index reuse and recent failures. Add broader upstream admin controls and shared encoding/output behavior across viewers. |
| S72 | External text, embedded subtitles and font delivery | I | P | SRT and supported text formats, ASS, PGS/ASS burn-in and font attachments. Add full conversion, slicing, subtitle HLS and fallbacks. See [subtitle QA](../server/subtitle_selection.py), [ASS QA](../server/styled_ass.py) and [PGS QA](../server/pgs.py). |
| S73 | Subtitle provider search/download, upload, edit and removal | I | N | Indexes sidecars from disk. Add manual management and owned mutation APIs. |
| S74 | Chapter timeline and chapter artwork | I | P | Real timestamps and chapter labels from FFprobe; add chapter image extraction and serving. See [chapters QA](../server/chapters.py). |
| S75 | Trickplay tiles and scrub thumbnail manifests | I | N | Add generation, persistence and manifest/tile API. |
| S76 | Media segments (intro, outro, recap, preview, commercial) | I | N | Add provider, storage, extraction/task and segment API. |
| S77 | Lyrics fetch, search and timed lyrics | I | N | Add local/remote lyrics provider, time data and management endpoints. |
| S78 | File download and playlist export | I | N | Add `/Items/{id}/Download` and appropriate authorization. Static video streaming is available separately. |
| S79 | Live TV tuners and channel lineup | I | N | Add HDHomeRun/M3U tuner management, lineups, mapping and tuner allocation. |
| S80 | EPG sources, programs, guide, search and recommendations | I | N | Add XMLTV and Schedules Direct integration, refresh, mapping, program query and guide data. |
| S81 | DVR, recordings, timers and series rules | I | N | Add scheduling, recording storage/retention, padding, series recording, conflict handling and status events. |
| S82 | Live stream opening/closing and in-progress playback | I | P | Growing local TS and local TCP test feed remux exist. Upstream tuner streams, session open/close and DVR integration are missing. See [growing TS QA](../server/growing_ts.py) and [TCP feed QA](../server/live_tcp.py). |
| S83 | Internet channels and channel plugin catalog | I | N | Add integration and channel media source/provider lifecycle. `/Channels` always returns empty. |
| S84 | Multi-user streaming isolation and library-change invalidation | I | I | Offers bound to source, account, parental scope limited to supported ACL, session and encoding permissions. Relevant playback work is revoked on access/source change. See [access QA](../server/library_access.py). |
