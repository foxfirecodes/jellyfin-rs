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
