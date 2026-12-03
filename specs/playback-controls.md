# Playback controls

| Action | Expected behavior |
| --- | --- |
| Hover over the playback timeline | Show a time label just above the hovered position. Keep the current playhead in place. |
| Drag or scrub the playhead | Move the time label with the target position. Use the same time calculation for the label and the actual seek. |
| Scrub with a keyboard or TV remote | Show the target timestamp above the seek position. |
| Hide the controls or leave the video | Hide the time label. |
| Select **Next chapter** or **Previous chapter** in stock Web | Seek to the adjacent embedded chapter in the currently playing item. |

Check the start, midpoint, and end of a seekable clip. Confirm that pointer movement alone leaves the playhead alone and that the final seek lands on the time shown during the drag. On Android, check that the label follows the thumb through a touch move. On TV, focus the timeline and scrub with the D-pad. Volume and non-seekable timelines have no seek preview.

The Rust catalogue reads embedded chapter starts and titles during the normal FFprobe pass. An older cached file gets a chapter-only probe on reconciliation. Chapter navigation uses the stored source timeline, with starts outside the runtime excluded. The server does not generate chapter thumbnails. Run `uv run --offline --script qa/server/chapters.py --evidence .private/server-qa/chapters` and repeat with `--pinned` to verify actual frame presentation after two stock Web chapter advances.

## Native video quality

Rust Desktop exposes **Quality** in the player settings. Rust Android exposes it in the player controls. The menu applies to the current on-demand video outside SyncPlay.

| Choice or action | Expected behavior |
| --- | --- |
| **Auto** | Use the device profile's streaming limit on the LAN. On a remote connection, budget for 70% of the measured download rate, capped by the native profile. Fall back to the profile if Jellyfin cannot provide a measurement. |
| **Original** | Request the source quality, subject to the device's codecs and the server's playback policy. Jellyfin can still offer a compatible stream if the device needs conversion. |
| Choose a bitrate | Request that streaming limit for the active media version. Jellyfin can direct play when the original fits and the device supports it. Otherwise it can supply a compatible HLS stream. |
| Change quality after seeking or while paused | Keep the same title and window, resume at the current position and preserve play or pause intent. Retain the selected audio and subtitle tracks where the new delivery supports them. |
| Jellyfin rejects the offer | Keep the current stream and show the error. |
| The replacement fails to start | Retire the failed offer and reopen the last working stream at the handoff position. A stop during the change cancels it and saves the outgoing position. |

The client serializes progress reports and resumes reporting with the replacement session once its media is ready. It retires superseded encodes through **ActiveEncodings**. Rust Server accepts a progress-only handoff when its authenticated viewer still owns the preceding session, without a new play count. A late report from a retired session cannot replace it. The menu starts at Auto for a new video.

Run `uv run --offline --script qa/server/native_quality.py --failures` with a Linux `flow-qa` build of the client and a current Rust Server build. Add `--pinned` for Jellyfin 12.4 and `--apk PATH` to use Media3 on the Android emulator. The replay covers a two-audio-track video with a text sidecar, a paused seek, Direct Play to capped HLS and back, play count, and the persisted stop position. The failure replay rejects a PlaybackInfo request and a replacement's HLS manifest independently.

The Android replay checks a caption before the handoff and a distinct cue that starts during the replacement stream. On the Android 37 emulator, the already active cue was also visible immediately after the paused handoff on both servers. See the [Media3 seek behavior](media-server.md#external-movie-srt) for the existing seek-into-cue limitation. The [adaptive HLS replay](media-server.md#adaptive-hls-for-bundled-web) covers bundled Web changing renditions within a running stream.
