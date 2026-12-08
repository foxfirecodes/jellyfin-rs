# Jellyfin Rust behavior

When asked to implement a change, work in an isolated branch and commit the result. Use `mise run submit` to queue it for integration when the local Workflow service is enabled. Use `mise run submit -- --wait` if the user is waiting on the outcome. Keep requests for exploration or branch-only review on their branch. For an explicitly requested release, use `mise run workflow:release -- <android|linux|docker> --wait`. Report the job link and its outcome. The runner decides which checks are required.

Before changing behavior, read the spec for each affected surface. During iteration, run the smallest check that exercises the behavior you changed. Reuse a baseline capture while its build, fixture, and scenario stay the same. Run broader checks when a change reaches shared behavior or when the batch is ready to ship. Keep deliberate behavior changes, their specs, and the relevant regression checks in the same change. Report which checks ran and the platform, player, or client pairing they covered.

| When touching | Read |
| --- | --- |
| Android startup, player window, episode changes, rotation, audio focus, or background playback | [Android playback](specs/android-playback.md) |
| Android TV launcher, remote navigation, or player controls | [Android TV](specs/android-tv.md) |
| SyncPlay commands, timing, buffering, or reconnect across clients | [SyncPlay](specs/syncplay.md) |
| Desktop audio routing or player backend changes | [Desktop audio](specs/desktop-audio.md) |
| Playback timeline or seek controls | [Playback controls](specs/playback-controls.md) |
| Linux media keys or MPRIS | [Desktop media keys](specs/desktop-media-keys.md) |
| Desktop header or library sidebar changes | [Desktop navigation](specs/desktop-navigation.md) |
| Native Quick Connect sign-in or approval | [Quick Connect](specs/quick-connect.md) |

Use the [visual QA runbook](qa/visual/README.md) for fixtures, replays, and results. Use synthetic media and accounts in tracked examples. Keep private reports and attachments in the private tracker. Treat `target/` as disposable and store signing material and irreplaceable evidence outside it.

Keep large test scratch files in disk-backed `target/` and capture evidence outside per-run scratch. Stop processes and services owned by the test and remove its scratch on exit, including on failure and cancellation.
