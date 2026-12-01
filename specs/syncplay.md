# SyncPlay

| Starting state and action | Expected behavior |
| --- | --- |
| Two clients join a group, then either starts a queued item | Both open the same item. Pause, resume, and seek from either side converge to the same playback state and position. Cover Rust desktop with Rust desktop or Android, and pair Rust clients with their official counterparts. Exercise both start directions. |
| Seek while the group is paused | Align to the new position and hold it until the group resumes. |
| A playing client buffers or its playhead stops moving | Treat it as stalled until playback advances. After recovery, align to the current group position and continue. |
| A client stalls on a seek beyond its buffer and cannot recover | Release that client's wait after 20 seconds so the group can continue. The stalled client stops local playback and stays in the group. |
| The connection drops during playback, then returns | Rejoin the same group and recover its current item, position, and play or pause state. Late commands for an earlier item or group must leave the current state intact. |

## Verification

Run the shared timing tests with `cargo test --locked --lib app::syncplay::tests`. Run the [SyncPlay replay](../qa/visual/README.md#syncplay-interoperability) with the pinned official Desktop build and 250 ms round-trip delay. Follow that runbook for Android pairings, rotation, and stalled media transfer. Record the clients, start direction, and official Android player setting with the outcome.

The runbook records an official Android remote-start stall and a successful run when official Android initiated playback. Keep those cases separate when checking interoperability.

The [shared HLS encode proposal](media-server.md#future-work-shared-hls-encodes) covers server-side reuse when watch-party viewers request the same rendition and segment.
