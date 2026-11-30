# Android playback

| Starting state and action | Expected behavior |
| --- | --- |
| Start or resume a video from browsing | Open the player immediately. Show artwork when available until the video is ready. For Resume, start at the saved position on direct play and transcoded streams. Clear the loader as playable video appears. |
| Start a video while Android denies audio focus | Once the video is ready, show it paused at the requested position with Play available and the loader cleared. After focus becomes available, one tap starts playback. |
| Press Next or Previous in the player, or let an episode auto-advance with a successor queued | Keep the same player window open in its current fullscreen or portrait mode. Show loading inside that window while saving progress and opening the destination, including any retry with a transcoded stream. The destination starts when ready. |
| Press Back during a pending episode handoff | Cancel the destination, close the player, and return to the originating browse view. Release the fullscreen orientation so portrait browsing can resume. A late stop response must not reopen playback. |
| Pause fullscreen playback, switch to another app without entering PiP, and return | The player is still fullscreen and paused at the same position. Play resumes with moving video and Back exits to browsing. |
| Leave a playing video for PiP, then expand it | The same running video shrinks into the floating window and expands back to the previous player layout and orientation. The video stays aligned and visible throughout both animations, with continuous playback and no app icon, artwork, blank frame, or intermediate layout. |
| Leave fullscreen playback into PiP, dismiss PiP, and resume through the media notification | Notification Play resumes playback without reopening the floating window. Reopen the app to restore the fullscreen player, then exit fullscreen to return to portrait on a portrait-held device. |
| Use Previous or Next in the system PiP controls | Each action is available when the fullscreen player has that queue neighbor. It switches episodes in the same floating window and updates the available actions for the new episode. |
| Resize video playback with text captions visible, including entering or leaving PiP | Center text captions within 80% of the fitted video width. Use up to 18 sp, capped at 9% of the fitted video height, and recompute the size as the window changes. |
| Report an audio gap shortly after play or resume | The optional playback trace includes the last output format, play and pause requests, when the audio clock advanced, and any Media3 underruns and buffered durations. These records use relative timing and persist with the other diagnostics across app restarts. |

## Verification

Choose the [Android lifecycle replay](../qa/visual/README.md#android-playback-lifecycle-replays) that matches the change. Capture the reported build once when you need a baseline. Run subsequent iterations against the candidate. For episode changes, run `mise run visual:android -- --flow episode-handoff`. It checks the original window and orientation across Next and Previous in portrait and fullscreen, then verifies natural advance and cancellation with Back in fullscreen. The fixture delays the stop report and rejects one destination's direct stream to exercise the transcode retry.

Run `initial-resume` and `audio-focus-start` for startup and `background-wake` and `pip-dismiss-resume` for lifecycle changes. Also verify the paused fullscreen app-switch case with a real app-switch gesture. The deep-idle replay covers a different path.

Run `mise run visual:android -- --flow pip-transition` for resize and orientation changes. Review both recordings frame by frame for still-visible video, stable framing, and no placeholders. The replay also checks Android's source rectangle diagnostics. Run `--flow pip-episode-handoff` for queue changes while pinned.

The [Android release hook](../control/README.md#ship-a-batch-of-fixes) selects lifecycle replays from the whole batch since the last signed release.
