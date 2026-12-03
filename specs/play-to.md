# Play To

Open **Account → Play To** in a signed-in Desktop or Android client. The picker lists online devices signed in to the same Jellyfin account that advertise video remote control. Choose a device, then open a movie or episode and choose **Play** or **Resume**. Choose **This device** to return to local playback.

The selected device opens the video with its ordinary player and preferences. Resume passes the starting position in Jellyfin ticks. Reopen Play To to see the receiver's playing title and its available Play, Pause, Stop and seek controls. A disconnected receiver leaves the list. The seek control is available for seekable playback with a known duration.

Clients advertise video support with `POST /Sessions/Capabilities/Full` and discover receivers with `GET /Sessions?ControllableByUserId=…`. The controller sends playback and transport requests through `/Sessions/{id}/Playing`. The existing authenticated socket delivers `Play` and `Playstate` to the receiver. The Rust server authorizes the caller, the same-account live receiver and the video on each command. Native receivers check the controlling account and open media through their own authenticated client. SyncPlay uses its existing group transport. Remote commands leave a receiver's running SyncPlay session and Android downloads shelf alone.

This slice supports one local-library movie or episode per Play Now request and ordinary video transport. Selection takes effect on the next Play or Resume action. Transferring an already running player, receiver queue editing, version and track selection, other-account control, volume and general or system commands remain open.

Build Desktop with `--features flow-qa` and use the x86_64 Android QA APK. Run `uv run --offline --script qa/server/native_play_to.py --desktop target/debug/jellyfin-rs --apk PATH --evidence PATH` to exercise the real receiver. Add `--pinned` for Jellyfin 12.4.

The replay uses a Linux X11 controller and an Android Media3 receiver. It checks discovery, movie playback, pause, seek while paused, unpause, stop and disconnect on both servers. The Rust run also checks unrelated viewers, inaccessible media, invalid targets and unsupported commands.
