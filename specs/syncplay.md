# SyncPlay

| Starting state and action | Expected behavior |
| --- | --- |
| Two clients join a group, then either starts a queued item | Both open the same item. Pause, resume, and seek from either side converge to the same playback state and position. Cover Rust desktop with Rust desktop or Android, and pair Rust clients with their official counterparts. Exercise both start directions. |
| Seek while the group is paused | Align to the new position and hold it until the group resumes. |
| A playing client buffers or its playhead stops moving | Treat it as stalled until playback advances. After recovery, align to the current group position and continue. |
| A client stalls on a seek beyond its buffer and cannot recover | Release that client's wait after 20 seconds so the group can continue. The stalled client stops local playback and stays in the group. |
| Select an external SRT track on Rust Desktop with libmpv | Render the selected cue on the local player and keep group playback in sync. A later seek selects the cue for the new position. Off hides the cue and supersedes any pending subtitle response. Back and Quit remain available while the subtitle loads. |
| PlaybackInfo rejects a locally selected subtitle with `NoCompatibleStream` | Stop local playback and release the peer's wait while preserving membership. Offer **Resume without subtitles** for the current item. Keep the selected version and audio, and resume from the group's position. |
| The connection drops during playback, then returns | Rejoin the same group and recover its current item, position, and play or pause state. Late commands for an earlier item or group must leave the current state intact. |

## Verification

Run the shared timing tests with `cargo test --locked --lib app::syncplay::tests`. Run the [SyncPlay replay](../qa/visual/README.md#syncplay-interoperability) with the pinned official Desktop build and 250 ms round-trip delay. Follow that runbook for Android pairings, rotation, and stalled media transfer. Record the clients, start direction, and official Android player setting with the outcome.

The runbook records an official Android remote-start stall and a successful run when official Android initiated playback. Keep those cases separate when checking interoperability.

The [shared HLS encode proposal](media-server.md#future-work-shared-hls-encodes) covers server-side reuse when watch-party viewers request the same rendition and segment.

## Rust media server

An authenticated session joins or creates one in-memory group through stock Web's SyncPlay menu. Each client opens its own player session and reports watch progress to its own account. Group discovery and joining follow the current account's SyncPlay permission and access to every queued item. Administrators can save `CreateAndJoinGroups`, `JoinGroups` or `None` through the existing user policy route. The default permits creation and joining.

The server sends group updates and timestamped commands over the authenticated WebSocket. A new queue, a seek, or a buffering report can hold the group while players prepare. Ready reports for the current queue entry let the server issue a shared start time or hold a paused position, and late Ready reports receive the current clock anchor. Play, pause, seek, stop, and current-item changes are server commands. HLS and direct playback are still authorized individually. The server closes a group on its last leave and allows a short same-session reconnect window. Groups are ephemeral across server restarts.

### Edit the group queue

From Rust Desktop, use **Add to play queue** or **Play next** on a library item while in a group. Use **SyncPlay → Queue** to see the shared order and move or remove an entry. The server applies `Queue`, `MovePlaylistItem` and `RemoveFromPlaylist` under the group lock. Only members can edit the queue, and every member must be able to access every addition. Existing entries keep their queue identities, including duplicate copies of an item. Editing other entries leaves the current item, transport clock and readiness unchanged.

Run `uv run --offline --script qa/server/syncplay_native.py --queue-edits --evidence .private/server-qa/syncplay-queue` with the Linux `flow-qa` build. Add `--pinned` for the same controls against Jellyfin 12.4. The Desktop user appends and edits through the real UI. Chromium continues playing and both clients advance to the edited successor. Stock Web is the playback peer in the video flow. The `qa/server/syncplay.py --permissions-only` HTTP and WebSocket check exercises denied additions, the original queue remaining visible, and edits refused after leaving. [Pinned group queue requests](https://github.com/jellyfin/jellyfin/blob/v12.4/Jellyfin.Api/Controllers/SyncPlayController.cs#L159-L208)

```sh
cargo build --locked -p jellyfin-server
uv run --offline --script qa/server/syncplay.py --evidence .private/server-qa/daily-syncplay
```

The replay uses two separately signed-in stock Web Chromium profiles against each server. It records both start directions, paused and playing seeks, rejoin, and final leave. The focused Rust HTTP and WebSocket check exercises buffering, permission and library restrictions, group Stop, same-token reconnect, and disconnect cleanup. The client interoperability replay above continues to cover the Rust player and official counterparts on pinned Jellyfin. Shared encodes remain future work.

### Native playback and impaired connections

With a paused group, the Rust server gives a reconnecting viewer the paused queue and position. Already aligned viewers hold that position. A Buffering report while paused keeps the group paused. A paused seek still waits for readiness before confirming its new position. In the pinned 12.4 comparison, Chromium reported Buffering at the existing paused position after Desktop reconnected and the group remained Waiting through the 18-second checkpoint.

The native replay pairs stock Web in Chromium with Rust Desktop using libmpv on isolated X11 displays. The desktop uses a private PipeWire output. A loopback relay can apply fixed latency or vary delay, hold only media responses past a seek, and interrupt only the control socket. Check both players' actual playheads, Web's decoded frame count, the group state and the network trace. The mixed fixture uses a DTS episode that Rust Desktop direct plays and that stock Web on Rust plays through HLS. An additional two-Desktop run exercises native group creation and readiness on both sides.

```sh
cargo build --locked --offline -p jellyfin-server
cargo build --locked --offline --release --features flow-qa -p jellyfin-rs
uv run --offline --script qa/server/syncplay_native.py \
  --jitter --impair --mixed --evidence .private/server-qa/syncplay-reliability/final
uv run --offline --script qa/server/syncplay_native.py \
  --native-pair --evidence .private/server-qa/syncplay-reliability/native-pair
```

For fixed latency use `--rtt-ms 250`. The jitter replay schedules one-way delays of 35, 125 and 185 ms, preserves TCP byte order, and limits desktop media delivery to 750,000 bytes/s to keep deep seeks outside its buffer. The focused HTTP and WebSocket check also sends obsolete Ready, Buffering and NextItem messages after a queue change. The native timing tests cover obsolete transport commands.

Run `qa/server/syncplay_native.py` as above with `--subtitle-text` to check an external English SRT on Desktop, and add `--pinned` for the pinned Jellyfin 12.4 server. The replay checks rendered cues at two group positions, Off, and continuous membership with the Chromium peer. The loopback Rust check also holds one subtitle response while Desktop turns subtitles off, goes Back, or quits.

Use `--subtitle-retry fixed` on the Rust server to exercise the rejection path with an unsupported HEVC and embedded bitmap subtitle combination. The Web peer continues playing the episode. The replay checks Home, local retry with subtitles off, Back, continuous membership until explicit Leave, and Quit from the rejection dialog. The default embedded text cue stays hidden after retry and appears when explicitly selected in the player.

The focused Android replay pairs Media3 on the Android 37 x86_64 emulator with stock Web from the pinned 12.4 image, both signed in to the Rust server. It exercises both start directions and cuts only Android's control socket after a paused seek. It reads the timecode from Android's rendered frame with Tesseract and compares it with Chromium's video clock. Use a current x86_64 APK and the [Android emulator QA setup](../qa/visual/README.md#android-playback-lifecycle-replays).

```sh
uv run --offline --script qa/server/syncplay_android.py \
  --apk /path/to/current-x86_64.apk --evidence .private/server-qa/syncplay-android
```

### Multi-second round trips

The client allows 15 seconds for SyncPlay HTTP responses and the WebSocket upgrade, and 20 seconds for a group confirmation. Initial player startup adds two measured RTTs to its local readiness budget. The existing seek, in-play stall and server group wait limits still apply.

The wide-area replay warms sign-in on the local desktop, then delays only that viewer's traffic. `--reconnect` measures a fresh WebSocket upgrade and clock calibration under delay before starting the item. The relay delays HTTP, WebSocket and media bytes in parallel in each direction. Loopback TCP establishment and the near Web client remain local. The replay records unfiltered playheads, timestamps for the UI inputs, relay delivery, and independent RTT and media-range probes.

```sh
cargo build --locked --offline -p jellyfin-server
cargo build --locked --offline --release --features flow-qa -p jellyfin-rs
for rtt in 6000 12000; do
  uv run --offline --script qa/server/syncplay_wan.py --reconnect --rtt-ms "$rtt" \
    --evidence ".private/server-qa/syncplay-wan/check-$rtt"
done
```

### Android picture in picture

Home during a playing episode preserves the Android viewer's group membership and current queue entry through backgrounding and return, including when Android denies PiP. In PiP, the local picture and the Web peer continue advancing. A Play or Pause from the system media controls is a group action. When Android hides the video outside PiP, it pauses the local player and keeps the peer playing. Only the explicit Leave action in this flow removes the viewer. The replay checks the peer's membership events and the Android control connection across both Home and return paths.

```sh
uv run --offline --script qa/server/syncplay_android.py --pip-episode \
  --apk /path/to/current-x86_64.apk --evidence .private/server-qa/syncplay-android-pip
```
