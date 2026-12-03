# Desktop navigation

Follow the Jellyfin Web 12 layout used by official Jellyfin Desktop. At 900 logical pixels and above, place the server, Favorites, and library shortcuts in the header with icons. Use **More** for overflow. At narrower widths, put Home, Favorites, and the libraries behind **Open Menu**. Use the app's existing icon beside the server name.

The drawer overlays browsing and highlights the current destination. Selecting a row navigates and closes the drawer. Clicking the backdrop or pressing Escape closes it on the same page. Widening the window while the drawer is open switches to the header shortcuts.

Library grid cards and list thumbnails use the signed-in account's watch state. A positive unwatched episode count takes precedence and displays up to `99+`. Watched items show a checkmark. In-progress movies and items with no watch state have no corner badge. After a watch status change or playback, returning to a library page refreshes its badges while keeping the loaded scroll range.

Individual episode cards on Home use the episode's artwork by default. If it has none, they use the series thumbnail, backdrop or poster. **Use episode images on Home** can be turned off for the account to show series artwork or a placeholder.

Use the wide `home-favorites-signal` or compact `desktop-sidebar` flow in the [visual QA runbook](../qa/visual/README.md) to check the affected layout.
