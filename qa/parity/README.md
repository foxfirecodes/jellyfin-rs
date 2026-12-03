# Jellyfin parity tracker

Source audit for replacing stock Jellyfin Server, Web/Desktop and Android with Jellyfin Rust. Use the IDs in the system and client matrices when filing or closing work. For a transport contract, use the HTTP method and path as the ID.

## Matrices and inventories

| Document | Track here |
| --- | --- |
| [Server systems](server.md) | Backend features, admin and operating workflows, metadata, library, accounts, playback, DVR and integrations. |
| [Server HTTP API](api.md) | Every stock controller method/path in the pinned release, host endpoints, matching Rust handlers, and every Rust Axum binding. |
| [Stock plugins](plugins.md) | Bundled providers, every official stable catalog package, and stock Web plugin modules. |
| [Clients](clients.md) | User-facing functionality, native systems and views across stock Web/Desktop/Android and Rust Desktop/Android. |
| [Stock Web views](web-views.md) | Legacy, modern, dashboard and wizard routes, native equivalents, and what the bundled Web UI can do over the Rust backend. |
| [Stock client API calls](stock-client-api.md) | SDK and direct path references in Web and the official native shells. |
| [Rust client API calls](rust-client-api.md) | Jellyfin HTTP/WebSocket calls and the separate control-service integration. |

## Status legend

- **Implemented (I)** means the listed core operation has a working code path. Test evidence may come from an earlier build or platform.
- **Partially implemented (P)** means a usable subset exists and the row describes the missing work.
- **Not implemented (N)** means the capability is missing, including routes that only return empty/default compatibility values.
- **Not applicable (—)** means the surface belongs to a different platform, an implementation mechanism, or a Rust-specific feature with no stock counterpart. Product exclusions can be recorded here once decided.

Release/source compatibility, runtime coverage and visual parity are separate. Native Rust client statuses assume a compatible Jellyfin server. For example, Rust clients can create playlists against stock Server, while Rust Server still needs playlist APIs. The Web route matrix assesses the server-hosted stock frontend against Rust. It depends on the deployment's bundled assets and configured providers. For paired screenshots, emulator and Linux playback receipts, see [visual QA](../visual/app-parity-inventory.md). For server setup and replay recipes, see the [media server spec](../../specs/media-server.md).

## Backlog entry points

| Work area | Start with |
| --- | --- |
| Replacing an existing server | Migration/backup/restore (S13–S14), onboarding and deployment controls (S03–S11), API keys and account policy (S23–S29). |
| Filling the everyday library gaps | Remaining catalog types (S44–S45), search/suggestions, people and facets (S48–S50), collections/playlists (S51, C39–C42), item editing and downloads (S58–S60, S73, S78). |
| Bringing more media to the clients | Dedicated music/photo/book views (C25–C29, C50–C52), audio support (S44, S64, S77), personal playback settings (C10), queue editing (C55). |
| Closing player and device gaps | Quality, chapters/trickplay and segments (C60–C62, S74–S76), remote control and Chromecast (C67–C68, S26, S34), SyncPlay queue controls (C66, S37). |
| Live TV end to end | Tuner, guide and DVR backend (S79–S83), then guide grid and recording workflows (C69–C71). |
| Native shell gaps | Multi-server/account switching (C02–C04), desktop settings/power/input and other platforms (C73–C81), Android downloads/offline, external player and Android Auto (C83, C88–C90). |

## Source baselines

Audit date **2026-12-03**. The server release was selected to match the existing Web 12.4 tree. The Desktop and Android baselines are the existing local checkouts. Android visual QA separately references the shipped 2.7.3 libre build. Each source tree is local under `original/`.

| Codebase | Revision | Source |
| --- | --- | --- |
| Stock Server 12.4 | `83d0d0e7f76e23e2e085c8ff67d28b772d35967d` | [Local](../../original/jellyfin), [upstream revision](https://github.com/jellyfin/jellyfin/tree/v12.4) |
| Stock Web 12.4 | `0a580ce8df89282dfd120b6d5efb8e106da23bd5` | [Local](../../original/jellyfin-web), [upstream revision](https://github.com/jellyfin/jellyfin-web/tree/v12.4) |
| Stock Desktop 2.1.0-pre2 | `70930139f7ef0c59b6ac98e8d0be436953c79083` | [Local](../../original/jellyfin-desktop), [upstream revision](https://github.com/jellyfin/jellyfin-desktop/tree/v2.1.0-pre2) |
| Stock Android checkout | `fcf4b8aaafe87e3aaaa03a5273f1d13354729ff3` | [Local](../../original/jellyfin-android), [upstream revision](https://github.com/jellyfin/jellyfin-android/tree/fcf4b8aaafe87e3aaaa03a5273f1d13354729ff3) |
| Rust baseline | `fa7b5da7441ff0f6501bb4b8021a00bf27a4f0c6` | [Client source](../../src), [Server source](../../server/src), [Mobile source](../../android) |

Scope includes the pinned upstream repositories and their built-in services. Separately installed plugins, Android TV, unpinned branches and other Jellyfin clients have their own compatibility surfaces. Route counts are declarations and host families. Query parameter coverage, conditional permissions and SDK-driven playback paths are assessed at the feature level. UI rows cover product screens and actions. They do not count every internal widget, platform-specific permutation, or translation as a feature.

## Maintaining the tracker

From the repo root, update statuses and reasons in the feature tables, `api-status.tsv`, `web-view-status.tsv` and `web-tab-status.tsv`. Then regenerate and verify the generated inventories.

```sh
python3 -B qa/parity/inventory.py
python3 -B qa/parity/inventory.py --check
```

The generator fails on a newly matched Rust handler or Web route without a review annotation. If the upstream checkout changes, update the pinned revision above, review additions/removals and revisit affected rows. The checked-in SDK binding snapshot comes from Web's `@jellyfin/sdk` 1.0.2 and `jellyfin-apiclient` 1.11.0 and Android's `jellyfin-api-jvm` 1.8.12. To update it, put the [Web SDK tarball](https://registry.npmjs.org/@jellyfin/sdk/-/sdk-1.0.2.tgz), [legacy Web client tarball](https://registry.npmjs.org/jellyfin-apiclient/-/jellyfin-apiclient-1.11.0.tgz) and [Android SDK source jar](https://repo.maven.apache.org/maven2/org/jellyfin/sdk/jellyfin-api-jvm/1.8.12/jellyfin-api-jvm-1.8.12-sources.jar) in a scratch directory as `web-sdk.tgz`, `web-apiclient.tgz` and `android-sdk.jar`. Run `python3 -B qa/parity/inventory.py --sdk-sources <directory>`, then remove the archives.
