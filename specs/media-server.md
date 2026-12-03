# Headless media server

The Rust server implements the Jellyfin 12.4 API used to sign in, browse movies and shows, direct-play a video, and resume it on another client. `jellyfin-server` builds independently of the native client and its player dependencies. `jellyfin-protocol` carries the shared playback report and 100 ns tick units.

For the Linux amd64 container, see the [Docker and Traefik runbook](../server/README.md).

## Run locally

Install FFmpeg with `ffprobe`, the native AAC encoder, and libx264 on the server. `ffprobe` indexes media and `ffmpeg` provides HLS packaging and conversion. The server checks for each software encoder before offering its conversion. Use an empty data directory to create a new instance and separate directories containing movies and shows.

```sh
cargo build --locked -p jellyfin-server
read -rs -p 'Jellyfin password: ' JELLYFIN_LOCAL_PASSWORD
printf '\n'
printf '%s\n' "$JELLYFIN_LOCAL_PASSWORD" | target/debug/jellyfin-server add-user --data /path/to/server-data viewer
unset JELLYFIN_LOCAL_PASSWORD
target/debug/jellyfin-server serve --data /path/to/server-data --movies /path/to/movies \
  --shows /path/to/shows --web /path/to/built/jellyfin-web
```

Open `http://127.0.0.1:8096/web/` or enter `http://127.0.0.1:8096` in the native client. Use `--movies` and `--shows` for startup roots, or add named libraries in the Web dashboard. Supply a built, unmodified Jellyfin Web distribution with `index.html` at its root. The server reports API compatibility version 12.4.0. HTTP binds to loopback by default. Both commands accept `JELLYFIN_RS_DATA_DIR` in place of `--data`. For `serve`, `JELLYFIN_RS_WEB_DIR` and `JELLYFIN_RS_TRANSCODE_DIR` can supply their matching paths. Explicit flags win. With no Web path from either source, the server runs API-only.

On Linux, `serve --vaapi-device /dev/dri/renderD128` enables hardware H.264 encoding for eligible on-demand VOD. Grant the server process access to the render node. FFmpeg must provide `libx264`, `h264_vaapi` and `scale_vaapi`. Startup checks that the configured device can scale and encode and reports an error if initialization fails. `vainfo` supplies the supported decoder profiles. The server uses device decode and scaling for eligible H.264, HEVC, AV1 and VP9 sources. When the source or filters require CPU frames, the server decodes and filters in software and can upload the result for hardware encode. Partially tagged and other unverified 8-bit colors use the software pipeline to retain their signaling. AAC encoding and muxing run on the CPU. For HDR10 PQ, HLG or Dolby Vision Profile 5 to SDR, put a compatible Jellyfin FFmpeg build providing `tonemapx` on the server's PATH. Profile 5 also requires its `apply_dovi` option. [Jellyfin FFmpeg features](https://github.com/jellyfin/jellyfin-ffmpeg/wiki/Features/cac3ed1487de2868e4de054a7eb2590fe71b7691)

## Behavior

- The Movies view indexes regular MP4, M4V, MKV, WebM, MOV, FLV, and AVI files recursively on startup, along with single-program MPEG-TS files named `.ts` or `.m2ts`. FFprobe supplies duration and stream metadata. Local movie NFOs can provide title, year, and overview. The index recognizes local poster and backdrop artwork. Same-path movies keep their IDs across restarts with the same data directory and library root.
- Each direct subdirectory of the Shows root is a series. Episodes can be inside season directories or directly under the series. Use a numbered filename such as `S01E02` or `1x02`, or give the season and episode numbers in an adjacent NFO. `tvshow.nfo` and `season.nfo` provide series and season metadata. Seasons order by number and contain episodes ordered by number. The series directory, season number, and episode file path give stable item IDs across restarts. Each episode currently has one indexed source.
- Passwords and access tokens are stored as hashes in SQLite. Catalogue, artwork, and video requests require authentication. User-scoped media and watch requests use the authenticated account. Progress and display preferences follow the account. Logout revokes the calling token.
- Playback negotiation matches the supplied direct-play container and codecs and the streaming bitrate limit. Supported clients get the original file through authenticated GET, HEAD, and HTTP byte ranges. Each movie or episode has one source.
- The authenticated `/System/Endpoint` route reports forwarded requests as remote when the proxy sends `X-Forwarded-For` or `Forwarded`. Stock Web can then use its measured bandwidth for Auto quality. Direct private-network clients retain the LAN classification. These headers affect playback hints only.
- Playback reports persist date and position per account and video. The resume window uses Jellyfin's defaults of 5% through just under 90% on videos at least five minutes long. Positions near the end mark the video played, as do qualifying reports for shorter videos. An explicit stop closes its playback session so late progress from that session cannot overwrite the stop. When Web changes Quality it retires the old HLS encoding and starts reporting an initialized offer under a new playback ID. The same authenticated session can transfer progress to that offer after retiring the prior encoding, with the same play count.
- Continue Watching combines unfinished movies and episodes for the signed-in account. A series' Next Up follows the regular season and episode order. An unfinished next episode stays in Continue Watching and appears in a series-specific Next Up request. The Home Next Up query excludes that episode and waits for its completion before showing the successor. Home offers a first-episode suggestion before the viewer starts a show, then limits the rail to shows with playback history. Previously watched episodes advance the sequence even if an earlier episode was skipped. Specials, alternate orderings, and the optional rewatch queue are outside this Next Up slice.

### Home episode images

Bundled Jellyfin Web and the native client default to episode artwork for individual episodes on Home. When an episode has no artwork, the card uses the show's thumbnail, backdrop or poster in that order. The account's explicit Display opt-out selects show artwork and shows a placeholder when the show has none. Recently Added keeps its series grouping and movie cards retain their own artwork. Image requests use the item ID that owns the requested image.

The bundled Docker Web build applies the Home card change to the pinned 12.4 assets and gives the changed bundles new URLs. The existing Display Preferences key carries the account's selection. An unset key gets the episode-art default on read. Run `uv run --offline --script qa/server/home_episode_images.py` after building the server to replay the bundled assets in Chromium with synthetic artwork and an actual opt-out saved through Display settings.

### Startup and readiness

The server loads the last committed catalogue from the data directory, validates local configuration and runs bounded FFmpeg capability checks before listening. The database read performs no media probes. HTTP, stock Web, sign-in and administrator routes run while the server reconciles the folders in the background. A fresh database or a missing catalogue record starts with the configured library views and any records that can be restored. Item IDs and account watch state are independent of catalogue checkpoints.

Use unauthenticated `GET` or `POST /System/Ping` for the stock plain-text application name. `GET /health` returns HTTP 200 with `Healthy` when the process can query its initialized SQLite database, or 503 with `Unhealthy`. `GET /health/ready` returns JSON with `Status` and `Indexing`. It returns 200 with `Ready` once the database is usable and has an enabled account, including while a catalogue scan is active. It returns 503 with `SetupRequired` if there are no enabled accounts, `Unavailable` if the database probe fails, or `Stopping` during shutdown while requests are still served. `Indexing` reports activity of the main library scan task. Check the scheduled task for its outcome and per-library progress, especially if media or FFprobe is unavailable.

SQLite schema 7 adds versioned catalogue rows for configured roots and their movies, series, seasons and episodes. Rows include browse metadata, stream descriptors, artwork and external subtitle references. An unchanged Unix source reuses its stored descriptors across restarts. A malformed record is skipped and can be rebuilt. No live source sessions, transcoding offers or SyncPlay rooms are restored. A completed pass commits removals and reconciled metadata atomically. A verified new movie or episode is checkpointed as it appears, and an explicit item refresh checkpoints its result. Interrupted passes retain their already committed additions.

The saved root identity protects against an inaccessible mount or an empty substitute directory. A known unavailable root retains its last browse results, while access to local media and artwork requires that the root still has its saved identity. PlaybackInfo and media requests also check the current source version, so a replaced or missing movie can appear in a warm list until reconciliation without serving the wrong media. When the original root returns, retry the scan. A deliberate managed root replacement can be registered by removing and re-adding it in the dashboard. Removing a managed library purges its catalogue records in the same transaction as its registration. Fresh configuration with an unknown invalid root still fails.

The startup scan uses the **Scan Media Library** scheduled task and the same ownership and cancellation rules as a manual scan. Successful initial indexing preserves the last recorded task result. A cancelled, aborted or failed startup scan records its outcome. FFprobe startup failure keeps the HTTP service and library views available, with a Failed task that can be retried after fixing FFprobe. Startup TMDB reads the local cache only. An explicitly configured loopback live feed is probed in the background and a manual scan can retry an unavailable feed.

During startup, **Manage library** can save provider options for an unchanged folder list. An effective provider change cancels the cache-only pass and keeps published entries and watch state. A save by itself makes no online scan request. An online pass already requested runs once with the latest options. If none is queued, use **Scan Media Library → Start** or the library's **Scan library** action. A no-op provider save leaves startup running. The scheduled task's **Stop** control can still cancel it directly. Actual folder changes and provider saves during online work continue to use the existing scan gate.

Administrators can add daily, weekly, or interval triggers in **Dashboard → Scheduled Tasks → Scan Media Library**. New servers have no recurring scan trigger. The schedule is saved in the data volume. Calendar times use the server's local time zone. Interval timers begin when the server is idle or a trigger is saved, and reset after a scan finishes. A timer uses the same single scan owner as Start. Busy time and downtime do not create a queue of missed timer runs. Removing all triggers disables recurring scans. Startup reconciliation still runs. A per-trigger run time limit is unsupported.

Run `uv run --offline --script qa/server/scan_schedule.py --evidence .private/server-qa/scan-schedule` for the stock Web daily trigger, restart, and a shorter interval exercised over HTTP. Use `--pinned` for the reference Web trigger save. The Rust replay indexes a different new movie in each of two runs, denies a viewer's trigger update, and observes that scans stop recurring once the schedule is cleared.

Run `uv run --offline --script qa/server/startup_provider_settings.py` with a built server and the pinned Web image available. The stock Web replay holds a warm startup FFprobe, saves changed and unchanged provider settings, exercises scheduled Start and Stop, and checks that one queued pass reads the new options. It verifies retained resume state and reaped probes.

Container logs report when the listener is ready and when the scan starts or finishes. Each library reports media files checked and prepared, elapsed time, and a progress line every ten seconds while waiting on an asynchronous probe. Default scan diagnostics use library names and item IDs. Known media probe failures also report a redacted reason such as invalid media, denied access, or a probe timeout. `JELLYFIN_RS_LOG=debug` includes diagnostic file paths and tool details. [Compose logging](../server/README.md#startup-and-logs)

### Browser first-run setup

For a new data directory, start `serve` with stock Web 12.4 and enable browser setup explicitly.

```sh
target/debug/jellyfin-server serve --data /path/to/server-data --web /path/to/built/jellyfin-web \
  --setup --setup-media-root /path/to/media
```

In a browser on the operator's trusted connection, open `http://127.0.0.1:8096/setup#CAPABILITY` using the value in `setup-capability` in the private data directory. Keep this value private. The server writes the file with owner-only permissions. The entry page exchanges the fragment once for a same-origin, HTTP-only setup cookie, then opens the stock wizard. The capability and the resulting session each expire after 30 minutes. The file is removed when claimed and a fresh process invalidates prior capabilities and cookies. Requests without the setup cookie continue to see normal server discovery and sign-in.

Create the first administrator with a password. The account is saved at the User step and subsequent submissions cannot replace it. Add Movies or Shows libraries using a folder inside the configured scope. The supplied absolute setup root is canonicalized and must be separate from server data, Web assets, and transcodes. When `--setup-media-root` is omitted, the filesystem picker is limited to the exact roots already supplied with `--movies` and `--shows`. Configure an explicit scope when there are no CLI roots. The existing authenticated dashboard handles further library edits and account management.

Finish retires setup, starts indexing the libraries, and returns Web to normal sign-in. If the process restarts after the User step, sign in with the created administrator and finish configuring libraries in the dashboard. Servers with existing accounts and headless `add-user --admin` installations use ordinary sign-in. The wizard exposes the supported English (US) setup defaults. Durable server naming, metadata defaults, and remote access are controlled by the service's CLI, library settings and deployment. Use `--name` for the durable server name.

Run `uv run --offline --script qa/server/browser_setup.py` with the built server, Chromium, FFmpeg and pinned Web image to replay setup through playback with synthetic media. The replay also checks an actively held index, atomic first-user creation, path restrictions, retired credentials, and standalone CLI setup.

### API keys

On a Unix server, sign in as an administrator and open **Dashboard → API Keys**. **New API Key** creates a key with an app label. Refreshing the list displays existing keys, and **Revoke** immediately invalidates the selected key. Labels accept up to 64 UTF-16 code units. The management routes also accept administrator user sessions over HTTP. Their responses use `Cache-Control: no-store`.

Send a service key using `Authorization: MediaBrowser Token="<key>"` or the `X-Emby-Token` header. Service keys support these maintenance operations.

| Method and path | Operation |
| --- | --- |
| `GET /System/Info` | Read server identity. |
| `POST /Library/Refresh` | Queue a library scan. |
| `GET /ScheduledTasks` | Read the supported library scan task and its status. |
| `GET /ScheduledTasks/{taskId}` | Read the task by ID. |

Use a signed-in user session for other endpoints. This includes key management, task trigger edits, browsing, playback, devices and SyncPlay. Service keys have no user identity and cannot authenticate from a query string.

The stock dashboard displays the full key and sends it in the path when revoking it. Rust keeps recoverable keys under `api-keys/` in the service data directory with owner-only directory and SQLite file permissions. Redact the key segment of `DELETE /Auth/Keys/{key}` in reverse-proxy access logs. Keys survive ordinary restarts and stay outside managed backup archives. Issue fresh service keys after a managed restore.

Run `uv run --offline --script qa/server/api_keys.py` with a built Rust server, Chromium and the pinned Jellyfin image. The replay exercises the dashboard, a key-driven scan, account-route denial, private storage, revocation after restart and a fresh restore.

### Managed backups and restore

An administrator can open **Dashboard → Backups → Create Backup** in stock Web. Leave **Metadata**, **Subtitles** and **Trickplay** clear. The default workflow creates a backup of the running Rust server, lists it, and shows its creation date, server version and archive path. The stock restore button starts upstream's in-place restart workflow, which Rust leaves unavailable. Use the offline CLI below to recover into a fresh directory. [Pinned backup API](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/BackupController.cs)

Rust serves `GET /Backup`, `POST /Backup/Create`, `GET /Backup/Manifest?path=…` and its own `GET /Backup/Download?path=…` to administrators. The path can be the listed server path or its filename. Download streams an attachment. Stock Web has no download button. `Create` accepts the default database selection and returns HTTP 400 for optional sections or `Database=false`. Only one creation can run at a time. Archives are kept in `backups/` under the data directory. Retention is manual and there is no delete action, scheduled backup, or background job API.

The Rust `.tar.gz` format contains a versioned manifest, an online SQLite snapshot, and the uploaded Primary and Backdrop images and managed subtitles referenced by that snapshot. Capture shares the catalogue's managed file publication lock. Compression runs after capture, and listing sees the archive only after publication. SQLite carries the server and account IDs, password hashes, device and token records, saved watch positions and favorites, library permissions, folders and settings, scan schedules, and catalogue checkpoints. Restore clears bearer tokens and unfinished playback sessions from the recovered database. Reissue [service API keys](#api-keys) after recovery. Treat the archive as private service state.

Stop any existing service before switching its data path. Run the restore separately with an existing parent and a destination that does not exist. It checks the archive format, gzip integrity, permitted entries, supported SQLite schema and integrity, and references to uploaded artwork and managed subtitles before publishing the complete directory. On startup Rust resolves uploads inside the current data directory, including when a container serves the recovered directory at a different mount path. Earlier archives with artwork and no managed subtitles use the same format and remain restorable. The atomic restore command is available on Linux and macOS. Use a Rust build that supports the archive's file types and schema. Upstream Jellyfin archives use a separate format.

```sh
jellyfin-server restore --archive /srv/exports/jellyfin-rust-backup-ID.tar.gz --data /srv/jellyfin/recovered
jellyfin-server serve --data /srv/jellyfin/recovered --movies /srv/media/Movies --web /path/to/jellyfin-web
```

Restore media and media sidecars separately at the original canonical paths using the original filesystem roots. The catalogue keeps each root's saved filesystem identity. A different directory or mount at the same path still triggers the unavailable-root guard. Rebinding moved roots is outside this restore workflow. Reapply the service's CLI roots, listening address, server name, Web and transcode locations, hardware and live-feed flags, environment, and provider credential files separately. Provider artwork and response caches, backoff files, prior backup archives, and transcode scratch are outside the archive. Published provider metadata and selected provider IDs are in SQLite. The rebuilt server requires clients to sign in again. Schema-9 archives are verified against their manifest and migrated in staging before the destination is published. Current archives also include list records, their collaborators, and playlist occurrence IDs in SQLite.

With a built server and FFmpeg, run `uv run --offline --script qa/server/backups.py`. Add `--web` with the pinned Web image and Chromium available to exercise the stock Backups page. The replay restores into a fresh directory and verifies account and catalogue identity, library settings and permissions, favorites, resume position, poster bytes, expired tokens, and rejects invalid archives and destinations.

### Import stock Jellyfin watch state

`jellyfin-server import-stock` reads a standalone SQLite snapshot from the pinned stock Jellyfin **12.4.0** server. It checks the migration marker `20261002210711_MakeOwnerIdIndexesPartial` and SQLite integrity. Use the SQLite provider's `jellyfin.db`, typically `data/jellyfin.db` under the stock data mount. Only the source's registered Movies and Shows folders and watch data for movie and episode files are supported. [Pinned SQLite schema](https://github.com/jellyfin/jellyfin/blob/v12.4/src/Jellyfin.Database/Jellyfin.Database.Providers.Sqlite/Migrations/JellyfinDbModelSnapshot.cs)

Prepare a separate Rust instance with its own data directory, the destination Movies and Shows libraries, and local accounts for the selected users. Mount the media at the destination paths and complete a scan so the files have real Rust catalogue IDs. For a populated Rust target, make a [managed backup](#managed-backups-and-restore) before stopping it. Recover that backup into a fresh directory to roll back an import.

Stop stock when you are ready to freeze its watch history. Use SQLite's backup command to obtain a consistent, private copy. Keep the copy and mapping outside both public Web directories. They contain account or viewing information. The importer opens the copy read-only and requires it to be standalone, without `-wal`, `-shm`, or `-journal` files.

```sh
umask 077
sqlite3 -readonly /path/to/stock/data/jellyfin.db ".backup '/private/stock-12.4.sqlite'"
```

Save a mapping with the exact server-visible paths and account names. Paths are absolute POSIX paths. A stock path inside a container can map to a different Rust mount path. Root mappings must be unique and non-overlapping, with the same library type on both ends. Each account can be mapped once.

```json
{
  "roots": [
    {"stock": "/media/Movies", "rust": "/srv/films"},
    {"stock": "/media/Shows", "rust": "/srv/series"}
  ],
  "users": [{"stock": "Old Viewer", "rust": "Local Viewer"}]
}
```

Stop Rust cleanly before preview and apply. Pass the same `--movies` and `--shows` paths used by `serve` for any CLI-configured roots being imported. Dashboard-created libraries are read from the target database. For example, the commands below use a CLI Movies root and a dashboard-created Shows library.

```sh
jellyfin-server import-stock --source /private/stock-12.4.sqlite --mapping /private/import.json \
  --data /srv/jellyfin-rust --movies /srv/films
jellyfin-server import-stock --source /private/stock-12.4.sqlite --mapping /private/import.json \
  --data /srv/jellyfin-rust --movies /srv/films --apply
```

The default preview performs no writes or schema initialization. Its JSON lists the mapped library and account IDs, how many rows would be inserted, existing matches, and per-user skip counts with stock IDs and paths. Apply takes the offline lock, recomputes the plan, and inserts new watch rows in one SQLite transaction. The current Rust `serve` holds that lock while running. Stop older builds and any external database writers before using the importer. Restart the target with the same configuration after checking the result.

Matching uses the exact relative media pathname below each mapped root. Rust verifies the registered root identity, the indexed file version, matching stock file size where recorded, and the target account's library access. The report flags missing, inaccessible, stale, or unindexed paths, conflicting aliases and duplicate paths, versioned or multipart media, unsupported items, and resume offsets outside the matching runtime. Identical stock alias rows collapse to one record. Valid watched flags, play counts, resume ticks, favorites, and last played dates are copied without inventing missing dates. Empty stock rows are skipped. An existing Rust watch row wins as a whole, including an explicit clear. This lets a retry fill newly matched rows while preserving newer Rust changes.

The first import covers file-level Movies and Episodes. Series and season favorites, other media types, version-group reconciliation, library creation and settings, accounts, credentials, tokens, and other user settings remain separate. Run `uv run --offline --script qa/server/stock_import.py` with the pinned container image, a built Rust server and FFmpeg. The replay seeds two stock accounts, checks the offline lock and read-only preview, and verifies recovery and a retry through the Rust HTTP API.

### Named libraries

An administrator can use **Dashboard → Libraries → Add Media Library** and choose **Movies** or **Shows**, enter a display name and select one separate local folder. For example, a library named Anime with content type Shows indexes series and episodes using the same rules as Shows. Each named library has its own stable ID and can be assigned independently on a user's Access tab. Dashboard-created libraries are stored in the server database and loaded at startup alongside any `--movies` and `--shows` roots.

**Scan All Libraries** discovers added or removed media in every configured root. Adding a distinct library registers it immediately. If Web requests indexing while a scan is running, the current pass finishes and one follow-up indexes the new root. Requests with `refreshLibrary=false` register the root for a later scan. Use the library card's **Remove** action and confirm **Delete** to unregister a dashboard-created library. Removal uses the scan and item refresh gate and returns a conflict while that gate is busy. The server removes the catalogue subtree and HLS offers. Files stay on disk, and other libraries keep their IDs and saved watch state. The serve arguments still register the initial Movies and Shows libraries.

Use **Manage library → Folders** to add or remove directories on an existing Movies or Shows library. The server persists the folder list and keeps the library, remaining items, permissions and user history intact. Each folder has a separate scan boundary. An unavailable folder retains its known entries, while an explicitly removed folder loses its visible entries and active offers. Existing folder edits require the scan and refresh gate to be idle. At least one path is required. Run `uv run --offline --script qa/server/library_locations.py --evidence .private/server-qa/library-locations` for the real stock Web add, playback and remove flow across restart.

To scan one Movies or Shows library, open its card's **⋯ → Scan library** and submit **Scan for new and updated files**. Stock Web posts `/Items/{libraryId}/Refresh` with `Recursive=true` and both refresh modes set to `Default`. An administrator receives HTTP 204 when the scan is accepted. The selected root reconciles additions, changes and removals using the same descriptor cache, local metadata, notifications and durable catalogue writes as a full scan. TMDB lookups follow the usual cache expiry. The non-destructive **Search for missing metadata** mode requests fresh provider results for the selected library. Destructive replacement remains unsupported. [Pinned refresh route](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/ItemRefreshController.cs) · [Pinned collection-folder refresh](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Providers/Manager/ProviderManager.cs#L1128-L1148)

The library-card action leaves **Scan Media Library** task state and history intact, as observed on pinned Jellyfin 12.4. Rust serializes scoped library scans and full scans through the existing scan gate. A scoped scan waits for active item refreshes and other scans. Repeated requests for the same library and mode share a pending pass. A request received after that pass starts can queue a follow-up. Shutdown cancels the active and waiting work. Reopen the library or season to see the resulting items.

Run `uv run --offline --script qa/server/named_libraries.py --evidence .private/server-qa/named-libraries` with Chromium and the pinned Web distribution available. It exercises Add, Scan All Libraries, playback as a restricted viewer, restart, and Remove with a synthetic Anime library beside the startup roots.

Add `--during-scan` and use a fresh evidence directory to hold a Movies probe while adding Shows in Web. The replay checks the original scan completes, one automatic follow-up indexes Shows, and a restart preserves both libraries and watch data.

### Real-time library monitoring

Use **Dashboard → Libraries → Manage library → Enable real time monitoring** to watch local folders for a Movies or Shows library. New libraries created in stock Web have the checkbox selected by default. Existing dashboard-created libraries and API additions that omit `EnableRealtimeMonitor` start with monitoring off. After upgrading, enable it on each existing dashboard-created library you want to watch. Rust enables monitoring by default for the `--movies` and `--shows` roots. The saved setting overrides that default and takes effect when the editor saves it. Partial API updates that omit the field preserve the saved setting.

Additions, removals, renames, replacement media and supported sidecar changes trigger reconciliation of the affected library after 60 seconds without relevant changes. Events across that library's configured folders share the quiet window. Folder edits update which paths are watched. A watcher pass waits for the existing scan and refresh gate and leaves the **Scan Media Library** task state and history untouched. It uses the automatic metadata provider policy described below. Browse results, progress logs, cached probes and library change notifications follow the same rules as a library-card scan. Shutdown cancels pending and active watcher work.

Manual, startup and scheduled scans still reconcile the configured folders. Configure a recurring scan for mounts that cannot be watched or do not reliably deliver events. A watcher registration failure is logged, and the root stays configured for scans. Re-enable monitoring or restart after the filesystem becomes available to retry registration. [Pinned watcher](https://github.com/jellyfin/jellyfin/blob/v12.4/Emby.Server.Implementations/IO/LibraryMonitor.cs) · [Pinned quiet-window default](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Model/Configuration/ServerConfiguration.cs#L172)

Run `cargo test --locked -p jellyfin-server catalog::monitor` with FFmpeg and FFprobe on PATH. The Linux replay uses native filesystem events and the authenticated HTTP routes with a shorter quiet window. It covers continued writes, add, replace, rename, remove, watch settings, folder changes, task overlap, schedule fallback, and shutdown.

### Library alphabet and sort order

Stock Web sends an exact `NameStartsWith` for a letter and `NameLessThan=A` for `#`. Filtering uses the sortable title. Rust's default sort keys apply the English article, punctuation and numeric rules and fold combining marks. Its scope covers the default library configuration. Local NFO `sorttitle`, release date, community/critic rating and parental rating fields supplement browse data. TMDB supplies release dates and community ratings when available. Parental ranking uses the recognized US ratings.

The item query keeps the order of repeated or comma-separated `SortBy` fields. Community Rating in stock Web sends `CommunityRating` followed by `SortName`. Rust orders items before pagination and keeps ties deterministic using the item ID. Random uses a session-specific shuffle so consecutive pages agree. Per-viewer date played and play count use the signed-in account's history.

Run `uv run --offline --script qa/server/library_browse.py --evidence .private/server-qa/library-browse` and repeat with `--pinned`. The Chromium replay clicks B, `#` and Community Rating and checks the visible movie cards. The HTTP checks cover multi-letter prefix, full release date ordering within one year, and paginated Rust rating and shuffle results. [Pinned sort-name rules](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/Entities/BaseItem.cs#L937-L1024)

### Video search and library filters

`GET /Search/Hints` requires a signed-in account and a nonempty `SearchTerm`. It searches visible movies, shows and episodes by normalized display and sort titles. It supports parent scope, included/excluded types, media type and `IncludeMedia`. The stock `IsSeries` flag describes programs, so use `IncludeItemTypes=Series` to select show folders. Exact titles precede title prefixes, word prefixes and substrings, with item ID breaking ties. `TotalRecordCount` counts all matching authorized items before applying `StartIndex` and `Limit`. Rust bounds a hint page to 100. People, genres, studios, artists and program flags are outside the hint subset. The native result page still uses `/Items` and supports paging with or without hints. [Pinned SearchController](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/SearchController.cs)

For movie and show browse, use genre IDs from `/Items/Filters2`, years from `/Items/Filters` and the `Value` from each `Name`/`Value` language pair in `/Items/Filters2`. `/Items` accepts `GenreIds`, `Years`, `AudioLanguages` and `SubtitleLanguages` together. Selections within a facet are OR conditions. Different facets combine with AND, including watched, favorite and alphabet filters. Sorting and the resulting count apply before paging. Rust accepts known language aliases and represents untagged tracks with `und`. Named studio, music genre, tag and parental rating facets remain open. [Pinned FilterController](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/FilterController.cs)

The selected library and signed-in account scope facet choices and results. Movies use streams from the movie and its available versions. Show and season language filters use their episodes. A show can match audio on one episode and subtitles on another. An episode matches only streams for that episode. Indexed sidecars and managed external subtitles both contribute choices. Adding or removing an upload leaves the other track indices in place.

Run `uv run --offline --script qa/server/search_facets.py` after building the server. Repeat with `--pinned` to compare the same synthetic catalog with stock Jellyfin 12.4. Add `--desktop target/debug/jellyfin-rs` for the Linux native replay with a `flow-qa` build.

### Playlists and collections

Use **Add to playlist** or **Add to collection** on a movie, show or episode in stock Web or the native clients. Playlists also accept seasons. Adding a show or season to a playlist inserts its accessible episodes in season and episode order. Collections keep the selected show or season as one member. The server stores the list and its ordered entries in SQLite. The media roots may stay read-only. Deleting a list removes its record, members and shares from the database. It leaves the media files and their catalogue records intact.

Rust shows the **Playlists** and **Collections** views when the signed-in account can see a record. Library tabs include lists with at least one accessible member belonging to that library. Each list's visible count and members are computed using the viewer's current library grants. A share grants access to playlist metadata and the allowed portion of its membership. It grants no new library or playback access. The server retains references to currently missing media so an indexed item with the same ID can reappear.

Any signed-in viewer can create a private or public playlist. The owner can rename, change visibility, edit membership, reorder and delete. A shared editor can rename, change visibility, edit membership and reorder. Shared viewers and other viewers of a public playlist can browse and play the media their account can access. An administrator can delete a visible playlist. Rust restricts collaborator changes to the owner in both the per-user and bulk `Users` routes. The pinned server also permits some editor share changes. Native owners on Rust invite by exact active username through `POST /Playlists/{id}/Share`. The administrator's `/Users` route remains restricted. The native stock workflow uses the stock account picker and owner update to invite a user without making a private playlist public. The pinned Web editor exposes rename and visibility. Collaborator management also works through the playlist share API. [Pinned playlist controller](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/PlaylistsController.cs)

Playlist entries return a stable `PlaylistItemId` per occurrence. Rust keeps separate IDs for repeated copies of the same video. Move and remove address the occurrence ID. Moves take a zero-based position in the caller's visible order. Native Rust sends the last visible order as a precondition. A changed order, membership or library grant that changes the visible rows returns 409 and prompts a refresh. Legacy stock Web moves the named occurrence in the current visible order. Repeating a remove is safe. Each accepted playlist append adds the requested occurrences, including repeats. Collection membership deduplicates by media ID.

Collection mutations require an administrator or the separate `EnableCollectionManagement` permission, managed under the user's dashboard profile. Rust accepts collection title and metadata-lock updates through `POST /Items/{id}`. It also supports member removal and record deletion. Automatic provider collections, nested lists, media-file playlists, additional metadata editing and non-video list content remain outside this slice. [Pinned collection controller](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/CollectionController.cs)

Run `uv run --offline --script qa/server/playlists_collections.py` after building the server. Add `--predecessor /path/to/schema-9/jellyfin-server` to capture and restore an archive from the preceding build. Add `--desktop target/debug/jellyfin-rs` for a `flow-qa` Linux build, or `--web /path/to/chromium` for the pinned Web replay. The optional `--pinned` mode runs the requested client replay against stock Server 12.4.

### Online metadata

Set `JELLYFIN_RS_TMDB_TOKEN_FILE` to a readable file containing a TMDB API Read Access Token, or supply `JELLYFIN_RS_TMDB_TOKEN` in the service environment. The file takes precedence. With neither set, indexing uses local metadata. [TMDB application authentication](https://developer.themoviedb.org/docs/authentication-application) · [Docker setup and credits](../server/README.md#online-metadata)

**Dashboard → Libraries → Scan All Libraries** fetches English-language titles, overviews, posters and backdrops for Movies and series in any Shows-type library, including Anime. It also fetches season information and episode titles, summaries and stills for numbered episodes. A season response is reused for its episodes by their indexed episode numbers. Populated local NFO fields and local artwork take precedence. Media paths, item IDs, descriptors and watch history stay independent of provider metadata. [Movie search](https://developer.themoviedb.org/reference/search-movie) · [TV search](https://developer.themoviedb.org/reference/search-tv) · [Season details](https://developer.themoviedb.org/reference/tv-season-details)

Movie lookups follow the Jellyfin 12.4 resolver's common year and release-tag rules. A loose file uses its stem. A single-video subfolder tries the parsed folder title first and can fall back to a distinct file title after an unmatched or ambiguous result. Both attempts use the same year evidence. The NFO year takes precedence, followed by the file and then the dedicated folder. That year and the parsed filename title are available in the catalogue even with no provider match. Actual media paths retain their original names. [Pinned video resolver](https://github.com/jellyfin/jellyfin/blob/v12.4/Emby.Naming/Video/VideoResolver.cs) · [Pinned naming options](https://github.com/jellyfin/jellyfin/blob/v12.4/Emby.Naming/Common/NamingOptions.cs) · [Pinned movie lookup](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/Entities/Movies/Movie.cs)

Movie searches separate punctuation-delimited terms even in mixed names. For example, `Harbor.Signal - After_the Gale II (2018) [2160p WEB-DL x265]` searches for `Harbor Signal After the Gale II` with year `2018`. Query cleanup preserves accented letters, normalizes equivalent Unicode spellings, and keeps the interpunct. TMDB series searches use Jellyfin’s release-title and year cleanup on the folder name. A majority of already indexed, explicitly numbered episode filenames can corroborate a series year or supply an alternate query when the folder title has no result. An explicit country suffix such as `(US)` or `(UK)` qualifies the matching result by origin country. Candidate ranking compares original and translated names with punctuation folded. Exact normalized names outrank whole-word prefixes. An exact year wins against a neighboring year of the same title rank. Prefix matches require a multi-word title and exact year. When equally ranked series results could be different adaptations, a bounded lookup may select the one whose provider season lengths cover the already indexed local episodes, if the other candidates explicitly lack that coverage. Otherwise the result follows provider order, with a diagnostic available for that choice. If the first search page has no eligible result, the server checks up to three pages and tests a bounded set of published alternative titles. An unrelated title stays unmatched. [Pinned TMDB query and result selection](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Providers/Plugins/Tmdb/TmdbUtils.cs)

When a complete primary-year search has no eligible movie, Rust can retry without the year filter. The retry requires one exact-title candidate in the expected or neighboring year. For a neighboring year it also requires a documented release in the expected year or an indexed runtime within two minutes of the provider's runtime. For an exact title and year tie, Rust checks the complete filtered set, bounded to fifteen pages and six tied candidates. It accepts a candidate within 66 seconds of the media runtime only if every other tied candidate has a known runtime at least eight minutes away. Supplemental verification has a 24-second deadline. Runtime-dependent matches and misses are cached with the runtime that supported them.

If those checks leave a dated movie unmatched, Rust makes the vanilla movie search with the `year` parameter and uses the provider's order to break equal scores. Exact titles and whole-word prefixes receive priority, and the expected and neighboring years receive equal weight. The fallback can choose a result with weak title evidence if the provider returns one. It runs after the filename and folder evidence checks and is cached separately. [Pinned movie search](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Providers/Plugins/Tmdb/TmdbClientManager.cs#L429-L446) · [Pinned ordering](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Providers/Plugins/Tmdb/TmdbUtils.cs#L191-L207)

**Refresh metadata → Search for missing metadata** preserves saved provider IDs, populated fields, and available artwork. It skips provider calls for items already carrying a match, title, overview, and poster, plus a backdrop for movies and series. It fills gaps from the saved provider ID when available and searches by name for unmatched titles. **Replace all metadata** explicitly renews provider fields and can replace provider images when that option is checked. Local NFO fields and local art still take precedence. **Scan for new and updated files** retains the existing scan behavior.

An accepted item refresh can wait for an active scan. Requests for the same pending item and mode coalesce. Stock Web disables **Scan All Libraries** while the scan is Running. A scheduled-start API request received during cache-only startup queues one online follow-up.

#### Repair a movie or show

As an administrator, open **More → Identify** in stock Web or the native Desktop or Android client. Search by name with an optional year or use an available provider ID. Inspect the name, year, provider and any preview artwork, select a result and apply the match. The native dialog shows an empty result and a failed request separately. After a successful apply it refreshes the initiating item and invalidates affected browse views. The native flow uses stock Jellyfin's Identify endpoints on both servers. [Pinned Identify controller](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/ItemLookupController.cs)

On Rust, administrators can identify local Movies and Shows using the providers enabled for the item and its library. A successful selection persists the provider ID for that item through startup, manual and watched reconciliation. A missing candidate or rejected provider request leaves the current selection in place. **Replace existing images** controls the provider images. Local artwork and existing uploads keep their priority.

For the displayed title and overview, **a manual edit takes precedence over the local NFO, followed by the selected provider**. Edit either field in **More → Edit metadata**. Rust accepts these fields in `POST /Items/{id}`. Omitting a field preserves its current state. A null or empty `Overview` explicitly clears the overview and suppresses fallback. A title must be nonempty. The stock Web form may echo unchanged fields. Changes to unsupported fields return 501 and the whole edit is rejected. Bulk edits, the metadata manager and other editable fields remain outside the Rust slice. These edits live in the data directory and work on read-only media.

Run `cargo test --locked -p jellyfin-server selected_movie_and_show_survive_local_precedence_scans_and_restart` with FFmpeg and FFprobe on PATH. It uses a local synthetic provider and exercises authorization, provider rejection, no results, watcher and manual reconciliation, restart, and artwork removal. With a `flow-qa` Desktop build, set `JELLYFIN_QA_METADATA_DESKTOP` to that binary. For stock Web against Rust set `JELLYFIN_QA_METADATA_WEB` to the pinned client assets instead. The optional client runs use the dependencies listed in [the replay script](../qa/server/metadata_repair.py). Set `JELLYFIN_QA_METADATA_PYTHON` to the interpreter that provides them.

#### Automatic scan provider policy

A configured timer still reconciles every library from disk. It finds additions, replacement bytes and removals using the existing file identity and descriptor cache. Its online pass targets newly discovered titles, unresolved matches due for retry, and known items with missing provider fields. A healthy saved match makes zero provider requests even after its response cache expires or the media bytes at the same path change. The automatic health check treats backdrops and episode stills as optional artwork. Interactive **Scan All Libraries** and **Start** continue to check metadata when their caches are due. Explicit **Identify** and **Replace** remain available for deliberate corrections.

Confirmed misses can be retried after one day and incomplete matches after seven days. The eligible time has a stable per-server offset of up to three additional days. Retries therefore spread across scan days while the configured scan time stays fixed. A provider outage or rate limit pauses requests to that provider across automatic runs and restarts. Other providers and local reconciliation can continue. Startup remains cache-only. The completion log reports `provider_requests`, including actual artwork and login requests.

The counted regression starts a real interval trigger through the task API using aged caches and local HTTP providers. It tests healthy movies and series, a same-path replacement, additions and removal, an incomplete known match, a confirmed miss and later retry, a rate limit and restart, and an explicit metadata replacement.

Startup reads cached results only. Ordinary manual scans reuse matches for up to seven days and unresolved lookups for one day. The current movie lookup ignores negative cache entries made under older naming rules. A positive entry for the same query and year can still be reused. Metadata and artwork stay under `tmdb-v1` in the data directory. Media can remain read-only. Artwork uses the server's library access checks. Each provider request has a four-second deadline and capped response size. A provider request failure stops further requests for that pass. Artwork is cached and served according to its detected JPEG, PNG or WebP format. An image that fails validation or cannot be cached leaves that artwork missing and allows the pass to enrich other items. Cached results and local indexing remain available and a later scan or refresh can retry. Container logs show scan provider mode, item refresh queue and completion, matches, no match, ambiguity and provider errors. `JELLYFIN_RS_LOG=debug` adds cache results and search terms.

Run `cargo test --locked -p jellyfin-server catalog::tmdb` with FFmpeg and FFprobe on PATH to exercise the authenticated scan, item refresh and image routes against a loopback HTTP provider. To also replay the stock UI in Chromium, set `JELLYFIN_QA_TMDB_WEB` to the pinned Web directory and `JELLYFIN_QA_TMDB_EVIDENCE` to a private evidence directory. Reopen details after a refresh to read the latest published fields. Live TMDB verification requires an operator token.

#### TheTVDB and AniList for Shows

Use [stock Web **Dashboard → Libraries → Manage library**](../server/README.md#series-metadata-providers) to enable and rank the built-in metadata downloaders. The server stores the selections by library ID in SQLite. These controls affect provider metadata and the artwork it supplies. Enable TheTVDB or AniList explicitly for series and enable TheTVDB separately for episodes. Movies, seasons and episodes can enable TMDB when configured. Episode lookups require the provider's series ID or a supported AniList crosswalk. New and existing libraries default to configured TMDB. The server reads the saved settings on the next scan or item refresh without restarting. Startup serves saved fields and remains offline. Use **Identify** to preview and apply an enabled provider ID. A pinned choice persists through rescans and restart. Local titles, summaries and artwork take precedence, and applying an ID leaves item IDs and watch history intact.

Automatic matches use a cleaned folder name and exact normalized names or aliases. Supplied years must match. A canonical name match ranks above an alias, and equally ranked IDs follow provider order. Cour and part markers stay in the query. A later provider can match a series when an earlier provider has no eligible result. TheTVDB-owned series look up their episodes in aired order, with TheTVDB's absolute order used for absolute-numbered files. AniList supplies series title, overview, cover and banner. [TheTVDB v4 API](https://thetvdb.github.io/v4-api/) · [TheTVDB plug-in series reference](https://github.com/jellyfin/jellyfin-plugin-tvdb/blob/v24/Jellyfin.Plugin.Tvdb/Providers/TvdbSeriesProvider.cs) · [AniList plug-in episode reference](https://github.com/jellyfin/jellyfin-plugin-anilist/blob/master/Jellyfin.Plugin.AniList/Providers/AniList/AniListEpisodeProvider.cs)

An AniList-owned series with TheTVDB enabled for episodes uses the bundled AniBridge crosswalk for TheTVDB episode details. Flat folders and Season 1 interpret local episode numbers within the selected AniList entry. The crosswalk can map a later cour's episode 1 to a different TVDB episode and season. Explicit later seasons and numbered specials prefer a mapped range. An AniList entry anchored at the start of aired season 1 can also use its explicit aired coordinates in other seasons when all ranges identify the same TheTVDB series. For the same base-series match, explicit season 1 episode numbers beyond the mapped range can also use aired coordinates when every mapped range agrees with season 1 numbering. The episode must exist at those coordinates in TheTVDB. The server keeps local numbering, item IDs, history and Next Up independent of the provider episode number. Ambiguous, unmapped, open-ended or split/merged relationships leave local episode metadata in place. Re-identifying the series or disabling TheTVDB episode lookups invalidates affected joined fields on reconciliation. A provider outage preserves fields for the same episode mapping. [AniBridge v3 mapping schema](https://github.com/anibridge/anibridge-mappings/blob/main/mappings.schema.json)

The bundled crosswalk contains bounded one-to-one ranges only. Its header records the snapshot and checksum. Update it with `python3 -B scripts/update-anilist-tvdb-mappings.py mappings.min.json` using the downloaded v3 snapshot. The importer also records a verified Cowboy Bebop correction for the snapshot's full-release order, where episode 1 corresponds to TheTVDB's aired episode 13. Provider order can change after a snapshot. Scans use the bundled index without contacting AniBridge. [TheTVDB aired order](https://thetvdb.com/series/cowboy-bebop/seasons/official/1) · [TheTVDB DVD order](https://thetvdb.com/series/cowboy-bebop/seasons/dvd/1)

Explicit NFO numbers and conventional `SxxExx` or `Sxx.Exx` filename markers take precedence. The legacy `1x02` form remains supported, with video dimensions excluded. A combined file such as `S01E02E03` is one episode item with a start and end number, and its lookup uses the first episode. Videos in a `Specials` folder remain browsable and playable when the filename has no episode number. Those files retain local details and stay outside Next Up. A recognized season folder supplies the season for numbered releases such as `[Group] Alternate Title - 012v2 [1080p][AAC].mkv` or `[Group]_Alternate_Title_EP012_[1080p].mkv`. When AniList is enabled for a flat series, a numbered release still needs the matching series title and defaults to season 1. Previously indexed absolute filenames stay visible when AniList is disabled. Reconciliation keeps file IDs and watch state and reloads online episode details at corrected coordinates.

Requests have four-second HTTP deadlines, bounded bodies, rate limits and backoff. Successful lookups have a six-hour in-process cache, and the selected catalogue fields and artwork are stored under writable server data. A failed refresh keeps a verified match and its fields. **Search for missing metadata** skips a complete existing match. When an identified series changes, the server clears previously fetched descendant metadata until the new series is used for those lookups.

Run `cargo test --locked -p jellyfin-server catalog::series_metadata` for the synthetic HTTP provider replays. Set `JELLYFIN_QA_SERIES_WEB` to pinned stock Web assets and `JELLYFIN_QA_SERIES_EVIDENCE` to a disposable output directory to exercise dashboard provider settings and scan, Shows/Anime browsing, the stock refresh form and Identify in Chromium.

### Account management

Bootstrap the first administrator with `add-user --admin` and a nonempty password on standard input. From stock Web's **Dashboard → Users**, an administrator can add a viewer, select named libraries, rename the account, set or reset its password, disable or re-enable it, change its administrator role or SyncPlay permission, and delete it. Web creates the account at `POST /Users/New` and saves its selected access in a separate policy request. Accounts start hidden from the public login screen and sign in by name. The dashboard's other policy controls and self-service forgot-password flow are outside this slice.

Rename preserves the account ID, password, watch history and sessions. Setting a new password revokes the account's other tokens and keeps the initiating session for a self-change. A viewer changing their own password supplies their current password. **Reset Password** clears a viewer's password and keeps existing tokens, matching pinned Jellyfin 12.4. Disabling or deleting revokes the account's tokens, SyncPlay membership and active HLS plans. Re-enabling keeps history and requires a fresh login. Deletion removes only that account's watch data and preferences. Rust prevents disabling administrators or removing the last enabled administrator with a password. It also requires a password and an enabled account before granting administrator privileges. [Pinned Jellyfin user routes](https://raw.githubusercontent.com/jellyfin/jellyfin/v12.4/Jellyfin.Api/Controllers/UserController.cs)

SQLite schema 6 adds the disabled flag with an enabled default for existing users. Existing IDs, hashed credentials, tokens, policies and watch rows are preserved. Run `uv run --offline --script qa/server/accounts.py IMAGE --pinned --evidence .private/server-qa/accounts` with the previous revision image and Chromium available. The replay takes a disposable SQLite copy from that prior image and checks saved state and stock Web account administration in the new image. The optional pinned leg replays the same Web controls.

### Per-viewer episode autoplay

In stock Web, open the account menu and choose **Settings → Playback → Play next episode automatically**. Rust stores `EnableNextEpisodeAutoPlay` with the viewer's playback configuration. The choice survives restart and a separate subtitle configuration update. Accounts without a stored choice keep Rust's existing Off behavior. The authenticated System Info response supplies an empty list of configured Cast receivers so the stock Playback form can finish loading.

Run `uv run --offline --script qa/server/autoplay.py --evidence .private/server-qa/episode-autoplay`. The Chromium replay saves each choice through the UI, restarts Rust, and plays the same synthetic episode from two separately signed-in profiles. The On account reaches the successor. The Off account returns from playback after the first episode. The HTTP negative checks a viewer attempting to change another account's preference. [Pinned playback settings](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/components/playbackSettings/playbackSettings.js)

### Quick Connect

Choose **Use Quick Connect** at sign-in. From the already signed-in stock Web account menu, open **Quick Connect** and approve the displayed code. Rust issues a new token for the approving account and applies that account's library policy. Pending approvals live for ten minutes in memory. Redemption requires the initiating device ID and the one-time secret, and checks that the approving session still exists. Revoking the new token leaves the approving token usable.

Run `uv run --offline --script qa/server/quick_connect.py --evidence .private/server-qa/quick-connect` and repeat with `--pinned` for the two-profile Web flow. The virtual sign-in client gets the Shows-only viewer's libraries. Rust's HTTP checks cover premature and cross-device redemption, unauthenticated approval, replay, revocation of the approver before redemption, and separate token lifetime. [Native client replay](quick-connect.md) · [Pinned Quick Connect endpoints](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/QuickConnectController.cs)

### Signed-in devices

**Dashboard → Devices** lists signed-in clients for administrators. Activity timestamps update at most once per minute of requests. Removing a row revokes the tokens for that client ID on the selected account, closes its control sockets and ends its SyncPlay membership and HLS jobs. Other devices and accounts keep their tokens, and watch history is unchanged. A byte stream already authorized can finish sending, but new requests require sign-in. Upgraded tokens whose original client is unknown appear as individually revocable unnamed devices.

Run `uv run --offline --script qa/server/devices.py --evidence .private/server-qa/devices` for the two-device Web dashboard replay. Rust's checks cover persistence across restart, viewer permission, open socket closure, and denied and surviving HLS routes. Use `--pinned` for the corresponding dashboard action and token check. [Pinned device routes](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/DevicesController.cs)

### Account library access

An administrator can open **Dashboard → Users**, select an account, and use its **Access** tab. Clearing **Enable access to all libraries** exposes each configured movie or show library. Saving uses `POST /Users/{id}/Policy` with `EnableAllFolders` and `EnabledFolders`. Rust persists those choices in SQLite. Accounts default to all configured libraries until a restriction is saved. An empty selection with all-library access off grants no libraries. The policy route also preserves or updates the [SyncPlay permission](syncplay.md#rust-media-server).

The current policy applies to existing tokens, including requests from a browser that already had a page open. Views, item searches and IDs, latest, filters, Continue Watching, and Next Up use the permitted roots. Scoped item reads, playback negotiation and reports, artwork, subtitles, Direct Play, and HLS also check the item's root before serving it. Rust returns 404 for denied direct item requests and 401 for a list request naming an inaccessible parent. The browser sends an HttpOnly, first-party artwork credential tied to its current session. API and native clients can authenticate artwork with the normal token. An image tag alone grants no access.

Saving a restriction cancels that account's HLS plans for the denied roots. An older offer stays invalid when access is restored. Other viewers' offers remain usable. A request already authorized and streaming bytes can finish. A fresh stock Web session reads the new library list. A browser may retain cards or bytes it already received. The policy never clears watch history, so a restored library exposes the earlier saved position.

### File downloads

`GET /Items/{id}/Download` and HEAD serve the original indexed file as an attachment, with byte ranges and the same source checks as static streaming. The viewer needs current access to the item's library and the **Allow media downloads** permission. Administrators use the same permission check. New local accounts start with downloads allowed. Accounts migrated from earlier Rust schemas keep their previous disabled setting. Backup restores accept schemas 9 and 10 and migrate those accounts with downloads disabled.

Downloads cover completed file media. The server reads the original source from the library mount without creating files there. `CanDownload` reflects the viewer's permission and item eligibility. Setting the permission through `POST /Users/{id}/Policy` preserves other settings omitted from the request, including collection management.

Run `uv run --offline --script qa/server/native_offline_download.py --evidence PATH` for policy defaults, partial policy writes, denied requests, attachment and range checks, and older archive restores. See [Android downloaded videos](android-playback.md#downloaded-videos) for the native replay.

### Per-viewer transcoding permissions

In **Dashboard → Users → Profile**, administrators can independently allow audio encoding, video encoding, and conversion without re-encoding. A combined encode requires both encoding permissions. A copy-only HLS remux requires the remux permission. An audio-only encode can copy video with the audio permission. Direct Play remains available for compatible media. Existing accounts retain all three permissions until an administrator changes them.

The server checks the current policy both when offering a plan and when serving its playlists and fragments. Saving a restriction retires newly disallowed offers and cancels their workers. The viewer can request a fresh offer after permissions are restored. Run `uv run --offline --script qa/server/transcode_policy.py --evidence .private/server-qa/transcode-policy` for the stock Web administrator and Direct Play viewer checks, plus the offer and active-route checks over HTTP.

### Administrator playback and library diagnostics

The stock Dashboard lists playing devices, including Direct Play, Direct Stream, and transcoding. After signing into stock Web as an administrator, open `/web/server-diagnostics.html` on the server for the effective playback configuration, current players, and library attention list. Device information distinguishes the configured render node, startup graph probes, and advertised decoder profiles. The most recent successful bounded FFmpeg job shows which stages used CPU, VA-API, or packet copy. The last fragment wait is measured at the server before response delivery. Interrupted or failed jobs can report a short reason. Source paths, command arguments, private URLs, and credentials are excluded. Activity is based on client reports and ages out after two minutes without a report.

Library attention lists unavailable folders, media probe failures, and recorded TMDB misses, ambiguities, provider-order matches, and request failures. Retry uses the existing targeted refresh. Known items can be opened in stock Web for Identify. Probe and folder diagnostics reflect this process's scans. Recorded matcher notes persist with the catalogue. Use the existing render-node launch configuration to change hardware, then reopen diagnostics to check the effective configuration.

Run `uv run --offline --script qa/server/playback_dashboard.py --evidence .private/server-qa/playback-dashboard` for three actual stock Web playbacks and both administrator views. Add `--vaapi-device /dev/dri/renderD128` for an actual server-launched encoding and decoded fragment with measured hardware stages. Run `uv run --offline --script qa/server/attention.py --evidence .private/server-qa/library-attention` to repair and retry a probe failure from the UI.

### Favorites and manual watched state

Stock Web sends the favorite and watched actions to the account-scoped `/Users/{userId}/FavoriteItems/{itemId}` and `/Users/{userId}/PlayedItems/{itemId}` routes. The native client uses the corresponding `/UserFavoriteItems` and `/UserPlayedItems` routes. POST marks and DELETE clears. Both return the signed-in account's updated state. Favorites lists honor the saved flag, and the flag has no effect on resume ticks. Marking a movie or episode watched clears its resume position and updates play history. Marking unwatched resets the item's play count, date and position. Marking an entire series or season updates its episodes in one transaction. Scoped reads and writes check library access and the authenticated user.

Rust sends `UserDataChanged` on the authenticated WebSocket after a favorite or watched write or an accepted playback Stop. Episode watched changes include affected season and series counts. The server checks the recipient's account and current library access, then reads the saved state. Clearing a favorite or watched flag sends the explicit false value. A separate stock Web profile signed into the same account updates the visible controls on an open details page. Fresh lists read the saved state.

Run `uv run --offline --script qa/server/user_data.py --evidence .private/server-qa/user-data-actions` with Chromium and the pinned fixture available. The paired replay checks the actual controls, a separate viewer, Continue Watching, Next Up, and restart. Add `--passive-only` for two open Chromium profiles on the same account plus a third on a different account. The paired Rust and pinned check observes all four mark/clear controls updating without navigation and verifies that the other account sees no event or data changes.

### Credits, filmographies and genres

Local NFO `actor`, `director`, `writer` and `genre` entries populate the details page. Stock Web opens a credited person's filmography and genre listings. Native clients open a credited person's movies, shows and episodes from **Cast & crew**. Filmography and similarity queries filter results by the viewer's library access. The server uses local NFO names and roles. External person biographies, headshots and credits remain outside this slice.

Movie and show details link to IMDb, TMDB and TVDB when the item has a supported ID. Local NFO `uniqueid` and provider-specific tags supply validated links. TMDB and TVDB use the effective provider selection when one is published. Title and overview overrides follow the existing metadata policy. Native clients open HTTP and HTTPS links returned by the server.

**More like this** uses the stock Similar route for movies and shows. Rust ranks matches among accessible indexed titles of the same kind using shared genres. Movie similarity also weights shared directors and actors. Titles without matching local evidence get an empty result. Provider recommendations, studio and tag matching, and personalization remain outside this slice.

Run `uv run --offline --script qa/server/credits_genres.py --evidence .private/server-qa/credits-genres` and repeat with `--pinned` to open a cast member and genre from a movie in real Chromium. The synthetic viewer can see credit shared with a restricted show without being able to discover the show or its exclusive credits and genre on Rust.

Run `uv run --offline --script qa/server/item_details.py --desktop target/debug/jellyfin-rs` for provider links, similar movies, and cast navigation in stock Web and Linux Desktop. Repeat with `--pinned` for stock Server. The HTTP cases check incomplete metadata and a restricted viewer.

### Local trailers and special features

Add playable files in recognized extras folders such as `trailers`, `featurettes`, `behind the scenes`, `deleted scenes`, or `extras` directly inside a dedicated movie folder or a series folder. The server also recognizes named extras such as `Signal (2024)-trailer.mp4` next to the movie. It uses the movie group or series as the owner. Ambiguous movie folders and flat library roots leave extras unattached. Nested extras, season- and episode-owned extras, remote trailers, and themes are outside this slice.

Stock Web and native clients use the owner's trailer and special-feature lists and open an extra using ordinary authorized playback. Each extra inherits the owner's library permissions and has a stable ID for its path within that library location, including across scans and restart. Extras stay out of Home, general browse and search, and Next Up. Authorized direct or explicit ID lookups still resolve them for playback. Media paths remain read-only.

Run `uv run --offline --script qa/server/local_extras.py --desktop target/debug/jellyfin-rs` for stock Web and Linux Desktop playing trailers and features, a restricted viewer, and a warm restart followed by removal and reconciliation. Repeat with `--pinned` for stock Server.

### Movie versions

Put versions of the same movie in the same folder using names such as `Signal (2024)/Signal (2024).mp4` and `Signal (2024)/Signal (2024) - 360p.mp4`. A scan groups matching sibling files into one movie card. Stock Web's version picker still negotiates and streams the selected file, with that file's streams and chapters. The server keeps the prior movie ID when its primary file survives and still accepts authorized lookups of the individual version IDs. Versions in other folders or libraries are separate.

Favorites and resume belong to the listed movie. The catalogue transaction consolidates old per-file rows using the latest dated resume, any saved favorite or played flag, and the highest play count. This supports matching timelines for alternate encodes of the same edit. Use `uv run --offline --script qa/server/movie_versions.py --evidence .private/server-qa/movie-versions` for adding a version and playing it in stock Web. The optional `--legacy-binary` check seeds independent old IDs and watch state before upgrading. Use `--pinned` for reference picker playback.

### Media segments

Local, completed Movies and Episodes can opt in with a regular sibling file named after the full video filename. This example shows the contents of `Example.mp4.segments.json` for `Example.mp4`.

```json
[
  {"Type":"Intro", "StartTicks":0, "EndTicks":160000000},
  {"Type":"Outro", "StartTicks":380000000, "EndTicks":510000000}
]
```

Types are `Intro`, `Outro`, `Recap`, `Preview` and `Commercial`. Bounds use integer 100 ns ticks relative to the actual media source, with inclusive starts and exclusive ends. The array is limited to 128 entries and 32 KiB. The catalogue sorts ranges by start and requires positive lengths, no overlaps, and endpoints within the video runtime. An invalid or missing sidecar provides no ranges. Media mounts can stay read-only to the server.

Normal reconciliation, item refresh and enabled real-time library monitoring pick up sidecar changes. Each indexed source has its own ranges. Playback offers advertise `HasSegments` and clients read the stock `GET /MediaSegments/{itemId}` query result using the source ID. The query accepts `includeSegmentTypes`. It requires the same viewer and library access as the video. An unavailable root or a replaced source provides no old ranges while it waits for reconciliation.

Keep sidecars with the source when moving or recovering the media library. Automatic detection, chapter-derived segments, provider or scheduled generation, and downloaded segment data are outside this slice. [Native playback behavior](playback-controls.md#media-segments)

### Trickplay scrub thumbnails

Item details and episode lists that request `Fields=Trickplay` advertise stock `Trickplay` layouts keyed by media source and width for indexed local movies and episodes with a known duration of up to 12 hours. The 320 × 180 letterboxed frames are sampled every 10 seconds and stored in 3-column by 2-row JPEG tiles. Clients can read `/Videos/{itemId}/Trickplay/320/{index}.jpg` or the image-only HLS manifest at `/Videos/{itemId}/Trickplay/320/tiles.m3u8`. Both check the current viewer, library, selected version and source identity. Manifest links retain the viewer credential and a source-version tag. Rust native clients also request tiles with that tag. A replaced source is unavailable until indexing verifies it.

FFmpeg generates a tile on its first request. Startup, metadata reads, library scans and stream opening do not generate images. Concurrent requests for the same tile share a result. One tile can generate at a time, with room for two other distinct requests waiting. A changed source cancels obsolete rendering and invalidates its cached images. The server keeps up to 24 completed tiles in memory and clears the cache on restart. Media mounts remain read-only. Timed or bulk pre-generation, durable or media-side tiles, dashboard controls and standalone chapter artwork remain outside this slice.

See the [playback controls](playback-controls.md) for native behavior and the [trickplay replay](../qa/server/trickplay.py) for stock Web pixels, alternate source selection, library permissions, single-flight generation, and source replacement.

### Uploaded artwork

Administrators can open **Edit images** on a movie or series and select a PNG, JPEG, or WebP file for its Primary poster or a single Backdrop override at index zero. Rust validates the bytes and dimensions and stores the original in the data directory. The Backdrop override temporarily covers the indexed backdrop list. Replacing or deleting either upload cleans up the earlier file. Deletion reveals the indexed local or provider artwork, including its backdrop order. Media files remain read-only. Uploads are capped at a 12 MiB base64 request and 16 megapixels.

Rust item details advertise the supported upload types, and image inventory marks uploaded overrides. The native image editor exposes supported operations on Rust and retains the stock controls when the server lacks that capability information. Append, reordering, changes to indexed images, other image types, and remote image selection remain open on Rust.

Run `uv run --offline --script qa/server/artwork_upload.py --evidence .private/server-qa/artwork-upload` for two local file selections in stock Web, exact stored bytes, rendered pixels, restart, fallback and viewer access.

### Refresh an existing file

Create an operator with `add-user --data /path/to/server-data --admin operator`, supplying the password on standard input as above. In stock Web, open a movie or episode and choose **Refresh metadata → Scan for new and updated files**. Web posts `/Items/{id}/Refresh` with both refresh modes set to `Default`. On both pinned Jellyfin and Rust, HTTP 204 acknowledges the background refresh. The Rust route requires an administrator and refreshes the media descriptors of an indexed movie or episode.

Stage the complete replacement on the same filesystem, then rename it over the indexed file. Rust publishes the new runtime, size, bitrate, and stream descriptors together. The item, its hierarchy, and its per-account playback state keep their identities. The Unix version includes the indexed path, device, inode, size, mtime, and ctime. Other platforms use path, size, and mtime. Rust skips fresh probes for matching Unix versions.

PlaybackInfo and Direct Play return HTTP 409 when the current file differs from the published descriptors. Direct Play sends the current bytes with `Cache-Control: private, no-store` because successive versions can share the same URL and modification date. A failed or superseded refresh keeps the last valid catalogue entry. Repeat the action once the file is ready. Probes time out after 30 seconds. Up to four refresh jobs run concurrently. The queue accepts at most 128 distinct outstanding items and returns HTTP 503 if full or shutting down. FFprobe validates readable source descriptors. Stage complete files so playback can also read every advertised packet.

An explicit refresh queues a `LibraryChanged` update when it publishes a different media version, changes the local movie title or overview, registers a different primary artwork path, discovers a new movie backdrop path, or changes the set or file version of external SRT tracks on a movie or episode. The update names the existing item ID in `ItemsUpdated` and leaves the item-added, item-removed, folder, and collection arrays empty. Unchanged input, failed probes, and superseded results send no update unless another input to the refresh publishes a change. Concurrent refreshes of the same result publish once. The usual batch window and account library policies apply.

On both servers, the already-open stock Web item details kept the old runtime after the frame, including beyond the Movies grid's 10-second refresh window. The administrator's page and the independent viewer's page made no item-detail request during that observation. Playing from the open page used fresh PlaybackInfo and the replacement media. A fresh Web session displayed the updated runtime.

### Local movie NFO edits

For regular movie files, put `movie.nfo` in a dedicated single-movie subdirectory. That sidecar takes precedence over an NFO whose basename matches the video. At the library root and in folders shared by multiple movies, use the matching basename. A movie sidecar is a complete UTF-8 `<movie>` document. Rust accepts regular sidecar files up to 1 MiB.

Edit `<title>` or `<plot>` in the selected sidecar and use the same **Scan for new and updated files** action. Omitted, empty, and whitespace-only fields retain their existing values. If the preferred sidecar disappears, the matching filename can take over. With no sidecar, previously published fields remain available for the current server run. A malformed or concurrently changed sidecar keeps the last published fields. Write a complete document to a temporary sibling and rename it into place.

Rust reads the current sidecar on explicit refresh. On pinned Jellyfin 12.4, the same mode picked up the edit after the sidecar's mtime exceeded the item's last save time by more than a minute. Rust has no NFO writer and applies the edit without that self-write delay. An unchanged media file keeps its descriptors without another probe on Unix. Item ID, watch position, and playback bytes remain stable. This explicit refresh covers local movie title and overview, with metadata replacement modes and other NFO fields outside the route's scope. [Pinned NFO timestamp guard](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.XbmcMetadata/Providers/BaseNfoProvider.cs#L62-L74)

In the stock Web replay, an update-only frame left both the already-open item page and Movies grid showing their old text. Neither view refetched the relevant item or list during the following 14 seconds. A fresh Web session showed the revised title in Movies and the revised title and overview on the details page.

### Local movie primary artwork

Place `poster.png` next to the video in its dedicated movie folder. Replace it with a complete image at the same path and choose **Refresh metadata → Scan for new and updated files**. The item and Movies list publish a new `ImageTags.Primary` when the image version changes. Removing `poster.png` lets a local `folder.png` take over. In the offline fixture, removing both cleared the tag and the image route returned 404. The replay covers the two PNG names above. [Jellyfin movie artwork names](https://jellyfin.org/docs/general/server/media/movies/#metadata-images)

If adding a suffix to a movie stem would exceed the filesystem's filename limit, artwork discovery skips that candidate and continues with the ordinary poster and backdrop names. Permission and image-read errors are still logged. `uv run --script qa/server/long_movie_names.py IMAGE --browser chromium --evidence .private/server-qa/long-movie-names/fixed` checks a 250-byte MKV name and a 255-byte name with multibyte characters, including refresh, scan, restart and playback.

Pinned 12.4 picked up the poster with its ordinary modification time as soon as the operator refreshed it. The local image path compares the saved image mtime and uses a one-second tolerance when deciding whether to reset saved dimensions. The NFO provider still applies its separate one-minute self-write guard. In a separate pinned HTTP check, an atomic poster replacement that kept the exact mtime and length retained the old item tag and the old resized rendition. The unscaled route read the replacement bytes. Rust identifies the poster using the same file-version attributes as the media source, so a Unix same-path replacement can change its tag even with an identical mtime and length. [Pinned local image merge](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Providers/Manager/ItemImageProvider.cs#L405-L438)

Pinned returned a one-year public immutable cache policy for tagged image URLs and echoed the requested tag as its ETag, including for an old tag after replacement. Rust authenticates the current viewer and checks library access before answering either 200 or 304. It responds with `private, no-cache` and derives the original image's ETag from the current file version. A formerly valid ETag on the old URL therefore receives 200 with the current image after replacement. A matching ETag for an accessible current image receives 304. While the catalogue still advertises the previous tag, a new request to the already indexed path can read the newly installed file. [Pinned image request caching](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/ImageController.cs#L1910-L1960)

The same-path poster replacement published a new tag without a `LibraryChanged` frame in the observed window. An unchanged refresh kept the tag and stayed quiet as well. Switching to the fallback and then clearing it within one batch produced one `ItemsUpdated` notification to permitted sessions. On both servers, the open item page and Movies grid kept the old poster without refetching the item, list, or image during the replacement. Fresh navigation displayed the replacement. On normal reload, Chromium reused the pinned image from disk cache and revalidated the Rust image with HTTP 304. On Rust, an unchanged Unix video keeps its stream descriptors without another FFprobe call. The movie ID, NFO fields and per-user watch state stay intact.

### Local movie backdrops

In a dedicated movie folder, use `backdrop.png` and numbered names such as `backdrop2.png`. The test supplied the numbered file first and the base filename still occupied index zero. The numbered file occupied index one even with no `backdrop1.png`. Pinned 12.4 skipped `backdrop-1.png` in this layout. A later `backdrop1.png` appended after the two registered paths. Rust preserves the order of surviving registrations during scans and explicit refreshes. On startup it rebuilds their order from the files. [Pinned local image discovery](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.LocalMetadata/Images/LocalImageProvider.cs#L286-L365) · [Pinned backdrop registration](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/Entities/BaseItem.cs#L2366-L2415)

The detail DTO lists the current `BackdropImageTags` in route order. `/Items/{id}/Images/Backdrop` selects index zero, and `/Items/{id}/Images/Backdrop/{index}` selects a zero-based index. A negative or missing index returns 404. Removing the first image shifts the survivor to index zero with the same tag and bytes. Replacing an image at the same path updates its tag and preserves its index. After removal of the last image, the unindexed and indexed routes return 404.

Rust reuses the movie poster file-version validator for the authorized backdrop at the requested index. After reindexing, a request with index zero's old URL tag and old ETag receives 200 with the blue survivor and its current ETag. Pinned echoed the requested tag and returned 304 on that stale conditional URL, even though an unconditional request to the same URL returned blue. Both return 304 for a matching current validator. Rust uses private revalidation and checks library access before reading or validating an image. [Pinned tagged image response](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/ImageController.cs#L1910-L1960)

The default explicit refresh applied the tested same-path edit and both removals without a `LibraryChanged` update for the movie. Adding the lower-numbered backdrop sent one `ItemsUpdated` frame without changing either existing index. Backdrop refresh keeps the poster, NFO fields, item ID, and watch state. Rust reuses unchanged Unix media descriptors.

Stock Web renders the default movie details banner in Chromium without a preference change. It requests tagged indexes 0 and 1 as it rotates through the two images. Open details used the old rotation URLs and retained cached pictures after refresh. A tab that had loaded the two-image list before reindexing continued trying the removed index and received 404. A fresh detail load showed lime after replacement, blue at index zero after reindexing, and no backdrop after the final removal. [Stock Web backdrop rotation](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/components/backdrop/backdrop.js#L145-L230)

### Movie artwork width limits

For movie Primary and Backdrop routes, `maxWidth` caps the output width. The height follows the source aspect ratio, rounded to the nearest pixel with ties to even and a one-pixel minimum. A source already within the limit keeps its dimensions. A 1537×2303 poster became 337×505 or 641×960, and 2519×1417 backdrop became 1280×720. A 321×179 backdrop stayed 321×179.

Default stock Web on Chromium sent `maxWidth=1280&quality=80` on indexed Backdrops and advertised WebP. Pinned returned WebP for both the resized large image and the small unchanged geometry. Pinned preserved the original bytes within the requested dimensions at quality 90 or above in the PNG and JPEG checks. The Primary width-cap coverage uses the HTTP endpoint. [Stock Web backdrop requests](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/components/backdrop/backdrop.js#L145-L155)

Rust uses the current file version and the effective dimensions and format for generated ETags. JPEG renditions also include encoder quality. WebP and PNG output use lossless encoders. Derivatives vary on `Accept` and use `private, no-cache`. A validator from another size, format, source version or displaced index returns 200 with the requested rendition. A matching current validator returns 304 before decoding the image pixels. Raw and within-limit pass-through responses keep the source ETag. Pinned's tagged requests reused their URL tag across the measured renditions. [Pinned image options and encoder selection](https://github.com/jellyfin/jellyfin/blob/v12.4/src/Jellyfin.Drawing/ImageProcessor.cs#L110-L229)

Widths outside the signed 32-bit range or with invalid text return 400. Empty, zero and negative widths impose no cap. At default quality Rust can serve the original for these requests. Pinned converted the numeric zero and negative cases to full-sized WebP with the observed browser `Accept` header. To bound rendition work, Rust uses two workers, checks source size, dimensions and pixel count before decoding, and returns 413 for oversized inputs. Requests wait asynchronously for an available worker and recheck the session's current library access before opening the source. The limits are 32 MiB encoded, 8192 pixels per side, and 16 Mi pixels. Generated bytes are request-local.

### Movie Primary fill dimensions

Stock Web's Primary cards and movie details use `fillWidth` and `fillHeight` with quality 96. At a 1280×900 viewport, the observed Movies grid requested 213×320 and received 214×320. The details view requested 320×480 and received 321×480. Both responses were WebP. [Stock Web card fill dimensions](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/components/cardbuilder/utils/url.ts#L143-L158)

Rust scales the whole image by the larger requested axis ratio, capped at the source size. It rounds up the proportional axis. The response covers the requested box when the source is large enough. In the replay, a 320×160 box returned 320×480 and a 160×320 box returned 214×320. The decoded image preserved all four borders and both off-center marks. A 120×180 poster matched a 60×90 box exactly and kept its original dimensions for larger requests. With quality 90 or higher and all requested bounds at or above the source, Rust serves the original representation. If one axis requests a smaller size and the other would require an upscale, the source keeps its dimensions and goes through format negotiation.

A single positive axis supplies the scale, and zero contributes no minimum. A positive `maxWidth` applied with fill caps the resulting width and derives height using the existing width rounding rule. These combinations were exercised over HTTP. Rust rejects negative fill dimensions with 400. Pinned returned a full-size rendition in the tested negative case.

The existing source and rendition validators apply to fill, including changes in geometry, format and source version. A request that resolves to the same dimensions, format and encoder settings can reuse the rendition's validator. Stock Web's Movies grid and details were replayed with changed local artwork using fresh navigation. The fill path applies to movie Primary images.

Quality-sensitive WebP encoding is deferred. Current WebP renditions use the lossless encoder.

### External movie SRT

Place `Movie.en.srt` beside `Movie.mp4`, with the same movie filename stem. Rust reads UTF-8 SubRip with optional BOM and supports the bare stem and ISO 639-1 or corresponding ISO 639-2 language suffixes. For Signal, pinned 12.4 published the English track as `subrip`, language `eng`, and display title **English - SUBRIP - External**. Its flags marked it external and text-based, with default, forced and hearing-impaired clear. Sidecars appear before the video and audio streams. With one sidecar and two embedded streams the API uses indices 0, 1 and 2 respectively. FFmpeg still uses the embedded stream's original file index. [Jellyfin external subtitle naming](https://jellyfin.org/docs/general/server/media/movies/#external-subtitles-and-audio-tracks)

Stock Web on Chromium advertised External VTT, ASS and SSA. PlaybackInfo offered the SRT track with `DeliveryMethod=External` and a zero-offset `Stream.vtt` URL. Stock Web requested `Stream.js` at that URL and rendered the returned JSON `TrackEvents` against the original movie clock. The existing Rust Android client builds the URL ending in `/Subtitles/{index}/Stream.srt` and consumes the raw SRT. Rust supports all three representations through the current item access checks. Missing or stale sidecars return 404 and responses use `private, no-store`. The local sidecar cap is 2 MiB. Movie playback stays Direct Play with a compatible selected external track or with captions off. Rust retains the existing captions-off account default. The pinned fixture initially selected English.

Explicit **Refresh metadata → Scan for new and updated files** and library scans discover added, changed and removed sidecars. On Unix a sidecar-only refresh reuses the media descriptors. The movie ID and saved progress persist. The scoped HTTP replay recognized the new caption bytes after remove and re-add. A Shows-only viewer could retrieve Signal's SRT from a known URL on the pinned reference. Rust applies the Movies policy to that URL and returns 404.

The existing Rust Android Media3 APK displayed both cues against each server when playback crossed the cue starts. It cleared the visible cue on Off and stayed on Direct Play. A seek to about 147.6 seconds, inside the second cue, left it blank on both pairings. Seeking just before the 142-second cue start displayed it when playback crossed that boundary on both. Stock Web displayed the cue after seeking inside it.

### External episode SRT

Place `Night Shift S01E01.en.srt` beside `Night Shift S01E01.mp4`. Each episode indexes sidecars matching its own filename stem and uses the same stream descriptors, Direct Play negotiation and whole-track delivery as movies. Stream indices are local to an episode's media source. In the Night Shift replay, Arrival and Departure each had English at index 0 and a different SRT payload. Return stayed caption-free despite the adjacent sidecars and the unmatched `Season.en.srt`. Rust checks both the requested item and media-source ID before serving a track. [Jellyfin episode subtitle naming](https://jellyfin.org/docs/general/server/media/shows/#external-subtitles-and-audio-tracks)

Stock Web uses the account's `RememberSubtitleSelections` setting when it matches the prior track against the next episode. Rust supplies the measured pinned default of true. The captions-off initial `SubtitleMode` still applies when playback starts without a prior selection. Stock Web can carry index 0 into Departure's PlaybackInfo, then fetch and render Departure's own track from its distinct subtitle URL. [Pinned Web track matching and playback negotiation](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/components/playback/playbackmanager.js#L2376-L2393)

The explicit item refresh updates a replaced episode sidecar and the scheduled library scan removes a missing sidecar. Rust returns 404 for an obsolete version until refresh and for a removed track after the scan. The pinned fixture served the replacement immediately at the old path and returned 500 for the removed track after dropping it from PlaybackInfo. An existing Movies-only token got 404 from Rust's episode subtitle route and from both servers' PlaybackInfo. Pinned still served the known subtitle URL. On Unix, text-only changes reuse the episode's FFprobe descriptors and preserve its catalogue ID, watch position and Next Up.

The existing Rust Android Media3 APK used the in-player Next control on both servers, requested each episode's own raw SRT, and rendered its later cue after seeking before the cue began. Off cleared Departure's cue and Android saved its stop position. This episode replay used before-cue seeks. The separate movie replay records what this APK does when it seeks into an already active cue.

### Managed subtitle editor

Administrators with access to a local movie or episode can open **More → Edit subtitles** in stock Web or the native clients. Upload a UTF-8 SRT file with its language and optional forced and hearing-impaired flags. A valid file can contain up to 2 MiB and must contain a timed cue. Each item can have up to 64 managed tracks. A successful upload or download publishes the track immediately and preserves it through scans and restart. Choose the track or **Off** with the normal player controls.

Rust stores managed files under the data directory. A managed track has a stable index that is separate from the existing sidecar and embedded indices. The index stays with the track across scans and restarts, and deleting it leaves other tracks at their published indices. An indexed library sidecar remains playable and read-only. Stock Web only offers **Delete** for managed tracks, and the native editor labels the library sidecar as read-only. Embedded tracks remain part of the media file. Removing a managed track removes its service-owned file. Stock Web's adjacent-item automatic subtitle matching uses array positions and may require reselecting a managed track after advancing to another item.

Configure Open Subtitles to enable manual search and download. Searches use the language, media fingerprint when available, and movie or episode identity. Rust returns up to 40 results from the first provider page. The native **Perfect match** option filters to fingerprint matches. Download saves the chosen result with its language and available forced and hearing-impaired flags. Stock Web shows its queued-download message and loads the new track list the next time the editor opens. The native editor reloads immediately. An empty search returns an empty list. An upstream failure returns 502, and a download selection expires after 15 minutes or when its indexed media source changes. Configuration and media searches run only with operator opt-in. [Open Subtitles setup](../server/README.md#open-subtitles) · [Pinned subtitle controller](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/SubtitleController.cs)

The Rust scope covers manual SRT upload and provider download, removal of managed files, and authorized raw SRT, VTT and cue JSON delivery. It leaves other upload formats, providers, source-sidecar deletion, delegated subtitle permission, subtitle editing and timed download tasks open. Removing a media entry or library can leave its unreferenced service-owned files behind. The default database backup includes managed SRT still referenced by the catalogue. The stock backup **Subtitles** checkbox remains unsupported and indexed library sidecars stay with the media.

Run `cargo test --locked -p jellyfin-server managed_srt_routes_preserve_indexes_across_reconciliation_and_restore` with FFmpeg and FFprobe. For optional runtime replay set `JELLYFIN_QA_SUBTITLE_WEB` to the pinned stock Web assets or `JELLYFIN_QA_SUBTITLE_DESKTOP` to a Linux `flow-qa` build. The [replay script](../qa/server/managed_subtitles.py) lists its Python dependencies. Set `JELLYFIN_QA_SUBTITLE_PYTHON` to an interpreter that provides them.

### External SRT flags and initial selection

Language and marks can appear in either order after the media filename stem. `Film.default.fr.srt` is French and default, `Film.en.forced.srt` is English and forced, and `Episode.en.forced.default.srt` carries both marks. Stream flags follow each file. The per-account `DefaultSubtitleStreamIndex` is the recommendation for the current source. An explicit subtitle index or `-1` for Off takes precedence in Direct Play. [Jellyfin external subtitle naming](https://jellyfin.org/docs/general/server/media/shows/#external-subtitles-and-audio-tracks)

Rust stores the playback settings supplied to `POST /Users/Configuration` or `POST /Users/{id}/Configuration` for the authenticated account or an administrator's target account. The supported fields are `SubtitleMode`, `SubtitleLanguagePreference`, `AudioLanguagePreference`, `PlayDefaultAudioTrack` and `RememberSubtitleSelections`. Existing and new Rust accounts start with captions off until a mode is saved. The pinned fixture account started in Default mode.

For external SRT, Default gives priority to a marked default track. In the replay this is the French track even with English preferred. Only Forced chooses an eligible forced track in the preferred language or with unspecified language. Smart chooses a preferred subtitle when the account's default audio is in another language and uses the forced rule when the languages agree. Always prefers a matching full track and falls back to the forced rule. None makes no recommendation. A container-default audio track takes precedence when requested by the account. An explicit audio index controls playback while the initial subtitle recommendation still comes from the account's default audio, as observed on pinned. [Pinned subtitle selection rules](https://github.com/jellyfin/jellyfin/blob/v12.4/Emby.Server.Implementations/Library/MediaStreamSelector.cs#L12-L79)

On both servers, stock Web selected the recommended marked track in the tested Default, Only Forced and matching-audio Smart cases. In None mode, the independent PlaybackInfo recommendation was empty and Web explicitly requested `-1`. The existing Rust Android APK started Only Forced without requesting a subtitle index, received the forced recommendation and rendered it. Both clients could turn it off and explicitly display the unmarked track while staying on Direct Play.

### Subtitle track labels

Item details and PlaybackInfo label embedded subtitle tracks with the title, tagged language, available default, forced and hearing-impaired flags, and codec. Unknown language stays unspecified. Distinct titles such as Simplified and Traditional keep their language label. When two labels would be identical, Rust adds their stream numbers so Web presents distinct choices. This is a presentation change. The MediaStream index and subtitle delivery rules remain the same.

Run `uv run --offline --script qa/server/subtitle_selection.py --labels --browser chromium --evidence .private/server-qa/subtitle-labels` to check the stock Web player menu on Rust and pinned 12.4 with English, Chinese and unspecified embedded SubRip tracks. Pinned Web showed the same label for both unmarked English tracks. Rust disambiguated the two. [Pinned label composition](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Model/Entities/MediaStream.cs#L344-L394)

External SRT uses the same authorized, zero-offset whole-track URL during Direct Play and HLS when the client accepts an external format. The selected sidecar stays separate from the encoded picture and audio. Stock Chromium Web with a WAVPack track requiring HLS selected SRT, rendered its second cue after seeking to 151 s, and cleared the overlay on Off against both servers. The remember setting supports matching a track at the stock Web queue handoff. Per-item persistence, other filename flags, character encoding conversion and nonzero subtitle clipping remain deferred.

### Embedded PGS movie burn-in

The movie catalogue exposes embedded Blu-ray bitmap tracks as `PGSSUB`, with their language, default and forced flags and existing wire stream indices. The account's subtitle settings can recommend a forced track. Explicit selection overrides that recommendation and `-1` selects Off. Stock Chromium Web offers external VTT, ASS and SSA and requests the bitmap track by index. For supported progressive 8-bit H.264 sources the selected PGS track forces an H.264 HLS encode. PlaybackInfo publishes `DeliveryMethod: Encode`, `SubtitleMethod=Encode`, the selected `SubtitleStreamIndex` and `SubtitleCodecNotSupported`. Off restores the ordinary video and audio negotiation. The replay uses AAC-LC copy. Pinned also advertises external extraction support for its embedded PGS tracks. Rust advertises the verified Encode delivery and has no external bitmap endpoint.

The first fragment request for a selected PGS track copies its packets to a subtitle-only Matroska input. It performs one demux pass for that playback offer and shares the result across its fragments. The worker uses the existing job slots and session cancellation and limits the temporary subtitle file to 64 MiB. Each fragment seeks the video locally. FFmpeg infers the canvas from the compact track, aligns its timestamps to the source clock and decodes the bitmap state through the fragment's start. The overlay and scaling run in software, followed by libx264. This includes the tested Radeon-configured server. The subtitle-only input and partial outputs are retired with the playback offer.

Pinned 12.4 renders the opening forced cue and shows the clean picture in the gap. Its new FFmpeg process for the tested deep seek enters after the long cue's opening packet and the cue is absent, including on cold resume. The Rust replay renders the active cue on deep seeks in both directions and after restart. Its video worker does the usual bounded encode and reads the earlier state from the subtitle-only input.

### Embedded ASS movie burn-in

The movie catalogue exposes embedded ASS with its source language, default and forced flags, and stream index. An explicit selection overrides the account's recommendation. With **Burn subtitles → Auto**, stock Web accepts external ASS. Pinned 12.4 and Rust Direct Play the tested H.264/AAC Matroska and serve the ASS track and its indexed TrueType font separately. The decoded video stays clear and Web renders the styled glyphs in its overlay. Rust checks item access and source identity on both asset routes, uses bounded FFmpeg extraction, and supplies the encoding configuration read required by the Web renderer. Server-provided fallback fonts remain out of scope.

**Settings → Subtitles → Burn subtitles → All Complex Formats** excludes ASS and SSA from Web's profile. Selecting the track then requests HLS burn-in with `SubtitleMethod=Encode` and `SubtitleCodecNotSupported`. The measured encode supports progressive 8-bit H.264 with FFmpeg libass. Off with compatible video and audio restores Direct Play. Rust supplies the settings page's authenticated `GET /Localization/Cultures` from the same language table it uses for subtitle selection. [Pinned stock Web subtitle profile](https://raw.githubusercontent.com/jellyfin/jellyfin-web/v12.4/src/scripts/browserDeviceProfile.js) · [Pinned text subtitle filters](https://raw.githubusercontent.com/jellyfin/jellyfin/v12.4/MediaBrowser.Controller/MediaEncoding/EncodingHelper.cs)

The first HLS initialization or fragment request copies the selected track and its container attachments into one compact Matroska file for that offer. The same job slots, source-version checks, cancellation and 64 MiB limit as PGS apply. FFmpeg loads the attachments recognized as fonts directly into libass. The bounded H.264 worker reads the compact file and renders its cues on the normalized source timeline at the scaled output size. This lets jobs entering mid-cue render its active style and placement. Scale, subtitle composition and H.264 encode run in software. The offer owns the temporary file and fragment jobs. Stop and cancellation release them, and the usual library and session authorization applies to the playlist and each media request. [FFmpeg subtitles filter and font loading](https://ffmpeg.org/doxygen/trunk/vf__subtitles_8c_source.html)

### Scan for added and removed files

In stock Web, an administrator can use **Dashboard → Libraries → Scan All Libraries** or start the task from **Dashboard → Scheduled Tasks**. Both actions use `POST /ScheduledTasks/Running/{id}` for the `RefreshLibrary` task. API clients can also use `POST /Library/Refresh`. Both endpoints require an administrator, return HTTP 204, and start the same scan when the task is Idle.

Scheduled Tasks Start leaves a Running or Cancelling requested pass alone. A start received during startup queues one follow-up. `POST /Library/Refresh` requests cancellation of a Running pass and queues one replacement. When the pass is already Cancelling, including after a dashboard Stop, Refresh queues a replacement if one is absent. Further Refresh requests during that Cancelling phase share the same replacement. The replacement uses a fresh cancellation token after the first pass releases its scan resources. Once the replacement is Running, another Refresh can supersede it. The task API and dashboard subscription report the last finished result throughout each active pass. While the replacement runs, the superseded pass is the last result and has status Cancelled.

Each pass walks the configured Movies and Shows roots using the startup indexing rules. On Unix it reuses the descriptors of unchanged file versions and probes additions and changed sources. A file that is still present but fails its probe keeps its last published descriptors if available. Removed paths disappear from fresh lists, lookups, and playback requests. The scan keeps stable IDs and per-account watch state. It rebuilds episode and season membership before publishing the new catalogue. Reopen or reload the viewer's library page to fetch the new lists.

While a pass runs, each new movie and episode becomes visible once its descriptors, source version, and library root have been verified. The first episode publishes together with any required series and season. This also applies to named Shows-type roots such as Anime. Episode and season ordering follows the indexed numbers. Changed entries and removals publish when the pass finishes. Cancellation keeps already published additions and discards incomplete work. A missing root, traversal error, or changed root device or inode on Unix keeps that root's latest published contents and logs the failure. A healthy root with zero supported files publishes an empty library. Scans run on startup and on demand over the configured roots.

A pass waits for active item and scoped library refreshes before it takes ownership of metadata work. Cancelling or superseding the waiting full scan leaves those refreshes running. A replacement also waits for them. Accepted item refreshes wait for a running scan to release its slots.

### Library change notifications

Manual scans and explicit media refreshes feed the same `LibraryChanged` batch on the authenticated WebSocket. A batch starts with its first published change and normally sends 30 seconds later, the default measured on pinned Jellyfin 12.4. Rust sends a full batch at 2,000 item changes. The notification includes a message ID, added, removed, and updated item IDs, the parent folder IDs for additions and removals, the collection folders, and `IsEmpty: false`. The IDs refer to the server's catalogue. Rust uses its library ID as the parent of top-level movies. Pinned Jellyfin has separate physical-parent IDs and virtual collection IDs.

An unchanged scan sends no batch. A movie that published before Stop remains in the pending notification. A follow-up scan compares against the published catalogue, so re-encountering that movie without changes adds no second entry. A held probe that never publishes contributes nothing. Background startup indexing uses the same notification flow as manual scans.

Both administrators and ordinary viewers can receive library notifications without subscribing to Scheduled Tasks. Rust records each change with its owning root, including the former root of a removed item. It rechecks the session and the current policy when the batch sends. The frame contains only visible item and folder IDs and is skipped when nothing remains. The tested pinned Shows-only account received a removed Movies ID. Rust withholds it. Rust's Scheduled Tasks subscription remains administrator-only.

The already-open stock Web Movies grid still shows its previous cards when the notification arrives. In Chromium it requested `GET /Items` for the Movies view about 10 seconds after receipt and updated the cards without navigation or reload. A fresh stock Web session also requested the list and showed the new cards. Other Web pages and clients were outside this replay. [Stock Web's items container](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/elements/emby-itemscontainer/emby-itemscontainer.js)

### Scheduled task results

Administrators can read the scan task through `GET /ScheduledTasks` and `GET /ScheduledTasks/{id}`. Stock Web's **Dashboard → Scheduled Tasks** also subscribes to task updates over the authenticated socket. While a run is active, the task reports Running and keeps the previous result visible through the API. Stock Web shows running activity, then the elapsed time and outcome after the run ends. The latest finished run is saved in SQLite with UTC start and end times. It survives restart. Before the first manual run the task has no last result.

A scan that reaches publication reports Completed. This covers zero changes and the tested missing-root and broken-file cases, matching pinned Jellyfin 12.4. Local errors are logged with the affected path and whether the server kept previous entries or skipped a new file. Healthy changes still publish. Failed and its administrator error fields describe a task failure that prevented the pass from finishing.

Stock Web's **Stop** control sends `DELETE /ScheduledTasks/Running/{id}`. The administrator receives HTTP 204 when a running scan accepts Stop. The task reports Cancelling while it winds down, then saves Cancelled and returns to Idle when no other pass is queued. A Stop against an Idle or Cancelling task returns HTTP 500 as on the pinned server. The result and its UTC dates survive restart. The manual scan reports indeterminate progress while it runs.

Rust reaps the active metadata probe before a replacement can start its traversal. The held probe on pinned Jellyfin was still present after Stop, and the task finished when the test released it. Both servers kept the earlier, fully indexed movie available through cancellation. Pinned also listed the held movie before its runtime was present and populated its runtime after the probe was released. Rust publishes new entries after the probe completes and the movie's version is verified. The paired replay establishes this ordering for new movies in one root. Partial publication of changed items, removals, and episode or season changes on pinned Jellyfin remains unverified.

Graceful shutdown records Aborted for an active pass and drops its pending follow-up. Each execution replaces the single previous result.

### HLS playback

When the client cannot direct-play a source, its device profile can offer streaming HLS with fragmented MP4 or MPEG-TS. Rust prefers eligible audio copy and uses device-profile order among otherwise equivalent offers. Both containers support video without audio, AAC-LC, and progressive 8-bit H.264 that meets the profile's conditions. Fragmented MP4 also supports copy of mono or stereo 48 kHz Opus and keeps its pre-skip in the initialization segment. An incompatible audio track can be encoded to AAC-LC at 48 kHz with one, two or six channels when the profile and budget accept that output. Audio conversion works with either copied or encoded video. If a request disables audio stream copy, AAC encoding can still satisfy an eligible HLS profile, including for an AAC source. [Pinned HLS codec selection](https://raw.githubusercontent.com/jellyfin/jellyfin/v12.4/MediaBrowser.Model/Dlna/StreamBuilder.cs) · [FFmpeg Opus fMP4 muxing](https://ffmpeg.org/doxygen/trunk/movenc_8c_source.html)

Progressive 8-bit SDR 4:2:0 HEVC Main can also be copied when the HLS profile explicitly includes HEVC and the source meets its conditions. With an effective streaming bitrate cap, copy requires a known per-stream bitrate within that cap. The catalogue reads FFprobe's stream bitrate first and falls back to the Matroska `BPS-eng` or `BPS` track tag. Pinned Jellyfin re-encoded a measured source with the bitrate unset, then copied the same picture from a tagged remux under the same native profile. FFmpeg carries HEVC in the selected TS or fMP4 container, with `hvc1` signaling in fMP4. When the selected audio alone needs conversion, the client reports `Transcode` and FFmpeg encodes AAC while copying the video. [Pinned copy preconditions](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/MediaEncoding/EncodingHelper.cs#L2189) · [Pinned bitrate probing](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.MediaEncoding/Probing/ProbeResultNormalizer.cs#L900)

The HEVC copy path includes progressive Main10 limited-range BT.2020/PQ 4:2:0 when the HEVC codec profile explicitly accepts HDR10 and its other conditions fit. The HLS master signals `VIDEO-RANGE=PQ`. The TS copy preserves the coded color and in-band HDR10 mastering and content-light metadata. The measured HDR10 output is 3840×2160 at 24 fps. Clients with SDR-only or unspecified HEVC video range use the existing H.264 conversion when FFmpeg has the required mapper. The scope here covers HDR10. HLG, Dolby Vision and container-only HDR metadata are outside the copy verification. [Pinned HDR master variants](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Helpers/DynamicHlsHelper.cs#L247-L264)

The current copy gate also checks the original container's total bitrate. At a 1 Mbps HTTP cap on Sunreef, the original WavPack made that total exceed the cap. Pinned still offered PQ copy because the HEVC track fit its video budget after allowing for AAC. Rust selected the existing SDR encode. The ordinary Streamer profile was above both limits and selected PQ copy on each server.

When a known HEVC HDR10 **video-track bitrate** exceeds the effective budget after reserving the selected output audio, Rust can encode smaller HEVC Main10 fragments. The client must explicitly offer HEVC HLS and accept HDR10. Direct Play and eligible copy take precedence. This covers progressive, limited-range 4:2:0 BT.2020/PQ up to 3840×2160 at 30 fps. The server keeps the input cadence, fits the source within the bitrate and client dimensions, and checks the advertised HEVC constraints against the planned output. The UHD output uses level 5 Main tier with a video VBV limit of at most 25 Mbps. Lower budgets or levels select smaller geometry. HDR-ineligible clients continue through the existing SDR H.264 path. [HEVC level limits](https://raw.githubusercontent.com/FFmpeg/FFmpeg/master/libavcodec/h265_profile_level.c)

The same bounded workers write PQ HLS in TS or fMP4 and copy compatible audio. FFmpeg passes decoded HDR10 mastering and content-light side data to libx265. With VA-API configured and Main10 decode and encode available, the workers use HEVC VA-API decode, P010 scaling when resizing, and `hevc_vaapi` with HDR SEI. Otherwise they use libx265. The measured path forwards source mastering and light metadata. It covers static HDR10 and retains existing handling of HLG and Dolby Vision. [FFmpeg libx265 metadata handling](https://github.com/FFmpeg/FFmpeg/blob/n8.1/libavcodec/libx265.c) · [FFmpeg VA-API HEVC encoder](https://github.com/FFmpeg/FFmpeg/blob/n8.1/libavcodec/vaapi_encode_h265.c)

Palisade uses a 166.5 Mbps video stream with the existing 4K24 PQ chart and stereo AAC. At the ordinary Streamer cap of 120 Mbps, pinned 12.4 produced 4K SDR AVC for the captured native profile even with `AllowHevcEncoding` enabled. A separate HEVC-only HTTP offer selected libx265 with SDR tone mapping. Rust preserves PQ for the ordinary HDR-capable Streamer profile in this bitrate-driven case. The physical Streamer replay used the Radeon TS path and showed the active Android 4K PQ layer, both seeks and exact resume after restart. The software TS and the 8 Mbps 1080p fMP4 results use focused HTTP and decoded-media checks. The fixture carries its mastering metadata in-band. Container-only HDR metadata remains unverified.

An MPEG-TS offer uses `TranscodingContainer=ts`, `SegmentContainer=ts` and numbered `.ts` media responses with `video/mp2t`. FFmpeg writes transport program headers for each independent segment and preserves its timestamps on the movie-relative clock. Each job marks its initial transport packets as a discontinuity for the transport continuity counters. Playlist times and elementary stream timestamps stay continuous across jobs. MPEG-TS has no initialization segment, and its first successfully prepared media segment makes the offer eligible for the same playback-session handoff as an initialized fMP4 offer. [FFmpeg MPEG-TS muxer](https://ffmpeg.org/ffmpeg-formats.html#mpegts)

At movie start, the HLS worker skips copied AAC packets whose decode time precedes the normalized movie origin. Matroska can carry a negative AAC encoder-delay packet before its reported start time. That packet would produce a negative `tfdt` value in fMP4, which Media3 rejects. AAC packets at and after zero remain byte-identical and keep their timeline, and Opus retains its pre-skip. The HTTP fMP4 replay covers the negative-start case across adjacent fragments. [Media3 unsigned decode-time issue](https://github.com/androidx/media/issues/3412)

When an AAC offer reduces more than two source channels to stereo, FFmpeg applies the pinned Jellyfin default 2× downmix boost and its normalized stereo conversion using the decoded layout and mixing metadata. The stereo conversion uses signed 16-bit samples before passing them to the AAC encoder. Pinned uses the same default blend before libfdk_aac. On the measured E-AC-3 5.1(side) source, front and surround signals stay on their own side, center contributes to both, and LFE is omitted. The same bounded AAC preroll and fragment grid apply. Other Jellyfin administrator downmix algorithms and boost settings are outside this slice. [Pinned downmix filter selection](https://raw.githubusercontent.com/jellyfin/jellyfin/v12.4/MediaBrowser.Controller/MediaEncoding/EncodingHelper.cs) · [FFmpeg resampler](https://ffmpeg.org/ffmpeg-resampler.html)

Six-channel conversion requires a known `5.1` or `5.1(side)` source and a profile that explicitly allows at least six channels within the effective bandwidth budget. FFmpeg maps the side pair to the corresponding surround channels of the standard six-channel AAC-LC configuration, preserving all six signal levels including LFE. The target is 640 kbps. The routed-HDMI Google TV Streamer profile selected six-channel WAVPack-to-AAC MPEG-TS on both servers, with progressive H.264 copy and advancing 48 kHz six-channel PCM after a seek. Adjacent TS captures preserved labeled channels and audio cadence. The fMP4 six-channel control uses HTTP. This covers a 5.1 bed. 7.1 output and bitstream passthrough are separate paths.

For progressive 8-bit SDR MPEG-4 Part 2, H.264, HEVC Main, AV1 Main or VP9 Profile 0 input, the software path uses libx264. It accepts even source resolutions up to 1920×1080 and nominal frame rates up to 60 fps. AV1 conversion requires FFmpeg with libdav1d or libaom-av1. VP9 conversion uses the native FFmpeg `vp9` decoder. Compatible AV1 and VP9 sources can Direct Play. A budget-driven encode for either reports `ContainerBitrateExceedsLimit`. Progressive HEVC Main10 with 10-bit 4:2:0 supports even source dimensions through 3840×2160. Limited-range BT.709 retains its signal while converting to 8-bit and supports source rates up to 60 fps. Limited-range BT.2020 input with a nonconstant luminance matrix and either HDR10 PQ or HLG (ARIB STD-B67) transfer maps to limited-range BT.709 at source rates up to 30 fps. The HEVC HDR10 path can retain up to 3840×2160 when the client budget supports it. The other Main10 conversions have a 1920×1080 output ceiling. Selected PGS movie burn-in uses the 8-bit SDR H.264 path described above.

For interlaced MPEG-2 or H.264, the H.264 path accepts 8-bit SDR 4:2:0 up to 1920×1080 and 30 source frames per second. The catalogue reports the stored scan type as `IsInterlaced`. Direct Play respects the profile's interlace condition. In the measured stock Web cases, the HLS offer includes `VideoCodecNotSupported` for MPEG-2 and `InterlacedVideoNotSupported` for interlaced H.264. FFmpeg decodes the source and uses `yadif=0:-1:0`, matching pinned Jellyfin's default single-rate deinterlacing with decoded field parity. The filter runs before any cadence cap, segment trim or resizing. An eligible AAC track is copied. An incompatible audio track can be converted to stereo AAC in the same worker. [Pinned deinterlacing options](https://raw.githubusercontent.com/jellyfin/jellyfin/v12.4/MediaBrowser.Model/Configuration/EncodingOptions.cs) · [FFmpeg YADIF](https://ffmpeg.org/ffmpeg-filters.html#yadif)

The default encoder for that path is libx264. With a configured VA-API device, FFmpeg uploads the progressive NV12 frames and encodes them through `h264_vaapi`. Decode, deinterlacing and any resizing on this path run on the CPU. A device failure during an already selected job follows the usual HLS error path. Double-rate deinterlacing is outside this slice.

For completed single-program MPEG-TS, the catalogue accepts local `.ts` files through FFprobe's MPEG-TS demuxer and uses the usual media identity and access rules. On Unix with FFmpeg available, the catalogue uses the shared packet index to detect discontinuities and publish the runtime when descriptor probing opens a finalized file version. The cold index is a packet scan. Later HLS offers and server restarts reuse the source-version index. For completed `.m2ts` inputs the catalogue uses the descriptor runtime and HLS builds its packet index on demand. Clock-reset splicing covers `.ts` recordings. Continuous recordings use their original FFprobe runtime and remain eligible for Direct Play as `video/mp2t`. AAC copied to fMP4 passes through FFmpeg's `aac_adtstoasc` bitstream filter to write the AAC configuration and remove ADTS framing. [FFmpeg input seek](https://ffmpeg.org/ffmpeg.html) · [FFmpeg AAC bitstream filter](https://ffmpeg.org/ffmpeg-bitstream-filters.html#aac_005fadtstoasc)

The finalized VOD index can splice up to 64 clock spans after detecting DTS jumps beyond two seconds. The supported boundary changes all timed A/V streams, keeps a stable program and stream layout, starts on a video keyframe, and has a nonoverlapping byte range. Item details, PlaybackInfo and the HLS playlist use the combined presentation runtime. A fresh playback offer uses HLS. FFmpeg's concat demuxer seeks on the continuous presentation clock and the subfile protocol confines each input span to its original bytes. Fragment workers retain their existing input preroll and muxers. They write only a generated input manifest and the requested output fragment. The source stays intact and the persisted entry contains timings and byte offsets. Reset layouts that fail these checks fail indexing so the server can retain the previous catalogue entry. This uses a new MPEG-TS cache namespace for the expanded timeline representation. [FFmpeg concat demuxer](https://ffmpeg.org/ffmpeg-formats.html#concat) · [FFmpeg subfile protocol](https://ffmpeg.org/ffmpeg-protocols.html#subfile)

#### Growing local recordings

On Unix a trusted recorder can place a regular sidecar named `<filename>.ts.recording` next to a single-program recording. The catalogue can discover a probeable prefix while the writer keeps appending. Keep the program and tracks fixed and append to the same file in place. The server checks the canonical path, device and inode and rejects replacement, shrinkage and changes detected at the same size. The producer must leave previously written bytes intact. Close the writer before removing the marker.

PlaybackInfo advertises an infinite HLS source with no fixed runtime while the marker is present. The video path supports compatible H.264 copy or the scoped software SDR H.264 encode, with compatible AAC copy or silence. A playback offer uses one existing FFmpeg worker slot to read the file sequentially from the beginning and feed the negotiated fMP4 or MPEG-TS muxer. At the current end of the file the worker waits for more bytes. FFmpeg publishes complete segments, keeps a 30-segment playlist plus deletion grace on disk, and normalizes large MPEG-TS clock jumps onto the rolling playback timeline. Seek is limited to the available window. Offer cancellation, expiry and shutdown stop the worker and release its output.

After marker removal the existing offer drains the file, writes `EXT-X-ENDLIST`, and can still serve the retained window. The live offer leaves VOD completion and resume positions alone. After a normal administrator item refresh, fresh offers use the finalized runtime and the recorded clock layout. Growing offers never write to the persisted VOD packet index. [FFmpeg timestamp discontinuity correction](https://ffmpeg.org/ffmpeg.html) · [FFmpeg HLS muxer](https://ffmpeg.org/ffmpeg-formats.html#hls-2)

#### Local TCP test feed

Add `--live-ts 127.0.0.1:19080` to `serve` with a Movies root to expose one **Live MPEG-TS** item. This option accepts a numeric loopback socket address with a nonzero port. The operator runs a listener that sends raw single-program MPEG-TS. Startup uses a bounded FFprobe connection to read the actual streams. Have the listener running before starting Rust and ready for another connection after the probe. FFmpeg's single-client TCP listener needs a new invocation after the probe disconnects. [FFmpeg TCP protocol](https://ffmpeg.org/ffmpeg-protocols.html#tcp)

The item inherits Movies library access. Playback negotiates an infinite authenticated HLS offer using the same rolling worker as a growing recording. The client receives a server HLS URL and the source has no fixed runtime. Active playback offers for the configured feed share one upstream TCP connection. Each offer keeps its own FFmpeg job, negotiated rendition, playback clock, token and segment URLs. A viewer who joins later starts near the current feed position. Use a stable program with repeated stream headers and regular video keyframes so FFmpeg can discover it from an in-progress stream.

On EOF, a socket error, or five seconds without a read, the shared input retries the same address within 30 seconds of the last received bytes. Active viewers keep their FFmpeg process, initialization and HLS sequence. A browser can exhaust its buffered media while the feed is offline. FFmpeg normalizes a large source clock jump when media returns, and active offers can resume without new negotiation. The input coalesces small TCP reads before publishing to a bounded queue. A viewer that falls behind the queue fails its offer and releases its worker slot. Stop and session cancellation release each viewer's job. The last viewer closes the upstream connection or cancels reconnect, and a fresh feed run waits for the old socket to close. Exhausting the reconnect window fails all attached offers and releases their scratch. The feed makes no VOD index entries and playback leaves VOD progress alone. The feature covers a local test feed with a stable program. Tuner integration, remote feeds and program changes are separate paths.

Compatible H.264 stays on Direct Play or stream copy when its effective constraints fit. H.264 can be copied when audio conversion is the only incompatibility. A lower streaming bitrate, an effective resolution or frame-rate cap, or an incompatible level can require video encoding. Negotiation selects the lowest supported H.264 High level from 3.1, 3.2, 4.0, 4.2, 5.0 and 5.1 that fits the offered picture and macroblocks per second. At 1920×1080, 30 fps fits level 4.0 and 59.94 or 60 fps needs level 4.2. At 3840×2160, 24 fps needs level 5.1. If an explicit HLS cap changes the normalized dimensions, the selected level may increase within the device profile. The profile must explicitly accept H.264 in the selected HLS container and allow the output codec properties and audio track. The server reserves peak AAC bandwidth or a 510 kbps mono/stereo Opus allowance, plus mux overhead, before setting the video VBV cap. It declines requests below its minimum video budget. [AVC macroblock limits](https://github.com/FFmpeg/FFmpeg/blob/n8.1.1/libavcodec/h264_levels.c#L34-L42) · [Opus encoder bitrate range](https://www.rfc-editor.org/rfc/rfc6716.html#section-2.1.1)

By default FFmpeg decodes, scales, reduces bit depth and encodes HEVC Main10 in software. With a configured VA-API device and Main10 decode support, a HEVC Main10 encode that retains cadence uses HEVC hardware decode, `scale_vaapi` and `h264_vaapi`. SDR scales to 8-bit NV12 on the device. Explicit limited BT.709 is carried through to the output. SDR with unknown color properties stays unspecified. HDR10 and HLG can scale to P010 on the device, download the packed picture directly into CPU `tonemapx`, and upload SDR NV12 for hardware encode. Presentation trimming, AAC handling and fMP4 muxing stay on the CPU. Cadence reduction uses software decode and filters, plus hardware encode when configured. The same device and CPU filter paths apply to eligible 8-bit AVC and HEVC. A job failure in an already selected hardware session follows the normal HLS error and retry path.

For a zero-based HEVC Main10 Matroska source with HDR10, BT.709 or unspecified SDR color, fMP4 HLS with H.264 and encoded AAC can publish its fixed VOD timeline from the indexed runtime when burn-in is off. The timeline is independent of encoder selection and works when the source keyframes are farther apart than an output fragment. For UHD HDR10 input, the first six seconds and the six-second window containing the requested resume position use two-second fragments. The init request retains its one completed fragment for repeated browser startup requests. A different media request or session stop releases it. Encoders seek to the preceding source keyframe and trim to the fragment's presentation boundaries. Software HDR10-to-SDR output above 1080p uses four FFmpeg filter threads where the process can use at least six logical CPUs. Packet copy and other timing paths keep the packet index. The [cold-start Docker check](../qa/server/hdr10_startup.py) disables packet scans and decodes both an initial and a sought fragment. `--untagged --long-gop` exercises sparse source keyframes. `--uhd --resume` exercises the shorter resume window, the initial job count and the AAC join.

On a configured VA-API device, startup probes native PQ-to-SDR `tonemap_vaapi` with a synthetic frame. For the UHD fast-start path, a successful probe lets FFmpeg keep HEVC decode, P010 scaling, tone mapping and H.264 encode on the device. The filter outputs limited-range BT.709. Other VA-API jobs use the existing CPU tone mapper when applicable. In Docker pass the render node with `devices`, grant the container user the host render group's numeric GID with `group_add`, and pass `--vaapi-device` to `serve`. [Jellyfin Intel acceleration guide](https://jellyfin.org/docs/general/post-install/transcoding/hardware-acceleration/intel/)

For this native UHD path at the source cadence, the opening and resume windows are followed by two three-second fragments before returning to the six-second grid. This gives the browser time to accumulate playable media before requesting a longer encode. The media handler can start one next fragment before sending the current response body. The next request joins that work. A nonsequential request drops an obsolete speculative job unless a foreground request already joined it. Speculative jobs leave a worker slot available at admission and release their files on Stop or session expiry.

For the primary progressive HEVC Main10 track in Matroska, the catalogue can fill missing matrix, transfer and primaries from the first decoded keyframe. This applies to ordinary 10-bit 4:2:0 HEVC. The supplemental FFprobe call uses the selected stream index, a 16-packet interval, two decoder threads and a five-second timeout. The stream probe's known values retain precedence, range comes from the stream probe, and fields still unspecified remain unset. The merged descriptor is reused by item details and PlaybackInfo for the indexed file version. It feeds the same BT.709, PQ and HLG negotiation as a complete stream probe. Complete color metadata and Dolby Vision skip the supplemental call. A supplemental error retains the ordinary stream descriptor, and cancelling indexing also stops the supplemental process. [FFprobe frame and interval options](https://ffmpeg.org/ffprobe.html)

Progressive limited-range HEVC Main10 with unspecified matrix, primaries and transfer can also use software H.264 HLS. With no HDR metadata, FFmpeg reduces bit depth without tone mapping and keeps the unspecified color fields on output. Signaled HDR and Dolby Vision still follow their own rules. This path can start from the catalogue timeline under the same conditions as tagged SDR. Use `qa/server/hdr10_startup.py --untagged` to check the negotiated and decoded output with packet scans disabled.

This untagged Main10 encode uses Jellyfin's HEVC-to-AVC and 10-to-8-bit bitrate allowances when the source track rate is known. Client limits, reserved audio and mux overhead, and the selected H.264 level still bound the encoder. The output remains CRF 23 with a VBV ceiling. [Pinned bitrate calculation](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/MediaEncoding/EncodingHelper.cs#L2445-L2566)

HEVC HDR10 to H.264 uses the streaming bitrate budget at all negotiated output sizes, up to the client video cap, AVC level limit and server's 50 Mbps ceiling. An 8 Mbps request with stereo AAC can use a 7.024 Mbps video ceiling and reports 7.28 Mbps combined in Playback Info. This is a rate budget for variable bitrate output. Run `qa/server/hdr10_startup.py --uhd --downscale --resume` to verify the 1080p rendition and its reported budget.

Stock Web's Playback Info reads `GET /Sessions?DeviceId=…` for its active HLS offer. The response is scoped to the authenticated session and device and includes the current item and planned codecs, dimensions, audio channels, bitrate and transcode reasons. The Web overlay uses its own decoded dimensions and displays the target bitrate from the server. Stop releases the offer. This endpoint covers the current device's streaming info. [Pinned Web Playback Info](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/components/playerstats/playerstats.js#L87-L162)

Limited-range BT.709 AV1 Main and VP9 Profile 0 can also use VA-API decode, NV12 scaling and H.264 encode. The configured device must report the corresponding Profile 0 VLD entry point through `vainfo`, and FFmpeg must include the native decoder. FFmpeg receives explicit source BT.709 properties on the decoded frames for software filtering or at the VA-API scaler. Both encoders signal them on output. An already selected hardware session uses the same HLS failure and retry behavior as Main10.

HDR10 and HLG use Jellyfin FFmpeg's `tonemapx` BT.2390 filter in both modes. For each measured source, pinned 12.4 ran that software filter for both values of `EnableTonemapping` with hardware acceleration off. Rust enables conversion when the installed filter is available and negotiation needs a supported H.264 encode. Without that filter, clients that require the encode receive NoCompatibleStream. An eligible HDR client can Direct Play the original, and the measured SDR copy routes continue using the original packets.

Dolby Vision Profile 8.1 with an HDR10-compatible base layer uses the existing PQ path when the client needs SDR H.264. The HEVC Main10 descriptor must report profile 8, base compatibility ID 1, a base layer and RPU, no enhancement layer, and the supported limited-range BT.2020 PQ signal. The stream is advertised as `DOVIWithHDR10`, so clients that explicitly accept it can Direct Play the intact source. This conversion covers the HDR10-compatible base layer as measured with Jellyfin FFmpeg 8.1.3. [Jellyfin stream range classification](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Model/Entities/MediaStream.cs#L739)

Dolby Vision Profile 5 uses RPU-aware `tonemapx` for SDR H.264. The progressive HEVC Main10 descriptor must report profile 5, compatibility ID 0, a base layer and RPU, no enhancement layer, and IPTPQc2 or unspecified matrix signaling. FFmpeg reshapes the planar 10-bit picture before resizing it. With VA-API selected, it downloads P010 after hardware decode, maps on the CPU and uploads NV12 for hardware encode. The stream remains `DOVI` for an explicitly compatible Direct Play profile. A required SDR encode without the RPU-aware mapper reports NoCompatibleStream. Profile 5 evidence covers RPU reshaping and BT.2390 on the tested input. Other Dolby Vision profiles and dynamic SDR trims are outside this scope.

Progressive AV1 Main and VP9 Profile 2 HDR10 with 10-bit 4:2:0, limited range and BT.2020 PQ can use the HDR10-to-SDR path at source sizes up to 3840×2160 and rates up to 30 fps. Rust advertises the source as `HDR10` and preserves Direct Play for an eligible client. An H.264 encode uses the existing AV1 software decoder selection or native FFmpeg `vp9`, with the same `tonemapx` path as HEVC PQ. With cadence retained, the corresponding AV1 Profile 0 or VP9 Profile 2 VA-API decode capability enables device decode and P010 scaling, CPU mapping, and VA-API H.264 encode. A lower cadence or unavailable device decode uses software. The FFprobe descriptor must identify the PQ transfer. VP9 WebM can carry that field and static HDR metadata in the container. The measured paths cover HDR10 PQ for these codecs. [Matroska/WebM Colour fields](https://www.matroska.org/technical/elements.html)

PlaybackInfo reads size limits from `Width` and `Height` maxima on the H.264 codec profile, using `LessThanEqual` conditions. A top-level `MaxHeight` in the PlaybackInfo body or query has no effect. An already negotiated HLS encode can also receive explicit `MaxWidth`, `MaxHeight`, or `Height` on its playlist request. Those parameters can tighten the profile's bounds before the first playlist or fragment selects the output size for the session.

A `VideoFramerate` maximum on the H.264 codec profile can reduce the rate. The HLS encode offer includes the effective `MaxFramerate`. An explicit `MaxFramerate` on the negotiated HLS URL can tighten the rate before the output is selected. A top-level `MaxFramerate` in PlaybackInfo does not set a cap. All fragments in a Rust session use the same selected size and rate. FFmpeg keeps source picture timestamps when retaining cadence and uses its `fps` filter on the source clock before trimming when a lower rate is required. Rate reduction supports caps of at least 1 fps. [FFmpeg fps filter](https://ffmpeg.org/ffmpeg-filters.html#fps)

When the requested video budget is below the known video stream bitrate or stream bitrate is unavailable, Rust uses Jellyfin's measured H.264 SDR width tiers based on video bitrate and effective frame rate. Sizing uses the client budget after nominal audio and before the local VBV cap. If the bitrate-derived width is tighter than the client width or supplies a missing width, it takes precedence over the height bound. With stream bitrate headroom, supplied width and height constrain the output directly. Paired bounds round coded dimensions down to even values, and the output sample aspect ratio preserves display aspect after rounding. An effective odd height with no width bound fails the HLS media request, as it does upstream. The user policy and the source's transcoding capability expose Web's Quality control for supported Direct Play sources. [Jellyfin resolution normalizer](https://github.com/jellyfin/jellyfin/blob/master/MediaBrowser.Model/Dlna/ResolutionNormalizer.cs)

For the HEVC HDR10 encode above 1080p, sizing always applies the video budget tiers and honors both client dimension bounds. It preserves the source aspect ratio and stays within its dimensions. If the client omits a level limit this path permits High 5.1. A level cap of 5.0 limits output to 2560×1440, and 4.2 limits it to 1920×1080. A declared H.264 video bitrate ceiling also limits sizing and the encoder cap. Output above 1080p has a 50 Mbps local peak ceiling after the usual budget allowances. At or below 1080p the existing peak limits apply. Radeon UHD encoding uses VBR with a nominal target below the peak to avoid CBR padding.

The offer uses Jellyfin's `TranscodingUrl` and `TranscodingSubProtocol: hls` fields. Stock Web reports `Transcode` for this route, as it does against upstream. The VOD playlist points to an authenticated fragmented-MP4 initialization segment and numbered media fragments. Copy jobs cut on decode timestamps and use the packet index to follow source keyframes spaced at least six seconds apart. Software encoding trims on presentation timestamps and starts each fragment with a closed GOP. Both paths preserve the zero-based timeline across startup, seeks, and resume.

For a zero-origin SDR Main10 Matroska source with a known runtime, the software fMP4 H.264 and AAC encode can publish a VOD playlist directly from the catalogue duration. Its six-second presentation boundaries keep a sub-second ending with the preceding fragment. Each worker still seeks using FFmpeg and trims the video and audio to the advertised interval. Subtitle burn-in, video or audio copy, and paths with other timing constraints use the packet index.

An index-backed HLS playlist scans packet metadata on a cache miss. On Unix, the in-process index is keyed by canonical path, device, inode, size, mtime, and ctime. It contains the source timestamp origin, the last packet end for each audio/video stream, and the presentation and decode timestamps of video keyframes. A playback session selects its own streams and derives its own cuts and duration from that index. The server retains the 16 most recently used indexes, with a limit of 65,536 allocated keyframe slots and 64 streams per retained source. Larger scans can serve the waiting sessions.

The server database also retains the 16 most recently completed distinct indexes, with a 4 MiB payload limit per index. A restarted server can reuse a successful scan for the same Unix source identity, index schema and reported FFprobe version. Missing, oversized or unreadable cache data falls back to a fresh scan. Every playback offer continues to check authorization and the current source version.

Concurrent requests for the same source version share a cold scan. Cancelling one requester leaves the scan available to other waiters. The last requester cancels the scan if it is still running. A failed probe can be retried. If the file changes while FFprobe is running, the server discards that scan. An HLS offer binds the selected streams to the catalogue's file version before the first playlist request. An identity change returns HTTP 409 for all its playlist and fragment requests. After a successful item refresh, a new PlaybackInfo request negotiates from the new streams and the playlist uses their updated timing.

Each fragment request starts FFmpeg near the requested keyframe and packages its interval. Software H.264 encoding supports windows up to 12 seconds and generates the initialization header near the requested resume position. The muxer split threshold includes the seek's absolute position so a scene-change keyframe stays inside its requested fragment. Audio conversion uses up to two AAC frames of preroll and one frame of lookahead at each interior boundary so the AAC overlap retains signal at the join. FFmpeg discards the extra encoded packets and keeps the fragments on one AAC frame grid. Copied video stops at its decode-time cut. The server retains the derived timeline and the small initialization header for the session. Scratch holds work in progress and is removed once the response opens the fragment. The scanner and packaging jobs share four worker slots.

Concurrent requests for the same fragment share a worker. The worker keeps running while it has a requester. Disconnecting the last requester cancels and reaps it. A stop report, an active-encoding cancellation, logout, idle expiration, or graceful shutdown cancels the session's jobs. Failed requests can be retried. Idle sessions expire after 30 minutes. Sparse keyframes make individual fragments larger. Input seek efficiency depends on the file's seek index and demuxer.

#### Adaptive HLS for bundled Web

For eligible bundled Web VOD sessions encoding H.264 to fMP4, the master playlist offers the negotiated rendition first and one lower rendition. The primary must be taller than 540 pixels and have at least a 1.5 Mbps video budget. The lower output fits within 854×480 and one third of the primary video budget, capped at 2.5 Mbps. Its cadence, selected audio, timeline, authorization and play session are shared. Each rendition has its own init segment and starts bounded FFmpeg work on demand. Stopping the session cancels work for both.

Stock Web's HLS player chooses when to switch. A healthy seek in Chromium stayed at 1080p. A controlled link slowdown and a separate delay before high-quality FFmpeg jobs triggered a switch to 480p as playback advanced from its existing position. The encoder impairment took over 50 seconds to recover with the tested player's retries. In a two-viewer SyncPlay replay, the impaired viewer switched while the other kept its rendition. Both stayed in the same group and resumed aligned playback. Initial stalls before a first picture and other client players remain unverified. The current scope covers H.264 video encoding without subtitle burn-in. Playback Info's target describes the last prepared rendition, which can be ahead of the frame on screen.

Run the stock Web replay with `PYTHONDONTWRITEBYTECODE=1 uv run --offline --script qa/server/adaptive_quality.py --syncplay --evidence .private/server-qa/adaptive-group`. For the single-viewer worker-delay case, replace `--syncplay` with `--impairment encoder`. [Replay script](../qa/server/adaptive_quality.py).

#### Distributed transcoding proposal

The [distributed transcoding proposal](distributed-transcoding.md) describes LAN worker pools for eligible VOD fragment jobs and records the Intel VA-API and remote RTX feasibility results.

#### Future work: shared HLS encodes

In a SyncPlay watch party, several viewers may request the same encoded segment. Today a configured live TCP feed can share its upstream connection while each playback offer owns its encoding worker. The proposal is to share one FFmpeg job and its output across eligible sessions requesting the same rendition and segment.

Sharing requires the same source version, normalized output settings, selected tracks, subtitle delivery and burn-in settings, and timeline and segment boundaries. Each viewer would keep their own authorization checks and session URLs. SyncPlay would still coordinate playback timing. A late join or seek could reuse matching work and start separate work for a different segment. Cancelling a request or stopping a viewer would release only that viewer's interest. The last viewer would release the shared work, worker and scratch.

For acceptance, count FFmpeg jobs while two independently authorized viewers request the same segment concurrently. Expect one job for identical plans and a separate job when the audio track or burn-in differs. Check that a late join can follow the group, a seek requests the intended segment, stopping either viewer preserves the other's playback, and final Stop removes the worker and scratch.

## Verification

Use the [transcoding coverage matrix and HTTP benchmark](transcode-matrix.md) for a bounded replay against the packaged server. It includes quick playback checks, extended decoded coverage, offer-only cases and links to separate native and Web replays.

```sh
cargo build --locked -p jellyfin-server
python qa/server/smoke.py
```

The HTTP check uses two accounts and tests sign-in, browse, playback negotiation, HEAD and range bytes, progress isolation, logout, and identity and resume across restart. It uses synthetic movies in a disposable directory.

For the client replay, install Docker and Chromium and set up the Android emulator image listed in the [visual QA runbook](../qa/visual/README.md#android-playback-lifecycle-replays).

```sh
JELLYFIN_APK_OUTPUT="$PWD/target/server-qa-candidate.apk" mise run android:build -- x86_64
uv run --script qa/server/smoke.py --browser "$(command -v chromium)" --apk target/server-qa-candidate.apk
```

The replay uses the pinned upstream fixture image and copies its stock Web assets for the Rust server. It extends synthetic Signal to six minutes so the same real seek and stop gesture produces a resume point on both servers. Chromium signs in, opens Signal from Movies, direct-plays, seeks, and stops. The check restarts Rust and confirms the saved tick position. The same Rust APK then opens the Continue Watching card on upstream and on restarted Rust and checks that playback starts near the Web stop time and advances. Omit `--apk` to run the Web replay alone. Each run prints its evidence directory under `target/server-qa`.

### Episode replay

```sh
python qa/server/episodes.py
uv run --script qa/server/episodes.py --browser "$(command -v chromium)" --apk target/server-qa-candidate.apk
```

The HTTP replay uses the Night Shift fixture and adds another season and a flat series. It checks parent IDs, ordering and pagination, account isolation, resume and Next Up across restart, and a successor across the season boundary. The client replay keeps the existing first season and extends Departure to six minutes. With Arrival already played, stock Web opens Season 1, seeks in Departure, and stops. The check restarts Rust and verifies the same IDs and partial watch state. Rust Android resumes Departure from Continue Watching and completes it. Stock Web then displays Return in Next Up. Omit `--apk` to complete the episode over HTTP during a Web-only iteration. The replay records results and screenshots for both servers under `target/server-qa`. Save receipts needed beyond the run in private persistent storage.

### Remux replay

```sh
python qa/server/remux.py
uv run --script qa/server/remux.py --browser "$(command -v chromium)"
```

The HTTP check verifies that the copy-only offer respects client capabilities, then reconstructs fragmented MP4 and compares normalized input and output packet hashes and decode timestamps for both tracks. It decodes fragments independently with variable GOPs and B-frames. It checks playlist duration, byte ranges, retry after an FFmpeg input error, and job and scratch cleanup after explicit cancellation, disconnect, and server shutdown. The cancellation check holds owned processes to test two requests for the same fragment, a disconnected playlist scan, and a discontinued seek while a different fragment remains active.

The browser replay uses stock Web from the pinned upstream image in Chromium. Relay is a synthetic six-minute H.264/AAC FLV. Chromium requests fragmented-MP4 HLS without overriding its capabilities. On both servers Web starts, seeks, stops, and resumes after a server restart. The replay records the negotiated offer, playlist and segment requests, reported play method, decoded playback, and upstream FFmpeg copy mappings.

For the long-source replay, run:

```sh
uv run --script qa/server/long_remux.py --browser "$(command -v chromium)"
```

The 42-minute Relay has uneven keyframe spacing. Stock Web starts, seeks forward and then backward using the playback slider, stops, and resumes from Continue Watching after restart on each server. The replay captures presented frame time, playlist spacing, fragment requests and bytes delivered, scratch size at each checkpoint, and FFmpeg's copy intervals. Assertions compare completed startup work with the size and duration of the source and check that the new seek jobs read windows near the requested position. The fixtures and scratch are disposable. Preserve compact results and selected screenshots in private persistent storage.

### Audio conversion replay

```sh
uv run --script qa/server/audio_conversion.py --browser "$(command -v chromium)"
```

Pulse is a 15-minute H.264 Matroska fixture with default DTS audio and an alternate AAC track. Stock Web supplies its ordinary Chromium device profile and selects the DTS track. The replay inspects the negotiated offer, verifies Chromium is presenting video and decoding unmuted audio at each checkpoint, then checks stop and resume after restart on both servers. It compares the coded H.264 slices with the source and decodes representative pairs of adjacent fragments. A flashing square and corresponding audio pulses measure alignment. The alternate track uses a different tone to verify track selection. The Rust checks also assert contiguous AAC packet timestamps, bounded seek jobs, and cleanup of a held audio conversion after cancellation.

### Software video encoding replay

```sh
uv run --script qa/server/video_transcode.py --browser "$(command -v chromium)"
```

Beacon is a 15-minute Matroska fixture with MPEG-4 Part 2 video and stereo AAC-LC. Stock Web requests H.264 fMP4 HLS using Chromium's normal device profile. The replay checks the first presented picture, two slider seeks, persisted stop ticks, and restart resume on both servers. It verifies independently decodable H.264 fragments, original AAC packet hashes, and flash-to-tone timing in adjacent fragments. A separate HTTP-only mono device profile converts the stereo track to mono AAC-LC on both servers. The Rust check also inspects encoder seek and trim ranges, serves a bitrate-capped fragment, and cancels a held libx264 worker through ActiveEncodings.

### E-AC-3 5.1 downmix replay

```sh
uv run --offline --script qa/server/eac3_downmix.py --browser "$(command -v chromium)"
```

Soundfield is a 306-second H.264 MKV with a 48 kHz E-AC-3 `5.1(side)` default track and an AAC-LC stereo alternate. Stock Chromium Web under Auto quality excludes E-AC-3 from MKV Direct Play and supplies a two-channel HLS target. Both servers copy the H.264 video and deliver stereo AAC-LC. The replay checks channel levels and clipping against six distinct input signals, aligns the center pulse to video flashes, and measures packet and signal continuity over fragment joins. It seeks in both directions and resumes after restart. The audio menu selects the alternate and returns to the surround track. The replay monitors the actual alternate tone from a disposable PipeWire sink supplied through `PULSE_SINK`. The HTTP checks exercise both-stream copy, B-frame video order, cancellation and revocation of an existing downmix offer.

### TrueHD 7.1 downmix replay

```sh
uv run --offline --script qa/server/eac3_downmix.py --browser "$(command -v chromium)" \
  --truehd-bed /path/to/eightfold-bed.thd
```

Eightfold uses the same replay with a 48 kHz TrueHD `7.1` bed. The four-second elementary fixture has distinct front, center, LFE, side and rear signals, with a center pulse every two seconds. The replay checks the embedded layout and the eight decoded channels before playing. It repeats the elementary stream before muxing it into Matroska alongside the synthetic H.264 picture and stereo AAC alternate. This lets FFmpeg generate the TrueHD timestamps from the full sample sequence. The replay records the measured video bitrate as a Matroska `BPS` track statistic. In the untagged trial, pinned offered audio conversion but re-encoded the video when the video stream bitrate was unknown. The track statistic exercises copy with the ordinary stock Web device profile. Generate the bed with a TrueHD encoder that supports 7.1. The installed FFmpeg encoders support up to 5.1. [Pinned bitrate normalization](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.MediaEncoding/Probing/ProbeResultNormalizer.cs) · [Pinned video copy conditions](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/MediaEncoding/EncodingHelper.cs#L2189)

At Auto, stock Chromium Web selects the TrueHD track and requests stereo HLS. The existing FFmpeg path copies compatible H.264 and converts the decoded TrueHD bed to AAC-LC. Front, side and rear signals contribute to their own side, center contributes to both, and LFE is omitted under the tested default stereo mix. The replay checks coded H.264 slices, per-channel gains, both surround pairs across joins, timing against the center pulse, forward and backward seeks, and resume after restart. Selecting the stereo AAC alternate avoids audio conversion. Use a disposable stereo sink through `PULSE_SINK`. The replay covers the channel-based 7.1 bed. Object rendering, passthrough and other device audio settings are outside this measurement.

Rust kept the sampled AAC packet clock contiguous with the ordinary 1 ms Matroska fixture. Independent workers can round TrueHD timestamps to slightly different PCM phases. The forward-seek dip repeated against continuous source PCM and pinned AAC at the same absolute time. The measured shift reached eight input samples before AAC, with the affected tone recovering after one AAC frame. Changes to FFmpeg's asynchronous resampling thresholds preserved the shift on host FFmpeg n9.0.2 and Jellyfin FFmpeg 8.1.3. This measures a short tone window. The separate sample-precision Matroska HTTP replay preserved alignment at the tested cuts. Pinned occasionally restarted a neighboring fragment after a seek with an audio timestamp gap, which the replay records with the measured duration.

The same payload muxed with a seven-sample audio delay had identical TrueHD packet PTS and DTS in 1 ms Matroska, while the 48 kHz MP4 control exposed the delay. Starting a new sample counter from FFmpeg's first decoded PTS preserved the seek offset. Rounding to the fixture's known sample grid aligned its tested cuts. The tested 1 ms packet timestamps leave that phase ambiguous. The bounded worker still uses its existing audio path. Recovering a stable relative phase across seeks would require a source-clock anchor and rules for audio gaps and offsets.

### Combined software video and audio encoding replay

```sh
uv run --script qa/server/dual_transcode.py --browser "$(command -v chromium)"
```

Survey is a five-minute 1920×1080 Matroska fixture with HEVC Main at 24 fps and stereo AC-3. Unmodified Web in Chromium naturally requests H.264/AAC fMP4 HLS and reports `Transcode`. Pinned Jellyfin 12.4 uses libx264 and libfdk_aac. Rust uses libx264 and the native AAC encoder. The replay verifies presented frames and advancing unmuted audio at startup, after forward and backward slider seeks, and on Continue Watching after server restart. It decodes adjoining fragments and measures flash-to-tone alignment. The Rust check also verifies contiguous audio packet timestamps, bounded FFmpeg input and trim intervals, and cleanup on stop and cancellation. An HTTP-only case checks an explicitly capped 1280×720 level 3.1 output and its combined bitrate budget.

### Native Android Media3 transcode replay

```sh
uv run --offline --script qa/server/android_transcode.py --apk /path/to/x86_64.apk --reference-only
uv run --offline --script qa/server/android_transcode.py --apk /path/to/x86_64.apk --rust-only
```

Use the Android 37 x86_64 Google Play emulator from the [visual QA runbook](../qa/visual/README.md#android-playback-lifecycle-replays), with a separate isolated ADB daemon for each invocation. The app sends its ordinary device profile through a recording relay. Survey is the existing 1080p24 HEVC Main and stereo AC-3 control. Tenfold uses 10-bit HEVC Main 10 with distinct rendered seek markers and the same AC-3 audio. The emulator advertises an eight-bit HEVC ceiling and accepts AC-3 for eligible Direct Play.

The original Android APK advertises only MPEG-TS video HLS and the current app advertises MPEG-TS first and fMP4 second. Both can negotiate MPEG-TS H.264/AAC for Tenfold. An earlier fMP4-first run on pinned failed before the first picture because its first audio fragment carried a negative decode time in `tfdt`, which Media3 1.11.1 rejects. [Pinned profile ranking](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Model/Dlna/StreamBuilder.cs#L763) · [Media3 negative decode time issue](https://github.com/androidx/media/issues/3412)

The replay checks actual PlaybackInfo requests, original ranges or HLS delivery, the reported playback method, Media3 decoder input types, and advancing decoded PCM on the app's Android audio track. It checks moving rendered frames at startup and after both timeline seeks, then Stop and resume after a server restart. Tenfold's Continue Watching replay checks the decoded return marker as well as the playhead.

Run the original APK with `--capture-media` to inspect its actual playlists and TS responses. Pinned 12.4 used three-second segments and a 10-second transport decode-time offset on Tenfold. Rust used six-second keyframe-bounded segments on the movie-relative clock. Media3 reported movie time on both servers. The transport HTTP check measures independently decodable starts and packet continuity, including in a copied B-frame GOP, and cancels a live FFmpeg job. The existing fMP4 check still exercises copied AAC with negative initial decode time.

```sh
uv run --offline --script qa/server/android_transcode.py --apk /path/to/original-ts-only.apk --capture-media
uv run --offline --script qa/server/hls_ts.py
uv run --offline --script qa/server/remux.py
```

The current Media3 APK also plays Breakwater on the Android 37 x86_64 emulator. This 300-second Matroska source has 1080p24 HEVC Main, a default WavPack 5.1(side) track and a stereo AAC alternate. The ordinary app profile accepts the HEVC picture and does not advertise WavPack. It chooses stereo AAC HLS with TS first. Pinned 12.4 and Rust copy the HEVC picture, convert stream 1 to AAC and report `Transcode`. The paired replay verifies moving picture and decoded PCM, both timeline seeks, and the exact saved position in the restart PlaybackInfo request. Captured TS pairs are independently decodable and contain matching coded picture slices from the source. The same APK Direct Plays a control containing the AAC alternate and the same picture. The focused HTTP replay selects that alternate explicitly, checks an HEVC-capable fMP4-only profile, and cancels a held HEVC-copy worker. [Media3 Matroska codec support](https://github.com/androidx/media/blob/1.11.1/libraries/extractor/src/main/java/androidx/media3/extractor/mkv/MatroskaExtractor.java)

Pass `--coded-color` to replay the original Tenfold layout. Its HEVC VUI carries limited-range BT.709. Its Matroska Colour element carries matrix and range and omits transfer and primaries. On this source pinned 12.4 leaves both missing wire fields unset and still delivers BT.709 H.264/AAC. Rust recovers both fields during indexing. The HTTP comparison independently checks the Matroska and coded fields and compares decoded color against a packet-identical remux with complete container tags.

```sh
uv run --offline --script qa/server/android_transcode.py --apk /path/to/x86_64.apk --coded-color
uv run --offline --script qa/server/coded_color.py --android-wire /path/to/pinned/Tenfold/seek/android-wire.json --reference --deliver --check
```

### Native Android 4K HDR10 replay

Beaconlight is the same 4K24 HDR10 PQ and stereo AAC chart used in the stock Web replay. The physical Google TV Streamer running Android 14 uses a 32-bit Android ABI. In both native pairings its ordinary profile accepted original-byte Matroska Direct Play, and the MediaTek HEVC decoder received limited-range 10-bit BT.2020/PQ. During playback on both servers, the Android compositor showed the QA video surface as a 3840×2160 PQ output layer carrying HDR metadata, with HDR conversion configured for passthrough. External HDMI signaling and panel luminance are outside these captures.

Sunreef uses Beaconlight's identical coded picture, a measured video bitrate tag, default WavPack 5.1(side) and a stereo AAC alternate. The Streamer's ordinary profile excludes WavPack and offers HEVC and AVC in TS first. Pinned advertised PQ HEVC plus an SDR AVC variant, and the app selected PQ. Rust offered PQ HEVC on the same profile. Both delivered the original HEVC picture slices and converted stream 1 to stereo AAC. The TV replay checks advancing decoded PCM and picture, the 3840×2160 PQ layer, both seeks, and exact resume after server restart. Pixel samples, HDR10 static metadata and adjacent fragment A/V timestamps also matched the expected source. The compatible AAC control uses Direct Play. The HEVC fMP4 offer and SDR-only HDR fallback have separate HTTP coverage.

The Android 37 x86_64 emulator advertises SDR and 8-bit HEVC. With the ordinary app at Auto, pinned and Rust send 3840×2160 at 24 fps as H.264 High 5.1 in MPEG-TS HLS. Both tone-map the HDR10 chart to limited-range BT.709 and copy the selected AAC. Media3's goldfish AVC decoder accepted the 4K format and rendered to the emulator viewport. The native replay checks advancing picture and PCM, both seeks and exact Continue Watching resume after server restart. The earlier Rust fMP4 replay covered the copied AAC start-time fix at 1920×1080.

The 8 Mbps stock Web replay and a level-4.2 HTTP profile deliver 1920×1080. The 1.5 Mbps HTTP replay delivers 1280×720, and a level-5.0 cap delivers 2560×1440. The HTTP regression also checks a 720p source at Auto, HDR10 Direct Play and copy, and cancellation of an active 4K worker.

```sh
uv run --offline --script qa/server/uhd_avc.py --ffmpeg /path/to/jellyfin-ffmpeg
```

### High-frame-rate software playback replay

```sh
uv run --script qa/server/high_framerate.py --browser "$(command -v chromium)"
```

Cadence is a five-minute 1920×1080 HEVC Main and stereo AAC-LC Matroska fixture generated at 60000/1001 fps. The ordinary Chromium Web profile sends an H.264 level ceiling of 5.2 and no frame-rate ceiling. In a separate Chromium pass the harness adds a 30 fps H.264 codec condition to PlaybackInfo. Both servers deliver 1080p in the browser cases. Pinned emits High level 5.1 in both, while Rust emits High level 4.2 at retained cadence and 4.0 with the profile cap. The replay checks decoded frames and advancing audio at startup, after both slider seeks, and from Continue Watching after restart. Frame markers, PTS steps, matching AAC packets and the flash-to-tone offset distinguish retained cadence, frame drops and duplicated pictures at fragment joins. HTTP checks cover an encoded stream's explicit HLS rate cap, an ignored PlaybackInfo field, and exact 60 fps AVC Direct Play and copy paths. The Rust run checks FFmpeg's local seek windows, output level and job cleanup. Use `--mode` to repeat one browser mode with the same media generator.

### 4K Main10 BT.709 SDR replay

```sh
uv run --script qa/server/main10.py --browser "$(command -v chromium)"
uv run --script qa/server/main10.py --rust-only --vaapi-device /dev/dri/renderD128 --browser "$(command -v chromium)"
```

Prism is a five-minute 3840×2160 HEVC Main10, 24 fps, limited-range BT.709 source with stereo AAC-LC. The ordinary 8 Mbps setting in Chromium Web selects 1920×1080 H.264 at the source cadence on pinned and Rust. The browser replays use real sliders, Stop and Continue Watching after restart. They decode the exact completed browser fragments for 8-bit output, color metadata, six YCbCr patches, matching AAC packets and flash-to-tone alignment. The HTTP sweep tests bitrate-dependent dimensions. The earlier 1080p59.94 fixture at 1.5 Mbps with an explicit 30 fps HLS cap now selects 1280×720 on both servers.

The VA-API replay uses the same source file as the Rust software run and captures FFmpeg's P010 HEVC decode, hardware scaling to NV12 and H.264 EncSlice evidence. It cancels a live encoding and checks job cleanup. The Rust HTTP checks additionally exercise exact Main10 Direct Play bytes, both-stream copy, HLG rejection with a build that lacks `tonemapx`, and playback progress across the stock Web quality handoff.

### 4K Main10 SDR high-cadence replay

```sh
uv run --script qa/server/uhd_cadence.py --browser "$(command -v chromium)" \
  --vaapi-device /dev/dri/renderD128
```

Traverse is a 4K Main10 limited-range BT.709 source generated at 60000/1001 fps, with per-frame markers, visible motion and timed AAC-LC pulses. The stock Chromium Web 10 Mbps request has no frame-rate ceiling and selects 1080p at retained cadence. The separate `injected-30` mode adds an H.264 frame-rate ceiling to the PlaybackInfo profile, then chooses the same quality in Web. Pinned Jellyfin emits H.264 High level 5.1 in both browser modes. Rust selects level 4.2 at retained cadence and 4.0 at 30 fps. Playback uses 8-bit limited-range BT.709 H.264 and the source AAC packets. The replay reads two browser-delivered fragments at startup, after both slider seeks and after restart resume. It checks the decoded source-frame sequence, timestamps, flash-to-tone alignment, bounded worker windows and cancellation. It also records Chromium's frame counters and media clock during 18 seconds of playback at the selected quality.

The retained-cadence VA-API job decodes P010, scales to NV12 and encodes H.264 on the device. An effective cadence reduction uses the software decoder, `fps` filter before presentation trimming, software scaling and libx264, including when a VA-API device is configured. A shorter 4K50 source exercises retained 50 fps on both Rust backends and a 25 fps software path over HTTP. Use `--mode`, `--reference-only` or `--rust-only --vaapi-only --vaapi-device` for a focused replay.

### 4K Main10 HDR10 PQ replay

```sh
uv run --script qa/server/hdr10.py --settings-only --browser "$(command -v chromium)"
uv run --script qa/server/hdr10.py --browser "$(command -v chromium)" \
  --ffmpeg /usr/lib/jellyfin-ffmpeg/ffmpeg --vaapi-device /dev/dri/renderD128
uv run --script qa/server/hdr10.py --http-without-tonemapx
```

Beaconlight is a five-minute 4K24 HEVC Main10 PQ source with 0.005–1000 nit mastering metadata, MaxCLL 1000 and MaxFALL 300. Its eight neutral steps span 0.1–1000 nits, and eight colored patches and a synchronized 880 Hz pulse and flash make the decoded output measurable. The ordinary stock Web 8 Mbps menu selection in SDR Chromium produces 1080p24 H.264 with AAC copy. The request's H.264 profile allows SDR and level 5.2. Its HEVC condition lists Main. The paired replay checks decoded limited-range BT.709 pixels and packet timing from the actual browser requests at startup, after both slider seeks and from Continue Watching after restart. It checks Rust's bounded fragment work and stops a held worker. Separate HTTP coverage checks an HDR10-capable profile with the original bytes and an SDR-only profile that needs the mapper. Run the missing-filter check with an FFmpeg build that lacks `tonemapx`.

The Radeon RX 9070 XT replay uses the same fixture and CPU BT.2390 filter with VA-API decode, P010 scaling and H.264 encode. Native `tonemap_vaapi` reported that the driver lacked HDR support, and the tested VA-API to Vulkan interop graph failed with a device-lost error. The device replay checks the actual hybrid stages and cancels a worker while it is encoding.

On the 4K24 Android 37 replay, passing packed P010 to CPU BT.2390 with four filter threads raised completed Radeon worker throughput from a saved median of 11.2 fps to 23.6 fps. Sampled native startup and deep-seek fragments retained all 16 decoded reference patches, limited BT.709 and copied AAC. An 18.13-second playback observation advanced 13.89 seconds, with repeated progress near fragment boundaries. The stage benchmark also tried OpenCL, but the installed driver could not derive an OpenCL context from VA-API.

A matched four-thread Radeon component follow-up measured 29.8 fps with the same-size P010 scale filter and 28.6 fps with the filter removed. Both variants matched all 16 decoded chart patches. The same-size case follows FFmpeg's pass-through path on the measured device, as inferred from the filter trace and FFmpeg source. [FFmpeg VA-API scale pass-through](https://github.com/FFmpeg/FFmpeg/blob/n8.1.1/libavfilter/vf_scale_vaapi.c#L84-L95)

For VA-API tone-mapped output above 1080p, Rust now uses up to six FFmpeg filter threads when the host's logical CPU count allows them across the four job slots. The prior two-to-four-thread choice still applies on smaller hosts. The [paired Android 37 replay](../qa/server/radeon_sustain.py) uses the same normal device profile, with a diagnostic-only Media3 buffer log. Four threads took a median 6.52 seconds to deliver six seconds of media to the relay. Its forwarding took under 1 ms. Media3 spent 2.08 of 29.76 sampled seconds buffering. Six threads reduced the fragment wait median to 5.99 seconds. Media3 advanced 29.84 of 29.92 sampled seconds without entering buffering in that window, with all 16 decoded chart patches unchanged and active stereo PCM. The first fragment took 8.36 seconds in that run, compared with 6.31 in the prior run. These observations cover one synthetic 4K24 source and GPU under host load. The first-fragment timing and sustained throughput can vary by source and host load.

### 4K Main10 HLG replay

```sh
uv run --script qa/server/hdr10.py --hlg --settings-only
uv run --script qa/server/hdr10.py --hlg \
  --ffmpeg /usr/lib/jellyfin-ffmpeg/ffmpeg --vaapi-device /dev/dri/renderD128
uv run --script qa/server/hdr10.py --hlg --http-without-tonemapx
```

Afterglow is a five-minute 4K24 HEVC Main10 source with limited-range BT.2020, ARIB STD-B67, eight known HLG signal steps and eight color patches. It carries stereo AAC-LC with an 880 Hz flash-synchronized pulse. In stock Chromium Web the normal 8 Mbps choice requests SDR H.264 HLS and selects the original AAC stream. The pinned software graph scales to 1080p and uses `tonemapx` BT.2390 to produce limited-range BT.709. Both admin toggle values produced the same software output. The replay compares decoded patch levels, AAC packet hashes and A/V timing at startup, both seeks and restart resume. The Radeon path uses the device for HEVC decode, P010 scaling and H.264 encode, with CPU mapping between download and upload. Separate HTTP checks exercise cancellation in an active encode and eligible HLG Direct Play with the original bytes. The tested HLG scope is separate from the PQ fixture and from Dolby Vision.

### Dolby Vision Profile 8.1 replay

```sh
uv run --script qa/server/hdr10.py --dovi-tool /path/to/dovi_tool \
  --ffmpeg /path/to/jellyfin-ffmpeg --vaapi-device /dev/dri/renderD128
```

Prism uses the HDR10 chart with a Profile 8.1 RPU on each picture. The generator uses `dovi_tool` to vary L1 metadata and L2 trims across three shots and checks the extracted metadata. Sunplate is the same coded base layer and AAC track without the RPU. Ordinary SDR Chromium Web negotiates H.264 HLS at Auto. The stock 8 Mbps setting makes the measured output 1080p24 on both servers.

The decoded gray and color patch values matched the HDR10 control exactly across three sampled shots from pinned Web's 8 Mbps output. Local runs of the same Jellyfin FFmpeg filter on those three source frames also produced identical image hashes with RPU application enabled, disabled and with the RPU absent. The replay checks the first picture and advancing audio, deep seeks, Continue Watching after restart, A/V timing and AAC packet copy. The software graph uses BT.2390. The Radeon path uses HEVC hardware decode, P010 scaling and H.264 encode, with CPU tone mapping between download and upload. Rust bounds the fragment work and releases a cancelled worker. Explicit Direct Play and missing-filter checks use separate HTTP profiles. [dovi_tool generator](https://github.com/quietvoid/dovi_tool/blob/2.3.4/docs/generator.md)

### Dolby Vision Profile 5 replay

```sh
uv run --script qa/server/dovi5.py --chart /path/to/dolby-profile5-chart.mp4 \
  --dovi-tool /path/to/dovi_tool --ffmpeg /path/to/jellyfin-ffmpeg --vaapi-device /dev/dri/renderD128
```

Huewheel uses Dolby's 1920×1080 24 fps Profile 5 test chart. The replay verifies actual RPU records in the media-kit file and in the loop used for playback. The loop adds a corner flash copied from a white tile in the original IPTPQc2 picture and adds a synchronized AAC pulse. Stock SDR Chromium Web at Auto selects H.264 fMP4 HLS with AAC copy. Pinned produced full-range BT.709 for the marked input and Rust produced limited-range BT.709. Both decode to the expected neutral steps and color families. An independent mpv/libplacebo render of the original chart verified those characteristics. A component control that interpreted the same coded planes as HDR10 produced visibly different colors. [Dolby chart provenance](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/media/test/data/README.md)

The replay verifies presented frames, advancing audio, decoded fragment joins, forward and backward seeks and Continue Watching after restart. The Rust paths verify the seek windows and cancellation. Radeon uses HEVC decode and H.264 encode at the source resolution, with CPU RPU reshaping and tone mapping. Explicit Direct Play and missing-mapper checks use separate HTTP profiles.

### AV1 SDR replay

```sh
uv run --script qa/server/av1_transcode.py --browser "$(command -v chromium)" \
  --vaapi-device /dev/dri/renderD128
```

Parallax is a five-minute 1920×1080, 24 fps, 8-bit BT.709 AV1 Main Matroska movie with stereo AAC-LC. At Auto, stock Chromium Web decodes the original AV1 and AAC using the MKV range route. Choosing **1.5 Mbps** in the ordinary Web Quality menu sends a lower streaming budget. Pinned and Rust then serve 1280×720 H.264 at 24 fps and copy AAC. Continue Watching after restart initially uses Auto again. The replay reselects the same quality at the resumed position and checks the actual HLS fragments received by Chromium there.

The replay counts decoded frames and audio, samples limited-range BT.709 pixels, follows motion markers across joins, and compares output AAC packet hashes and flash-to-tone timing. It exercises forward and backward slider seeks, a bounded Rust FFmpeg work window per fragment, Stop, and cancellation of a worker during encoding. With a Radeon RX 9070 XT, the device replay checks server-launched AV1 VA surfaces, NV12 scaling and an H.264 EncSlice encode. A separate HTTP case with a 12 fps H.264 cap verifies cadence reduction on software when a VA-API device is configured. Use `--reference-only` or `--rust-only` to reuse the other pairing's captured reference.

### Opt-in AV1 HLS output

On pinned 12.4, the administrator's `AllowAv1Encoding` setting enables stock Chromium Web to receive AV1 fMP4 HLS with its ordinary 1.5 Mbps quality setting. Web's fMP4 profile lists `av1,h264,vp9` while its MPEG-TS profile lists H.264. Pinned uses libdav1d and libsvtav1 with hardware acceleration off. Parallax still plays directly at Auto. [Pinned Web profile](https://github.com/jellyfin/jellyfin-web/blob/v12.4/src/scripts/browserDeviceProfile.js#L640-L658) · [Pinned server setting](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Model/Configuration/EncodingOptions.cs#L259-L267)

Rust enables the measured path with `serve --vaapi-device /dev/dri/renderD128 --allow-av1-encoding`. FFmpeg must expose native AV1 decode and `av1_vaapi`, and `vainfo` must report AV1 Main-profile decode and encode. With an AV1-first fMP4 HLS profile, the worker can re-encode a bitrate-constrained AV1 source or convert an HEVC source that needs video encoding. Both inputs are scoped to progressive 8-bit limited BT.709 Main profile through 1920×1080 at 30 fps. The HEVC path also requires native HEVC Main VA-API decode. Direct Play and eligible stream copy take precedence. The AV1 path preserves cadence, fits within the source size, and checks the client conditions against the output. It advertises AV1 Main tier level 4.0 and reserves bandwidth for audio and mux overhead. It uses the existing six-second fragment jobs with VA-API video surfaces and encode. [AV1 level limits](https://aomediacodec.github.io/av1-spec/av1-spec.pdf#page=652)

Stock Web on the RX 9070 XT played the 1280×720, 24 fps output and copied stereo AAC through both seeks. The measured Rust payload was about 0.61 Mbps with a 0.849 Mbps video VBV limit, under a 1.5 Mbps offered bandwidth. Sampled fragments decoded independently and retained the limited BT.709 fields and consecutive motion markers. The replay checked normal Stop, and the HTTP control cancelled a separate active device encode after picture submission. HTTP controls also decoded the default H.264 fMP4 output and verified H.264-first and TS-only negotiation.

With the SDR HEVC Main Survey fixture and the ordinary Chromium Auto profile, both servers report `VideoCodecNotSupported` and deliver 1920×1080 AV1 at 24 fps with copied AAC. Pinned decodes HEVC and encodes AV1 in software. Rust decodes HEVC on the Radeon and encodes AV1 from same-size NV12 surfaces. The source's 0.938 Mbps video rate produces a 4.688 Mbps encoder target on pinned after its low-rate normalization. Rust uses that number as the video VBV limit and measured about 3.21–3.22 Mbps of video payload. Stock Web on both servers played through both seeks. The captured Android 37 profile accepts AV1 for Direct Play and lists H.264 and HEVC for HLS. A separate HTTP check with that profile retained 144 source HEVC slices in one TS fragment. Native AV1 HLS and HDR output remain unverified. [Pinned bitrate calculation](https://github.com/jellyfin/jellyfin/blob/v12.4/MediaBrowser.Controller/MediaEncoding/EncodingHelper.cs#L2465-L2566)

### AV1 HDR10 PQ replay

```sh
uv run --script qa/server/av1_hdr10.py \
  --ffmpeg /path/to/jellyfin-ffmpeg --vaapi-device /dev/dri/renderD128
```

Photonic encodes the existing 4K24 PQ chart as 10-bit AV1 Main. The replay inspects its elementary AV1 bitstream for BT.2020/PQ signaling, 0.005–1000 nit mastering metadata and MaxCLL/MaxFALL of 1000/300. It adds a moving grain strip below the measured patches to make the stock bandwidth cap effective. The matched HEVC control uses the same chart, marker and AAC packets.

Stock Chromium Web at Auto presents the original AV1 and AAC using the MKV range route. The ordinary 8 Mbps setting selects 1080p24 SDR H.264 fMP4 with copied AAC. The replay measures the decoded limited-range BT.709 steps and color patches from browser-delivered fragments, compares them with pinned AV1 and HEVC controls, and checks joins, both seeks, stop and restart resume. A separate HTTP-only rate cap exercises software fallback on a configured Radeon and checks actual input reads at a deep seek. [SVT-AV1 HDR metadata options](https://gitlab.com/AOMediaCodec/SVT-AV1/-/blob/master/Docs/Parameters.md)

### VP9 and Opus WebM replay

```sh
uv run --script qa/server/av1_transcode.py --vp9 --vaapi-device /dev/dri/renderD128
```

Tessera is a five-minute 1920×1080, 24 fps, 8-bit BT.709 VP9 Profile 0 WebM movie with stereo 48 kHz Opus. Stock Chromium Web at Auto plays the original WebM by byte range. Choosing **1.5 Mbps** requests fMP4 HLS and the player reports Transcode. Both servers encode 1280×720 H.264 at 24 fps and copy the selected Opus packets. Stock Web's fMP4 profile includes Opus and the pinned HLS container supports it. A separate HTTP-only profile offering H.264 with AAC requests both conversions and delivers stereo AAC-LC. [Pinned fMP4 and MPEG-TS codec lists](https://raw.githubusercontent.com/jellyfin/jellyfin/v12.4/MediaBrowser.Model/Dlna/StreamBuilder.cs)

The replay checks presented picture and decoded audio at startup, both slider seeks, and Continue Watching after restart. Fresh Web resumes using Auto, then the replay selects 1.5 Mbps again at the saved position. Captured browser fragments preserve the source color tags and sampled patches, advance the motion marker once per frame at each join, and carry contiguous audio timestamps. The recorded Opus header retains 312 samples of pre-skip. FFmpeg decoding each captured pair applies that delay once at the start of the pair. No audio timestamp gap appears within a pair. Rust checks the FFmpeg range around each requested fragment and stops a paced, active worker via ActiveEncodings. The Radeon replay verifies VP9 hardware decode, hardware NV12 scaling and H.264 EncSlice encode. An injected HTTP-only cadence cap exercises the software fallback.

### VP9 Profile 2 HDR10 and Opus replay

```sh
uv run --script qa/server/vp9_hdr10.py \
  --ffmpeg /path/to/jellyfin-ffmpeg --vaapi-device /dev/dri/renderD128
```

Halation is a five-minute 4K24 VP9 Profile 2 WebM with stereo 48 kHz Opus and the PQ chart and synchronized flash/tone markers. The fixture generator uses a host FFmpeg with libvpx, libopus, `-mastering_display` and `-content_light`. An IVF extract confirms coded 10-bit 4:2:0, BT.2020 matrix and limited range. The WebM track also signals PQ, BT.2020 primaries, 0.005–1000 nit mastering and MaxCLL/MaxFALL of 1000/300. Stock Chromium Web Direct Plays the WebM at Auto. The stock 8 Mbps setting negotiates 1080p24 H.264 in fMP4 with Opus copy.

The replay compares decoded limited-range BT.709 pixels against pinned VP9 and matched HEVC PQ, verifies Opus payloads and 312-sample pre-skip, and checks decoded picture and audio at startup, both deep seeks, and Continue Watching after restart. Independently decoded fragments join with continuous sampled video and Opus timestamps. Rust measures bounded worker windows after the packet scan and cancels an active encode. The Radeon trace shows VP9 decode, P010 scaling and H.264 encode on the device, with CPU tone mapping.

### Interlaced MPEG-2 replay

```sh
uv run --script qa/server/deinterlace.py --vaapi-device /dev/dri/renderD128
```

Fieldline is a five-minute 1080i Matroska movie with top-field-first 8-bit MPEG-2 and stereo AAC-LC. The generator weaves distinct 60000/1001 fps pictures into 30000/1001 fps frames. Decoded source rows show alternating field IDs and a combed moving edge. The stock Chromium Web replays cover first picture, two slider seeks, Stop and Continue Watching after restart. The browser-delivered fragments decode to progressive H.264 at 30000/1001 fps with the first temporal field retained from each pair, continuous marker order at the joins, a straight sampled moving edge, and source-matching AAC packets. An HTTP-only bottom-field-first control tests parity using a differently woven source.

The Rust replay bounds each job near its requested position and cancels an active worker. The Radeon replay captures native MPEG-2 software decode, YADIF, NV12 upload and an actual H.264 hardware encode. Use `--reference-only` or `--rust-only` to reuse the other pairing's capture. `--rust-only --vaapi-only --vaapi-device` isolates the hybrid path.

### Completed MPEG-TS recording replay

```sh
uv run --script qa/server/deinterlace.py --transport-stream --vaapi-device /dev/dri/renderD128
```

Aircheck places the same interlaced picture and stereo AAC in a single-program MPEG-TS file with a 37.229-second packet clock origin and a 300.354-second catalogue runtime. Stock Web discovers a movie and negotiates fMP4 HLS with its ordinary Chromium profile. Pinned 12.4 lists container, video and audio direct-play incompatibilities, then transcodes only MPEG-2 and copies the selected AAC. Rust's offer reports the video codec incompatibility for the same playback path. Pinned keeps the original clock in the fragments. Rust delivers recording-relative fragment timestamps. Web shows the same recording-relative timeline on both.

The replay checks the displayed elapsed and remaining time against the presented frame and the recording-relative timestamps at startup, both deep seeks, and Continue Watching after restart. It checks the decoded field markers and moving edge, packet hashes, cadence and flash-to-audio timing across adjacent fragments. Each sampled deep-seek worker read about 3.0 MB of the 42.2 MB source, with a maximum command window of about seven seconds including input preroll. This measures the fragment workers after the shared packet index scan. The Rust path also checks cancellation of an active worker and cleanup. Separate HTTP checks exclude a two-program file from the catalogue and verify authenticated byte-range delivery for a profile that accepts the original transport stream.

### Growing MPEG-TS recording replay

```sh
cargo build -p jellyfin-server --locked --offline
uv run --offline --script qa/server/growing_ts.py --evidence .private/server-qa/growing-ts
```

Use the pinned Docker image for stock Web assets and an isolated PulseAudio-compatible sink for Chromium. An FFmpeg producer seeds about 24 seconds of Aircheck, then writes the remainder at real-time input rate while Rust discovers and plays the recording. Stock Web reloads its fMP4 media playlist and renders new footage with the producer still running. The check seeks the browser media element within its seekable range. Removing the marker after the producer exits finalizes the current playlist. The replay checks backward seek, the finalized tail and EOF cleanup, plus decoded field markers and flash/audio timing.

HTTP checks count zero VOD scans while the producer is active and verify index and fragment reuse after finalizing and restarting. A second recording joins two TS spans with a backward source clock reset and different audio tones. Fresh VOD exposes the combined duration and delivers the correct tone on each side of the join. The sampled VOD join keeps AAC timestamps contiguous and preserves the second span's 21 ms video lead-in offset. The replay checks restart reuse of the exact index and fragment bytes and actual stock Web slider seeks after the restart. A progressive AVC/AAC copy control negotiates MPEG-TS HLS, advances the media sequence and evicts expired segments. The checks also cover offer ownership, active cancellation and same-path replacement.

### Local TCP feed reconnect replay

```sh
uv run --offline --script qa/server/live_tcp.py --evidence .private/server-qa/live-tcp
```

Use the pinned Docker image for stock Web assets, FFmpeg, Chromium, `ss` and an isolated PulseAudio-compatible sink. The replay starts an Aircheck TCP publisher for the startup probe and a single-connection publisher for two independently authenticated Chromium viewers. The second joins after the first has rendered picture and audio. The publisher is interrupted and replaced with a reset clock and a distinct audio tone. Each Web player continues on its original fMP4 HLS offer through the shared reconnect. The replay checks audio cues, sampled frame and audio timestamps, and TCP connection counts. It stops the later viewer, rejoins, then stops the initiating viewer. The last Stop releases the worker and closes the upstream connection. HTTP checks reject nonloopback configuration, original file delivery and cross-viewer session reuse, and cancel an offer waiting for the offline feed.

The saved late-viewer baseline repeated field marker 118 across three decoded frames. A controlled mid-GOP input showed that FFmpeg's automatic frame pacing duplicated the first available picture to fill audio preceding it. Live H.264 workers now preserve the filtered picture timestamps on a 90 kHz clock. The late-viewer replay started with markers 60, 62 and 64. Its first fragment contained 204 ms of original audio before the first decoded picture. The browser presented picture and advancing audio, and sampled video and AAC timestamps stayed contiguous across the reconnect join. The replay checks motion in the initial fragments and after reconnect.

### Interlaced AVC and AC-3 recording replay

```sh
uv run --script qa/server/broadcast_avc.py --vaapi-device /dev/dri/renderD128
```

Switchyard is a completed single-program MPEG-TS recording with interlaced H.264 High, top-field-first 1920×1080 video at 30000/1001 frames per second, and 48 kHz AC-3 5.1(side). Its format clock begins at 37.244667 seconds. Stock Chromium Web at Auto requests fMP4 HLS and stereo audio. Pinned converts both streams using YADIF, libx264 and libfdk_aac. Rust uses the same single-rate filter and the existing native AAC downmix, with either libx264 or Radeon H.264 encode. Eligible progressive H.264 can still take the copy path.

The replay follows real Web frames and audio through startup, forward and backward slider seeks, and Continue Watching after restart. It checks decoded temporal field IDs and the moving edge across joins, fixture-relative positions, AAC packet cadence, stereo gains for six labeled source channels and center-tone timing against a video flash. The sampled AAC packet clocks were contiguous. A 20 ms stereo measurement at 228.224 s shows a roughly 13% right-surround-band dip in the delivered AAC. At the same clock position the continuous pre-AAC stereo mix shows the same dip. The isolated surround signal stays steady. The center cue enters the measurement window and contributes energy at the surround test frequency. The separate TrueHD seek phase offset still reproduces. Rust also measures fragment-worker reads near the seek and cancels an active worker.

### Resolution limits replay

```sh
uv run --script qa/server/scaling.py --browser "$(command -v chromium)"
uv run --script qa/server/scaling.py --browser "$(command -v chromium)" --h264
```

Lookout is a six-minute 960×720 4:3 Matroska fixture. The replay uses stock Web's 1.5 Mbps choice with the normal profile and measures the resulting picture. In a separate browser pass, the harness adds a 640×360 cap to the H.264 codec profile in PlaybackInfo. It checks the 480×360 encoded picture and 4:3 display aspect through deep seeks and restart resume. HTTP cases exercise width-only and height-only caps with odd limits and a 320×240 source that already fits. The replay reads decoded fragments for size and timing and verifies that Rust encodes bounded windows near the selected positions. Use `--rust-only` to reuse a pinned reference capture.

The H.264 input replay uses an MP4 at the same size. Stock Web starts in Direct Play, then requests an encode after the 1.5 Mbps choice. The injected profile pass exercises scaled HLS playback, seeks, and resume separately. HTTP-only cases distinguish height conditions, PlaybackInfo fields, and explicit HLS parameters, including height alone at the low bitrate and at a budget above the source bitrate.

### Source index reuse replay

```sh
uv run --script qa/server/index_cache.py --browser "$(command -v chromium)"
uv run --script qa/server/index_cache.py --browser "$(command -v chromium)" --restart
python qa/server/index_cache.py --http-only
```

The browser replay uses stock pinned Web in Chromium against Rust. A wrapper counts real FFprobe packet scans for the same 42-minute source across two distinct playback sessions. The first session starts and seeks in both directions. The second opens Continue Watching at the saved position and seeks again. The restart variant shuts down the server between sessions and also checks that the second playback uses the single completed packet scan. The HTTP-only replay verifies retry after a failed scan, separate playlist durations for different selected audio tracks, and separate copy and encode cuts for a B-frame source. It refreshes an edited and a replaced file with size and mtime preserved, holding the old packet scan until the replacement has been indexed. It checks the replacement's timeline and fragment after restart and verifies recovery after a corrupted cached payload.

### Same-path catalogue refresh replay

```sh
python qa/server/catalog_refresh.py
uv run --script qa/server/catalog_refresh.py --browser "$(command -v chromium)"
```

The paired browser replay stops Relay partway through, replaces its FLV file at the same path, and uses the item's default refresh action on each running server. A fresh Web session opens Continue Watching with the same item and saved ticks, presents the new picture, and seeks using the updated duration. The replay records the actual Web request, the refreshed details and PlaybackInfo, playlist length, and decoded H.264/AAC fragment descriptors.

The Rust HTTP check covers refresh permission and migration of a viewer account, retained descriptors after a truncated file and a failed probe, retry on the same version, and rejection of an older result after a newer version is published. It keeps size and mtime constant across the valid replacements on the tested Btrfs filesystem. Stale HLS URLs return 409, Direct Play ranges serve the new bytes after refresh, and selecting either audio track gives the right fragment. An episode refresh preserves its series and season IDs.

### Explicit item refresh notifications replay

```sh
uv run --script qa/server/item_refresh_events.py --browser "$(command -v chromium)"
uv run --script qa/server/item_refresh_events.py --failure-only
```

The paired Web replay opens Relay on the administrator and viewer browsers, replaces its FLV at the same path, and submits **Scan for new and updated files**. It records detail publication via HTTP, the scoped socket frame, the live runtime and network requests beyond the grid's debounce interval, and the runtime in a fresh Web session. It repeats the refresh twice with the source unchanged. Playback from the original page uses the new HLS timeline, and decoded fragments confirm the new picture size and audio track.

The Rust HTTP and raw-socket replay rejects a failed probe and an older probe held across file replacement. It watches a full notification window before publishing a valid retry twice and checking for one update.

### Movie NFO replay

```sh
uv run --script qa/server/movie_nfo.py --browser "$(command -v chromium)"
uv run --script qa/server/movie_nfo.py --fields-only
```

The paired stock Web replay uses an unchanged synthetic MP4 with competing sidecar names. It captures the default refresh operation, catalogue publication, the update-only frame, open and fresh details, the Movies grid, and resumed Direct Play. The Rust replay counts real FFprobe metadata calls and checks that no calls are added by the sidecar edit. The HTTP and raw-socket matrix tests malformed XML, a valid retry, omitted and blank tags, and filename fallback. The pinned HTTP matrix advances only the sidecar mtime to isolate those field cases. The paired Web replay waits for the normal timestamp check with unmodified file times.

### Movie poster replay

```sh
uv run --script qa/server/movie_poster.py --browser "$(command -v chromium)"
```

The stock Web replay replaces a red poster with a blue one and invokes the default item refresh. It records the scope and timing of WebSocket frames, actual item and image requests, browser cache status on normal reload, and screenshot pixels in existing and freshly opened details and Movies views. HTTP checks verify the decoded image, conditional responses, unchanged refresh, fallback, and removal. Rust counts the real media descriptor probes and checks that the holder of a denied or missing session cannot use the image tag as a credential.

### Movie backdrop replay

```sh
uv run --script qa/server/movie_backdrop.py --browser "$(command -v chromium)"
uv run --script qa/server/movie_backdrop.py --order-only
```

The paired browser replay starts with red and blue backdrops, replaces red with lime, and removes the files one by one through stock Web. It records rendered backdrop pixels, actual requests and scoped socket frames in the open and freshly loaded views. HTTP checks decode both indexes, compare the survivor before and after reindexing, and exercise current and stale validators, missing indexes and a restricted account. The separate HTTP and socket replay covers appending a lower-numbered filename and verifies the resulting notification.

### Artwork width replay

```sh
uv run --script qa/server/artwork_size.py --browser "$(command -v chromium)"
```

The paired replay decodes the actual Chromium response bodies from stock Web on both servers and samples screenshots of the Movies cards and details. The HTTP matrix checks both width caps and formats, the original and an already-small backdrop, stale validators after resize, replacement and reindexing, extreme widths, and access denial. The Rust run also rejects a source beyond its side limit and verifies a subsequent valid response.

### Primary fill replay

```sh
uv run --script qa/server/artwork_fill.py --browser "$(command -v chromium)"
```

The replay binds the visible Movies card and details poster to their real stock Web requests and decodes the Chromium response bodies. Screenshot samples confirm that each client rendered the poster and its off-center marker. The HTTP cases check wide, tall and matching boxes, single axes, small sources, mixed width caps, format and geometry validators, and a same-path replacement. The Rust run also verifies access denial and recovery after an oversized source.

### Embedded PGS replay

```sh
uv run --offline --script qa/server/pgs.py --reference-only
uv run --offline --script qa/server/pgs.py --rust-only --vaapi-device /dev/dri/renderD128
```

Harbor is a 1080p H.264/AAC Matroska movie with English forced and French unforced PGS tracks. The unmodified Chromium Web replay checks decoded video pixels for the opening cue, the gap, a seek deep into an active cue, clearing, and cold resume. Selecting Off fetches the original MKV by byte range. Explicit selection switches the bitmap drawn into the video, with a visibly distinct track. Browser-delivered fMP4 checks compare copied AAC hashes and flash-to-tone alignment. Focused HTTP checks sample the composited placement and cue boundaries at 960×540, recover a late first cue without indexed canvas dimensions, and cancel an active subtitle copy and a running video encode.

### Embedded ASS replay

```sh
uv run --script qa/server/styled_ass.py
```

Waymarks is a 306-second 1080p24 H.264/AAC Matroska movie with one forced English ASS track. The two cues use different colors and positions and glyphs from the repository's Apache-licensed Material Icons attachment. The pinned Auto check observes ASS and font requests from the stock Web worker and captures its separate overlay. The burn-in replay uses the actual Web setting on both servers, reads pixels from the video element and uses the ordinary 1.5 Mbps quality option to verify normalized placement at 720p. It samples browser-delivered adjacent fMP4 fragments, checks copied AAC and A/V timing, seeks into and past a long cue, resumes after restart and turns subtitles Off. Rust HTTP checks isolate font selection and a no-attachment control, exercise cancellation during extraction and encoding, and verify that stopping or revoking one offer respects other sessions.

### External movie SRT replay

```sh
cargo build --locked --offline -p jellyfin-server
uv run --offline --script qa/server/movie_srt.py --browser "$(command -v chromium)"
uv run --offline --script qa/server/movie_srt.py --browser "$(command -v chromium)" --apk /path/to/x86_64-media3.apk
```

The replay builds a six-minute synthetic Signal MP4 with two timed English SRT cues. It checks stream discovery, SRT and VTT responses, and exact JSON cue ticks. Both stock Web sessions enable the first cue, seek into the second, switch captions off, and save their position while using original MP4 byte ranges. The replay saves screenshots and collects the active browser cues and playback requests. The optional Android run uses the disposable emulator and Tesseract to compare seeking inside an active cue and playing across the start of the cue. The HTTP refresh check removes and re-adds the sidecar, counts Rust's media probes, and checks per-library access and unchanged saved progress.

### External episode SRT replay

```sh
uv run --offline --script qa/server/episode_srt.py --browser "$(command -v chromium)"
uv run --offline --script qa/server/episode_srt.py --android-only --apk /path/to/x86_64-media3.apk
```

The Night Shift replay enables a caption in Arrival and uses the real Next control to play Departure. The two files contain distinct cues at the same times. Stock Web asserts the requested index and delivered track for the new episode. The Android replay uses the existing APK and seeks just before each later cue, then samples the rendered screens as playback crosses the cue starts. The movie replay covers the APK's separate seek-into-active-cue behavior. HTTP checks verify same-token access changes, an invalid episode and source pair, item refresh, scan, unchanged probes, and preserved IDs, episode position and Next Up.

### Marked SRT selection replay

```sh
uv run --offline --script qa/server/subtitle_selection.py --browser "$(command -v chromium)"
uv run --offline --script qa/server/subtitle_selection.py --apk /path/to/x86_64-media3.apk
```

The HTTP matrix checks flags, the account mode and language preferences, recommended stream indices, explicit choices, scoped writes and preference persistence after restart. Stock Web tests separate the independent recommendation, the actual client request and the visible cue. The existing Android APK is tested for an initial forced recommendation and the in-player Off and explicit choices. The dual-audio preference matrix is HTTP coverage. In an additional reference-only Web probe, selecting the alternate French audio switched the dual-audio source to HLS.

### Manual library scan replay

```sh
python qa/server/library_scan.py
uv run --script qa/server/library_scan.py --browser "$(command -v chromium)"
```

The HTTP replay counts real FFprobe metadata calls. It holds a completed probe during duplicate scheduled Starts, replaces the Shows root with an empty directory, takes Movies offline, and scans a genuinely empty but healthy Movies root. It checks that duplicate scheduled Starts leave the held pass alone. It also checks stable IDs and viewer progress, the removed episode's lookup, updated Next Up, and shutdown cleanup.

The paired browser replay uses the stock Libraries dashboard action and an ordinary viewer account on each running server. It adds Foxtrot and a Night Shift episode, removes Return, and reloads the viewer's open season. Both pinned upstream and Rust update fresh season requests and preserve Signal's saved progress. The offline pinned fixture displays the added episode under its filename with no episode number and an empty Next Up. Rust uses the locally supplied episode title and number and offers Aftermath in Next Up. The browser replay also checks actual Direct Play through the new entries.

### Scheduled task replay

```sh
python qa/server/scan_outcomes.py
uv run --script qa/server/scan_outcomes.py --browser "$(command -v chromium)"
```

The browser replay starts an unchanged scan from stock Web's Scheduled Tasks page and checks live task updates. It repeats with one unavailable root and a bad-file probe, checks Completed on both servers, verifies the associated server diagnostics, and restarts both servers to check the task record. Rust also keeps the unavailable root's prior item IDs and publishes an addition from the healthy root. The HTTP replay holds real FFprobe results during overlapping requests, checks that Cancelled is visible during the replacement, and verifies that graceful shutdown saves Aborted and discards unpublished work.

### Manual scan Stop replay

```sh
python qa/server/scan_stop.py
uv run --script qa/server/scan_stop.py --browser "$(command -v chromium)"
```

The stock Web replay holds the launcher after a real FFprobe run so the scan remains active. It records the Stop request, task state transitions, visible label, catalogue and probe lifetime, and persisted cancellation result on both servers. It also checks a queued follow-up and retries an addition on Rust. The HTTP-only replay cancels a pass waiting for a media refresh and verifies that the independent refresh keeps its probe and finishes.

### Overlapping scan replay

```sh
uv run --script qa/server/scan_overlap.py --browser "$(command -v chromium)"
```

With unrelated upstream scheduled triggers disabled, the replay uses stock Web's Start and Stop controls and sends repeated scheduled Starts and library Refresh requests over HTTP. It holds real probes, counts traversal starts, and checks the task record through the transition from Cancelled to a Completed replacement. An ordinary viewer range-reads the earlier newly indexed movie before and after Stop. On Rust the replay also checks immediate probe reaping, stale metadata rejection after same-path replacement, retained contents if a root becomes unavailable mid-pass, and successful retry. The Rust HTTP-only check supersedes a scan waiting for a separately running item refresh. Rust unit tests cover repeated requests in the Cancelling phase, which can be brief on the live server.

### LibraryChanged replay

```sh
uv run --script qa/server/library_changed.py --browser "$(command -v chromium)"
```

The replay keeps stock Web open on Movies as an ordinary viewer and on Scheduled Tasks as an administrator in separate Chromium profiles. It observes a no-change scan after the pinned startup batch has drained, then batches two additions and a removal. It records the socket frame, the cards at receipt, the automatic Movies request and visible update, and the result in a fresh browser profile. Raw sockets check unauthorized upgrades on both servers, the Shows-only viewer on pinned, and delivery after token revocation on Rust. The held-probe scenario checks notification of a published movie through Stop and a replacement pass.

### Library access replay

```sh
uv run --script qa/server/library_access.py --browser "$(command -v chromium)"
```

The replay saves Shows-only access through the stock dashboard while an earlier socket and HLS offer are open. It checks a mixed-root scan already queued for notification, fresh stock Web navigation and playback on each account, direct HTTP lookups and media requests, and saved watch progress when Movies access returns. Rust checks policy persistence after restart and upgrade from accounts without a library policy. Pinned still returned the denied item from a known-ID query, served a direct byte range and anonymous artwork, and accepted the older HLS master request. Rust requires current access for those paths.
