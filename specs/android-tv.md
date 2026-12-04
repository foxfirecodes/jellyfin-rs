# Android TV

The Android APK offers a TV launcher entry and uses the TV interface on Leanback devices and in Android television mode. The TV and phone interfaces use the same Jellyfin session, Home and catalog data, episode queue, SyncPlay, playback negotiation, device profile, and Media3 player.

| Starting state and action | Expected behavior |
| --- | --- |
| Open the installed app from the TV launcher | Show the TV sign-in screen and visibly focus Connect, or restore the saved session and focus the first available Home card. |
| Select Connect | Open the Android sign-in form. The remote can move between fields, open the system keyboard, and submit the form. |
| Choose Use Quick Connect in the Connect dialog | The remote enters the server address and selects Use Quick Connect. Display the six-digit code until a signed-in client approves it or the requester cancels. Restore a successful session on the next launch. |
| Open Quick Connect on Home or Favorites | The D-pad reaches Quick Connect in the header, enters a code with Android's numeric keyboard, and selects Authorize. Approval signs in the requesting device with the current account. |
| Open Account or Saved servers | Use the shared saved-server and account directory to switch, add or sign out. A failed restore offers Retry and lets the authenticated owner open retained downloads. |
| Open Updates & feedback from Account or sign-in | The D-pad opens the shared menu and can edit and save the existing Control server address. Reopen the menu to see the saved address. |
| Open Search | Use the native text field and D-pad to select a current search hint or submit the query. Switch among All, Movies, Shows and Episodes on the results screen. |
| Browse a Home rail, library, or episode grid with the D-pad | Use a dark canvas, centered Home, Favorites, and Search shortcuts, the shared media art and progress treatment, and a TV-only 80% UI scale. Visibly focus one control or card at a time, scroll the focused item into view, and select it with Center. |
| Open Libraries, then Browse options | Change sorting, filter by watch state, favorites and available facets, choose a grid or list, or start Play All or Shuffle All. Playlist and collection pages expose their shared create and manage actions where allowed. |
| Move focus below or above the visible part of a page | Scroll the page vertically to reveal the focused card and its rail heading. Keep horizontal rail scrolling independent. |
| Open Favorites | Show the account's shared Favorites feed. Open an item from a rail and press Back to return to that same card. Back from the Favorites page returns to Home. |
| Open an episode or movie | Focus the primary action when details load. Offer Resume at the saved position and Play from beginning when progress exists. |
| Open Cast, extras & tracks or More on details | Browse credits, extras and media choices. Mark the item played, manage its favorite state, or use More to queue, add to a playlist or collection, and download supported video where allowed. |
| Open Downloads, Playback settings or Play To in Account | Use the shared account-scoped download shelf and playback defaults. Play To lists eligible same-account receivers, and its selection applies to the next applicable Play or Resume. |
| Open playback | Keep video fullscreen. Focus Play/Pause when the player is ready and when a directional key reveals hidden controls. Use Up for the header controls and Down for the timeline. When a segment asks to be skipped, Down from Play/Pause reaches the prompt before the timeline. |
| Open Quality, Chapters or Play queue | Use the shared Media3 quality handoff, chapter jumps, and occurrence-based queue controls for repeat and shuffle. The remote also opens the audio and subtitle pickers. |
| Press Left or Right on the timeline | Seek ten seconds and show the target time. When the server offers trickplay tiles, show the corresponding thumbnail above the timeline. Seeking keeps the current play or pause state. |
| Activate the focused Play/Pause button | Suppress its system click while the player outputs DD+ or DD+ Atmos, including while paused. On other audio outputs the button follows the system sound preference. Keep its focus, Play/Pause accessibility label, and native click action. |
| Press Back during playback | Dismiss the open track picker or playback information first. With the transport visible, hide it while leaving the video and play state in place. Back with the transport hidden returns to the originating page and restores its focused item. |
| Press Back while browsing | Return to the parent page and restore focus to the item that opened it when that item remains available. |
| Open SyncPlay | Open the native remote-operable group menu. Playback in a group uses the shared SyncPlay commands and queue behavior. |

D-pad focus uses a soft surface fill for buttons and a larger playhead thumb on the timeline. The track stays visible. Focused artwork grows by 5% within its reserved space and its title brightens.

## Verification

Follow the [Android TV replay](../qa/visual/README.md#android-tv-remote-replay) and the [phone playback lifecycle replays](../qa/visual/README.md#android-playback-lifecycle-replays). Verify the software path on a dedicated TV system image. Record hardware decoding, display output, and audio routing as independent results on physical devices.

The default Android APK contains arm64-v8a, armeabi-v7a and x86_64. The build and release commands also accept individual ABIs.
