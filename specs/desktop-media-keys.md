# Desktop media keys

On Linux, publish the active title, playback status, position, and available skips through MPRIS. Play, Pause, Play/Pause, Next, Previous, and Stop work while another window has focus. These actions use the same transport as the player controls, including in SyncPlay.

When playback stops, clear the title and skip capabilities. Ignore queued commands for an item that has already ended or been replaced. Playback remains available if the session bus is unavailable.

Run `mise run visual:media-keys` with `playerctl`, `xmessage`, and the regular [desktop QA dependencies](../qa/visual/README.md#desktop). It uses a disposable Jellyfin fixture and private D-Bus session to check transport, queue movement, and metadata while another window holds focus.
