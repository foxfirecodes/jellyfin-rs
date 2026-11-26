# Episode playback interaction map

The fixture uses Jellyfin Server and Web 12.4, Jellyfin Desktop 2.1.0-pre2 on Linux, and Jellyfin Android 2.7.3 libre. The show is **Night Shift**, season **Season 1**, with **Arrival**, **Departure**, and **Return**. Arrival starts watched and favorited. Departure is the initial Next Up item.

| Screen | Target | Official behavior |
| --- | --- | --- |
| Home | My Media Movies and Shows | Open the selected library. The desktop header also exposes library shortcuts. |
| Home | Next Up heading | Open the full Next Up list. |
| Home | Next Up episode image or episode title | Open episode details. The Play overlay starts the episode. |
| Home | Next Up series title | Open the series. This is the shortest route to its seasons from this fixture's Home. |
| Home | Continue Watching artwork or title | Open details. Play or Resume on the artwork starts or resumes the item. |
| Home | Recent media artwork or title | Open the item. The heading opens the corresponding library view. |
| Series | Play and Shuffle | Start the ordered series queue from the next unwatched episode or start a shuffled episode queue. |
| Series or Season | Watched and favorite icons | Toggle the item's user data. |
| Series or Season | More | Open actions for the item. Menu entries depend on the account, media type, and server. |
| Series | Next Up art or title and its Play overlay | Open that episode or start it directly. |
| Series | Season artwork or title and its Play overlay | Open the season or start the season queue. |
| Season | Series title | Return to the series via an explicit link. |
| Season | Play and Shuffle | Start the ordered or shuffled queue for that season. |
| Season | Episode thumbnail Play | Start or resume that episode. This has its own hit target. |
| Season | Episode title or body on Android | Open episode details. Tapping the title never substitutes for tapping Play. |
| Season | Episode Info button on Desktop | Open the same details page. The desktop row title and metadata are rendered as text. |
| Season | Favorite, More, and the Desktop watched button | Toggle favorite, show the episode menu, or toggle watched. Android also indicates watched state on episode artwork. |
| Episode | Series title and season title | Open the corresponding parent view. |
| Episode | Play or Resume and start from beginning | Start that episode. Resume uses the saved position when present. |
| Episode | Watched, Favorite, More | Toggle episode user data or open its menu. |
| Episode | Video stream text | Display resolution, codec, and dynamic range. This is read-only. |
| Episode | More from Season artwork or title | Open an episode from the same season. Its Play overlay starts it directly. On Android, swipe the rail horizontally to reach offscreen episodes. |
| Player | Video surface | Reveal or hide controls on Android. Desktop pointer activity reveals the controls, and a click on the video toggles playback. |
| Player | Play/Pause, timeline | Toggle playback or seek to a position. |
| Player | Previous/Next | Move through the active queue. A previous item becomes available after advancing or when the initial queue position is past the first item. |
| Player | Rewind/fast-forward | Seek backward or forward in the current item. The controls and available gestures vary with the player. |
| Player | Full screen and Back | Change the player presentation or return to the browsing screen. |
| Player | Settings, track selection, playback information | Inspect playback or choose supported tracks and settings. The visible actions depend on the player and media. |
| Player | Mute, volume, favorite | Adjust player audio or toggle favorite in the desktop overlay. |
| All browsing screens | Back, navigation, search, account and SyncPlay | Return to the preceding view, open another library or Home, search, open account actions, or manage the SyncPlay group. Stock also offers a device picker. |

The administrative fixture account exposed **Add to collection**, **Add to playlist**, **Download**, **Copy Stream URL**, **Delete Episode**, **Edit metadata**, **Edit images**, **Edit subtitles**, **Media Info**, and **Refresh metadata** in the stock Android episode menu. The exact menu depends on permissions and installed providers. The single video stream fixture does not exercise alternate versions, audio and subtitle selectors, chapter navigation, or network casting.

## Replay

```sh
mise run visual:flow -- desktop-episode --official target/visual/official/linux/squashfs-root/AppRun
```

The paired Desktop flow checks Home → series → season → episode → embedded playback → next → previous → episode. It resets synthetic watch state per client and keeps screenshots, controls, and pixel diffs for every checkpoint.

On Android, use the fixture and emulator described in the [QA runbook](README.md). From Home, open the series from the Next Up title. Tap Season 1 and then Arrival's episode title. Check that details opens before tapping Play. Open **Departure** from **More from Season 1**, then use its parent Season link to return to the list. Use an episode thumbnail's Play target to check direct playback independently from the title tap. During playback, pause, rotate portrait → landscape → reverse landscape, use Next and Previous with the native controls, and exit the player. Check that playback identity survives rotation and that Back restores the initiating browsing view. On the official Android client, use **Integrated player** in client settings to compare the native controls.

Action results and pixel diffs are tracked separately. The episode flow does not grant any visual exemptions.
