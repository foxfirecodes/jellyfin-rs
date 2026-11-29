# Jellyfin Rust

A native Jellyfin client prototype for Android, Linux, and Windows. Connect with your Jellyfin server URL and account, then open a movie or browse a show by season and episode. Home, Favorites, and Search are available after sign-in. The client reports playback progress to Jellyfin so you can resume from another client.

The workspace also contains a [headless media server](specs/media-server.md) for testing stock Jellyfin Web and the native client against a Rust backend.

## Run it

| Platform | Build and run |
| --- | --- |
| Linux | Use `dist/linux-x86_64/jellyfin-rs` or build with `mise run build`. Wayland uses GStreamer. X11 uses the `libmpv.so.2` runtime. |
| Windows x64 | Extract `dist/jellyfin-rs-windows-x64.zip` and run `jellyfin-rs.exe` with the bundled DLLs beside it. To build from source, run `mise run build` with the Visual Studio C++ build tools installed and put an x64 `libmpv-2.dll` beside the executable. [mpv Windows downloads](https://mpv.io/installation/) |
| Android | Install `dist/jellyfin-rs-debug.apk` or build it below. The APK supports ARM64, 32-bit ARM (including Google TV Streamer), and x86-64, and requires Android 8.0 or later. |

Use the server’s full address, including any base path, such as `https://media.example.com/jellyfin`. For a local HTTP server, include its port if applicable. The app remembers the server address and username. It keeps the access token in memory, so a new app launch requires signing in again.

The local Windows bundle uses the x64 mpv development DLL and the LLVM MinGW unwind runtime. [mpv Windows build](https://github.com/shinchiro/mpv-winbuild-cmake/releases/tag/20261111) · [LLVM MinGW build](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261117)

## Development

Install mise, then run `mise trust` and `mise install` from the repo root to set up Rust. Run `mise tasks` to list the available commands. `mise run build` builds the desktop release, `mise run fmt` formats Rust, `mise run check` checks formatting and runs Clippy, and `mise run test` runs the tests.

`target/` is disposable. It holds build outputs and generated QA runs. Keep workstation launchers pointed at a copy outside `target/`. Keep hand-written QA scripts with their source and save captures you need later in private persistent storage.

### Linux

Install the GStreamer core, base and bad development libraries, Wayland development libraries, and the libass and FFmpeg development libraries (`libavformat`, `libavcodec`, `libavutil`) to build. For native Wayland HDR presentation, use GStreamer 1.28 or newer with `waylandsink`. Install the base, good, bad, and libav runtime plugins for HTTP streaming, demuxing, audio, and decoding. Install the GStreamer VA plugin and a compatible driver for hardware decoding where available.

The local Linux archive includes selected GStreamer plugins in the `gstreamer-1.0` directory next to the executable. Keep those files together. To build a single executable, run `mise run linux:appimage`. This task writes `dist/jellyfin-rs-linux-x86_64.AppImage` and downloads the pinned AppImage tool on first use. It requires `curl` and `pkg-config`. Both packages use the operating system's shared libraries and drivers.

### Android

On Linux, install Android SDK Command-line Tools, `zip`, and `unzip`. Mise provides JDK 17 and Gradle for the Android build. [Android SDK Command-line Tools](https://developer.android.com/tools/sdkmanager)

```sh
mise run android:setup
mise run android:build
mise run android:install
```

Setup uses the SDK at `~/Android/sdk` or `ANDROID_SDK_ROOT` / `ANDROID_HOME` if set. It installs missing SDK packages and Rust targets. Set `ANDROID_NDK_HOME`, `ANDROID_BUILD_TOOLS`, or `ANDROID_PLATFORM` to use a different installed version of a package.

Pass `arm64-v8a`, `armeabi-v7a`, or `x86_64` to `mise run android:build` for a single-ABI APK. The debug build keeps its signing key in `$XDG_STATE_HOME/jellyfin-rs/android/debug.keystore`, with `~/.local/state` as the default state directory. The first build copies an existing debug key from the old build directory if one is available. Set `ANDROID_SERIAL` to select a device if you have more than one connected.

For in-app Android updates, screenshots, and private tickets, see the [control server runbook](control/README.md).

## Shared code

- `src/jellyfin.rs` owns authentication, browsing, stream negotiation, and Jellyfin’s reporting API.
- `src/app.rs` and `src/playback.rs` run the same native Rust UI and playback lifecycle on all targets. The lifecycle handles loading, playback, progress, stop, and retry with server transcoding.
- `src/platform` contains the player adapters. Linux Wayland uses a native GStreamer video surface beneath the Rust controls and subtitle overlay. X11 and Windows use the embedded libmpv renderer. Android uses Media3 with a native `SurfaceView`, device-aware stream negotiation, and FFmpeg audio recovery.

A macOS build can reuse the Rust app and embedded libmpv adapter. Packaging and runtime testing are still pending.

## Home and Favorites

The native Home screen uses Jellyfin Web 12.4 as its baseline. Jellyfin Desktop and Jellyfin Android load the Web home page from the server. The Rust app uses the same native Home implementation across its platforms. [Jellyfin Web 12.4](https://github.com/jellyfin/jellyfin-web/tree/v12.4)

Open Home Settings from the account menu. The account’s section order, library visibility and grouping, and default library tabs are stored on Jellyfin. Next Up’s rewatch range and rewatch toggle are stored locally per account. Use Favorites in the desktop header or the mobile navigation drawer. Cards open details and support their applicable playback, watched status, favorite, playlist, collection, and recording actions.

To check the Home flow, start a movie, save a nonzero position, mark a show’s first episode watched, and favorite the movie and an episode. Check Continue Watching, Next Up, and Favorites using the same account in the native app and Web. Change a section in the native app and reload Web to check that the preference persisted. Test first-run and empty rows with a fresh profile.

Full parity remains open for the native book reader, the Live TV guide grid, detailed library destination pages, media administration commands, and casting.

## Watch together

Open **SyncPlay** in the header to create or join a group on the same Jellyfin server. Start a movie or episode normally once everyone has joined. The group shares playback, pause, seek, and the play queue. Use **Leave group** in the SyncPlay menu when you’re done. The server administrator can manage group permissions per account.

## Parity tracker

See the [Jellyfin parity tracker](qa/parity/README.md) for server API coverage, client features, and official plugins.

## Visual QA

Use the [visual QA workflow](qa/visual/README.md) to capture official and Rust Home and Favorites on the same fixture. `mise run visual:report` builds the side-by-side report and `mise run visual:check` enforces pixel parity outside reviewed exemptions.

## Playback smoke test

With a test movie and a TV library on a real Jellyfin server, sign in, play the movie, pause and seek, stop, then open Continue Watching on Home and resume. Open a show and season and play an episode. Use H.264/AAC in MP4 to test Direct Play and an unsupported video codec to test Android’s HLS fallback. Use a server base path to cover stream URL resolution and check the server’s recorded position after stopping. Run `mise run test` for the URL regression tests.

The prototype was exercised against Jellyfin 12.4 with a `/jellyfin` base path. Test environments included Linux X11 and nested Wayland, the Windows build under Wine, and Android on an x86-64 emulator. The checks covered resuming on Windows after stopping on Linux and saving a position after seeking through a server-transcoded episode on Android.
