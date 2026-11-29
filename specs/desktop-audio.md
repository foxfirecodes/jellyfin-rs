# Desktop audio routing

| Starting state and action | Expected behavior |
| --- | --- |
| Change the system audio output while the app is open, then start a video | Start at the requested position, play sound through the new output, and advance the video without requiring an app restart. |
| The active output disappears while a video is playing | Recover when a usable output appears. Audio goes to the available route and playback advances. Preserve the current item and play or pause intent across the change. |
| Start a video between removing one output and making another available | Playback remains recoverable. Once the replacement appears, video advances and the replacement receives sound. |

## Verification

Run `mise run visual:audio-switch` to verify video progression and audio delivery to a replacement output in the isolated PipeWire graph. Use the [audio recovery replay](../qa/visual/README.md#linux-desktop-audio-recovery) for setup. It runs on X11. For Wayland changes, repeat the scenarios in a native Wayland session with the GStreamer presenter and check the actual output. Record which backend and scenarios were exercised.
