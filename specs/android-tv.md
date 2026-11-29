# Android TV

The Android APK offers a TV launcher entry and uses the TV interface on Leanback devices and in Android television mode. The TV and phone interfaces use the same Jellyfin session, Home and catalog data, episode queue, SyncPlay, playback negotiation, device profile, and Media3 player.

| Starting state and action | Expected behavior |
| --- | --- |
| Open the installed app from the TV launcher | Show the TV sign-in screen and visibly focus Connect, or restore the saved session and focus the first available Home card. |
| Select Connect | Open the Android sign-in form. The remote can move between fields, open the system keyboard, and submit the form. |
| Browse a Home rail, library, or episode grid with the D-pad | Visibly focus one control or card at a time. Scroll the focused item into view. Select a library, series, season, episode, or movie with Center. |
| Open an episode or movie | Focus the primary action when details load. Offer Resume at the saved position and Play from beginning when progress exists. |
| Open playback | Keep video fullscreen. Focus Play/Pause when the player is ready, provide D-pad seek and queue transport, and let the remote open and select audio and subtitle tracks. A remote key reveals hidden controls. |
| Press Back | Dismiss the open native dialog first. Back from playback returns to the originating page. Back from a child page restores focus to the item that opened it when that item remains available. |
| Open SyncPlay | Open the native remote-operable group menu. Playback in a group uses the shared SyncPlay commands and queue behavior. |

## Verification

Follow the [Android TV replay](../qa/visual/README.md#android-tv-remote-replay) and the [phone playback lifecycle replays](../qa/visual/README.md#android-playback-lifecycle-replays). Verify the software path on a dedicated TV system image. Record hardware decoding, display output, and audio routing as independent results on physical devices.
