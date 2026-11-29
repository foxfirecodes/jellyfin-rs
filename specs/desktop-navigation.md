# Desktop navigation

Follow the Jellyfin Web 12 layout used by official Jellyfin Desktop. At 900 logical pixels and above, place the server, Favorites, and library shortcuts in the header with icons. Use **More** for overflow. At narrower widths, put Home, Favorites, and the libraries behind **Open Menu**. Use the app's existing icon beside the server name.

The drawer overlays browsing and highlights the current destination. Selecting a row navigates and closes the drawer. Clicking the backdrop or pressing Escape closes it on the same page. Widening the window while the drawer is open switches to the header shortcuts.

Use the wide `home-favorites-signal` or compact `desktop-sidebar` flow in the [visual QA runbook](../qa/visual/README.md) to check the affected layout.
