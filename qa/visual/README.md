# Jellyfin visual QA

The initial scenarios compare Home and Favorites against Jellyfin Desktop on Linux and Windows, Jellyfin Android, and Jellyfin Web. Each comparison uses the same fixture account, artwork, and viewport. The Web cases show the frontend reference separately from the released app wrappers.

## Set up the fixture

Install Docker, FFmpeg with libx264, and Python 3.11 or newer. Trust the repo's mise configuration and start the fixture.

```sh
mise run visual:fixture up
```

The task starts a disposable Jellyfin Server and Web 12.4 container on `http://127.0.0.1:18097` and seeds its media and account. Sign in as `visual-qa` with password `visual-qa-fixture`. Home contains Movies and Shows, a partially watched movie named Signal, and the Departure episode of Night Shift in Next Up. Favorites contains Signal and the Arrival episode. Re-run `up` to reseed the fixture. Run `mise run visual:fixture down` to stop and remove its container. Captures and generated media live under `target/visual`.

### Writable media and admin tests

```sh
mise run visual:writable -- up
mise run visual:writable -- down
mise run visual:writable -- check
mise run visual:writable-desktop
```

The writable fixture runs separately on `http://127.0.0.1:18103`. Each start generates a new writable library under `target/visual/writable`. Admin uses the visual fixture account. The harness prints credentials for the standard viewer account. **Admin Test Episode** in Night Shift Season 1 is the sacrificial item with SRT and styled ASS sidecars. **Signal** and **Vector** let you check sorting and Favorites filtering in Movies.

`check` starts its own fixture and tests denial for the viewer, metadata editing, image upload and removal, subtitle upload and removal, and deletion of the sacrificial episode. It verifies that the server removed the episode from the database and the filesystem and that a neighboring episode remains. The command stops its container and prints a JSON evidence path.

Install the .NET 10 SDK to add the synthetic remote providers to this fixture. The harness builds the plugin against the pinned Jellyfin Docker image and generates the artwork locally. No provider accounts or keys are needed.

```sh
mise run visual:writable -- up --providers
mise run visual:writable -- down
mise run visual:writable -- check --providers
```

Sign in as the fixture admin and open **Admin Test Episode**. In **Edit images**, search for a **Primary** image with **Visual QA Artwork**. In **Edit subtitles**, search **Spanish** with **Perfect match** to see **Visual QA Subtitles**. Search Japanese to exercise an empty result. With `--providers`, the automated check also verifies the artwork preview, both downloads, the saved subtitle stream, and mutation denials for the viewer.

`visual:writable-desktop` builds the Rust desktop app with its flow probe and drives it in X11. It checks viewer and admin controls, library ordering and queues, the rendered styled subtitle, and asset and episode removal. It also restarts with the same isolated app profile and verifies that the Movies layout, sort order, and Favorites filter were restored. Screenshots and control inventories are saved next to that run's generated media. Both checks require the writable fixture to be stopped before starting. Start it manually with `up` for Android or official-client testing.

`mise run visual:writable-desktop -- --providers` runs the focused episode administration replay with both test providers. It exercises metadata saves, provider downloads, backdrop ordering, and local uploads through the desktop file chooser. Linux needs the desktop file portal or Zenity.

Use the official [Desktop 2.1.0-pre2 release](https://github.com/jellyfin/jellyfin-desktop/releases/tag/v2.1.0-pre2) and [Android 2.7.3 libre release](https://github.com/jellyfin/jellyfin-android/releases/tag/v2.7.3) for these baselines. Use the Web app served by the fixture container. Record the exact client build and Web version in the reference receipt.

| Release asset | SHA-256 |
| --- | --- |
| `jellyfin-desktop-v2.1.0-pre2-linux-appimage-x86_64.zip` | `a4b8a26e8b569c0623db1cada9c7899302a4844b26ebf8d6fd7bc645278e4bbf` |
| `jellyfin-desktop-v2.1.0-pre2-windows-x64-portable.zip` | `17d83a6b035bd28a87e0961a78bc02abd6335b21a8e66511bcfdad9cfc785b85` |
| `jellyfin-android-v2.7.3-libre-release.apk` | `f9f4b3ab46cc9434df811194c2d4351417f4db83a4c1a0facd0a662d69533f7f` |

## Capture the same state in each build

Open the same scenario in both apps. Use the default dark theme, English, 100% zoom, and the dimensions in [scenarios.toml](scenarios.toml). Keep the page at its initial scroll position and move the cursor away from cards. Check that the expected rows and artwork are present before recording. Captures from a live source are sampled twice to catch animations and late artwork updates.

Use `--run` to keep captures for a comparison together. The default directory is `target/visual/current`. Each capture keeps the original PNG and a JSON receipt containing the source, build, dimensions, timestamp, and hash. Use `--replace` to intentionally refresh a capture.

### Desktop

On Linux, capture a particular X11 client window with ImageMagick. `mise run visual:x11 -- /path/to/executable` can launch it in a private display if Xvfb, xfwm4 and D-Bus are installed. Close the client or press Ctrl+C in the launcher terminal to shut down the private session. The Desktop reference uses its desktop layout. You can use the official AppImage directly or run `AppRun` from its extracted directory. Resize the **client area** with `DISPLAY=:N xdotool windowsize WINDOW_ID 1280 900`.

Each X11 run stores its app profile, caches and temporary files under `target/visual/x11-*`. The session launcher stops its child processes and removes those files and its short socket directory under `/tmp` on exit. Save captures and logs you need after the run in your report directory.

The automated server Web replays keep Chromium profiles in their per-run scratch and its temporary files and crash data under `target/tmp/web-*`. The launcher stops Chromium and its helpers before deleting both directories. Android replays create the AVD and temporary files together under the run's disk-backed scratch and disable external crash reporting for the disposable emulator. Copy irreplaceable results to private persistent storage before discarding `target/`.

```sh
mise run visual:capture -- linux-home reference --window REFERENCE_ID --display :N \
  --build 'Jellyfin Desktop 2.1.0-pre2 · Web 12.4'
mise run visual:capture -- linux-home candidate --window CANDIDATE_ID --display :M \
  --build "Jellyfin Rust · $(git rev-parse --short HEAD)"
```

On Windows, capture the 1280 × 900 client area of both apps on the same host and import the original PNGs with `--png /path/to/capture.png`. Use the `windows-home` and `windows-favorites` scenarios. PNG import also works for Wayland. Keep the same compositor, display scale, and rendering environment on both sides. Record Wine as such if you use it. The initial run left the Windows scenarios incomplete after the official portable build crashed under Wine.

For desktop navigation, use `home-favorites-signal` to replay the wide v12 header at 1280 × 900 and `desktop-sidebar` to open the drawer at 800 × 900. The [desktop navigation spec](../../specs/desktop-navigation.md) describes the layout and dismissal behavior.

### Web

Start a dedicated Chromium profile on localhost with remote debugging enabled, then sign in to the fixture Web app. Open Home or Favorites. Obtain the page target ID from `http://127.0.0.1:19225/json/list`. The capture command sets the exact viewport at scale 1. Use the Rust desktop screenshot of the same state as the candidate.

```sh
chromium --user-data-dir="$PWD/target/visual/chromium" \
  --remote-debugging-address=127.0.0.1 --remote-debugging-port=19225 \
  http://127.0.0.1:18097/web/
mise run visual:capture -- web-home reference --chromium 19225 --tab TAB_ID \
  --build 'Jellyfin Web 12.4 · Chromium'
mise run visual:capture -- web-home candidate --png target/visual/current/captures/linux-home/candidate.png \
  --build "Jellyfin Rust · $(git rev-parse --short HEAD)"
```

### Android

Install both APKs on the same disposable emulator. Use the same system image, 864 × 1776 screenshot size, and display and font scale for both. The initial run used API 36.1, 420 dpi, and default font scale. On the emulator, you can freeze the status bar clock with System UI demo mode and keep the clock, battery, and network state consistent between captures. Dismiss any first-run prompts. On the fixture host, use `adb -s SERIAL reverse tcp:18097 tcp:18097`; both apps can then use `http://127.0.0.1:18097`.

```sh
adb -s SERIAL shell wm size 864x1776
adb -s SERIAL shell settings put global sysui_demo_allowed 1
adb -s SERIAL shell am broadcast -a com.android.systemui.demo -e command enter
adb -s SERIAL shell am broadcast -a com.android.systemui.demo -e command clock -e hhmm 1200

mise run visual:capture -- android-home reference --android SERIAL \
  --build 'Jellyfin Android 2.7.3 libre · Web 12.4'
mise run visual:capture -- android-home candidate --android SERIAL \
  --build "Jellyfin Rust · $(git rev-parse --short HEAD)"
```

For Favorites, open it from the header or drawer in each app and use the corresponding `*-favorites` scenario. Explicitly name the emulator serial if multiple devices are connected.

For `android-player-paused`, play Signal from Continue Watching in portrait. Use the official app's native player, pause with the center button, and tap the midpoint of the timeline. Wait for the video frame at 00:09 with the controls visible. Capture each build in the same emulator using `mise run visual:capture -- android-player-paused SIDE --android SERIAL --build BUILD --run RUN`. An `adb shell uiautomator dump` beside each capture records the Android control bounds and enabled states. Try the gestures on the visible controls in each build and record the outcomes alongside the captures.

### Android playback lifecycle replays

Use the Linux Android SDK emulator with KVM, Android 37 Google Play 16 KB x86_64 image (`system-images;android-37.0;google_apis_playstore_ps16k;x86_64`), Docker and ffmpeg. The runner manages a disposable AVD at emulator port 5580 and a separate loopback Jellyfin fixture at port 18098. It reinstalls the APK and resets watch progress before each flow.

When starting an isolated ADB daemon, set `ANDROID_ADB_LOG_PATH` to a file in its disk-backed run directory before calling `adb start-server`. Stop that daemon before removing its run directory.

For a physical Android TV with a 32-bit Android userspace, install the Rust `armv7-linux-androideabi` target and build with `mise run android:build -- armeabi-v7a`. Check the connected device's ABI before choosing a build.

During iteration, pass the flow that exercises the change. This builds just the emulator APK, or you can pass `--apk` to reuse a candidate you already built. Add a baseline on the first reproduction when useful and reuse its screenshots and results for subsequent edits to the same scenario.

```sh
mise run visual:android -- --flow episode-handoff --baseline-build 32
mise run visual:android -- --flow episode-handoff
mise run visual:android -- --apk dist/jellyfin-rs-android.apk --flow background-wake
```

- `initial-resume` seeds a saved position and opens a direct-play MP4 and an HLS stream. It verifies the requested stream route, the resumed position, the loading spinner clearing, and changing video frames.
- `audio-focus-start` denies audio focus on the disposable emulator while opening a video, restores focus access, and verifies that the paused player clears the spinner and starts with one tap.
- `background-wake` holds the paused player in Android deep idle for 60 seconds, checks that wake restored its process and paused position, and verifies that playback resumes with changing video frames and clears the spinner.
- `pip-transition` records the swipe from landscape into PiP and the system Expand animation. It checks that playback and the window survive, that Android accepts the entry crop, and that the test video stays visible as it changes size. Add `--pip-cutout` to reproduce the landscape camera cutout case and check Launcher for an app-icon overlay. Review the emulator display recordings `enter.webm` and `expand.webm` for alignment through the rotation.
- `pip-dismiss-resume` leaves fullscreen playback for PiP, dismisses the floating window with its system control, resumes from the media notification, and checks that reopening the app restores fullscreen playback.
- `pip-episode-handoff` taps Next and Previous in the system PiP menu. It waits for the new episode to play through a delayed stop report and checks that the original floating window stays open.
- `episode-handoff` delays the outgoing Jellyfin stop report while exercising Next, Previous, natural advance, and Back. It checks that the same player window covers browsing in portrait and fullscreen, including when a rejected direct stream requires a transcode retry. Back cancels the handoff and returns to portrait browsing.
- `background-refresh` changes Continue Watching on the fixture server while Android is backgrounded. It checks that a brief visit away leaves Home alone and a longer visit refreshes the visible content in the same app process.

With no candidate specified, the task builds an x86_64 debug APK. Use `--apk` or an archived `--build` for an exact candidate. Use `--baseline PATH` or `--baseline-build CODE` to replay the reported build in the same run. Build codes resolve under the private control data directory. The printed run directory contains `results.json` with the actual APK versions, assertions, and checkpoint or failure screenshots. The exit status follows the candidate results. These flows exercise Jellyfin Rust builds. The official-app scenarios above cover visual parity.

Use `--emulator-port` and `--fixture-port` when running a phone replay beside another worktree. Reserve both the even emulator port and the following ADB port.

Omit `--flow` to run all cases after a broad player change. The [workflow runner](../../control/README.md#integration-and-release-workflow) replays the exact signed release APK before publishing it.

### Android TV remote replay

Run the native D-pad replay on an isolated guest against a built Rust server and an x86_64 APK.

```sh
uv run --offline --script qa/server/native_tv.py \
  --apk PATH --tv-image IMAGE_DIRECTORY --evidence target/tv-replay
```

The image directory contains the Android TV system image and its source properties. The replay verifies ownership of the guest and its private ADB server. Add `--player-only` to check transport focus, segment skip, and paused D-pad seeks without replaying the browse menus. The fixture captures a fresh tile request and a thumbnail from each direction above the timeline.

Create a disposable 1920 × 1080 AVD with the Android TV x86_64 system image (`system-images;android-36;android-tv;x86_64`). Reserve an unused emulator console and ADB port pair and an unused loopback fixture port. For example, run the TV AVD at 5582 and start the worktree's fixture with `mise run visual:fixture -- up --port 18102`. Reverse that port on the TV serial and install the debug APK on that serial. The official reference is [Jellyfin Android TV v0.20.0](https://github.com/jellyfin/jellyfin-androidtv/releases/tag/v0.20.0).

Use the TV launcher and a remote or `adb -s SERIAL shell input keyevent KEYCODE_DPAD_…` to exercise the [TV spec](../../specs/android-tv.md). Capture the launcher tile, signed-in Home, Movies library, episode or movie details, paused player, track selection, and the restored focus after Back. Start with Signal for a seeded resume position and Night Shift for the episode queue. For track changes, use a synthetic clip with two AAC languages and timed SRT/ASS sidecars. Confirm the playback method, actual playhead, selected track, and moving frames. Save screenshots and diagnostics under an ignored run directory.

For Home scrolling, start with Movies focused and press Down through Continue Watching, Next Up, and the Recently Added rails. Capture the first rail that moves into view, then move Up and confirm the page follows again. Open Favorites from the top navigation, open the fixture's favorite movie **Signal**, and press Back twice to check the restored favorite focus and return to Home.

Use paused Signal for the player Back regression. With the transport visible, press Back and verify that the same player window stays open at the same position with the controls hidden. Wake the controls with a D-pad direction and confirm Play is focused. Focus Seek and verify that only the thumb grows and the track stays clear. Press Right and capture the target timestamp above the timeline. Check that the playhead lands at that timestamp. With the transport hidden, press Back again and confirm the item details regain focus.

Record the ADB target, Media3 decoder and hardware flag, display HDR modes and actual output, and audio route. Use a shared synthetic HEVC Main 10 HDR10 + E-AC-3 clip and HDR10 brightness steps on Windows and Android TV. Check HDR10 output on a compatible display. Record Dolby Vision profiles individually. For DD+, capture decode to PCM and HDMI passthrough separately. An emulator can verify the stream negotiated for its reported capabilities.

## Review and enforce parity

On a TV with DD+ output, use a synthetic MKV containing 5.1 E-AC-3 and stereo AAC. With D-pad Center on Play/Pause, verify that pause and resume work on both tracks. Check the actual Media3 output encoding in logcat. With system click sounds enabled, Android should play the focused button click on PCM and suppress it on E-AC-3 (including E-AC-3 JOC). Switch tracks while paused in both directions and repeat. The button should keep focus and expose the action label Play when paused and Pause when playing. A dedicated media key bypasses the button click, so use Center for this check.

### Linux desktop audio recovery

Run `mise run visual:audio-switch` on a Linux host with PipeWire, WirePlumber, and the X11 and fixture dependencies above. The replay removes a synthetic output, starts playback during the device gap, and checks that the app sends audio to a replacement and keeps advancing. It starts its own Jellyfin fixture and audio graph. Captures and the result are under `target/visual/audio-switch`.

#### libmpv startup with no audio endpoint

The standalone probe uses the system libmpv and a one-second synthetic AAC/H.264 clip. Run from the repository root with a C compiler, libmpv development files, and FFmpeg. Each attempt aborts after five seconds if a stage stops advancing. The last printed stage identifies where to inspect it.

```sh
(
  set -eu
  mkdir -p target
  work=$(mktemp -d "$PWD/target/pw.qa.XXXXXX")
  trap 'rm -rf -- "$work"' EXIT
  cc $(pkg-config --cflags mpv) qa/visual/mpv_no_endpoint.c \
    $(pkg-config --libs mpv) -o "$work/probe"
  ffmpeg -hide_banner -loglevel error \
    -f lavfi -i color=c=black:s=160x90:r=10 \
    -f lavfi -i sine=frequency=400:sample_rate=48000 -t 1 \
    -c:v libx264 -threads:v 2 -pix_fmt yuv420p -c:a aac "$work/signal.mp4"
  printf 'autospawn = no\n' >"$work/pulse.conf"
  printf 'pcm.!default { type hw card 999 }\n' >"$work/alsa.conf"
  env PIPEWIRE_RUNTIME_DIR="$work" PIPEWIRE_REMOTE=pipewire-0 \
    PULSE_SERVER="unix:$work/unused-pulse" PULSE_CLIENTCONFIG="$work/pulse.conf" \
    ALSA_CONFIG_PATH="$work/alsa.conf" "$work/probe" "$work/signal.mp4"
)
```

On Arch with mpv package `1:0.41.0-7` and PipeWire `1:1.6.11-1`, the default probe stalled inside `loadfile` on attempt 8. Setting `JELLYFIN_QA_UNOBSERVED_AUDIO=1` completed all 150 attempts. With observation enabled, `JELLYFIN_QA_MPV_AO=pipewire` stalled waiting for file-loaded on attempt 2 and `JELLYFIN_QA_MPV_AO=pulse,alsa` stalled inside `loadfile` on attempt 6. Libmpv enumerates compiled output drivers when reading the device list. [mpv device enumeration](https://github.com/mpv-player/mpv/blob/v0.41.0/audio/out/ao.c#L475-L522)

The archived C55 build `25a6e196` also stalled with the same absent endpoints in `qa/server/native_queue.py` using `JELLYFIN_SYNCPLAY_TRACE=1`. Arrival saved its paused 62 s position. Departure returned PlaybackInfo 200 and a media range 206. The playback worker waited in synchronous `loadfile`, the libmpv core waited in `pw_thread_loop_stop`, and the PipeWire thread was in `epoll_wait`. The 28 s observation ended before Started. The earlier zero-position stall after Started remains unclassified.

### Linux Wayland playback

Build with `cargo build --locked --release --features flow-qa --bin jellyfin-rs` and launch `target/release/jellyfin-rs` inside a Wayland session. The app selects the native GStreamer presenter automatically. X11 replays exercise libmpv. Use the [Linux dependencies](../../README.md#linux) to set up both paths.

Jellyfin playback requires a GStreamer HTTP source and the demuxers and decoders for the selected stream. On Arch, `gst-plugins-good` provides `souphttpsrc`, the MP4 and Matroska demuxers, and `scaletempo`. The `scaletempo` warning concerns pitch at nonstandard playback speeds. The Linux player also loads plugins from a `gstreamer-1.0` directory next to its executable.

Video is composed on a Wayland subsurface beneath the transport controls. The native path uses aspect-ratio fit. An HDR-capable compositor and display are needed to verify HDR output. GStreamer and the compositor negotiate the buffer format and supported HDR metadata. A DMA-BUF at the compositor can also come from a software decoder, so check decoder caps before inferring hardware decode or zero-copy transfer.

The Wayland player layers separately delivered SRT, WebVTT, ASS/SSA, PGS, and VobSub captions over the video. Bitmap delivery depends on the server's extraction and subtitle endpoint support. Playback negotiation requests a clean video stream if Jellyfin offers a transcode with server subtitles.

The isolated KWin replay used VA-API HEVC Main 10 decoding and delivered 3840×2160 P010 DMA-BUF with PQ and HDR10 metadata. The video played beneath the controls and pause and seek worked. The Weston 15.0.1 SDR output rejected the PQ color transform with color management enabled, including in a standalone GStreamer pipeline.

Measure E-AC-3 decode to six-channel PCM separately from HDMI bitstream passthrough. Test HDR10 output, Dolby Vision profiles, and passthrough on real displays and Android TV hardware with a compatible audio receiver. On TV, also exercise remote focus, D-pad navigation, and pause/seek across audio route changes.

### Android Media3 playback

```sh
mise run android:build
mise run visual:android -- --apk dist/jellyfin-rs-debug.apk \
  --flow background-wake --flow pip-dismiss-resume \
  --flow episode-handoff --flow background-refresh
```

The build includes 32-bit ARM, ARM64, and x86-64 in `dist/jellyfin-rs-debug.apk`. Pass `-- arm64-v8a` for a phone-only build or `-- x86_64` for an emulator-only build. The device profile probes decoders, HDR display capabilities, and the active audio route at playback negotiation. Media3 parses ASS/SSA and supported embedded bitmap subtitles locally. If the platform audio decoder fails and FFmpeg supports the format, the app retries the same stream once with software audio. Check the Jellyfin session's playback method, the decoder and selected tracks, and the actual display and audio output when testing format support.

The emulator replay resumed 8-bit HEVC MKV Direct Play at 60 seconds, switched AAC to FLAC, and rendered a French SRT sidecar. It also resumed an HEVC Main 10 clip through H.264/AAC HLS because the emulator advertised 8-bit HEVC.

### Linux trackpad calibration

Run `mise run visual:scroll-calibration` and click **Open browser test**, or open [the local page](scroll-calibration.html) in your usual browser. Keep both windows on the same display and the browser at 100% zoom. In each window, make five similar two-finger swipes. Click **Save swipe** after each swipe settles and compare the two medians. Changing the native sensitivity starts a fresh set of samples. At 1×, dividing the browser median by the native median gives a starting sensitivity to try.

### SyncPlay interoperability

Start the fixture and run the two-client flow with the pinned official Desktop build.

```sh
mise run visual:fixture up
mise run visual:syncplay -- --official target/visual/official/linux/squashfs-root/AppRun --rtt-ms 250
```

The runner uses separate accounts, starts a group, and verifies that both players respond to pause, resume, and seek. It adds round-trip delay to the Rust client while keeping successive media chunks in flight. It interrupts the connection during playback and checks that Rust rejoins the same group and recovers the shared position. The run directory contains the observed positions, paused states, and screenshots.

For a desktop SyncPlay freeze, start each Rust client with `JELLYFIN_SYNCPLAY_TRACE=1` and capture stderr. The `SyncPlay` and `Playback` lines record transport commands, playhead motion, cache state, and the audio driver. Ask for those lines from both clients around the freeze.

For Android interoperability, sign in to the fixture on an emulator with a separate account. Open SyncPlay on Android and desktop, join the same group, and play the same fixture clip. Exercise pause, resume, and a seek from both sides. Repeat with official Jellyfin Android and Rust desktop, and with official Jellyfin Desktop and Rust Android. For rotation, pause in landscape, rotate to reverse landscape, resume, and check that the desktop player resumes at the same position.

Record the selected player setting in official Android and which client starts playback. The app uses the web player for SyncPlay according to a Jellyfin maintainer. In the November 27 run, a remote start stalled with either setting. With Web player selected, starting the movie on official Android let both clients play, seek, and recover after a Rust Desktop disconnect. Keep these start directions as separate test cases. [Maintainer clarification](https://github.com/jellyfin/jellyfin-android/issues/2201)

For a stalled-seek check, have the group play a clip long enough to seek beyond the Rust client's cached media. Interrupt only its media transfer while keeping SyncPlay connected. Verify that a seek enters Waiting, then that Rust stops local playback and releases its wait after 20 seconds. Check that the other player can continue and that the Rust client stays in the group.

### Android subtitles

Use **Vector** from the writable fixture and **Integrated player** in official Android. The SRT and ASS sidecars each have a cue from 00:01 to 00:08. Choose English SRT and Japanese ASS from the movie details in separate runs. Capture between 00:02 and 00:06 in portrait. Check the cue's placement, color, background, and legibility. While paused inside that interval, open the player's subtitle menu, switch tracks, and check that the previous cue disappears. Capture the selector and playback results with the same display scale in both apps.

### Screenshot comparison

```sh
mise run visual:report
mise run visual:check -- --case linux-home
mise run visual:test
```

Open `target/visual/current/index.html`. The report includes both captures, an opacity slider, an exact pixel diff, changed-pixel counts, and a JSON report for automation. Pink marks differing pixels. Blue marks changes covered by exemptions. With `--run`, the report lives in that directory. With repeated `--case` flags, the report and check cover only those scenarios. The strict check exits with code 1 for differences or missing or invalid captures. Dimensions must match exactly and pixels are compared in RGBA, including single-step channel differences.

Keep the approved exemptions in the scenario manifest so every addition is reviewable with the code. Use the smallest rectangle that captures a specific intended difference, record its reason, and review the raw count alongside the effective count. For example, for a device where demo mode cannot freeze the clock, an exemption could cover just the variable clock digits. There are currently no exemptions. Differences in artwork, spacing, text, or missing controls remain visible and counted.

```toml
# Example only. Measure the actual bounds in the raw screenshot.
[[scenario.android-home.exempt]]
id = "system-clock"
rect = [38, 46, 105, 40]
reason = "This device clock is rendered by Android and cannot be fixed in the capture environment."
```

Use distinct run directories to retain before and after results. To compare a new commit against an unchanged official reference, copy its `reference.png` and `reference.json` together into the matching scenario folder in the new run. Capture the candidate there and generate a fresh report.

## Replay flows and discover paths

The first automated runner compares the official Linux Desktop AppImage with the Rust desktop client. It opens separate X11 sessions, signs into the fixture, and sends real pointer input to both app windows. Start the fixture first and pass the official AppImage or its extracted `AppRun`.

```sh
mise run visual:fixture up
mise run visual:flow -- --official /path/to/AppRun --discover
```

The command builds a Rust binary with `flow-qa` enabled. Use `--candidate-build` to record its revision and `--run` to choose a fresh artifact directory. The default is a timestamped directory under `target/visual/flows`.

Define a flow in [flows.toml](flows.toml). Every step names a checkpoint and the expected screen. Later steps also specify a gesture and a control selector. Selectors can use the control name, role, and group. Use `present` to require reachable controls at the checkpoint. Supported desktop gestures are click, hover, context click, and vertical scroll. The first flow opens Favorites from Home and opens Signal from the Movies row. The final checkpoint requires Resume to be reachable.

Each checkpoint records a screenshot, the control inventory, and action outcomes. The report counts enabled state, pointer reachability, focusability, and repeated controls separately from pixel differences. The official inventory comes from the rendered DOM and hit testing. The Rust inventory comes from the rendered egui responses exposed by the opt-in probe. An unobserved control can indicate a gap in the probe. A successful flow requires that the real input reaches the expected screen. The command exits with code 1 for a blocked replay and preserves the last screenshot and control inventory for diagnosis.

Discovery uses those same inventories. It tries enabled navigation controls and detail cards, resets to Home, and replays each branch. The default budget is 20 attempted edges per build with a depth of two. The report compares discovered paths side by side and records the reason for unconfirmed edges. Other platforms can use the same flow definitions by providing a control snapshot, input, a screenshot, and a reset to Home. Discovery leaves playback and mutation buttons alone. Review the JSON paths before turning them into named flows.

### Desktop playback windowing

The `desktop-playback` flow extends Home → Favorites → Signal, then clicks Resume. Both clients start with the fixture's saved position. The playback checkpoint captures the entire 1440 × 1000 X11 display and inventories visible top-level client windows with their IDs, titles, and bounds. The runner uses `xprop` and `xwininfo` to inspect those windows.

```sh
mise run visual:flow -- desktop-playback --official /path/to/AppRun
```

The `windowing = "embedded"` assertion passes when playback starts and the main client is the only visible window. A separate player or an ambiguous layout fails the checkpoint and returns exit code 1. Both full-display images and both window inventories remain in the report so a windowing failure can be reviewed alongside the visual diff. The capture records live playback and checks window-layout stability.

```sh
mise run visual:flow -- desktop-transport --official /path/to/AppRun
```

The transport flow pauses, rewinds, seeks to the midpoint, resumes, and returns to Signal's details. Use `paused` and the inclusive `position_ms` range to assert observed playback state. The transport checkpoints compare the client area and retain the observed position and pause state in `flow.json`. The earlier windowing checkpoint keeps the full display.
