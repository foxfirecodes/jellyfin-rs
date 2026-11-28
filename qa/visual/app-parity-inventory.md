# Jellyfin Rust app parity inventory

The November 27 walkthrough covers the main browsing, search, account, and media entry points in the official Linux desktop, Android, and Web clients and in Jellyfin Rust. The walkthrough records concrete gaps and outstanding cases alongside the earlier QA evidence.

## Scope and references

- Candidate source is Jellyfin Rust at `7d187d304ba0`. Retained artifacts cover several builds, including the Android 0.3.13 (25) release replays. Use each receipt for the exact build tested.
- Official baselines: Jellyfin Desktop **2.1.0-pre2** Linux AppImage (Windows portable available but the recorded run crashed under Wine); Jellyfin Android **2.7.3 libre**; fixture Web **12.4**. QA runbook pins the desktop and Android release hashes. Web is the fixture-served frontend. These are the available references, not a claim of latest-release parity.
- Shared fixture: disposable visual QA server seeded with synthetic Movies, Night Shift (Arrival/Departure/Return), Signal and synthetic watch/favorite state. No private library, account, server or service details are included here.
- Platforms covered by evidence: Linux desktop, Android emulator, Web reference; Windows reference capture was incomplete due to Wine crash. macOS, Android TV/TV devices, browser variants, and non-fixture servers are unverified.
- Sources: [QA runbook](README.md), [episode route map](episode-route.md), [named flows](flows.toml), [scenario manifest](scenarios.toml), saved reports under ignored `target/visual/`.

## Confidence labels

- **Observed**: paired runtime replay or screenshot artifact exists. Inspect artifact before ticketing; success of navigation replay does not establish pixel parity.
- **Source-backed**: local candidate and/or official source confirms a path or feature, but no paired runtime check establishes parity.
- **Unverified**: the route is not covered by retained evidence or the fixture cannot exercise it. Record the concrete blocker.
- **Deferred** records an explicit decision to postpone work.
- **Partial** indicates that the available evidence covers only part of a surface.

## Inventory

| Surface / entry points | Inventory and current evidence | Follow-up / blocker |
|---|---|---|
| Home, Favorites, Continue Watching, Next Up | **Observed** desktop Home → Favorites → Signal, with discovery artifact; named flow requires Signal and Next Up controls. Home/Favorites have Linux, Android, Windows and Web screenshot scenarios. Episode route maps row heading/art/title distinctions. | Re-capture each platform against the pinned build before filing visual defects; retained reports include `flows/home-favorites-signal`, `runs/home-baseline`, and `current`. Android parity beyond available captures is not implied. |
| Home layout and row customization | **Source-backed** Rust has home list editor, rails, and account-specific Next Up setting (`src/app/home.rs`, `src/app/home/list_editor.rs`, `src/app.rs`). | **Unverified** official parity for row ordering/visibility, empty rows, long rails, continuation, and per-user persistence; fixture has only a small seeded catalog. |
| Library navigation and browsing variants | **Observed** Rust Movies and Shows share Grid/List, sort, played and Favorites filters, alphabet filtering, Play All and Shuffle All. Grid/List, descending sort, and a Favorites filter survived restart in Movies on Linux and Android. Preferences are local to the client and keyed by server account and library. | More filter facets, other library tabs, pagination across a large catalog, and additional official View settings options need coverage. |
| Detail pages: movie, series, season, episode | **Observed** named `desktop-episode` route covers Home → series → season → Arrival details → playback → next/previous → details. `episode-route.md` records entry controls and stock episode action menu. | **Partial** only desktop series/season/episode route; movie details has Signal flow but not broad metadata/action comparison. Android route steps are a manual procedure, not retained paired result. |
| Details actions, user data and admin actions | **Partial** Rust movie/video details use the shared More menu. Movie card bodies open details and the Play target starts playback. The writable fixture exercised the standard-viewer menu and the admin removal paths on Linux. | Client upload, image previews/reordering, provider search, Identify, and full metadata fields remain open. Collection/playlist mutations and permission changes still need paired checks. |
| Search and navigation shell | **Source-backed** candidate exposes search, header and drawer navigation, and account and SyncPlay actions. Search opens an Android dialog or a desktop popup. | **Unverified** search suggestions, result type filters, keyboard focus, deep links, back stack, drawer/header parity, account switching and server selection across clients. No named paired flow. |
| Settings and onboarding | **Source-backed** candidate persists server and sign-in state, desktop playback preferences, and account-specific Next Up preferences. Official Android settings include an integrated player, referenced by the episode route instructions. | **Unverified** setup/login/server discovery, user/profile switching, playback/subtitle/audio defaults, display/theme, cache/download controls, parental/client settings, and persistence after restart. No paired settings flow or multi-user fixture evidence. |
| Playback entry and queue | **Observed** desktop playback windowing and transport flows; episode route checks ordered episode queue Next/Previous. Android lifecycle runner retains background-wake, PiP-dismiss-resume, and episode-handoff results. | **Partial** official Android player procedure exists, but current evidence does not establish full paired native-player parity. Queue edge cases (single item, end, shuffle, resume, mixed media, playlist/collection queues) unverified. |
| Player controls, tracks, subtitles, audio, chapters | **Observed** Desktop transport covers pause, rewind, seek, resume and return. Vector's external SRT and positioned yellow ASS cue rendered on Rust Android and official Android's integrated player. Official Android exposed both tracks and None in its player. Rust Android exposed the tracks in the details screen and had no subtitle selector during this playback. | Verify default selection with a fresh account, and cover embedded fonts, image subtitles, alternate audio, subtitle delay, chapters, playback info, quality, speed, volume, gestures and device-specific controls. |
| Android lifecycle, rotation, PiP, notification | **Observed** candidate lifecycle runner explicitly checks background wake, PiP dismissal/resume, and delayed episode handoff; route map gives manual official Android comparison including reverse-landscape and Back. | Official-client lifecycle is not established by candidate-only lifecycle runner. Capture paired official outcomes before assigning parity. |
| Desktop player windowing and platform controls | **Observed** both clients passed the embedded-window assertion in `player-parity-verified/flow.json`. The same playback checkpoint recorded pixel differences. | **Unverified** OS media keys, MPRIS, remote input, and display/fullscreen behavior on Windows and macOS. The official Windows build crashed under Wine and macOS was unavailable. |
| SyncPlay | **Observed** Desktop interoperability covers play, pause, resume, seek, and reconnect. The mixed Android/desktop fixtures cover both pairings and rotation while paused. A later Linux replay verified that a stalled seek gives the group back control. | **Partial** Official Android stalled on a remote start. Android verification of the new stalled-seek timeout, host controls, role permissions, and other network conditions need additional runs. |
| Official device picker, casting and remote controls | **Observed** the stock episode and player route exposes the device picker. Rust lacks a picker and remote playback on that route. This is the deferred gap #26 from the episode audit. | **Unverified** device discovery, connect/disconnect, remote playback commands, receiver handoff, cast queue and unavailable-device states. Exercise Jellyfin session control on a second client and Cast on a supported receiver with synthetic media. |
| Downloads and offline use | **Source-backed** candidate episode action can download to platform destination. Stock Android admin menu exposes Download. | **Unverified** download management/list, progress/cancel/retry, offline browse/play, storage permissions, expiration and Desktop/Web equivalents. No offline fixture or paired flow. |
| Playlists, collections, favorites, watched state | **Observed** Favorites entry and Signal card on the desktop flow; fixture includes favorite/watched episode states. **Source-backed** candidate supports action menus and user-data controls. | **Partial** actual toggles, playlist/collection navigation and propagation across clients are not established by Home/Favorites replay. Fixture includes no meaningful playlist/collection catalog. |
| Content and account dependent screens | **Source-backed** candidate has branches for library types including Live TV and action visibility tied to media/server capabilities. | **Unverified** Live TV, recordings, trailers, box sets, photos/music/books, transcoding-only media, missing metadata/artwork, restricted libraries, parental controls, admin vs standard roles, plugins and server-version capability differences. Fixture does not seed these variants. |
| Errors, loading, empty and reconnect states | **Source-backed** candidate includes feedback/error paths and SyncPlay unavailable message. SyncPlay reconnect is runtime exercised in desktop evidence. | **Unverified** startup offline, expired auth, permission denial, server upgrade/API incompatibility, artwork/media fetch failures, empty libraries, retries and loading skeleton parity. No systematic fault-injection matrix. |
| Visual platform variants | The scenario manifest defines Home/Favorites viewport sizes for Linux desktop, Windows, Android and Web, plus paused Android playback. Web is the official reference. | Confirm actual captures in the run receipts. The paused Android scenario covers one Signal state. Windows capture was incomplete after the official portable build crashed under Wine. |

## Episode audit follow-up

- **#24, episode admin tools.** Rust supports administrator-gated title and overview editing, image and external subtitle removal, and confirmed deletion when Jellyfin allows it. The writable harness exercises these server routes with a disposable episode, SRT and ASS sidecars, and a standard viewer account. Rust still needs local file upload and remote search controls. The writable fixture can load synthetic artwork and subtitle providers for testing searches and downloads.
- **#26, device picker and remote playback.** The episode route still needs device selection and remote transport. The fixture needs a second client and a supported Cast receiver on the same network.

## Writable fixture and client verification

- `mise run visual:writable -- check` starts Jellyfin 12.4.0 with an isolated writable bind for generated videos and sidecars. The latest receipt in `target/visual/writable/run-a1t2frwn/results.json` records viewer denial, saved metadata, local image/subtitle upload and removal, and deletion that leaves the neighboring episode intact.
- `mise run visual:writable-desktop` drives the Linux Rust client as the viewer and the admin. The evidence in `target/visual/writable/run-5a1acy7a/desktop/` captures ordering, Favorites and alphabet filtering, queue transitions, More menus, styled ASS playback, asset removal, and cancel/confirm outcomes. Use [the runbook](README.md#writable-media-and-admin-tests) to repeat it.
- The paired episode replay reached all eight checkpoints in both Jellyfin Desktop 2.1.0-pre2 and Rust. Its visual and control differences are recorded in `target/visual/flows/writable-gap-regression-desktop-episode/index.html`.
- The paired `desktop-library` replay reached Movies, Signal details and its More menu in both builds. Movies exposed Play All, Sort and Filter in both clients. All four checkpoints show pixel differences in `target/visual/flows/writable-gap-desktop-library/index.html`.
- Android compiled on both ABIs. The emulator passed episode next, previous, natural advance and Back with rotation checks, resumed playback after 60 seconds of deep idle, and restored fullscreen after PiP dismissal and notification resume. The receipts are in `target/visual/android/run-q2rhkbig/results.json`, `target/visual/android/run-zi0be1le/results.json`, and `target/visual/android/run-jw89l9jd/results.json`. The successful PiP rerun used the movie card's new Play target and kept the login dialog open while entering credentials. Fresh Android interaction and paired visual runs are still needed for the new library toolbar and admin dialogs.
- The walkthroughs below retain their original build observations.

## Named evidence map

- [Home/Favorites and discovery](flows.toml): `home-favorites-signal`; artifacts `target/visual/flows/home-favorites-signal/` and `target/visual/flows/smoke-5/`.
- [Desktop playback, transport, episode route](flows.toml): `desktop-playback`, `desktop-transport`, `desktop-episode`; saved reports include `target/visual/flows/desktop-playback/`, `player-parity-transport/`, and `episode-route-0.3.2/`.
- Android lifecycle: [runbook command](README.md#android-playback-lifecycle-replays) and signed build 25 results in `target/visual/android/ship-25-27vsymgn/results/results.json`.
- SyncPlay: [runbook procedure](README.md), `qa/visual/syncplay.py`, and retained `target/visual/flows/syncplay-*` artifacts.
- Screenshot scenarios and reference asset pins: [scenario manifest](scenarios.toml), [runbook](README.md). Exact build, dimensions, timestamp and source belong to capture receipt; cite those receipts in any ticket.

## Reproducible checks before filing

1. Start/reseed the disposable fixture with `mise run visual:fixture up`; use only synthetic fixture media. Stop it with `mise run visual:fixture down` after the run.
2. Use pinned Desktop 2.1.0-pre2 Linux AppImage and Android 2.7.3 libre APK; record candidate revision/build and Web 12.4. Do not treat Windows Wine crash as product behavior.
3. Run `mise run visual:flow -- --official target/visual/official/linux/squashfs-root/AppRun --discover`, then named `desktop-episode`, `desktop-transport`, and `desktop-playback` flows. Keep each run in a fresh ignored `target/visual/flows` directory.
4. Capture paired Home/Favorites per scenario from `scenarios.toml`; for Android, replay detail route and player controls using fixture. Retain screenshot, receipt, action outcome, and control inventory separately.
5. Run desktop SyncPlay procedure from the runbook; record Android combinations separately. Do not include credentials or private server/library identifiers in this document or evidence copied outside ignored target paths.
6. File later tickets only for reproducible missing/partial/behaviorally different paths. Attach smallest relevant screenshot/flow evidence and state platform, reference build, candidate build, role, media variant, and blocker.

## Limits

- **External providers:** `mise run visual:writable -- check --providers` exercises remote artwork and subtitle search and download through Jellyfin with deterministic local providers. Third-party account and service behavior has its own test requirements.
- **Remote playback:** Cast requires a supported receiver that can fetch the generated media on the test network. Jellyfin session control can be exercised separately with a second client.
- **Platform coverage:** Windows needs a reference launch on Windows because the pinned portable build crashed under Wine. macOS needs a runner with both desktop builds.
- **Fixture coverage:** more seeded media is needed for multiple versions, alternate audio, embedded subtitle fonts and image subtitles, advanced library filters, playlists, collections, parental controls, and Live TV. Error and reconnect scenarios need deliberate fault injection.
- **Remaining client work:** account and settings routes, library View settings and advanced filters, richer details actions and upload controls, downloads/offline management, and the player gaps in the inventory still need implementation and paired checks.

## Fresh Linux desktop walkthrough (2026-11-27)

The host fixture answered on loopback. The earlier launcher failures came from a full temporary-file quota and a Qt socket path that exceeded the Unix socket limit. The successful runs used separate X11 sessions and a short runtime scratch path.

- **Reference and candidate.** Official Desktop 2.1.0-pre2 with Web 12.4 and Jellyfin Rust source revision `7d187d304ba0`, with the synthetic fixture administrator account.
- **Navigation discovery.** The depth-four run recorded 47 transitions from 60 attempts in the official client and 14 from 36 attempts in Rust. Both reached Favorites, Movies, Shows, and Signal details from Favorites. The official run also reached Search from Home and both libraries, and followed links between episode details. Rust's reset probe eventually reported that Home had no enabled pointer target. Treat unconfirmed transitions as replay failures pending a manual check. Evidence is in `target/visual/flows/app-audit-navigation-20261127/discovery.json`.
- **Account menu.** Click **User Menu** on the official Home screen. The reachable entries include Profile, Settings, Dashboard, Metadata Manager, and Quick Connect. Click **Account** on Rust Home to see Feedback and Sign out. This confirms a difference in routes available from the two account menus for this fixture role.
- **Library tools.** Open **Movies** and **Shows** from the header on both clients. The official grids expose Play All, Filter, Sort, View settings, and an alphabet jump. Those controls were absent from the Rust grids in the captures. Both clients reached the library and showed playable media.
- **Movie actions.** On official Desktop, **Movies → Signal → More** reached a menu with playlist and collection actions, Download, Copy Stream URL, media editing and Media Info. In the Rust grid, the automated Signal target opened a Resume prompt. The discovery run reached Rust Signal details via Favorites. Check the grid's card body and Play hit targets separately before filing a navigation issue.
- **Evidence.** `target/visual/flows/app-audit-desktop-menus-20261127/summary.json` lists the physical clicks and their outcomes. The same directory contains the checkpoint screenshots and control inventories for both clients.

## Fresh Android walkthrough (2026-11-27)

Official Android **2.7.3 libre** and Rust Android **0.3.13 (25)** ran on the same disposable emulator against fixture Web and Server **12.4**. Both clients connected to the fixture and reached Home after sign-in. The host forced portrait for reproducible browsing captures after a late rotation moved the Rust sign-in controls.

| Route | Observed outcome |
|---|---|
| Connect to server → Sign in → Home | Official and Rust reached the same fixture Home. The official header exposes a Cast/device picker. Rust has no Cast action on this screen. |
| Home → drawer | Both exposed Home, Favorites, Movies, and Shows. The official drawer also displayed the Jellyfin version and used icons for these entries. |
| Home → account button | The official administrator menu exposed Profile, Settings, Downloads, Client Settings, Dashboard, Metadata Manager, Quick Connect, Select Server, and Sign Out. Rust exposed Home Settings, Updates & feedback, and Sign out. |
| Account → Settings or Home Settings | The official Settings landing page linked to Profile, Display, Home, Playback, Subtitles, Downloads, and Client Settings. Rust opened its Home settings editor with ten section selectors and display options for watched items and episode images. Saving and persistence still need a separate check. |
| Home → Search → Signal | The official client showed a Signal suggestion. Submitting Signal in Rust's native dialog opened a Search results page with the Signal movie. |
| Home → drawer → Favorites | Both showed the favorited Signal movie and Arrival episode in separate sections. |
| Home → Continue Watching → Signal artwork | Both reached Signal details on a card-body tap. Both exposed resume or start-over, favorite, and watched actions. The official view also displayed video resolution, codec and dynamic range, a More button, and a More Like This section. The captured Rust movie details exposed direct buttons for playback, favorites, and watched state. |
| Signal details → More | The official client opened collection and playlist actions, Download, Copy Stream URL, media editing, Identify, Media Info, and Refresh metadata. The Rust details capture had no equivalent menu. |
| Home → Movies or Shows library | Both grids opened. Rust used the Home library artwork and the official client used the drawer. The official grids showed Play All, Shuffle All, Filter, Sort, View settings, and an alphabet index. The Rust captures showed the media cards and Back control. |
| Signal details → Resume → Player | Both opened the synthetic clip near its saved position and showed the timeline and pause control. The official footer also showed a settings gear and an extra video control. Rust showed SyncPlay and issue reporting in its header, and a media-session pause changed its central button to Play. The fixture clip has no subtitle tracks. |

Evidence is under `target/visual/flows/app-audit-mobile-20261127/`. Compare `official-after-login.png` with `rust-host-home.png` and the `official-host-*` and `rust-host-*` pairs. Visual captures establish the visible controls. The official app's WebView and the Rust browsing renderer exposed limited control information to UIAutomator, so screenshots and actual tap outcomes are the source for those surfaces.

## Fresh Web 12.4 walkthrough (2026-11-27)


A fresh headless Chromium profile was used against isolated fixture Web `http://127.0.0.1:18102/web/` (profile and captures under ignored `target/visual/flows/app-audit-web-20261127/`). Web sign-in with the synthetic fixture account succeeded. Interactions used the rendered client controls and DOM click/input events; page hashes and visible text were checked after navigation.

| Route / action | Runtime result | Evidence |
|---|---|---|
| Sign in → Home | Reached `#/home`; My Media, Movies, Shows, Continue Watching / Signal, Next Up / Night Shift Departure, Recently Added sections rendered. | `home.png` |
| Home drawer → Movies | Reached `#/movies?...collectionType=movies`; movie library showed one item, Play All, alphabet index, Signal (2024). | `movies.png` |
| Home drawer → Shows | Reached `#/tv?...collectionType=tvshows`; shows library showed two items including Night Shift (2024), Play All and alphabet index. | `shows.png` |
| Home tab → Favorites | Reached `#/home` Favorites tab; Movies contained Signal and Episodes contained Night Shift S1:E1 Arrival. | `favorites.png` |
| Header Search | Opened `#/search`; Suggestions showed Night Shift and Signal. Entering Signal retained search route and the suggestions view; a submitted results list was not confirmed. | `search.png`, `search-signal.png` |
| Movies → Signal card | Reached details for Signal (2024); runtime text showed Resume, 1m remaining, Video 240p H264 SDR and fixture description. | `movie-details.png` |
| Signal details → More | Opened menu with Add to collection, Add to playlist, Download, Copy Stream URL, Delete media, Edit metadata, Edit images, Edit subtitles, Identify, Media Info, Refresh metadata. These are admin fixture permissions and do not establish normal-user visibility. | `movie-actions.png` |
| Header user menu | Opened Profile, Settings, Dashboard, Metadata Manager, Quick Connect and Sign Out. | `account-menu.png` |
| User menu → Settings | Reached `#/mypreferencesmenu`; sections include Profile, Display, Home, Playback, Subtitles and Controls. Settings content was not drilled into. | `settings.png` |

This confirms these paths and controls in Web 12.4 only. It does not establish Rust parity, Web mutation outcomes for destructive/admin actions, playback controls, or settings persistence. The profile contained a working authenticated session only for the disposable fixture.

## Library View and Android playback follow-up (2026-11-27)

- **Library View.** On Linux and Android, switching Movies to List, selecting Favorites and descending name order, then restarting kept the list and filter. Clearing Favorites exposed the saved order. The desktop restart regression is in `visual:writable-desktop`. The paired Linux flow reached Home, Movies, Signal details, and More on both apps and captured differences in the library toolbar. See `target/visual/writable/run-s6yot073/desktop/`, `target/visual/flows/library-view-20261127/index.html`, and the Android `rust-library-restored.png` and `rust-descending-restored.png` captures.
- **SRT.** Vector's English SRT renders below the picture center on both Android apps. Official Android's integrated player drew crisp white text on a black background. Rust's explicit selection used server burn-in and drew a softer outlined cue near the lower video edge. See `android-srt-official-left-rust-right.png`.
- **ASS and switching.** Both clients preserved Vector's yellow ASS text and its authored upper position. Official Android offered None, English SRT, and Japanese ASS during playback and switched without returning to details. At 00:04–00:05 just after the switch, the previous SRT cue remained visible with the ASS cue. Rust offered both tracks before playback, with no subtitle selector in the tested player state. The first parity gap is access to external tracks in the player. Local text rendering for SRT can be evaluated separately from the ASS burn-in path. See `rust-ass-frame.png`, `stock-subtitle-menu.png`, and `stock-ass-switch.png`.
- **Rust Android ↔ official Desktop.** Official Desktop started both peers. Rust Android paused both, stayed at the same position through portrait → landscape → portrait, and resumed when official Desktop resumed. In a separate connection-cut run, Rust Android rejoined the original group and resumed at the shared position. Official Desktop sent Unpause on the first transport toggle after rejoin, so the post-reconnect pause remains unverified. A Rust Android seek put both players at 112,931 ms, then both stayed paused and the server remained in Waiting for the 25-second observation. Official Desktop logged Ready requests after the seek. The missing state transition still needs diagnosis. See `rust-mobile/checkpoints.json` and `rust-mobile/seek-stall-events.jsonl`.
- **Official Android ↔ Rust Desktop.** Jellyfin Android 2.7.3 opened on the first frame and stayed paused when Rust Desktop started the group. This happened with Integrated player and Web player. The Web player logged that playback required a user gesture. With Web player selected and official Android initiating playback, both clients advanced, paused, resumed, and sought. Android stayed at 38,382 ms when rotated from landscape to reverse landscape while paused. Rust Desktop rejoined after a connection cut and paused both peers again. See `official-mobile/checkpoints.json` and the two remote-start event logs. [Jellyfin Android reports a similar integrated-player remote-start stall](https://github.com/jellyfin/jellyfin-android/issues/1583).

Android evidence lives under `target/visual/paired-android/session/`. The runs used official Desktop 2.1.0-pre2, official Android 2.7.3 libre, and the Jellyfin 12.4 fixture with synthetic media. Mixed-client playback used 250 ms of added RTT on the Rust peer.

### SyncPlay seek follow-up

- The original latency relay slept on every media chunk. With that throughput limit in place, Rust Android's seek entered Waiting and sent no Ready during the 28-second observation. With control messages still delayed by 250 ms RTT and media flowing freely, the same APK sent Ready 844 ms after requesting the seek and both clients resumed. The relay now keeps successive chunks in flight. A 512 KiB loopback round trip took 254 ms at the 250 ms setting.
- A Rust player now gives up its local wait after 20 seconds if it cannot settle a synchronized seek. It stops local playback, keeps its group membership, and asks Jellyfin to continue once the other players are ready. The Linux replay interrupted only video delivery, observed Waiting at the target frame, and confirmed that the Rust player returned Home while the group went back to Playing. Both participants stayed in the group. The Android emulator exited during the new build's forced-stall replay. See `linux-remote-timeout/events.jsonl` and `linux-remote-timeout/wire.jsonl`.
- Official Desktop resumed locally during one paused seek even though Jellyfin reported Paused and Rust Android held its frame. The paired desktop control kept both peers paused after a large seek. The Desktop symptom remains unisolated. See `control-delay-observed/events.jsonl` and `paused-desktop/paused-seek-state.json`.
- A Jellyfin maintainer says official Android uses the web player when SyncPlay is active. A remote start hit the WebView user-gesture requirement in our replay. Starting the same playback from the phone worked. [Android remote-start report](https://github.com/jellyfin/jellyfin-android/issues/1583) · [Maintainer clarification](https://github.com/jellyfin/jellyfin-android/issues/2201).

Evidence is under `target/visual/syncplay-recheck/`.
