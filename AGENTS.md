# Jellyfin Rust behavior

Before changing playback behavior, read the spec for each affected surface and follow its verification steps. Keep deliberate behavior changes, their specs, and the relevant regression checks in the same change. Report which checks ran and the platform, player, or client pairing they covered.

| When touching | Read |
| --- | --- |
| Android startup, player window, episode changes, rotation, audio focus, or background playback | [Android playback](specs/android-playback.md) |
| SyncPlay commands, timing, buffering, or reconnect across clients | [SyncPlay](specs/syncplay.md) |
| Desktop audio routing or player backend changes | [Desktop audio](specs/desktop-audio.md) |

Use the [visual QA runbook](qa/visual/README.md) for fixtures, replays, and results. Use synthetic media and accounts in tracked examples. Keep private reports and attachments in the private tracker. Treat `target/` as disposable and store signing material and irreplaceable evidence outside it.
