# Desktop navigation

Follow the Jellyfin Web 12 layout used by official Jellyfin Desktop. At 900 logical pixels and above, place the server, Favorites, and library shortcuts in the header with icons. Use **More** for overflow. At narrower widths, put Home, Favorites, and the libraries behind **Open Menu**. Use the app's existing icon beside the server name.

The drawer overlays browsing and highlights the current destination. Selecting a row navigates and closes the drawer. Clicking the backdrop or pressing Escape closes it on the same page. Widening the window while the drawer is open switches to the header shortcuts.

Open **Account → Saved servers** to connect to a remembered server or account. See [saved servers and accounts](saved-accounts.md) for switching, sign-out and restart behavior.

Library grid cards and list thumbnails use the signed-in account's watch state. A positive unwatched episode count takes precedence and displays up to `99+`. Watched items show a checkmark. In-progress movies and items with no watch state have no corner badge. After a watch status change or playback, returning to a library page refreshes its badges while keeping the loaded scroll range.

Individual episode cards on Home use the episode's artwork by default. If it has none, they use the series thumbnail, backdrop or poster. **Use episode images on Home** can be turned off for the account to show series artwork or a placeholder.

In Desktop and Android, **Search** offers suggestions for movies, shows and episodes as you type. Select a suggestion to open the item, or submit the term and choose **All**, **Movies**, **Shows** or **Episodes**. Term search remains usable when the server lacks suggestions. Hints follow the current query and session. Android keeps the native search dialog and keyboard.

In a movie or show library, **Filter** offers Genre, Year, Audio language and Subtitle language alongside watched and favorite options. Native clients show the server's language labels when available and also read older lists of language codes. Selections persist with sort, alphabet and layout for the account and library on this client. **Clear facets** clears the four added facets together. Filtered playback and shuffle use the same matching item list. See the [server query and replay spec](media-server.md#video-search-and-library-filters).

Playlists and collections open as browsable lists in Desktop and Android. Use **Manage playlist** or **Manage collection** for edits allowed by the current account. Playlists provide move and remove controls for individual occurrences. On stock 12.4, repeated copies can share a single entry ID. The native manager disables reorder for that list and removes only rows with unique entry IDs. Use the existing movie and show menus to add media, or create a list from the corresponding library tab. [Server list and permissions spec](media-server.md#playlists-and-collections)

Movie and show details show available cast and crew, provider links and similar titles. Open a named credit to browse that person's filmography. Credits without a person ID appear as text. The available titles depend on the account's library access. [Details and similarity behavior](media-server.md#credits-filmographies-and-genres)

Use the wide `home-favorites-signal` or compact `desktop-sidebar` flow in the [visual QA runbook](../qa/visual/README.md) to check the affected layout.
