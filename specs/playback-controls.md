# Playback controls

| Action | Expected behavior |
| --- | --- |
| Hover over the playback timeline | Show a time label just above the hovered position. Keep the current playhead in place. |
| Drag or scrub the playhead | Move the time label with the target position. Use the same time calculation for the label and the actual seek. |
| Scrub with a keyboard or TV remote | Show the target timestamp above the seek position. |
| Hide the controls or leave the video | Hide the time label. |

Check the start, midpoint, and end of a seekable clip. Confirm that pointer movement alone leaves the playhead alone and that the final seek lands on the time shown during the drag. On Android, check that the label follows the thumb through a touch move. On TV, focus the timeline and scrub with the D-pad. Volume and non-seekable timelines have no seek preview.
