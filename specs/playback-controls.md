# Playback controls

| Action | Expected behavior |
| --- | --- |
| Hover over the playback timeline | Show a time label just above the hovered position. Keep the current playhead in place. |
| Drag or scrub the playhead | Move the time label with the target position. Use the same time calculation for the label and the actual seek. |
| Scrub with a keyboard or TV remote | Show the target timestamp above the seek position. |
| Hide the controls or leave the video | Hide the time label. |
| Select **Next chapter** or **Previous chapter** in stock Web | Seek to the adjacent embedded chapter in the currently playing item. |
| Open **Chapters** during native video playback | See the chapter names and start times for the active media version. Select a row to jump while preserving play or pause intent. During SyncPlay the jump uses the group seek. |
| Scrub a video with trickplay data | Show the thumbnail for the target interval above the timestamp. Hovering leaves the playhead in place. |

Check the start, midpoint, and end of a seekable clip. Confirm that pointer movement alone leaves the playhead alone and that the final seek lands on the time shown during the drag. On Android, check that the label follows the thumb through a touch move. On TV, focus the timeline and scrub with the D-pad. Volume and non-seekable timelines have no seek preview.

The Rust catalogue reads embedded chapter starts and titles during the normal FFprobe pass. An older cached file gets a chapter-only probe on reconciliation. Native players load chapter and trickplay metadata for the negotiated media source after opening the stream. The seek bar marks chapter starts, and missing metadata leaves ordinary playback and the timestamp preview available. Solo chapter jumps and scrub commits use the same transport as ordinary seeks.

Rust Server provides [on-demand trickplay tiles](media-server.md#trickplay-scrub-thumbnails). The native players also read stock Jellyfin tiles when the server has extracted them. Each preview uses the tile cell at the target time, including the last available cell near the end. The preview follows the pointer or thumb and stays within the player edges. Pending or failed artwork leaves the time label usable. Standalone chapter images are outside this slice.

Run `uv run --offline --script qa/server/trickplay.py --desktop target/debug/jellyfin-rs` for stock Web's first scrub against Rust and Linux Desktop paused chapter jumps with two distinct preview colors. Repeat with `--pinned` for the Linux Desktop replay using stock-generated tiles. Run `uv run --offline --script qa/server/chapters.py --evidence .private/server-qa/chapters` for stock Web's next-chapter controls.

## Media segments

In native **Playback settings**, set each segment type to **None**, **Ask to skip**, or **Skip**. Intro and Outro start at **Ask to skip**. Recap, Preview and Commercial start at **None**. Preferences are saved on the device for the signed-in account and server.

Online playback reads [media segments](media-server.md#media-segments) for the negotiated source if its playback offer advertises them. **Ask to skip** shows a skip action inside segments at least three seconds long, while there is more than one second left. The action is available with the transport controls hidden. Native keeps the prompt available for that window. Stock Web initially applies its own eight-second display timeout when the transport controls are hidden. **Skip** seeks automatically on first entry into a segment at least one second long. Rewinding into a segment after passing its start leaves the playhead where the viewer sought.

Both actions seek to the supplied segment end through normal playback transport, keeping the current play or pause intent. In SyncPlay, the seek applies to the group. A quality switch using the same source retains its segments. Missing segment support, a failed lookup, or a downloaded Android video leaves normal playback usable. Downloaded playback uses no remote segment requests.

Run `uv run --offline --script qa/server/media_segments.py` with a Linux `flow-qa` client, pinned Web and a built Rust Server. The replay uses local movies and episodes, tests skip on stock Web and Desktop, checks the paused Desktop-to-Web group seek, and verifies independent settings when switching saved viewers. Add `--apk PATH` to check the paused skip with Android Media3 on an isolated x86_64 emulator.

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

The client serializes progress reports and resumes reporting with the replacement session once its media is ready. It retires superseded encodes through **ActiveEncodings**. Rust Server accepts a progress-only handoff when its authenticated viewer still owns the preceding session, without a new play count. A late report from a retired session cannot replace it. A new video starts at the saved [default video quality](#native-playback-defaults), which starts at Auto for each account and server.

On Desktop, the replacement's first frame still counts toward readiness after it has been drawn. A candidate that reports a playback position but produces no frame reaches the usual opening timeout and stream recovery.

Run `uv run --offline --script qa/server/native_quality.py --failures` with a Linux `flow-qa` build of the client and a current Rust Server build. Add `--pinned` for Jellyfin 12.4 and `--apk PATH` to use Media3 on the Android emulator. The replay covers a two-audio-track video with a text sidecar, a paused seek, Direct Play to capped HLS and back, play count, and the persisted stop position. The failure replay rejects a PlaybackInfo request and a replacement's HLS manifest independently.

The Android replay checks a caption before the handoff and a distinct cue that starts during the replacement stream. On the Android 37 emulator, the already active cue was also visible immediately after the paused handoff on both servers. See the [Media3 seek behavior](media-server.md#external-movie-srt) for the existing seek-into-cue limitation. The [adaptive HLS replay](media-server.md#adaptive-hls-for-bundled-web) covers bundled Web changing renditions within a running stream.

## Native play queue

Open **Play queue** in the Rust Desktop or Android player header. The list opens at the current entry and shows the playback order, including earlier entries. Select another entry to play it from the beginning after saving the outgoing playhead. Use its arrows to move it one place, or remove it. Each occurrence has its own row and actions, even when the same Jellyfin item is queued more than once. Edits keep the active occurrence, playhead, and play or pause intent. The current occurrence has no Remove action. If a selection is loading, its row also stays in the queue until the handoff completes.

| Mode | Expected behavior |
| --- | --- |
| **Repeat: Off** | Next and natural completion advance in order. At the end, Next is unavailable and natural completion closes playback. |
| **Repeat: One** | Next and natural completion restart the current occurrence. Selecting another row plays that occurrence. |
| **Repeat: All** | Next and natural completion wrap from the end to the first occurrence. |
| **Shuffle: On** | Place the current occurrence first and shuffle every other row, including earlier entries. Playback continues from the current position. |
| **Shuffle: Off** | Restore the order saved when shuffle was enabled, keeping the current occurrence and the rows added or removed since then. Moves made while shuffled apply to the shuffled order. |

Previous follows the displayed order and stops at its first row in every mode. **Play next** inserts after the current entry, or after the selected destination during an explicit handoff. **Add to play queue** appends. While shuffled, those additions also go after the current entry or at the end of the saved order, respectively. A new queue starts with Repeat and Shuffle off. **Shuffle All** still randomizes the initial selection. [Pinned Web queue manager](https://github.com/jellyfin/jellyfin-web/blob/0a580ce8df89282dfd120b6d5efb8e106da23bd5/src/components/playback/playqueuemanager.js)

Natural completion follows the viewer's [autoplay setting](#native-playback-defaults) before opening any queued video or repeating it. Manual Next, Previous and row selection follow the displayed queue and repeat mode regardless of autoplay.

An explicit selection uses the same stop-and-open path as Next and Previous. Extra skips during the outgoing stop report are ignored. When the queue is open during the wait, a different row selection can replace the pending destination. Back cancels a pending handoff. The local queue belongs to the player and the signed-in account. While in SyncPlay, use the separate [group queue](syncplay.md#edit-the-group-queue). Leaving a group with playback still running starts a local queue with that occurrence.

Run `uv run --offline --script qa/server/native_queue.py` with a Linux `flow-qa` client and Rust Server. Add `--pinned` for Jellyfin 12.4 and `--apk PATH` for the Android x86_64 emulator. The replay edits a paused queue, checks shuffle restoration and repeat, holds a stop report, verifies the outgoing resume position, and plays through the end of the edited queue. Android also checks the player window through a fullscreen selection.

## Native playback defaults

From the account menu, open **Playback settings**. Preferred audio and subtitle languages come from the server's language list. With **Prefer the file’s default audio track** on, Jellyfin can prefer a file's default track ahead of the configured language. Subtitle modes are Default, Smart, Only forced subtitles, Always show subtitles and Off. Saving reads the latest account configuration and sends it back with the edited fields.

New playback, resume and the next item use Jellyfin's offered track choices. An explicit selection for the current video takes precedence, including during a live quality change. Default video quality uses the same Auto, Original and bitrate choices as the player. It is saved on the device for the current server and account. The in-player Quality menu applies its choice to the current video. The server's profiles and playback permissions still govern each offer.

**Play next episode automatically** applies to any upcoming video on natural completion, including a repeat. Off closes the video at that boundary. Native reads the account's value at sign-in, session restore, and after saving Playback settings. Manual skip and queue selection stay available. Audio continuation and SyncPlay transport follow their own rules, and SyncPlay negotiates its stream independently of the native default quality. Rust's viewer configuration starts with autoplay Off until the account enables it. [Pinned Web playback manager](https://github.com/jellyfin/jellyfin-web/blob/0a580ce8df89282dfd120b6d5efb8e106da23bd5/src/components/playback/playbackmanager.js#L3550)

Run `uv run --offline --script qa/server/native_playback_preferences.py` with a Linux `flow-qa` client. Add `--pinned` for Jellyfin 12.4 and `--apk PATH` for Android x86_64 Media3.
