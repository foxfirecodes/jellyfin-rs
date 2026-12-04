# Android playback

| Starting state and action | Expected behavior |
| --- | --- |
| Start or resume a video from browsing | Open the player immediately. Show artwork when available until the video is ready. For Resume, start at the saved position on direct play and transcoded streams. Clear the loader as playable video appears. |
| Start a video while Android denies audio focus | Once the video is ready, show it paused at the requested position with Play available and the loader cleared. After focus becomes available, one tap starts playback. |
| Press Next or Previous in the player, or let an episode auto-advance with a successor queued | Keep the same player window open in its current fullscreen or portrait mode. Show loading inside that window while saving progress and opening the destination, including any retry with a transcoded stream. The destination starts when ready. |
| Press Back during a pending episode handoff | Cancel the destination, close the player, and return to the originating browse view. Release the fullscreen orientation so portrait browsing can resume. A late stop response must not reopen playback. |
| Pause fullscreen playback, switch to another app without entering PiP, and return | The player is still fullscreen and paused at the same position. Play resumes with moving video and Back exits to browsing. |
| Leave a playing video for PiP, then expand it | The same running video shrinks into the floating window and expands back to the previous player layout and orientation. The video stays aligned and visible throughout both animations, with continuous playback and no app icon, artwork, blank frame, or intermediate layout. |
| Open PiP during a running SyncPlay video | Keep the Media3 player and group connection active. System Play and Pause use the group transport. Expanding PiP restores the same current item and group. |
| Leave fullscreen playback into PiP, dismiss PiP, and resume through the media notification | Notification Play resumes playback without reopening the floating window. Reopen the app to restore the fullscreen player, then exit fullscreen to return to portrait on a portrait-held device. |
| Use Previous or Next in the system PiP controls | Each action is available when the fullscreen player has that queue neighbor. It switches episodes in the same floating window and updates the available actions for the new episode. |
| Resize video playback with text captions visible, including entering or leaving PiP | Center text captions within 80% of the fitted video width. Use up to 18 sp, capped at 9% of the fitted video height, and recompute the size as the window changes. |
| Report an audio gap shortly after play or resume | The optional playback trace includes the last output format, play and pause requests, when the audio clock advanced, and any Media3 underruns and buffered durations. These records use relative timing and persist with the other diagnostics across app restarts. |

On a phone with a side camera cutout in fullscreen, the PiP animation uses a crop inside the video that allows room for the navigation bar and Android's cutout offset. The crop keeps the video's aspect ratio.

Media3 advertises MPEG-TS first and fragmented MP4 second for HLS video transcoding. Pinned Jellyfin and Rust select MPEG-TS for Tenfold with this order and with the earlier TS-only profile. Direct Play uses the container, codec and bit-depth capabilities reported by the Android device and its audio decoders. [Media3 HLS container support](https://developer.android.com/media/media3/exoplayer/hls)

Changing [video quality](playback-controls.md#native-video-quality) replaces the Media3 stream within the same player window. A paused replacement draws the frame at the requested position and keeps the Play control available.

During server playback, open **Chapters** in the video header to jump within the active media version. The timeline marks chapter starts and shows available trickplay thumbnails over the target timestamp while scrubbing. Chapter jumps follow the same solo or SyncPlay seek path as the timeline. [Playback controls](playback-controls.md)

An active [media segment](playback-controls.md#media-segments) can show a **Skip** button above the timeline or seek automatically according to the account's device preferences. The prompt is hidden while the controls are locked or the player is in picture-in-picture. Downloaded playback leaves segment lookup disabled.

Open [Play queue](playback-controls.md#native-play-queue) from the player header. Back first dismisses the queue dialog. Jumping to another row uses the same player window and orientation as an episode handoff. The queue dialog closes when entering PiP. The system Previous and Next actions follow the active local queue order and repeat mode.

Open [Playback settings](playback-controls.md#native-playback-defaults) from the account menu while browsing. A new player window uses the saved default quality and Jellyfin's offered track indices. The viewer's autoplay setting controls automatic video continuation in the same window.

On Android 13 or newer, the app queries the media playback route for 48 kHz PCM. It requests up to six HLS audio channels when the routed devices advertise a compatible surround mask. Stereo is the default when that route information is unavailable or any selected device lacks surround support. Encoded passthrough capabilities are tracked separately. The Google TV Streamer replay used six-channel AAC-LC and advanced six-channel PCM through a seek on pinned 12.4 and Rust. [Android media routing API](https://developer.android.com/reference/android/media/AudioManager#getAudioDevicesForAttributes(android.media.AudioAttributes))

## Downloaded videos

Choose **Download for offline playback** from **More** on an eligible movie or episode. The app fetches current item and source metadata and saves the original file in app-private storage. It also tries to save available artwork and supported external text subtitles. Copies from alternate versions and converted offline formats are outside this workflow. The separate **Download** action exports a file through Android storage.

Open **Downloads** from the account menu. The shelf queues one transfer at a time. Cancel discards incomplete files, Retry starts the transfer from the beginning, and Delete removes the local copy. Interrupted transfers show their status on return. The app process owns the transfers.

If the saved session cannot reach Jellyfin, **Downloads** is available for the last authenticated server and viewer. Switching to a different [saved account](saved-accounts.md) requires online verification. Signing out hides the shelf and retains its files for that account. A rejected saved session requires signing in again.

Play and Resume use the local Media3 player, downloaded sidecars, and the device's decoder support for the original file. Progress is saved locally for that download, survives restart, and resets when the video finishes. Reconnect through **Retry saved session**. Local playback leaves Jellyfin watch state alone and has independent transport from the server queue and SyncPlay.

For the paired offline replay, build an emulator APK with `JELLYFIN_QA_DEBUGGABLE=1 mise run android:build -- x86_64` so the fixture can verify its private partial files. Run `uv run --offline --script qa/server/native_offline_download.py --apk PATH --evidence PATH` and add `--pinned` for Jellyfin 12.4. Use an unused emulator port pair with `--emulator-port PORT`.

## Verification

Choose the [Android lifecycle replay](../qa/visual/README.md#android-playback-lifecycle-replays) that matches the change. Capture the reported build once when you need a baseline. Run subsequent iterations against the candidate. For episode changes, run `mise run visual:android -- --flow episode-handoff`. It checks the original window and orientation across Next and Previous in portrait and fullscreen, then verifies natural advance and cancellation with Back in fullscreen. The fixture delays the stop report and rejects one destination's direct stream to exercise the transcode retry.

Run `initial-resume` and `audio-focus-start` for startup and `background-wake` and `pip-dismiss-resume` for lifecycle changes. Also verify the paused fullscreen app-switch case with a real app-switch gesture. The deep-idle replay covers a different path.

The [native Android server replay](media-server.md#native-android-media3-transcode-replay) checks the app's ordinary PlaybackInfo profile, actual decoded picture and audio, seeks, and restart resume against pinned Jellyfin and Rust.

The native HDR10 replays check 4K Main10 Direct Play and MPEG-TS HLS with HEVC copy and stereo AAC conversion on the physical Google TV Streamer. The separate Android 37 emulator pairing checks 4K H.264 SDR HLS from the same HDR chart at Auto. Use the device ABI reported by ADB when building for physical Android TV. [Native HDR10 replays](media-server.md#native-android-4k-hdr10-replay)

Run `mise run visual:android -- --flow pip-transition` for resize and orientation changes. Add `--pip-cutout` to check the landscape-to-portrait transition with an emulated camera cutout. Review both recordings frame by frame for still-visible video and stable framing. The replay also checks the system transition logs for a rejected crop or a launcher icon overlay. Run `--flow pip-episode-handoff` for queue changes while pinned.

The [SyncPlay episode PiP replay](syncplay.md#android-picture-in-picture) uses the native Android emulator and an independent stock Web viewer. It checks advancing playback while pinned, group transport from the system PiP menu, and return to the same player.

The [Android release hook](../control/README.md#ship-a-batch-of-fixes) selects lifecycle replays from the whole batch since the last signed release.
