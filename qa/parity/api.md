# Server HTTP API matrix

[Parity tracker](README.md) · [Server systems](server.md)

431 upstream method/path entries (420 controller declarations plus 11 host entries) against 183 explicit Rust method/path bindings. Upstream entries by status are 72 implemented, 114 partially implemented, 245 not implemented, 0 not applicable. The same Rust binding can serve multiple upstream entries.

Paths are relative to the server base URL. Case and path parameter names are normalized for comparison. Upstream rows include explicit HEAD and deprecated aliases. Framework-generated HEAD for Rust GET, CORS preflight, redirects and static asset families are represented by their owning route, so counts stay comparable between edits. Stock `/socket` is the conventional upgrade path; upstream middleware handles WebSocket upgrades independently of MVC routing. Static content contributed by plugins and routes of separately installed plugins depend on the deployment. The bundled TMDb plugin controller is included.

A partial row has working behavior and a specific contract limitation. Empty placeholders and missing concrete actions behind a wildcard count as not implemented. These are source assessments. See the server systems matrix for verification references.

## ActivityLog

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/System/ActivityLog/Entries` | [GetLogEntries](../../original/jellyfin/Jellyfin.Api/Controllers/ActivityLogController.cs#L55) | Not implemented | — | No matching handler. |

## ApiKey

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Auth/Keys` | [GetKeys](../../original/jellyfin/Jellyfin.Api/Controllers/ApiKeyController.cs#L36) | Partially implemented | [service_keys::list](../../server/src/api.rs#L207) | Signed-in administrator lists recoverable service keys on Unix. A service key cannot manage keys. |
| POST | `/Auth/Keys` | [CreateKey](../../original/jellyfin/Jellyfin.Api/Controllers/ApiKeyController.cs#L52) | Partially implemented | [service_keys::create](../../server/src/api.rs#L207) | Signed-in administrator issues a scoped maintenance key on Unix. |
| DELETE | `/Auth/Keys/{key}` | [RevokeKey](../../original/jellyfin/Jellyfin.Api/Controllers/ApiKeyController.cs#L68) | Partially implemented | [service_keys::revoke](../../server/src/api.rs#L213) | Signed-in administrator revokes the named key on Unix. Revocation is idempotent. |

## Artists

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Artists` | [GetArtists](../../original/jellyfin/Jellyfin.Api/Controllers/ArtistsController.cs#L88) | Not implemented | [empty_page](../../server/src/api.rs#L350) | Always empty compatibility response. |
| GET | `/Artists/AlbumArtists` | [GetAlbumArtists](../../original/jellyfin/Jellyfin.Api/Controllers/ArtistsController.cs#L242) | Not implemented | — | No matching handler. |
| GET | `/Artists/{name}` | [GetArtistByName](../../original/jellyfin/Jellyfin.Api/Controllers/ArtistsController.cs#L366) | Not implemented | — | No matching handler. |

## Audio

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Audio/{itemId}/stream` | [GetAudioStream](../../original/jellyfin/Jellyfin.Api/Controllers/AudioController.cs#L88) | Not implemented | — | No matching handler. |
| HEAD | `/Audio/{itemId}/stream` | [GetAudioStream](../../original/jellyfin/Jellyfin.Api/Controllers/AudioController.cs#L89) | Not implemented | — | No matching handler. |
| GET | `/Audio/{itemId}/stream.{container}` | [GetAudioStreamByContainer](../../original/jellyfin/Jellyfin.Api/Controllers/AudioController.cs#L252) | Not implemented | — | No matching handler. |
| HEAD | `/Audio/{itemId}/stream.{container}` | [GetAudioStreamByContainer](../../original/jellyfin/Jellyfin.Api/Controllers/AudioController.cs#L253) | Not implemented | — | No matching handler. |

## Backup

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/Backup/Create` | [CreateBackup](../../original/jellyfin/Jellyfin.Api/Controllers/BackupController.cs#L42) | Partially implemented | [backup::create](../../server/src/api.rs#L421) | Creates a Rust-format online database and uploaded-poster backup. Optional upstream archive sections are unsupported. |
| POST | `/Backup/Restore` | [StartRestoreBackup](../../original/jellyfin/Jellyfin.Api/Controllers/BackupController.cs#L57) | Not implemented | — | No matching handler. |
| GET | `/Backup` | [ListBackups](../../original/jellyfin/Jellyfin.Api/Controllers/BackupController.cs#L79) | Implemented | [backup::list](../../server/src/api.rs#L420) | Lists administrator-visible Rust backup manifests. |
| GET | `/Backup/Manifest` | [GetBackup](../../original/jellyfin/Jellyfin.Api/Controllers/BackupController.cs#L96) | Implemented | [backup::manifest](../../server/src/api.rs#L422) | Inspects a managed Rust backup by filename or the listed path. |

## Branding

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Branding/Configuration` | [GetBrandingOptions](../../original/jellyfin/Jellyfin.Api/Controllers/BrandingController.cs#L30) | Not implemented | [branding](../../server/src/api.rs#L407) | Fixed blank branding with disabled splash screen. |
| GET | `/Branding/Css` | [GetBrandingCss](../../original/jellyfin/Jellyfin.Api/Controllers/BrandingController.cs#L55) | Not implemented | [inline](../../server/src/api.rs#L408) | Always empty CSS. |
| GET | `/Branding/Css.css` | [GetBrandingCss](../../original/jellyfin/Jellyfin.Api/Controllers/BrandingController.cs#L56) | Not implemented | — | No matching handler. |

## Channels

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Channels` | [GetChannels](../../original/jellyfin/Jellyfin.Api/Controllers/ChannelsController.cs#L56) | Not implemented | [empty_admin_page](../../server/src/api.rs#L295) | Empty compatibility response. No channel system. |
| GET | `/Channels/Features` | [GetAllChannelFeatures](../../original/jellyfin/Jellyfin.Api/Controllers/ChannelsController.cs#L83) | Not implemented | — | No matching handler. |
| GET | `/Channels/{channelId}/Features` | [GetChannelFeatures](../../original/jellyfin/Jellyfin.Api/Controllers/ChannelsController.cs#L96) | Not implemented | — | No matching handler. |
| GET | `/Channels/{channelId}/Items` | [GetChannelItems](../../original/jellyfin/Jellyfin.Api/Controllers/ChannelsController.cs#L119) | Not implemented | — | No matching handler. |
| GET | `/Channels/Items/Latest` | [GetLatestChannelItems](../../original/jellyfin/Jellyfin.Api/Controllers/ChannelsController.cs#L165) | Not implemented | — | No matching handler. |

## ClientLog

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/ClientLog/Document` | [LogFile](../../original/jellyfin/Jellyfin.Api/Controllers/ClientLogController.cs#L45) | Not implemented | — | No matching handler. |

## Collection

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/Collections` | [CreateCollection](../../original/jellyfin/Jellyfin.Api/Controllers/CollectionController.cs#L49) | Partially implemented | [lists::create_collection](../../server/src/api.rs#L462) | Creates a managed video collection with the independent collection permission. |
| POST | `/Collections/{collectionId}/Items` | [AddToCollection](../../original/jellyfin/Jellyfin.Api/Controllers/CollectionController.cs#L85) | Partially implemented | [lists::collection_members](../../server/src/api.rs#L463) | Permitted collection membership changes, including deduplicated additions. |
| DELETE | `/Collections/{collectionId}/Items` | [RemoveFromCollection](../../original/jellyfin/Jellyfin.Api/Controllers/CollectionController.cs#L102) | Partially implemented | [lists::collection_members](../../server/src/api.rs#L463) | Permitted collection membership changes, including deduplicated additions. |

## Configuration

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/System/Configuration` | [GetConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/ConfigurationController.cs#L49) | Not implemented | — | No matching handler. |
| POST | `/System/Configuration` | [UpdateConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/ConfigurationController.cs#L62) | Not implemented | — | No matching handler. |
| GET | `/System/Configuration/{key}` | [GetNamedConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/ConfigurationController.cs#L77) | Partially implemented | [inline](../../server/src/api.rs#L180) | Fixed fallback-font flag only. Only fixed encoding and network keys; see both bindings below. |
| POST | `/System/Configuration/{key}` | [UpdateNamedConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/ConfigurationController.cs#L92) | Not implemented | — | No matching handler. |
| GET | `/System/Configuration/MetadataOptions/Default` | [GetDefaultMetadataOptions](../../original/jellyfin/Jellyfin.Api/Controllers/ConfigurationController.cs#L114) | Not implemented | — | No matching handler. |
| POST | `/System/Configuration/Branding` | [UpdateBrandingConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/ConfigurationController.cs#L128) | Not implemented | — | No matching handler. |

## Dashboard

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/web/ConfigurationPages` | [GetConfigurationPages](../../original/jellyfin/Jellyfin.Api/Controllers/DashboardController.cs#L49) | Not implemented | — | No matching handler. |
| GET | `/web/ConfigurationPage` | [GetDashboardConfigurationPage](../../original/jellyfin/Jellyfin.Api/Controllers/DashboardController.cs#L73) | Not implemented | — | No matching handler. |

## Devices

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Devices` | [GetDevices](../../original/jellyfin/Jellyfin.Api/Controllers/DevicesController.cs#L51) | Partially implemented | [accounts::devices](../../server/src/api.rs#L296) | Signed-in devices and user attachment. No device profiles/options/info APIs. |
| GET | `/Devices/Info` | [GetDeviceInfo](../../original/jellyfin/Jellyfin.Api/Controllers/DevicesController.cs#L66) | Not implemented | — | No matching handler. |
| GET | `/Devices/Options` | [GetDeviceOptions](../../original/jellyfin/Jellyfin.Api/Controllers/DevicesController.cs#L87) | Not implemented | — | No matching handler. |
| POST | `/Devices/Options` | [UpdateDeviceOptions](../../original/jellyfin/Jellyfin.Api/Controllers/DevicesController.cs#L108) | Not implemented | — | No matching handler. |
| DELETE | `/Devices` | [DeleteDevice](../../original/jellyfin/Jellyfin.Api/Controllers/DevicesController.cs#L125) | Implemented | [accounts::revoke_devices](../../server/src/api.rs#L296) | Revokes the selected signed-in devices and their tokens. |

## DisplayPreferences

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/DisplayPreferences/{displayPreferencesId}` | [GetDisplayPreferences](../../original/jellyfin/Jellyfin.Api/Controllers/DisplayPreferencesController.cs#L48) | Implemented | [preference](../../server/src/api.rs#L359) | Reads per-user/per-client display preferences with defaults. |
| POST | `/DisplayPreferences/{displayPreferencesId}` | [UpdateDisplayPreferences](../../original/jellyfin/Jellyfin.Api/Controllers/DisplayPreferencesController.cs#L112) | Implemented | [save_preference](../../server/src/api.rs#L359) | Persists per-user/per-client display preferences. |

## DynamicHls

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Videos/{itemId}/live.m3u8` | [GetLiveHlsStream](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L164) | Not implemented | — | No matching handler. |
| GET | `/Videos/{itemId}/master.m3u8` | [GetMasterHlsVideoPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L404) | Partially implemented | [hls::master](../../server/src/api.rs#L367) | Supported video plans and adaptive rungs. Upstream profile/packaging matrix is broader. |
| HEAD | `/Videos/{itemId}/master.m3u8` | [GetMasterHlsVideoPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L405) | Partially implemented | [hls::master](../../server/src/api.rs#L367) | Supported video plans and adaptive rungs. Upstream profile/packaging matrix is broader. Axum GET → HEAD. |
| GET | `/Audio/{itemId}/master.m3u8` | [GetMasterHlsAudioPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L577) | Not implemented | — | No matching handler. |
| HEAD | `/Audio/{itemId}/master.m3u8` | [GetMasterHlsAudioPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L578) | Not implemented | — | No matching handler. |
| GET | `/Videos/{itemId}/main.m3u8` | [GetVariantHlsVideoPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L745) | Partially implemented | [hls::main](../../server/src/api.rs#L368) | Serves generated video HLS playlist. Upstream container, codec and live options are broader. |
| GET | `/Audio/{itemId}/main.m3u8` | [GetVariantHlsAudioPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L914) | Not implemented | — | No matching handler. |
| GET | `/Videos/{itemId}/hls1/{playlistId}/{segmentId}.{container}` | [GetHlsVideoSegment](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L1086) | Partially implemented | [hls::media](../../server/src/api.rs#L369) | Generated video segments and initialization assets. Only its own generated main playlist paths. |
| GET | `/Audio/{itemId}/hls1/{playlistId}/{segmentId}.{container}` | [GetHlsAudioSegment](../../original/jellyfin/Jellyfin.Api/Controllers/DynamicHlsController.cs#L1268) | Not implemented | — | No matching handler. |

## Environment

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Environment/DirectoryContents` | [GetDirectoryContents](../../original/jellyfin/Jellyfin.Api/Controllers/EnvironmentController.cs#L48) | Partially implemented | [library_admin::directories](../../server/src/api.rs#L285) | Local filesystem directory/browser filters. No server-managed network browsing. |
| POST | `/Environment/ValidatePath` | [ValidatePath](../../original/jellyfin/Jellyfin.Api/Controllers/EnvironmentController.cs#L76) | Partially implemented | [library_admin::validate_path](../../server/src/api.rs#L290) | Local library paths. Upstream path-validation modes are broader. |
| GET | `/Environment/Drives` | [GetDrives](../../original/jellyfin/Jellyfin.Api/Controllers/EnvironmentController.cs#L135) | Partially implemented | [library_admin::drives](../../server/src/api.rs#L280) | Browseable filesystem roots; narrower platform and drive enumeration. |
| GET | `/Environment/ParentPath` | [GetParentPath](../../original/jellyfin/Jellyfin.Api/Controllers/EnvironmentController.cs#L147) | Implemented | [library_admin::parent_path](../../server/src/api.rs#L289) | Returns the parent of a local path. |
| GET | `/Environment/DefaultDirectoryBrowser` | [GetDefaultDirectoryBrowser](../../original/jellyfin/Jellyfin.Api/Controllers/EnvironmentController.cs#L176) | Implemented | [library_admin::default_directory_browser](../../server/src/api.rs#L281) | Returns default browse path. |

## Filter

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/Filters` | [GetQueryFiltersLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/FilterController.cs#L53) | Partially implemented | [filters](../../server/src/api.rs#L235) | Genres and years. Tags and official ratings are empty. |
| GET | `/Items/Filters2` | [GetQueryFilters](../../original/jellyfin/Jellyfin.Api/Controllers/FilterController.cs#L112) | Partially implemented | [language_filters](../../server/src/api.rs#L236) | Genre IDs and Name/Value audio/subtitle language options. Show and season options include descendant video tracks. Tags are empty. |

## Genres

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Genres` | [GetGenres](../../original/jellyfin/Jellyfin.Api/Controllers/GenresController.cs#L74) | Partially implemented | [library::genres](../../server/src/api.rs#L352) | Video genre browse. Music genres and upstream name-based detail APIs are absent. |
| GET | `/Genres/{genreName}` | [GetGenre](../../original/jellyfin/Jellyfin.Api/Controllers/GenresController.cs#L162) | Not implemented | — | No matching handler. |

## HlsSegment

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Audio/{itemId}/hls/{segmentId}/stream.mp3` | [GetHlsAudioSegmentLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/HlsSegmentController.cs#L55) | Not implemented | — | No matching handler. |
| GET | `/Audio/{itemId}/hls/{segmentId}/stream.aac` | [GetHlsAudioSegmentLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/HlsSegmentController.cs#L56) | Not implemented | — | No matching handler. |
| GET | `/Videos/{itemId}/hls/{playlistId}/stream.m3u8` | [GetHlsPlaylistLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/HlsSegmentController.cs#L79) | Not implemented | — | No matching handler. |
| DELETE | `/Videos/ActiveEncodings` | [StopEncodingProcess](../../original/jellyfin/Jellyfin.Api/Controllers/HlsSegmentController.cs#L103) | Implemented | [hls::stop_encoding](../../server/src/api.rs#L378) | Stops the authorized playback-managed encoding job. |
| GET | `/Videos/{itemId}/hls/{playlistId}/{segmentId}.{segmentContainer}` | [GetHlsVideoSegmentLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/HlsSegmentController.cs#L126) | Not implemented | — | No matching handler. |

## Host routes

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/` | [Root redirect](../../original/jellyfin/Jellyfin.Api/Middleware/BaseUrlRedirectionMiddleware.cs#L45) | Implemented | [web_redirect](../../server/src/api.rs#L486) | Redirects to the bundled Web entry point. |
| GET | `/web` | [Web default-file redirect](../../original/jellyfin/Jellyfin.Server/Startup.cs#L209) | Implemented | [web_redirect](../../server/src/api.rs#L487) | Redirects to the bundled Web entry point. |
| GET | `/web/` | [Web index](../../original/jellyfin/Jellyfin.Server/Startup.cs#L209) | Implemented | [web_index](../../server/src/api.rs#L488) | Serves the optional Web build with a diagnostics entry point. |
| GET | `/web/{*path}` | [Static Web assets](../../original/jellyfin/Jellyfin.Server/Startup.cs#L214) | Implemented | [web_asset](../../server/src/api.rs#L492) | Serves assets from the configured Web directory. |
| GET | `/robots.txt` | [Web robots redirect](../../original/jellyfin/Jellyfin.Api/Middleware/RobotsRedirectionMiddleware.cs#L36) | Not implemented | — | No matching handler. |
| GET | `/socket` | [WebSocket upgrade](../../original/jellyfin/Jellyfin.Api/Middleware/WebSocketHandlerMiddleware.cs#L31) | Partially implemented | [tasks::socket](../../server/src/api.rs#L406) | Keepalive, scan/task, catalog, user-data, SyncPlay and authenticated Play To commands. |
| GET | `/health` | [Health check](../../original/jellyfin/Jellyfin.Server/Startup.cs#L256) | Implemented | [health::health](../../server/src/api.rs#L468) | SQLite liveness check with stock Healthy/Unhealthy response. |
| GET | `/metrics` | [Prometheus metrics (opt-in)](../../original/jellyfin/Jellyfin.Server/Startup.cs#L253) | Not implemented | — | No matching handler. |
| GET | `/api-docs/openapi.json` | [OpenAPI JSON](../../original/jellyfin/Jellyfin.Server/Extensions/ApiApplicationBuilderExtensions.cs#L39) | Not implemented | — | No matching handler. |
| GET | `/api-docs/swagger/{*path}` | [Swagger UI and assets](../../original/jellyfin/Jellyfin.Server/Extensions/ApiApplicationBuilderExtensions.cs#L50) | Not implemented | — | No matching handler. |
| GET | `/api-docs/redoc/{*path}` | [ReDoc and assets](../../original/jellyfin/Jellyfin.Server/Extensions/ApiApplicationBuilderExtensions.cs#L58) | Not implemented | — | No matching handler. |

## Image

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/UserImage` | [PostUserImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L96) | Not implemented | — | No matching handler. |
| POST | `/Users/{userId}/Images/{imageType}` | [PostUserImageLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L159) | Not implemented | — | No matching handler. |
| POST | `/Users/{userId}/Images/{imageType}/{index}` | [PostUserImageByIndexLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L182) | Not implemented | — | No matching handler. |
| DELETE | `/UserImage` | [DeleteUserImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L205) | Not implemented | — | No matching handler. |
| DELETE | `/Users/{userId}/Images/{imageType}` | [DeleteUserImageLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L251) | Not implemented | — | No matching handler. |
| DELETE | `/Users/{userId}/Images/{imageType}/{index}` | [DeleteUserImageByIndexLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L274) | Not implemented | — | No matching handler. |
| DELETE | `/Items/{itemId}/Images/{imageType}` | [DeleteItemImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L297) | Partially implemented | [artwork::delete_uploaded](../../server/src/api.rs#L315) | Removes the uploaded Primary or Backdrop override and reveals indexed art. |
| DELETE | `/Items/{itemId}/Images/{imageType}/{imageIndex}` | [DeleteItemImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L325) | Partially implemented | [artwork::delete_uploaded_indexed](../../server/src/api.rs#L321) | Removes the uploaded Primary or Backdrop override at index zero. |
| POST | `/Items/{itemId}/Images/{imageType}` | [SetItemImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L352) | Partially implemented | [artwork::upload](../../server/src/api.rs#L315) | Primary or single Backdrop override for local Movies/Shows. Supports PNG, JPEG and WebP. |
| POST | `/Items/{itemId}/Images/{imageType}/{imageIndex}` | [SetItemImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L395) | Partially implemented | [artwork::upload_indexed](../../server/src/api.rs#L321) | Primary or Backdrop override at index zero. |
| POST | `/Items/{itemId}/Images/{imageType}/{imageIndex}/Index` | [UpdateItemImageIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L440) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/Images` | [GetItemImageInfos](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L467) | Partially implemented | [artwork::image_infos](../../server/src/api.rs#L310) | Primary, backdrop and thumb records with uploaded override information. Other image types are absent. |
| GET | `/Items/{itemId}/Images/{imageType}` | [GetItemImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L552) | Partially implemented | [image](../../server/src/api.rs#L315) | Supported catalog artwork with a subset of scaling and image types. |
| HEAD | `/Items/{itemId}/Images/{imageType}` | [GetItemImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L553) | Partially implemented | [image](../../server/src/api.rs#L315) | Supported catalog artwork with a subset of scaling and image types. Axum GET → HEAD. |
| GET | `/Items/{itemId}/Images/{imageType}/{imageIndex}` | [GetItemImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L630) | Partially implemented | [indexed_image](../../server/src/api.rs#L321) | Supported indexed catalog artwork, primarily backdrops. |
| HEAD | `/Items/{itemId}/Images/{imageType}/{imageIndex}` | [GetItemImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L631) | Partially implemented | [indexed_image](../../server/src/api.rs#L321) | Supported indexed catalog artwork, primarily backdrops. Axum GET → HEAD. |
| GET | `/Items/{itemId}/Images/{imageType}/{imageIndex}/{tag}/{format}/{maxWidth}/{maxHeight}/{percentPlayed}/{unplayedCount}` | [GetItemImage2](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L708) | Not implemented | — | No matching handler. |
| HEAD | `/Items/{itemId}/Images/{imageType}/{imageIndex}/{tag}/{format}/{maxWidth}/{maxHeight}/{percentPlayed}/{unplayedCount}` | [GetItemImage2](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L709) | Not implemented | — | No matching handler. |
| GET | `/Artists/{name}/Images/{imageType}/{imageIndex}` | [GetArtistImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L786) | Not implemented | — | No matching handler. |
| HEAD | `/Artists/{name}/Images/{imageType}/{imageIndex}` | [GetArtistImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L787) | Not implemented | — | No matching handler. |
| GET | `/Genres/{name}/Images/{imageType}` | [GetGenreImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L864) | Not implemented | — | No matching handler. |
| HEAD | `/Genres/{name}/Images/{imageType}` | [GetGenreImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L865) | Not implemented | — | No matching handler. |
| GET | `/Genres/{name}/Images/{imageType}/{imageIndex}` | [GetGenreImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L942) | Not implemented | — | No matching handler. |
| HEAD | `/Genres/{name}/Images/{imageType}/{imageIndex}` | [GetGenreImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L943) | Not implemented | — | No matching handler. |
| GET | `/MusicGenres/{name}/Images/{imageType}` | [GetMusicGenreImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1020) | Not implemented | — | No matching handler. |
| HEAD | `/MusicGenres/{name}/Images/{imageType}` | [GetMusicGenreImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1021) | Not implemented | — | No matching handler. |
| GET | `/MusicGenres/{name}/Images/{imageType}/{imageIndex}` | [GetMusicGenreImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1098) | Not implemented | — | No matching handler. |
| HEAD | `/MusicGenres/{name}/Images/{imageType}/{imageIndex}` | [GetMusicGenreImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1099) | Not implemented | — | No matching handler. |
| GET | `/Persons/{name}/Images/{imageType}` | [GetPersonImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1176) | Not implemented | — | No matching handler. |
| HEAD | `/Persons/{name}/Images/{imageType}` | [GetPersonImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1177) | Not implemented | — | No matching handler. |
| GET | `/Persons/{name}/Images/{imageType}/{imageIndex}` | [GetPersonImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1254) | Not implemented | — | No matching handler. |
| HEAD | `/Persons/{name}/Images/{imageType}/{imageIndex}` | [GetPersonImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1255) | Not implemented | — | No matching handler. |
| GET | `/Studios/{name}/Images/{imageType}` | [GetStudioImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1332) | Not implemented | — | No matching handler. |
| HEAD | `/Studios/{name}/Images/{imageType}` | [GetStudioImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1333) | Not implemented | — | No matching handler. |
| GET | `/Studios/{name}/Images/{imageType}/{imageIndex}` | [GetStudioImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1410) | Not implemented | — | No matching handler. |
| HEAD | `/Studios/{name}/Images/{imageType}/{imageIndex}` | [GetStudioImageByIndex](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1411) | Not implemented | — | No matching handler. |
| GET | `/UserImage` | [GetUserImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1475) | Not implemented | — | No matching handler. |
| HEAD | `/UserImage` | [GetUserImage](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1476) | Not implemented | — | No matching handler. |
| GET | `/Users/{userId}/Images/{imageType}` | [GetUserImageLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1554) | Not implemented | — | No matching handler. |
| HEAD | `/Users/{userId}/Images/{imageType}` | [GetUserImageLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1555) | Not implemented | — | No matching handler. |
| GET | `/Users/{userId}/Images/{imageType}/{imageIndex}` | [GetUserImageByIndexLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1610) | Not implemented | — | No matching handler. |
| HEAD | `/Users/{userId}/Images/{imageType}/{imageIndex}` | [GetUserImageByIndexLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1611) | Not implemented | — | No matching handler. |
| GET | `/Branding/Splashscreen` | [GetSplashscreen](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1647) | Not implemented | — | No matching handler. |
| POST | `/Branding/Splashscreen` | [UploadCustomSplashscreen](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1721) | Not implemented | — | No matching handler. |
| DELETE | `/Branding/Splashscreen` | [DeleteCustomSplashscreen](../../original/jellyfin/Jellyfin.Api/Controllers/ImageController.cs#L1758) | Not implemented | — | No matching handler. |

## InstantMix

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Songs/{itemId}/InstantMix` | [GetInstantMixFromSong](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L69) | Not implemented | — | No matching handler. |
| GET | `/Albums/{itemId}/InstantMix` | [GetInstantMixFromAlbum](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L112) | Not implemented | — | No matching handler. |
| GET | `/Playlists/{itemId}/InstantMix` | [GetInstantMixFromPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L155) | Not implemented | — | No matching handler. |
| GET | `/MusicGenres/{name}/InstantMix` | [GetInstantMixFromMusicGenreByName](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L197) | Not implemented | — | No matching handler. |
| GET | `/Artists/{itemId}/InstantMix` | [GetInstantMixFromArtists](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L234) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/InstantMix` | [GetInstantMixFromItem](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L277) | Not implemented | — | No matching handler. |
| GET | `/Artists/InstantMix` | [GetInstantMixFromArtists2](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L320) | Not implemented | — | No matching handler. |
| GET | `/MusicGenres/InstantMix` | [GetInstantMixFromMusicGenreById](../../original/jellyfin/Jellyfin.Api/Controllers/InstantMixController.cs#L360) | Not implemented | — | No matching handler. |

## ItemLookup

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/{itemId}/ExternalIdInfos` | [GetExternalIdInfos](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L64) | Partially implemented | [identify::external_ids](../../server/src/api.rs#L258) | Movie and series IDs for enabled providers. Other item types lack upstream provider definitions. |
| POST | `/Items/RemoteSearch/Movie` | [GetMovieRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L88) | Partially implemented | [identify::search](../../server/src/api.rs#L259) | Searches enabled movie/series providers with supported name and ID inputs. Allowlisted item kind. |
| POST | `/Items/RemoteSearch/Trailer` | [GetTrailerRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L105) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/MusicVideo` | [GetMusicVideoRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L122) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/Series` | [GetSeriesRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L139) | Partially implemented | [identify::search](../../server/src/api.rs#L259) | Searches enabled movie/series providers with supported name and ID inputs. Allowlisted item kind. |
| POST | `/Items/RemoteSearch/BoxSet` | [GetBoxSetRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L156) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/MusicArtist` | [GetMusicArtistRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L173) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/MusicAlbum` | [GetMusicAlbumRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L190) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/Person` | [GetPersonRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L207) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/Book` | [GetBookRemoteSearchResults](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L225) | Not implemented | — | No matching handler. |
| POST | `/Items/RemoteSearch/Apply/{itemId}` | [ApplySearchCriteria](../../original/jellyfin/Jellyfin.Api/Controllers/ItemLookupController.cs#L245) | Partially implemented | [identify::apply](../../server/src/api.rs#L260) | Validates and persists supported movie/series provider selections across reconciliation. Other media/provider workflows are absent. |

## ItemRefresh

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/Items/{itemId}/Refresh` | [RefreshItem](../../original/jellyfin/Jellyfin.Api/Controllers/ItemRefreshController.cs#L58) | Partially implemented | [refresh_item](../../server/src/api.rs#L257) | Supported file/catalog/provider refresh. Trickplay and upstream refresh modes are incomplete. |

## ItemUpdate

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/Items/{itemId}` | [UpdateItem](../../original/jellyfin/Jellyfin.Api/Controllers/ItemUpdateController.cs#L72) | Partially implemented | [library::edit_metadata](../../server/src/api.rs#L237) | Administrator movie and series title/overview updates plus permitted title and metadata lock updates for collections. Unsupported field changes are rejected. |
| GET | `/Items/{itemId}/MetadataEditor` | [GetMetadataEditorInfo](../../original/jellyfin/Jellyfin.Api/Controllers/ItemUpdateController.cs#L145) | Partially implemented | [library::metadata_editor](../../server/src/api.rs#L424) | Movie and series editor configuration for the title/overview workflow. Other settings and writable external ID fields are absent. |
| POST | `/Items/{itemId}/ContentType` | [UpdateItemContentType](../../original/jellyfin/Jellyfin.Api/Controllers/ItemUpdateController.cs#L207) | Not implemented | — | No matching handler. |

## Items

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items` | [GetItems](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L171) | Partially implemented | [items](../../server/src/api.rs#L233) | Supported media types with paging, term, sort, facets and alphabet. Video facets include genre, year, audio and subtitle language. Full upstream query contract is larger. |
| GET | `/Users/{userId}/Items` | [GetItemsByUserIdLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L721) | Partially implemented | [library::user_items](../../server/src/api.rs#L229) | Viewer-scoped browse of supported catalog types and query options. |
| GET | `/UserItems/Resume` | [GetResumeItems](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L921) | Partially implemented | [resume](../../server/src/api.rs#L345) | Real resume data for supported video types with narrower filters. |
| GET | `/Users/{userId}/Items/Resume` | [GetResumeItemsLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L1027) | Not implemented | — | No matching handler. |
| GET | `/UserItems/{itemId}/UserData` | [GetItemUserData](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L1072) | Not implemented | — | No matching handler. |
| GET | `/Users/{userId}/Items/{itemId}/UserData` | [GetItemUserDataLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L1109) | Not implemented | — | No matching handler. |
| POST | `/UserItems/{itemId}/UserData` | [UpdateItemUserData](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L1128) | Not implemented | — | No matching handler. |
| POST | `/Users/{userId}/Items/{itemId}/UserData` | [UpdateItemUserDataLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/ItemsController.cs#L1169) | Not implemented | — | No matching handler. |

## Library

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/{itemId}/File` | [GetFile](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L109) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/ThemeSongs` | [GetThemeSongs](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L147) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/ThemeVideos` | [GetThemeVideos](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L221) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/ThemeMedia` | [GetThemeMedia](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L294) | Not implemented | [theme_media](../../server/src/api.rs#L344) | Always empty theme song, video and soundtrack results. |
| POST | `/Library/Refresh` | [RefreshLibrary](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L337) | Implemented | [tasks::start_library_scan](../../server/src/api.rs#L261) | An administrator or a maintenance API key requests an asynchronous full-library scan. |
| DELETE | `/Items/{itemId}` | [DeleteItem](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L362) | Partially implemented | [lists::delete_list](../../server/src/api.rs#L237) | Deletes a permitted playlist or collection record. Media file deletion remains absent. |
| DELETE | `/Items` | [DeleteItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L406) | Not implemented | — | No matching handler. |
| GET | `/Items/Counts` | [GetItemCounts](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L453) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/Ancestors` | [GetAncestors](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L487) | Implemented | [ancestors](../../server/src/api.rs#L327) | Returns authorized catalog ancestry. |
| GET | `/Library/PhysicalPaths` | [GetPhysicalPaths](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L532) | Not implemented | — | No matching handler. |
| GET | `/Library/MediaFolders` | [GetMediaFolders](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L547) | Partially implemented | [media_folders](../../server/src/api.rs#L294) | Catalog media folders and permissions for supported types. |
| POST | `/Library/Series/Added` | [PostUpdatedSeries](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L576) | Not implemented | — | No matching handler. |
| POST | `/Library/Series/Updated` | [PostUpdatedSeries](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L577) | Not implemented | — | No matching handler. |
| POST | `/Library/Movies/Added` | [PostUpdatedMovies](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L606) | Not implemented | — | No matching handler. |
| POST | `/Library/Movies/Updated` | [PostUpdatedMovies](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L607) | Not implemented | — | No matching handler. |
| POST | `/Library/Media/Updated` | [PostUpdatedMedia](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L648) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/Download` | [GetDownload](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L669) | Implemented | [download](../../server/src/api.rs#L243) | Serves completed file media as an attachment with byte ranges after current library and download permission checks. |
| GET | `/Items/{itemId}/Collections` | [GetItemCollections](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L735) | Partially implemented | [lists::collections_of](../../server/src/api.rs#L328) | Lists collections containing an accessible item. |
| GET | `/Artists/{itemId}/Similar` | [GetSimilarItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L800) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/Similar` | [GetSimilarItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L801) | Partially implemented | [library::similar](../../server/src/api.rs#L329) | Authorized same-type Movies/Shows matches using local genres and movie cast/director evidence. Online providers and other item kinds are outside this slice. |
| GET | `/Albums/{itemId}/Similar` | [GetSimilarItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L802) | Not implemented | — | No matching handler. |
| GET | `/Shows/{itemId}/Similar` | [GetSimilarItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L803) | Partially implemented | [library::similar](../../server/src/api.rs#L332) | Authorized same-type Movies/Shows matches using local genres and movie cast/director evidence. Online providers and other item kinds are outside this slice. |
| GET | `/Movies/{itemId}/Similar` | [GetSimilarItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L804) | Partially implemented | [library::similar](../../server/src/api.rs#L331) | Authorized same-type Movies/Shows matches using local genres and movie cast/director evidence. Online providers and other item kinds are outside this slice. |
| GET | `/Trailers/{itemId}/Similar` | [GetSimilarItems](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L805) | Not implemented | — | No matching handler. |
| GET | `/Libraries/AvailableOptions` | [GetLibraryOptionsInfo](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryController.cs#L864) | Partially implemented | [library_admin::available_options](../../server/src/api.rs#L276) | Advertises supported types and providers only. |

## LibraryStructure

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Library/VirtualFolders` | [GetVirtualFolders](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L72) | Partially implemented | [virtual_folders](../../server/src/api.rs#L262) | Named Movies/Shows folders with supported metadata options and persisted real-time monitoring. |
| POST | `/Library/VirtualFolders` | [AddVirtualFolder](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L89) | Partially implemented | [library_admin::add](../../server/src/api.rs#L262) | Creates Movies/Shows with supported options and real-time monitoring. Setup is limited to operator-approved local roots. |
| DELETE | `/Library/VirtualFolders` | [RemoveVirtualFolder](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L120) | Implemented | [library_admin::remove](../../server/src/api.rs#L262) | Removes a configured named library. |
| POST | `/Library/VirtualFolders/Name` | [RenameVirtualFolder](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L144) | Not implemented | — | No matching handler. |
| POST | `/Library/VirtualFolders/Paths` | [AddMediaPath](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L364) | Implemented | [library_admin::add_path](../../server/src/api.rs#L268) | Adds a validated local media location to a library. |
| POST | `/Library/VirtualFolders/Paths/Update` | [UpdateMediaPath](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L407) | Not implemented | — | No matching handler. |
| DELETE | `/Library/VirtualFolders/Paths` | [RemoveMediaPath](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L429) | Implemented | [library_admin::remove_path](../../server/src/api.rs#L268) | Removes a local media location from a library. |
| POST | `/Library/VirtualFolders/LibraryOptions` | [UpdateLibraryOptions](../../original/jellyfin/Jellyfin.Api/Controllers/LibraryStructureController.cs#L474) | Partially implemented | [library_admin::library_options](../../server/src/api.rs#L272) | Persists supported metadata settings, folder locations and real-time monitoring. Other upstream scan, image, subtitle and media options are missing. |

## LiveTv

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/LiveTv/Info` | [GetLiveTvInfo](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L102) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Channels` | [GetLiveTvChannels](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L138) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Channels/{channelId}` | [GetChannel](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L218) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Recordings` | [GetRecordings](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L265) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Recordings/Series` | [GetRecordingsSeries](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L336) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Recordings/Groups` | [GetRecordingGroups](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L366) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Recordings/Folders` | [GetRecordingFolders](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L382) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Recordings/{recordingId}` | [GetRecording](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L406) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/Tuners/{tunerId}/Reset` | [ResetTuner](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L435) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Timers/{timerId}` | [GetTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L452) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Timers/Defaults` | [GetDefaultTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L468) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Timers` | [GetTimers](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L488) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Programs` | [GetLiveTvPrograms](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L542) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/Programs` | [GetPrograms](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L626) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Programs/Recommended` | [GetRecommendedPrograms](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L694) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Programs/{programId}` | [GetProgram](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L749) | Not implemented | — | No matching handler. |
| DELETE | `/LiveTv/Recordings/{recordingId}` | [DeleteRecording](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L778) | Not implemented | — | No matching handler. |
| DELETE | `/LiveTv/Timers/{timerId}` | [CancelTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L804) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/Timers/{timerId}` | [UpdateTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L820) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/Timers` | [CreateTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L835) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/SeriesTimers/{timerId}` | [GetSeriesTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L851) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/SeriesTimers` | [GetSeriesTimers](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L873) | Not implemented | — | No matching handler. |
| DELETE | `/LiveTv/SeriesTimers/{timerId}` | [CancelSeriesTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L893) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/SeriesTimers/{timerId}` | [UpdateSeriesTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L909) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/SeriesTimers` | [CreateSeriesTimer](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L924) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/GuideInfo` | [GetGuideInfo](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L938) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/TunerHosts` | [AddTunerHost](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L950) | Not implemented | — | No matching handler. |
| DELETE | `/LiveTv/TunerHosts` | [DeleteTunerHost](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L962) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/ListingProviders/Default` | [GetDefaultListingProvider](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L976) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/ListingProviders` | [AddListingProvider](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L993) | Not implemented | — | No matching handler. |
| DELETE | `/LiveTv/ListingProviders` | [DeleteListingProvider](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1017) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/ListingProviders/Lineups` | [GetLineups](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1035) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/ListingProviders/SchedulesDirect/Countries` | [GetSchedulesDirectCountries](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1050) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/ChannelMappingOptions` | [GetChannelMappingOptions](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1066) | Not implemented | — | No matching handler. |
| POST | `/LiveTv/ChannelMappings` | [SetChannelMapping](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1078) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/TunerHosts/Types` | [GetTunerHostTypes](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1089) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Tuners/Discvover` | [DiscoverTuners](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1101) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/Tuners/Discover` | [DiscoverTuners](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1102) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/LiveRecordings/{recordingId}/stream` | [GetLiveRecordingFile](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1118) | Not implemented | — | No matching handler. |
| GET | `/LiveTv/LiveStreamFiles/{streamId}/stream.{container}` | [GetLiveStreamFile](../../original/jellyfin/Jellyfin.Api/Controllers/LiveTvController.cs#L1145) | Not implemented | — | No matching handler. |

## Localization

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Localization/Cultures` | [GetCultures](../../original/jellyfin/Jellyfin.Api/Controllers/LocalizationController.cs#L35) | Implemented | [setup::cultures](../../server/src/api.rs#L226) | Language culture list used by metadata and subtitle selectors. |
| GET | `/Localization/Countries` | [GetCountries](../../original/jellyfin/Jellyfin.Api/Controllers/LocalizationController.cs#L54) | Partially implemented | [setup::countries](../../server/src/api.rs#L227) | United States setup default only. Other callers receive the empty compatibility list. |
| GET | `/Localization/ParentalRatings` | [GetParentalRatings](../../original/jellyfin/Jellyfin.Api/Controllers/LocalizationController.cs#L66) | Not implemented | — | No matching handler. |
| GET | `/Localization/Options` | [GetLocalizationOptions](../../original/jellyfin/Jellyfin.Api/Controllers/LocalizationController.cs#L78) | Partially implemented | [setup::localization_options](../../server/src/api.rs#L228) | English (United States) startup localization option only. |

## Lyrics

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Audio/{itemId}/Lyrics` | [GetLyrics](../../original/jellyfin/Jellyfin.Api/Controllers/LyricsController.cs#L67) | Not implemented | — | No matching handler. |
| POST | `/Audio/{itemId}/Lyrics` | [UploadLyrics](../../original/jellyfin/Jellyfin.Api/Controllers/LyricsController.cs#L97) | Not implemented | — | No matching handler. |
| DELETE | `/Audio/{itemId}/Lyrics` | [DeleteLyrics](../../original/jellyfin/Jellyfin.Api/Controllers/LyricsController.cs#L152) | Not implemented | — | No matching handler. |
| GET | `/Audio/{itemId}/RemoteSearch/Lyrics` | [SearchRemoteLyrics](../../original/jellyfin/Jellyfin.Api/Controllers/LyricsController.cs#L176) | Not implemented | — | No matching handler. |
| POST | `/Audio/{itemId}/RemoteSearch/Lyrics/{lyricId}` | [DownloadRemoteLyrics](../../original/jellyfin/Jellyfin.Api/Controllers/LyricsController.cs#L200) | Not implemented | — | No matching handler. |
| GET | `/Providers/Lyrics/{lyricId}` | [GetRemoteLyrics](../../original/jellyfin/Jellyfin.Api/Controllers/LyricsController.cs#L231) | Not implemented | — | No matching handler. |

## MediaInfo

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/{itemId}/PlaybackInfo` | [GetPlaybackInfo](../../original/jellyfin/Jellyfin.Api/Controllers/MediaInfoController.cs#L72) | Partially implemented | [playback_info_get](../../server/src/api.rs#L363) | Video source negotiation for supported media, profiles and policy. |
| POST | `/Items/{itemId}/PlaybackInfo` | [GetPostedPlaybackInfo](../../original/jellyfin/Jellyfin.Api/Controllers/MediaInfoController.cs#L116) | Partially implemented | [playback_info_post](../../server/src/api.rs#L363) | Video negotiation for supported profiles, stream choices and policies. |
| POST | `/LiveStreams/Open` | [OpenLiveStream](../../original/jellyfin/Jellyfin.Api/Controllers/MediaInfoController.cs#L270) | Not implemented | — | No matching handler. |
| POST | `/LiveStreams/Close` | [CloseLiveStream](../../original/jellyfin/Jellyfin.Api/Controllers/MediaInfoController.cs#L315) | Not implemented | — | No matching handler. |
| GET | `/Playback/BitrateTest` | [GetBitrateTestBytes](../../original/jellyfin/Jellyfin.Api/Controllers/MediaInfoController.cs#L329) | Implemented | [bitrate_test](../../server/src/api.rs#L392) | Returns bounded probe bytes for client bitrate estimation. |

## MediaSegments

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/MediaSegments/{itemId}` | [GetItemSegments](../../original/jellyfin/Jellyfin.Api/Controllers/MediaSegmentsController.cs#L46) | Partially implemented | [media_segments::get](../../server/src/api.rs#L330) | Authorized segment queries with type filters for indexed local movie and episode sidecars. Providers and detection tasks are absent. |

## Movies

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Movies/Recommendations` | [GetMovieRecommendations](../../original/jellyfin/Jellyfin.Api/Controllers/MoviesController.cs#L59) | Not implemented | — | No matching handler. |

## MusicGenres

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/MusicGenres` | [GetMusicGenres](../../original/jellyfin/Jellyfin.Api/Controllers/MusicGenresController.cs#L74) | Not implemented | — | No matching handler. |
| GET | `/MusicGenres/{genreName}` | [GetMusicGenre](../../original/jellyfin/Jellyfin.Api/Controllers/MusicGenresController.cs#L152) | Not implemented | — | No matching handler. |

## Package

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Packages/{name}` | [GetPackageInfo](../../original/jellyfin/Jellyfin.Api/Controllers/PackageController.cs#L53) | Not implemented | — | No matching handler. |
| GET | `/Packages` | [GetPackages](../../original/jellyfin/Jellyfin.Api/Controllers/PackageController.cs#L86) | Not implemented | — | No matching handler. |
| POST | `/Packages/Installed/{name}` | [InstallPackage](../../original/jellyfin/Jellyfin.Api/Controllers/PackageController.cs#L105) | Not implemented | — | No matching handler. |
| DELETE | `/Packages/Installing/{packageId}` | [CancelPackageInstallation](../../original/jellyfin/Jellyfin.Api/Controllers/PackageController.cs#L149) | Not implemented | — | No matching handler. |
| GET | `/Repositories` | [GetRepositories](../../original/jellyfin/Jellyfin.Api/Controllers/PackageController.cs#L163) | Not implemented | — | No matching handler. |
| POST | `/Repositories` | [SetRepositories](../../original/jellyfin/Jellyfin.Api/Controllers/PackageController.cs#L176) | Not implemented | — | No matching handler. |

## Persons

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Persons` | [GetPersons](../../original/jellyfin/Jellyfin.Api/Controllers/PersonsController.cs#L72) | Partially implemented | [library::persons](../../server/src/api.rs#L351) | People derived from supported catalog credits. No full person/provider catalog. |
| GET | `/Persons/{name}` | [GetPerson](../../original/jellyfin/Jellyfin.Api/Controllers/PersonsController.cs#L151) | Not implemented | — | No matching handler. |

## Playlists

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/Playlists` | [CreatePlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L76) | Partially implemented | [lists::create_playlist](../../server/src/api.rs#L439) | Creates a public or private video playlist with scoped media and optional collaborator roles. |
| POST | `/Playlists/{playlistId}` | [UpdatePlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L117) | Partially implemented | [lists::update_playlist](../../server/src/api.rs#L440) | Updates playlist name, visibility and visible member order. Collaborator changes require ownership. |
| GET | `/Playlists/{playlistId}` | [GetPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L163) | Partially implemented | [lists::get_playlist](../../server/src/api.rs#L440) | Returns visible playlist metadata and accessible member IDs. |
| GET | `/Playlists/{playlistId}/Users` | [GetPlaylistUsers](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L195) | Implemented | [lists::playlist_users](../../server/src/api.rs#L454) | Owner can list collaborators and their roles. |
| GET | `/Playlists/{playlistId}/Users/{userId}` | [GetPlaylistUser](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L226) | Implemented | [lists::playlist_user](../../server/src/api.rs#L455) | Reads a permitted user's playlist role. |
| POST | `/Playlists/{playlistId}/Users/{userId}` | [UpdatePlaylistUser](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L277) | Implemented | [lists::set_playlist_user](../../server/src/api.rs#L455) | Owner can set viewer/editor permission for an active account. |
| DELETE | `/Playlists/{playlistId}/Users/{userId}` | [RemoveUserFromPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L323) | Implemented | [lists::remove_playlist_user](../../server/src/api.rs#L455) | Owner can revoke a collaborator. |
| POST | `/Playlists/{playlistId}/Items` | [AddItemToPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L369) | Partially implemented | [lists::playlist_members](../../server/src/api.rs#L444) | Appends or removes video occurrences by entry ID with playlist write authorization. |
| POST | `/Playlists/{playlistId}/Items/{itemId}/Move/{newIndex}` | [MoveItem](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L408) | Partially implemented | [lists::move_entry](../../server/src/api.rs#L450) | Moves a named occurrence in visible order with an optional native precondition. |
| DELETE | `/Playlists/{playlistId}/Items` | [RemoveItemFromPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L446) | Partially implemented | [lists::playlist_members](../../server/src/api.rs#L444) | Appends or removes video occurrences by entry ID with playlist write authorization. |
| GET | `/Playlists/{playlistId}/Items` | [GetPlaylistItems](../../original/jellyfin/Jellyfin.Api/Controllers/PlaylistsController.cs#L509) | Partially implemented | [lists::playlist_items](../../server/src/api.rs#L444) | Returns paged authorized members and stable occurrence IDs. |

## Playstate

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/UserPlayedItems/{itemId}` | [MarkPlayedItem](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L72) | Implemented | [set_played](../../server/src/api.rs#L248) | Persists the per-user watched state and broadcasts changes. |
| POST | `/Users/{userId}/PlayedItems/{itemId}` | [MarkPlayedItemLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L120) | Implemented | [set_played_legacy](../../server/src/api.rs#L253) | Per-user legacy alias. |
| DELETE | `/UserPlayedItems/{itemId}` | [MarkUnplayedItem](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L139) | Implemented | [set_played](../../server/src/api.rs#L248) | Persists the per-user watched state and broadcasts changes. |
| DELETE | `/Users/{userId}/PlayedItems/{itemId}` | [MarkUnplayedItemLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L185) | Implemented | [set_played_legacy](../../server/src/api.rs#L253) | Per-user legacy alias. |
| POST | `/Sessions/Playing` | [ReportPlaybackStart](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L201) | Partially implemented | [started](../../server/src/api.rs#L393) | Tracks self playback for supported media. No remote targets or richer session behavior. |
| POST | `/Sessions/Playing/Progress` | [ReportPlaybackProgress](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L217) | Partially implemented | [progress](../../server/src/api.rs#L396) | Updates progress and resume with supported playback event fields. |
| POST | `/Sessions/Playing/Ping` | [PingPlaybackSession](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L233) | Not implemented | — | No matching handler. |
| POST | `/Sessions/Playing/Stopped` | [ReportPlaybackStopped](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L247) | Partially implemented | [stopped](../../server/src/api.rs#L397) | Updates watch state and resume, and ends supported playback sessions. |
| POST | `/PlayingItems/{itemId}` | [OnPlaybackStart](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L275) | Not implemented | — | No matching handler. |
| POST | `/Users/{userId}/PlayingItems/{itemId}` | [OnPlaybackStartLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L321) | Not implemented | — | No matching handler. |
| POST | `/PlayingItems/{itemId}/Progress` | [OnPlaybackProgress](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L355) | Not implemented | — | No matching handler. |
| POST | `/Users/{userId}/PlayingItems/{itemId}/Progress` | [OnPlaybackProgressLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L413) | Not implemented | — | No matching handler. |
| DELETE | `/PlayingItems/{itemId}` | [OnPlaybackStopped](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L445) | Not implemented | — | No matching handler. |
| DELETE | `/Users/{userId}/PlayingItems/{itemId}` | [OnPlaybackStoppedLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/PlaystateController.cs#L490) | Not implemented | — | No matching handler. |

## Plugins

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Plugins` | [GetPlugins](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L52) | Not implemented | — | No matching handler. |
| POST | `/Plugins/{pluginId}/{version}/Enable` | [EnablePlugin](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L69) | Not implemented | — | No matching handler. |
| POST | `/Plugins/{pluginId}/{version}/Disable` | [DisablePlugin](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L92) | Not implemented | — | No matching handler. |
| DELETE | `/Plugins/{pluginId}/{version}` | [UninstallPluginByVersion](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L115) | Not implemented | — | No matching handler. |
| DELETE | `/Plugins/{pluginId}` | [UninstallPlugin](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L137) | Not implemented | — | No matching handler. |
| GET | `/Plugins/{pluginId}/Configuration` | [GetPluginConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L164) | Not implemented | — | No matching handler. |
| POST | `/Plugins/{pluginId}/Configuration` | [UpdatePluginConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L188) | Not implemented | — | No matching handler. |
| GET | `/Plugins/{pluginId}/{version}/Image` | [GetPluginImage](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L217) | Not implemented | — | No matching handler. |
| POST | `/Plugins/{pluginId}/Manifest` | [GetPluginManifest](../../original/jellyfin/Jellyfin.Api/Controllers/PluginsController.cs#L268) | Not implemented | — | No matching handler. |

## QuickConnect

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/QuickConnect/Enabled` | [GetQuickConnectEnabled](../../original/jellyfin/Jellyfin.Api/Controllers/QuickConnectController.cs#L41) | Partially implemented | [inline](../../server/src/api.rs#L412) | Quick Connect is always enabled. No administrator switch. |
| POST | `/QuickConnect/Initiate` | [InitiateQuickConnect](../../original/jellyfin/Jellyfin.Api/Controllers/QuickConnectController.cs#L54) | Implemented | [quick_connect::initiate](../../server/src/api.rs#L413) | Creates a short-lived Quick Connect request. |
| GET | `/QuickConnect/Connect` | [GetQuickConnectState](../../original/jellyfin/Jellyfin.Api/Controllers/QuickConnectController.cs#L77) | Implemented | [quick_connect::status](../../server/src/api.rs#L414) | Checks pending/approved state by secret. |
| POST | `/QuickConnect/Authorize` | [AuthorizeQuickConnect](../../original/jellyfin/Jellyfin.Api/Controllers/QuickConnectController.cs#L104) | Implemented | [quick_connect::authorize](../../server/src/api.rs#L415) | Authenticated user approves a matching code. |

## RemoteImage

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/{itemId}/RemoteImages` | [GetRemoteImages](../../original/jellyfin/Jellyfin.Api/Controllers/RemoteImageController.cs#L62) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/RemoteImages/Providers` | [GetRemoteImageProviders](../../original/jellyfin/Jellyfin.Api/Controllers/RemoteImageController.cs#L127) | Not implemented | [artwork::remote_providers](../../server/src/api.rs#L311) | Always empty. No manual remote image provider browser. |
| POST | `/Items/{itemId}/RemoteImages/Download` | [DownloadRemoteImage](../../original/jellyfin/Jellyfin.Api/Controllers/RemoteImageController.cs#L151) | Not implemented | — | No matching handler. |

## ScheduledTasks

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/ScheduledTasks` | [GetTasks](../../original/jellyfin/Jellyfin.Api/Controllers/ScheduledTasksController.cs#L38) | Partially implemented | [tasks::scheduled_tasks](../../server/src/api.rs#L300) | Administrators and maintenance API keys can read the library scan task. Other upstream tasks are absent. |
| GET | `/ScheduledTasks/{taskId}` | [GetTask](../../original/jellyfin/Jellyfin.Api/Controllers/ScheduledTasksController.cs#L72) | Partially implemented | [tasks::scheduled_task](../../server/src/api.rs#L301) | Administrators and maintenance API keys can read the library scan task by ID. |
| POST | `/ScheduledTasks/Running/{taskId}` | [StartTask](../../original/jellyfin/Jellyfin.Api/Controllers/ScheduledTasksController.cs#L95) | Partially implemented | [tasks::start_scan_task](../../server/src/api.rs#L306) | Starts the library scan task only. |
| DELETE | `/ScheduledTasks/Running/{taskId}` | [StopTask](../../original/jellyfin/Jellyfin.Api/Controllers/ScheduledTasksController.cs#L119) | Partially implemented | [tasks::stop_scan_task](../../server/src/api.rs#L306) | Stops the library scan task only. |
| POST | `/ScheduledTasks/{taskId}/Triggers` | [UpdateTask](../../original/jellyfin/Jellyfin.Api/Controllers/ScheduledTasksController.cs#L144) | Partially implemented | [tasks::set_scan_triggers](../../server/src/api.rs#L302) | Timer triggers for the library scan. Broader task/trigger support is absent. |

## Search

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Search/Hints` | [GetSearchHints](../../original/jellyfin/Jellyfin.Api/Controllers/SearchController.cs#L80) | Partially implemented | [library::search_hints](../../server/src/api.rs#L438) | Authorized Movie, Series and Episode title hints with type/parent scope and stable paging. Named entities, other media types and program flags are absent. |

## Session

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Sessions` | [GetSessions](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L52) | Partially implemented | [playback_sessions::sessions](../../server/src/api.rs#L394) | Active playback and dashboard rows, and same-account advertised live receiver discovery. |
| POST | `/Sessions/{sessionId}/Viewing` | [DisplayContent](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L80) | Not implemented | — | No matching handler. |
| POST | `/Sessions/{sessionId}/Playing` | [Play](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L119) | Partially implemented | [remote::play](../../server/src/api.rs#L403) | Sends one authorized movie or episode to a live same-account receiver with Play Now. |
| POST | `/Sessions/{sessionId}/Playing/{command}` | [SendPlaystateCommand](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L162) | Partially implemented | [remote::transport](../../server/src/api.rs#L404) | Sends Pause, Unpause, Stop or Seek to an eligible receiver. |
| POST | `/Sessions/{sessionId}/System/{command}` | [SendSystemCommand](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L193) | Not implemented | — | No matching handler. |
| POST | `/Sessions/{sessionId}/Command/{command}` | [SendGeneralCommand](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L219) | Not implemented | — | No matching handler. |
| POST | `/Sessions/{sessionId}/Command` | [SendFullGeneralCommand](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L247) | Not implemented | — | No matching handler. |
| POST | `/Sessions/{sessionId}/Message` | [SendMessageCommand](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L277) | Not implemented | — | No matching handler. |
| POST | `/Sessions/{sessionId}/User/{userId}` | [AddUserToSession](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L306) | Not implemented | — | No matching handler. |
| DELETE | `/Sessions/{sessionId}/User/{userId}` | [RemoveUserFromSession](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L327) | Not implemented | — | No matching handler. |
| POST | `/Sessions/Capabilities` | [PostCapabilities](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L351) | Partially implemented | [remote::capabilities](../../server/src/api.rs#L398) | Advertises supported video playback and media control for the caller's session. |
| POST | `/Sessions/Capabilities/Full` | [PostFullCapabilities](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L384) | Partially implemented | [remote::full_capabilities](../../server/src/api.rs#L399) | Stores the caller's video receiver capabilities. |
| POST | `/Sessions/Viewing` | [ReportViewing](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L409) | Not implemented | — | No matching handler. |
| POST | `/Sessions/Logout` | [ReportSessionEnded](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L427) | Implemented | [accounts::logout](../../server/src/api.rs#L405) | Revokes the session and cleans up live state. |
| GET | `/Auth/Providers` | [GetAuthProviders](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L441) | Partially implemented | [accounts::auth_providers](../../server/src/api.rs#L206) | Single built-in provider. No authentication provider extensions. |
| GET | `/Auth/PasswordResetProviders` | [GetPasswordResetProviders](../../original/jellyfin/Jellyfin.Api/Controllers/SessionController.cs#L455) | Not implemented | [accounts::password_reset_providers](../../server/src/api.rs#L218) | Returns a provider descriptor, while password recovery endpoints are absent. |

## Startup

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/Startup/Complete` | [CompleteWizard](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L40) | Implemented | [setup::complete](../../server/src/api.rs#L482) | Retires setup authorization and starts library indexing. |
| GET | `/Startup/Configuration` | [GetStartupConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L54) | Partially implemented | [setup::configuration](../../server/src/api.rs#L475) | Claimed browser reads the wizard configuration with supported locale defaults. |
| POST | `/Startup/Configuration` | [UpdateInitialConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L74) | Partially implemented | [setup::configure](../../server/src/api.rs#L475) | Wizard form saves transient setup choices. Durable naming and defaults remain operator configuration. |
| POST | `/Startup/RemoteAccess` | [SetRemoteAccess](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L93) | Partially implemented | [setup::remote_access](../../server/src/api.rs#L481) | Completes the wizard step while leaving deployment network policy under operator control. |
| GET | `/Startup/User` | [GetFirstUser](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L109) | Implemented | [setup::user](../../server/src/api.rs#L479) | Claimed browser reads the current first-user name. |
| GET | `/Startup/FirstUser` | [GetFirstUser](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L110) | Implemented | [setup::user](../../server/src/api.rs#L480) | Claimed browser reads the current first-user name. |
| POST | `/Startup/User` | [UpdateStartupUser](../../original/jellyfin/Jellyfin.Api/Controllers/StartupController.cs#L133) | Implemented | [setup::create_user](../../server/src/api.rs#L479) | Atomically creates the password-protected first administrator. |

## Studios

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Studios` | [GetStudios](../../original/jellyfin/Jellyfin.Api/Controllers/StudiosController.cs#L70) | Not implemented | [empty_page](../../server/src/api.rs#L349) | Always empty compatibility response. |
| GET | `/Studios/{name}` | [GetStudio](../../original/jellyfin/Jellyfin.Api/Controllers/StudiosController.cs#L145) | Not implemented | — | No matching handler. |

## Subtitle

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| DELETE | `/Videos/{itemId}/Subtitles/{index}` | [DeleteSubtitle](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L91) | Partially implemented | [subtitle_management::remove](../../server/src/api.rs#L430) | Admin removes a service-owned subtitle by stream index. Indexed library sidecars remain read-only. |
| GET | `/Items/{itemId}/RemoteSearch/Subtitles/{language}` | [SearchRemoteSubtitles](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L118) | Partially implemented | [subtitle_management::search](../../server/src/api.rs#L434) | Admin searches opt-in Open Subtitles for movies and episodes with optional fingerprint-match filtering. |
| POST | `/Items/{itemId}/RemoteSearch/Subtitles/{subtitleId}` | [DownloadRemoteSubtitles](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L144) | Partially implemented | [subtitle_management::download](../../server/src/api.rs#L434) | Admin saves a recent Open Subtitles result for the same indexed media source as managed SRT. |
| GET | `/Providers/Subtitles/Subtitles/{subtitleId}` | [GetRemoteSubtitles](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L179) | Not implemented | — | No matching handler. |
| GET | `/Videos/{routeItemId}/{routeMediaSourceId}/Subtitles/{routeIndex}/Stream.{routeFormat}` | [GetSubtitle](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L208) | Partially implemented | [subtitle](../../server/src/api.rs#L380) | External text plus supported embedded ASS and text delivery. No arbitrary time slicing or subtitle HLS. |
| GET | `/Videos/{routeItemId}/{routeMediaSourceId}/Subtitles/{routeIndex}/{routeStartPositionTicks}/Stream.{routeFormat}` | [GetSubtitleWithTicks](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L294) | Partially implemented | [subtitle](../../server/src/api.rs#L384) | External text plus supported embedded ASS and text delivery. No arbitrary time slicing or subtitle HLS. Path start position must be 0. |
| GET | `/Videos/{itemId}/{mediaSourceId}/Subtitles/{index}/subtitles.m3u8` | [GetSubtitlePlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L337) | Not implemented | — | No matching handler. |
| POST | `/Videos/{itemId}/Subtitles` | [UploadSubtitle](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L419) | Partially implemented | [subtitle_management::upload](../../server/src/api.rs#L425) | Admin uploads validated UTF-8 SRT to an indexed movie or episode. Other formats and delegated permission are absent. |
| GET | `/FallbackFont/Fonts` | [GetFallbackFontList](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L536) | Not implemented | — | No matching handler. |
| GET | `/FallbackFont/Fonts/{name}` | [GetFallbackFont](../../original/jellyfin/Jellyfin.Api/Controllers/SubtitleController.cs#L587) | Not implemented | — | No matching handler. |

## Suggestions

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/Suggestions` | [GetSuggestions](../../original/jellyfin/Jellyfin.Api/Controllers/SuggestionsController.cs#L60) | Not implemented | — | No matching handler. |
| GET | `/Users/{userId}/Suggestions` | [GetSuggestionsLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/SuggestionsController.cs#L114) | Not implemented | — | No matching handler. |

## SyncPlay

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| POST | `/SyncPlay/New` | [SyncPlayCreateGroup](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L54) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Join` | [SyncPlayJoinGroup](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L71) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Leave` | [SyncPlayLeaveGroup](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L88) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| GET | `/SyncPlay/List` | [SyncPlayGetGroups](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L104) | Implemented | [syncplay::list](../../server/src/api.rs#L354) | Lists permitted groups. |
| GET | `/SyncPlay/{id:guid}` | [SyncPlayGetGroup](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L120) | Implemented | [syncplay::get_group](../../server/src/api.rs#L355) | Returns visible group by ID. |
| POST | `/SyncPlay/SetNewQueue` | [SyncPlaySetNewQueue](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L137) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/SetPlaylistItem` | [SyncPlaySetPlaylistItem](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L158) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/RemoveFromPlaylist` | [SyncPlayRemoveFromPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L176) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/MovePlaylistItem` | [SyncPlayMovePlaylistItem](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L194) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Queue` | [SyncPlayQueue](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L212) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Unpause` | [SyncPlayUnpause](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L229) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Pause` | [SyncPlayPause](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L245) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Stop` | [SyncPlayStop](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L261) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Seek` | [SyncPlaySeek](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L278) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Buffering` | [SyncPlayBuffering](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L296) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/Ready` | [SyncPlayReady](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L318) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/SetIgnoreWait` | [SyncPlaySetIgnoreWait](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L340) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/NextItem` | [SyncPlayNextItem](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L358) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/PreviousItem` | [SyncPlayPreviousItem](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L376) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |
| POST | `/SyncPlay/SetRepeatMode` | [SyncPlaySetRepeatMode](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L394) | Not implemented | — | No matching handler. |
| POST | `/SyncPlay/SetShuffleMode` | [SyncPlaySetShuffleMode](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L412) | Not implemented | — | No matching handler. |
| POST | `/SyncPlay/Ping` | [SyncPlayPing](../../original/jellyfin/Jellyfin.Api/Controllers/SyncPlayController.cs#L430) | Implemented | [syncplay::action](../../server/src/api.rs#L355) | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. Allowlisted action. |

## System

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/System/Info` | [GetSystemInfo](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L67) | Partially implemented | [system_info](../../server/src/api.rs#L178) | Basic identity and library monitoring capability for user sessions or a maintenance API key. Upstream installation, restart, update, storage and device state is missing. |
| GET | `/System/Info/Storage` | [GetSystemStorage](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L80) | Not implemented | — | No matching handler. |
| GET | `/System/Info/Public` | [GetPublicSystemInfo](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L92) | Implemented | [public_info](../../server/src/api.rs#L177) | Returns server identity and compatibility version. Startup is pending for a claimed setup browser. |
| GET | `/System/Ping` | [PingSystem](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L102) | Implemented | [health::ping](../../server/src/api.rs#L467) | Stock application name as plain text. |
| POST | `/System/Ping` | [PingSystem](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L103) | Implemented | [health::ping](../../server/src/api.rs#L467) | Stock application name as plain text. |
| POST | `/System/Restart` | [RestartApplication](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L114) | Not implemented | — | No matching handler. |
| POST | `/System/Shutdown` | [ShutdownApplication](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L130) | Not implemented | — | No matching handler. |
| GET | `/System/Logs` | [GetServerLogs](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L146) | Not implemented | — | No matching handler. |
| GET | `/System/Endpoint` | [GetEndpointInfo](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L185) | Partially implemented | [endpoint](../../server/src/api.rs#L179) | Peer-based local/LAN estimate. No configurable subnets or trusted proxy mapping. |
| GET | `/System/Logs/Log` | [GetLogFile](../../original/jellyfin/Jellyfin.Api/Controllers/SystemController.cs#L206) | Not implemented | — | No matching handler. |

## TimeSync

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/GetUtcTime` | [GetUtcTime](../../original/jellyfin/Jellyfin.Api/Controllers/TimeSyncController.cs#L20) | Implemented | [syncplay::utc_time](../../server/src/api.rs#L353) | Returns UTC clock used by SyncPlay. |

## Tmdb

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Tmdb/ClientConfiguration` | [TmdbClientConfiguration](../../original/jellyfin/MediaBrowser.Providers/Plugins/Tmdb/Api/TmdbController.cs#L35) | Not implemented | — | No matching handler. |

## Trailers

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Trailers` | [GetTrailers](../../original/jellyfin/Jellyfin.Api/Controllers/TrailersController.cs#L123) | Not implemented | — | No matching handler. |

## Trickplay

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Videos/{itemId}/Trickplay/{width}/tiles.m3u8` | [GetTrickplayHlsPlaylist](../../original/jellyfin/Jellyfin.Api/Controllers/TrickplayController.cs#L50) | Partially implemented | [trickplay::manifest](../../server/src/api.rs#L370) | Authorized image-only HLS manifest for the supported local video layout. |
| GET | `/Videos/{itemId}/Trickplay/{width}/{index}.jpg` | [GetTrickplayTileImage](../../original/jellyfin/Jellyfin.Api/Controllers/TrickplayController.cs#L79) | Partially implemented | [trickplay::tile](../../server/src/api.rs#L374) | Generates or serves an authorized 320-wide JPEG tile for the current local video version. The handler accepts numeric JPEG tile filenames. |

## TvShows

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Shows/NextUp` | [GetNextUp](../../original/jellyfin/Jellyfin.Api/Controllers/TvShowsController.cs#L75) | Partially implemented | [next_up](../../server/src/api.rs#L346) | Real per-series next episodes with supported options and catalog scope. |
| GET | `/Shows/Upcoming` | [GetUpcomingEpisodes](../../original/jellyfin/Jellyfin.Api/Controllers/TvShowsController.cs#L138) | Not implemented | — | No matching handler. |
| GET | `/Shows/{seriesId}/Episodes` | [GetEpisodes](../../original/jellyfin/Jellyfin.Api/Controllers/TvShowsController.cs#L202) | Partially implemented | [episodes](../../server/src/api.rs#L348) | Catalog episodes with paging and season selection; narrower options and fields. |
| GET | `/Shows/{seriesId}/Seasons` | [GetSeasons](../../original/jellyfin/Jellyfin.Api/Controllers/TvShowsController.cs#L332) | Partially implemented | [seasons](../../server/src/api.rs#L347) | Catalog seasons with narrower options and fields. |

## UniversalAudio

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Audio/{itemId}/universal` | [GetUniversalAudioStream](../../original/jellyfin/Jellyfin.Api/Controllers/UniversalAudioController.cs#L92) | Not implemented | — | No matching handler. |
| HEAD | `/Audio/{itemId}/universal` | [GetUniversalAudioStream](../../original/jellyfin/Jellyfin.Api/Controllers/UniversalAudioController.cs#L93) | Not implemented | — | No matching handler. |

## User

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Users` | [GetUsers](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L91) | Partially implemented | [accounts::users](../../server/src/api.rs#L188) | Administrator user list with limited filters and policy fields. |
| GET | `/Users/Public` | [GetPublicUsers](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L107) | Not implemented | [accounts::public_users](../../server/src/api.rs#L184) | Always empty. There is no public user picker data. |
| GET | `/Users/{userId}` | [GetUserById](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L127) | Partially implemented | [accounts::user](../../server/src/api.rs#L189) | Self or administrator lookup with a reduced user DTO. |
| DELETE | `/Users/{userId}` | [DeleteUser](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L151) | Implemented | [accounts::remove](../../server/src/api.rs#L189) | Administrator removes the account and revokes access. |
| POST | `/Users/{userId}/Authenticate` | [AuthenticateUser](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L178) | Not implemented | — | No matching handler. |
| POST | `/Users/AuthenticateByName` | [AuthenticateUserByName](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L209) | Implemented | [accounts::sign_in](../../server/src/api.rs#L185) | Password login creates a per-device bearer session. |
| POST | `/Users/AuthenticateWithQuickConnect` | [AuthenticateWithQuickConnect](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L245) | Implemented | [quick_connect::authenticate](../../server/src/api.rs#L416) | Redeems the approved request for a local session. |
| POST | `/Users/Password` | [UpdateUserPassword](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L270) | Implemented | [accounts::password](../../server/src/api.rs#L195) | Self and administrator password changes with session revocation. |
| POST | `/Users/{userId}/Password` | [UpdateUserPasswordLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L330) | Implemented | [accounts::password](../../server/src/api.rs#L196) | Self and administrator password changes with session revocation. |
| POST | `/Users` | [UpdateUser](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L351) | Partially implemented | [accounts::update](../../server/src/api.rs#L188) | Supported local account fields only. |
| POST | `/Users/{userId}` | [UpdateUserLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L391) | Partially implemented | [accounts::update](../../server/src/api.rs#L189) | Supported local account fields only. |
| POST | `/Users/{userId}/Policy` | [UpdateUserPolicy](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L412) | Partially implemented | [accounts::save_policy](../../server/src/api.rs#L205) | Admin, disabled, library ACL, downloads, collection management, SyncPlay and transcoding policy. Other policies are absent. |
| POST | `/Users/Configuration` | [UpdateUserConfiguration](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L467) | Partially implemented | [accounts::save_playback_preferences](../../server/src/api.rs#L197) | Supported playback preferences only. Remaining upstream user configuration fields are ignored. |
| POST | `/Users/{userId}/Configuration` | [UpdateUserConfigurationLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L500) | Partially implemented | [accounts::save_playback_preferences](../../server/src/api.rs#L201) | Supported playback preferences only. Remaining upstream user configuration fields are ignored. |
| POST | `/Users/New` | [CreateUserByName](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L517) | Implemented | [accounts::create](../../server/src/api.rs#L187) | Administrator creates a local account. |
| POST | `/Users/ForgotPassword` | [ForgotPassword](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L541) | Not implemented | — | No matching handler. |
| POST | `/Users/ForgotPassword/Pin` | [ForgotPasswordPin](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L566) | Not implemented | — | No matching handler. |
| GET | `/Users/Me` | [GetCurrentUser](../../original/jellyfin/Jellyfin.Api/Controllers/UserController.cs#L581) | Implemented | [accounts::me](../../server/src/api.rs#L186) | Returns current authenticated user and settings. |

## UserLibrary

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Items/{itemId}` | [GetItem](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L82) | Partially implemented | [item](../../server/src/api.rs#L237) | Supported media types and DTO fields only. |
| GET | `/Users/{userId}/Items/{itemId}` | [GetItemLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L117) | Partially implemented | [user_item](../../server/src/api.rs#L230) | Viewer-scoped detail for supported catalog types. |
| GET | `/Items/Root` | [GetRootFolder](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L132) | Not implemented | — | No matching handler. |
| GET | `/Users/{userId}/Items/Root` | [GetRootFolderLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L154) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/Intros` | [GetIntros](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L169) | Not implemented | [empty_item_page](../../server/src/api.rs#L343) | Empty compatibility response after item authorization. |
| GET | `/Users/{userId}/Items/{itemId}/Intros` | [GetIntrosLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L204) | Not implemented | [user_intros](../../server/src/api.rs#L231) | Always empty after scope check. |
| POST | `/UserFavoriteItems/{itemId}` | [MarkFavoriteItem](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L220) | Implemented | [set_favorite](../../server/src/api.rs#L244) | Persists per-user favorite and broadcasts changes. |
| POST | `/Users/{userId}/FavoriteItems/{itemId}` | [MarkFavoriteItemLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L252) | Implemented | [set_favorite_legacy](../../server/src/api.rs#L249) | Per-user legacy alias. |
| DELETE | `/UserFavoriteItems/{itemId}` | [UnmarkFavoriteItem](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L268) | Implemented | [set_favorite](../../server/src/api.rs#L244) | Persists per-user favorite and broadcasts changes. |
| DELETE | `/Users/{userId}/FavoriteItems/{itemId}` | [UnmarkFavoriteItemLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L300) | Implemented | [set_favorite_legacy](../../server/src/api.rs#L249) | Per-user legacy alias. |
| DELETE | `/UserItems/{itemId}/Rating` | [DeleteUserItemRating](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L316) | Not implemented | — | No matching handler. |
| DELETE | `/Users/{userId}/Items/{itemId}/Rating` | [DeleteUserItemRatingLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L348) | Not implemented | — | No matching handler. |
| POST | `/UserItems/{itemId}/Rating` | [UpdateUserItemRating](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L365) | Not implemented | — | No matching handler. |
| POST | `/Users/{userId}/Items/{itemId}/Rating` | [UpdateUserItemRatingLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L399) | Not implemented | — | No matching handler. |
| GET | `/Items/{itemId}/LocalTrailers` | [GetLocalTrailers](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L416) | Partially implemented | [extras::local_trailers](../../server/src/api.rs#L333) | Authorized local trailers from movie and series folders with the supported names. |
| GET | `/Users/{userId}/Items/{itemId}/LocalTrailers` | [GetLocalTrailersLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L450) | Partially implemented | [extras::user_local_trailers](../../server/src/api.rs#L335) | Legacy user-scoped alias for the supported local trailers. |
| GET | `/Items/{itemId}/SpecialFeatures` | [GetSpecialFeatures](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L466) | Partially implemented | [extras::special_features](../../server/src/api.rs#L334) | Authorized local special features from movie and series folders with the supported names. |
| GET | `/Users/{userId}/Items/{itemId}/SpecialFeatures` | [GetSpecialFeaturesLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L502) | Partially implemented | [extras::user_special_features](../../server/src/api.rs#L339) | Legacy user-scoped alias for the supported local special features. |
| GET | `/Items/Latest` | [GetLatestMedia](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L527) | Partially implemented | [latest](../../server/src/api.rs#L234) | Latest entries for supported catalog types. Upstream grouping and options have broader coverage. |
| GET | `/Users/{userId}/Items/Latest` | [GetLatestMediaLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserLibraryController.cs#L619) | Not implemented | — | No matching handler. |

## UserViews

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/UserViews` | [GetUserViews](../../original/jellyfin/Jellyfin.Api/Controllers/UserViewsController.cs#L65) | Partially implemented | [views](../../server/src/api.rs#L232) | Named authorized libraries. Upstream virtual views, grouping options and types are incomplete. |
| GET | `/Users/{userId}/Views` | [GetUserViewsLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserViewsController.cs#L107) | Not implemented | — | No matching handler. |
| GET | `/UserViews/GroupingOptions` | [GetGroupingOptions](../../original/jellyfin/Jellyfin.Api/Controllers/UserViewsController.cs#L128) | Not implemented | — | No matching handler. |
| GET | `/Users/{userId}/GroupingOptions` | [GetGroupingOptionsLegacy](../../original/jellyfin/Jellyfin.Api/Controllers/UserViewsController.cs#L163) | Not implemented | — | No matching handler. |

## VideoAttachments

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Videos/{videoId}/{mediaSourceId}/Attachments/{index}` | [GetAttachment](../../original/jellyfin/Jellyfin.Api/Controllers/VideoAttachmentsController.cs#L50) | Partially implemented | [font_attachment](../../server/src/api.rs#L388) | Recognized subtitle font attachments only. |

## Videos

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Videos/{itemId}/AdditionalParts` | [GetAdditionalPart](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L94) | Not implemented | — | No matching handler. |
| DELETE | `/Videos/{itemId}/AlternateSources` | [DeleteAlternateSources](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L139) | Not implemented | — | No matching handler. |
| POST | `/Videos/MergeVersions` | [MergeVersions](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L183) | Not implemented | — | No matching handler. |
| GET | `/Videos/{itemId}/stream` | [GetVideoStream](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L314) | Partially implemented | [video](../../server/src/api.rs#L379) | Static direct play and byte ranges. Dynamic encoding uses HLS. Static source with a matching extension. |
| HEAD | `/Videos/{itemId}/stream` | [GetVideoStream](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L315) | Partially implemented | [video](../../server/src/api.rs#L379) | Static direct play and byte ranges. Dynamic encoding uses HLS. Static source with a matching extension. |
| GET | `/Videos/{itemId}/stream.{container}` | [GetVideoStreamByContainer](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L552) | Partially implemented | [video](../../server/src/api.rs#L379) | Static direct play and byte ranges. Dynamic encoding uses HLS. Static source with a matching extension. |
| HEAD | `/Videos/{itemId}/stream.{container}` | [GetVideoStreamByContainer](../../original/jellyfin/Jellyfin.Api/Controllers/VideosController.cs#L553) | Partially implemented | [video](../../server/src/api.rs#L379) | Static direct play and byte ranges. Dynamic encoding uses HLS. Static source with a matching extension. |

## Years

| Method | Upstream path | Upstream action | Rust status | Rust handler | Coverage or gap |
| --- | --- | --- | --- | --- | --- |
| GET | `/Years` | [GetYears](../../original/jellyfin/Jellyfin.Api/Controllers/YearsController.cs#L72) | Not implemented | — | No matching handler. |
| GET | `/Years/{year}` | [GetYear](../../original/jellyfin/Jellyfin.Api/Controllers/YearsController.cs#L173) | Not implemented | — | No matching handler. |

## Rust router bindings

| Method | Rust path | Rust handler | Status | Matched upstream above | Behavior |
| --- | --- | --- | --- | --- | --- |
| GET | `/system/info/public` | [public_info](../../server/src/api.rs#L177) | Implemented | Yes | Returns server identity and compatibility version. Startup is pending for a claimed setup browser. |
| GET | `/system/info` | [system_info](../../server/src/api.rs#L178) | Partially implemented | Yes | Basic identity and library monitoring capability for user sessions or a maintenance API key. Upstream installation, restart, update, storage and device state is missing. |
| GET | `/system/endpoint` | [endpoint](../../server/src/api.rs#L179) | Partially implemented | Yes | Peer-based local/LAN estimate. No configurable subnets or trusted proxy mapping. |
| GET | `/system/configuration/encoding` | [inline](../../server/src/api.rs#L180) | Partially implemented | Yes | Fixed fallback-font flag only. |
| GET | `/users/public` | [accounts::public_users](../../server/src/api.rs#L184) | Not implemented | Yes | Always empty. There is no public user picker data. |
| POST | `/users/authenticatebyname` | [accounts::sign_in](../../server/src/api.rs#L185) | Implemented | Yes | Password login creates a per-device bearer session. |
| GET | `/users/me` | [accounts::me](../../server/src/api.rs#L186) | Implemented | Yes | Returns current authenticated user and settings. |
| POST | `/users/new` | [accounts::create](../../server/src/api.rs#L187) | Implemented | Yes | Administrator creates a local account. |
| GET | `/users` | [accounts::users](../../server/src/api.rs#L188) | Partially implemented | Yes | Administrator user list with limited filters and policy fields. |
| POST | `/users` | [accounts::update](../../server/src/api.rs#L188) | Partially implemented | Yes | Supported local account fields only. |
| GET | `/users/{user}` | [accounts::user](../../server/src/api.rs#L189) | Partially implemented | Yes | Self or administrator lookup with a reduced user DTO. |
| POST | `/users/{user}` | [accounts::update](../../server/src/api.rs#L189) | Partially implemented | Yes | Supported local account fields only. |
| DELETE | `/users/{user}` | [accounts::remove](../../server/src/api.rs#L189) | Implemented | Yes | Administrator removes the account and revokes access. |
| POST | `/users/password` | [accounts::password](../../server/src/api.rs#L195) | Implemented | Yes | Self and administrator password changes with session revocation. |
| POST | `/users/{user}/password` | [accounts::password](../../server/src/api.rs#L196) | Implemented | Yes | Self and administrator password changes with session revocation. |
| POST | `/users/configuration` | [accounts::save_playback_preferences](../../server/src/api.rs#L197) | Partially implemented | Yes | Supported playback preferences only. Remaining upstream user configuration fields are ignored. |
| POST | `/users/{user}/configuration` | [accounts::save_playback_preferences](../../server/src/api.rs#L201) | Partially implemented | Yes | Supported playback preferences only. Remaining upstream user configuration fields are ignored. |
| POST | `/users/{user}/policy` | [accounts::save_policy](../../server/src/api.rs#L205) | Partially implemented | Yes | Admin, disabled, library ACL, downloads, collection management, SyncPlay and transcoding policy. Other policies are absent. |
| GET | `/auth/providers` | [accounts::auth_providers](../../server/src/api.rs#L206) | Partially implemented | Yes | Single built-in provider. No authentication provider extensions. |
| GET | `/auth/keys` | [service_keys::list](../../server/src/api.rs#L207) | Partially implemented | Yes | Signed-in administrator lists recoverable service keys on Unix. A service key cannot manage keys. |
| POST | `/auth/keys` | [service_keys::create](../../server/src/api.rs#L207) | Partially implemented | Yes | Signed-in administrator issues a scoped maintenance key on Unix. |
| DELETE | `/auth/keys/{key}` | [service_keys::revoke](../../server/src/api.rs#L213) | Partially implemented | Yes | Signed-in administrator revokes the named key on Unix. Revocation is idempotent. |
| GET | `/auth/passwordresetproviders` | [accounts::password_reset_providers](../../server/src/api.rs#L218) | Not implemented | Yes | Returns a provider descriptor, while password recovery endpoints are absent. |
| GET | `/system/configuration/network` | [accounts::network_config](../../server/src/api.rs#L222) | Partially implemented | — | Fixed remote-access field only. No read/write upstream network settings. |
| GET | `/localization/cultures` | [setup::cultures](../../server/src/api.rs#L226) | Implemented | Yes | Language culture list used by metadata and subtitle selectors. |
| GET | `/localization/countries` | [setup::countries](../../server/src/api.rs#L227) | Partially implemented | Yes | United States setup default only. Other callers receive the empty compatibility list. |
| GET | `/localization/options` | [setup::localization_options](../../server/src/api.rs#L228) | Partially implemented | Yes | English (United States) startup localization option only. |
| GET | `/users/{user}/items` | [library::user_items](../../server/src/api.rs#L229) | Partially implemented | Yes | Viewer-scoped browse of supported catalog types and query options. |
| GET | `/users/{user}/items/{id}` | [user_item](../../server/src/api.rs#L230) | Partially implemented | Yes | Viewer-scoped detail for supported catalog types. |
| GET | `/users/{user}/items/{id}/intros` | [user_intros](../../server/src/api.rs#L231) | Not implemented | Yes | Always empty after scope check. |
| GET | `/userviews` | [views](../../server/src/api.rs#L232) | Partially implemented | Yes | Named authorized libraries. Upstream virtual views, grouping options and types are incomplete. |
| GET | `/items` | [items](../../server/src/api.rs#L233) | Partially implemented | Yes | Supported media types with paging, term, sort, facets and alphabet. Video facets include genre, year, audio and subtitle language. Full upstream query contract is larger. |
| GET | `/items/latest` | [latest](../../server/src/api.rs#L234) | Partially implemented | Yes | Latest entries for supported catalog types. Upstream grouping and options have broader coverage. |
| GET | `/items/filters` | [filters](../../server/src/api.rs#L235) | Partially implemented | Yes | Genres and years. Tags and official ratings are empty. |
| GET | `/items/filters2` | [language_filters](../../server/src/api.rs#L236) | Partially implemented | Yes | Genre IDs and Name/Value audio/subtitle language options. Show and season options include descendant video tracks. Tags are empty. |
| GET | `/items/{id}` | [item](../../server/src/api.rs#L237) | Partially implemented | Yes | Supported media types and DTO fields only. |
| POST | `/items/{id}` | [library::edit_metadata](../../server/src/api.rs#L237) | Partially implemented | Yes | Administrator movie and series title/overview updates plus permitted title and metadata lock updates for collections. Unsupported field changes are rejected. |
| DELETE | `/items/{id}` | [lists::delete_list](../../server/src/api.rs#L237) | Partially implemented | Yes | Deletes a permitted playlist or collection record. Media file deletion remains absent. |
| GET | `/items/{id}/download` | [download](../../server/src/api.rs#L243) | Implemented | Yes | Serves completed file media as an attachment with byte ranges after current library and download permission checks. |
| POST | `/userfavoriteitems/{id}` | [set_favorite](../../server/src/api.rs#L244) | Implemented | Yes | Persists per-user favorite and broadcasts changes. |
| DELETE | `/userfavoriteitems/{id}` | [set_favorite](../../server/src/api.rs#L244) | Implemented | Yes | Persists per-user favorite and broadcasts changes. |
| POST | `/userplayeditems/{id}` | [set_played](../../server/src/api.rs#L248) | Implemented | Yes | Persists the per-user watched state and broadcasts changes. |
| DELETE | `/userplayeditems/{id}` | [set_played](../../server/src/api.rs#L248) | Implemented | Yes | Persists the per-user watched state and broadcasts changes. |
| POST | `/users/{user}/favoriteitems/{id}` | [set_favorite_legacy](../../server/src/api.rs#L249) | Implemented | Yes | Per-user legacy alias. |
| DELETE | `/users/{user}/favoriteitems/{id}` | [set_favorite_legacy](../../server/src/api.rs#L249) | Implemented | Yes | Per-user legacy alias. |
| POST | `/users/{user}/playeditems/{id}` | [set_played_legacy](../../server/src/api.rs#L253) | Implemented | Yes | Per-user legacy alias. |
| DELETE | `/users/{user}/playeditems/{id}` | [set_played_legacy](../../server/src/api.rs#L253) | Implemented | Yes | Per-user legacy alias. |
| POST | `/items/{id}/refresh` | [refresh_item](../../server/src/api.rs#L257) | Partially implemented | Yes | Supported file/catalog/provider refresh. Trickplay and upstream refresh modes are incomplete. |
| GET | `/items/{id}/externalidinfos` | [identify::external_ids](../../server/src/api.rs#L258) | Partially implemented | Yes | Movie and series IDs for enabled providers. Other item types lack upstream provider definitions. |
| POST | `/items/remotesearch/{kind}` | [identify::search](../../server/src/api.rs#L259) | Partially implemented | Yes | Searches enabled movie/series providers with supported name and ID inputs. |
| POST | `/items/remotesearch/apply/{id}` | [identify::apply](../../server/src/api.rs#L260) | Partially implemented | Yes | Validates and persists supported movie/series provider selections across reconciliation. Other media/provider workflows are absent. |
| POST | `/library/refresh` | [tasks::start_library_scan](../../server/src/api.rs#L261) | Implemented | Yes | An administrator or a maintenance API key requests an asynchronous full-library scan. |
| GET | `/library/virtualfolders` | [virtual_folders](../../server/src/api.rs#L262) | Partially implemented | Yes | Named Movies/Shows folders with supported metadata options and persisted real-time monitoring. |
| POST | `/library/virtualfolders` | [library_admin::add](../../server/src/api.rs#L262) | Partially implemented | Yes | Creates Movies/Shows with supported options and real-time monitoring. Setup is limited to operator-approved local roots. |
| DELETE | `/library/virtualfolders` | [library_admin::remove](../../server/src/api.rs#L262) | Implemented | Yes | Removes a configured named library. |
| POST | `/library/virtualfolders/paths` | [library_admin::add_path](../../server/src/api.rs#L268) | Implemented | Yes | Adds a validated local media location to a library. |
| DELETE | `/library/virtualfolders/paths` | [library_admin::remove_path](../../server/src/api.rs#L268) | Implemented | Yes | Removes a local media location from a library. |
| POST | `/library/virtualfolders/libraryoptions` | [library_admin::library_options](../../server/src/api.rs#L272) | Partially implemented | Yes | Persists supported metadata settings, folder locations and real-time monitoring. Other upstream scan, image, subtitle and media options are missing. |
| GET | `/libraries/availableoptions` | [library_admin::available_options](../../server/src/api.rs#L276) | Partially implemented | Yes | Advertises supported types and providers only. |
| GET | `/environment/drives` | [library_admin::drives](../../server/src/api.rs#L280) | Partially implemented | Yes | Browseable filesystem roots; narrower platform and drive enumeration. |
| GET | `/environment/defaultdirectorybrowser` | [library_admin::default_directory_browser](../../server/src/api.rs#L281) | Implemented | Yes | Returns default browse path. |
| GET | `/environment/directorycontents` | [library_admin::directories](../../server/src/api.rs#L285) | Partially implemented | Yes | Local filesystem directory/browser filters. No server-managed network browsing. |
| GET | `/environment/parentpath` | [library_admin::parent_path](../../server/src/api.rs#L289) | Implemented | Yes | Returns the parent of a local path. |
| POST | `/environment/validatepath` | [library_admin::validate_path](../../server/src/api.rs#L290) | Partially implemented | Yes | Local library paths. Upstream path-validation modes are broader. |
| GET | `/library/mediafolders` | [media_folders](../../server/src/api.rs#L294) | Partially implemented | Yes | Catalog media folders and permissions for supported types. |
| GET | `/channels` | [empty_admin_page](../../server/src/api.rs#L295) | Not implemented | Yes | Empty compatibility response. No channel system. |
| GET | `/devices` | [accounts::devices](../../server/src/api.rs#L296) | Partially implemented | Yes | Signed-in devices and user attachment. No device profiles/options/info APIs. |
| DELETE | `/devices` | [accounts::revoke_devices](../../server/src/api.rs#L296) | Implemented | Yes | Revokes the selected signed-in devices and their tokens. |
| GET | `/scheduledtasks` | [tasks::scheduled_tasks](../../server/src/api.rs#L300) | Partially implemented | Yes | Administrators and maintenance API keys can read the library scan task. Other upstream tasks are absent. |
| GET | `/scheduledtasks/{id}` | [tasks::scheduled_task](../../server/src/api.rs#L301) | Partially implemented | Yes | Administrators and maintenance API keys can read the library scan task by ID. |
| POST | `/scheduledtasks/{id}/triggers` | [tasks::set_scan_triggers](../../server/src/api.rs#L302) | Partially implemented | Yes | Timer triggers for the library scan. Broader task/trigger support is absent. |
| POST | `/scheduledtasks/running/{id}` | [tasks::start_scan_task](../../server/src/api.rs#L306) | Partially implemented | Yes | Starts the library scan task only. |
| DELETE | `/scheduledtasks/running/{id}` | [tasks::stop_scan_task](../../server/src/api.rs#L306) | Partially implemented | Yes | Stops the library scan task only. |
| GET | `/items/{id}/images` | [artwork::image_infos](../../server/src/api.rs#L310) | Partially implemented | Yes | Primary, backdrop and thumb records with uploaded override information. Other image types are absent. |
| GET | `/items/{id}/remoteimages/providers` | [artwork::remote_providers](../../server/src/api.rs#L311) | Not implemented | Yes | Always empty. No manual remote image provider browser. |
| GET | `/items/{id}/images/{kind}` | [image](../../server/src/api.rs#L315) | Partially implemented | Yes | Supported catalog artwork with a subset of scaling and image types. |
| POST | `/items/{id}/images/{kind}` | [artwork::upload](../../server/src/api.rs#L315) | Partially implemented | Yes | Primary or single Backdrop override for local Movies/Shows. Supports PNG, JPEG and WebP. |
| DELETE | `/items/{id}/images/{kind}` | [artwork::delete_uploaded](../../server/src/api.rs#L315) | Partially implemented | Yes | Removes the uploaded Primary or Backdrop override and reveals indexed art. |
| GET | `/items/{id}/images/{kind}/{index}` | [indexed_image](../../server/src/api.rs#L321) | Partially implemented | Yes | Supported indexed catalog artwork, primarily backdrops. |
| POST | `/items/{id}/images/{kind}/{index}` | [artwork::upload_indexed](../../server/src/api.rs#L321) | Partially implemented | Yes | Primary or Backdrop override at index zero. |
| DELETE | `/items/{id}/images/{kind}/{index}` | [artwork::delete_uploaded_indexed](../../server/src/api.rs#L321) | Partially implemented | Yes | Removes the uploaded Primary or Backdrop override at index zero. |
| GET | `/items/{id}/ancestors` | [ancestors](../../server/src/api.rs#L327) | Implemented | Yes | Returns authorized catalog ancestry. |
| GET | `/items/{id}/collections` | [lists::collections_of](../../server/src/api.rs#L328) | Partially implemented | Yes | Lists collections containing an accessible item. |
| GET | `/items/{id}/similar` | [library::similar](../../server/src/api.rs#L329) | Partially implemented | Yes | Authorized same-type Movies/Shows matches using local genres and movie cast/director evidence. Online providers and other item kinds are outside this slice. |
| GET | `/mediasegments/{id}` | [media_segments::get](../../server/src/api.rs#L330) | Partially implemented | Yes | Authorized segment queries with type filters for indexed local movie and episode sidecars. Providers and detection tasks are absent. |
| GET | `/movies/{id}/similar` | [library::similar](../../server/src/api.rs#L331) | Partially implemented | Yes | Authorized same-type Movies/Shows matches using local genres and movie cast/director evidence. Online providers and other item kinds are outside this slice. |
| GET | `/shows/{id}/similar` | [library::similar](../../server/src/api.rs#L332) | Partially implemented | Yes | Authorized same-type Movies/Shows matches using local genres and movie cast/director evidence. Online providers and other item kinds are outside this slice. |
| GET | `/items/{id}/localtrailers` | [extras::local_trailers](../../server/src/api.rs#L333) | Partially implemented | Yes | Authorized local trailers from movie and series folders with the supported names. |
| GET | `/items/{id}/specialfeatures` | [extras::special_features](../../server/src/api.rs#L334) | Partially implemented | Yes | Authorized local special features from movie and series folders with the supported names. |
| GET | `/users/{user}/items/{id}/localtrailers` | [extras::user_local_trailers](../../server/src/api.rs#L335) | Partially implemented | Yes | Legacy user-scoped alias for the supported local trailers. |
| GET | `/users/{user}/items/{id}/specialfeatures` | [extras::user_special_features](../../server/src/api.rs#L339) | Partially implemented | Yes | Legacy user-scoped alias for the supported local special features. |
| GET | `/items/{id}/intros` | [empty_item_page](../../server/src/api.rs#L343) | Not implemented | Yes | Empty compatibility response after item authorization. |
| GET | `/items/{id}/thememedia` | [theme_media](../../server/src/api.rs#L344) | Not implemented | Yes | Always empty theme song, video and soundtrack results. |
| GET | `/useritems/resume` | [resume](../../server/src/api.rs#L345) | Partially implemented | Yes | Real resume data for supported video types with narrower filters. |
| GET | `/shows/nextup` | [next_up](../../server/src/api.rs#L346) | Partially implemented | Yes | Real per-series next episodes with supported options and catalog scope. |
| GET | `/shows/{id}/seasons` | [seasons](../../server/src/api.rs#L347) | Partially implemented | Yes | Catalog seasons with narrower options and fields. |
| GET | `/shows/{id}/episodes` | [episodes](../../server/src/api.rs#L348) | Partially implemented | Yes | Catalog episodes with paging and season selection; narrower options and fields. |
| GET | `/studios` | [empty_page](../../server/src/api.rs#L349) | Not implemented | Yes | Always empty compatibility response. |
| GET | `/artists` | [empty_page](../../server/src/api.rs#L350) | Not implemented | Yes | Always empty compatibility response. |
| GET | `/persons` | [library::persons](../../server/src/api.rs#L351) | Partially implemented | Yes | People derived from supported catalog credits. No full person/provider catalog. |
| GET | `/genres` | [library::genres](../../server/src/api.rs#L352) | Partially implemented | Yes | Video genre browse. Music genres and upstream name-based detail APIs are absent. |
| GET | `/getutctime` | [syncplay::utc_time](../../server/src/api.rs#L353) | Implemented | Yes | Returns UTC clock used by SyncPlay. |
| GET | `/syncplay/list` | [syncplay::list](../../server/src/api.rs#L354) | Implemented | Yes | Lists permitted groups. |
| GET | `/syncplay/{action}` | [syncplay::get_group](../../server/src/api.rs#L355) | Implemented | Yes | Returns visible group by ID. |
| POST | `/syncplay/{action}` | [syncplay::action](../../server/src/api.rs#L355) | Implemented | Yes | Group lifecycle, queue, transport and readiness actions listed above. Repeat and shuffle are separate missing upstream routes. |
| GET | `/displaypreferences/{id}` | [preference](../../server/src/api.rs#L359) | Implemented | Yes | Reads per-user/per-client display preferences with defaults. |
| POST | `/displaypreferences/{id}` | [save_preference](../../server/src/api.rs#L359) | Implemented | Yes | Persists per-user/per-client display preferences. |
| GET | `/items/{id}/playbackinfo` | [playback_info_get](../../server/src/api.rs#L363) | Partially implemented | Yes | Video source negotiation for supported media, profiles and policy. |
| POST | `/items/{id}/playbackinfo` | [playback_info_post](../../server/src/api.rs#L363) | Partially implemented | Yes | Video negotiation for supported profiles, stream choices and policies. |
| GET | `/videos/{id}/master.m3u8` | [hls::master](../../server/src/api.rs#L367) | Partially implemented | Yes | Supported video plans and adaptive rungs. Upstream profile/packaging matrix is broader. |
| GET | `/videos/{id}/main.m3u8` | [hls::main](../../server/src/api.rs#L368) | Partially implemented | Yes | Serves generated video HLS playlist. Upstream container, codec and live options are broader. |
| GET | `/videos/{id}/hls1/main/{file}` | [hls::media](../../server/src/api.rs#L369) | Partially implemented | Yes | Generated video segments and initialization assets. |
| GET | `/videos/{id}/trickplay/{width}/tiles.m3u8` | [trickplay::manifest](../../server/src/api.rs#L370) | Partially implemented | Yes | Authorized image-only HLS manifest for the supported local video layout. |
| GET | `/videos/{id}/trickplay/{width}/{file}` | [trickplay::tile](../../server/src/api.rs#L374) | Partially implemented | Yes | Generates or serves an authorized 320-wide JPEG tile for the current local video version. |
| DELETE | `/videos/activeencodings` | [hls::stop_encoding](../../server/src/api.rs#L378) | Implemented | Yes | Stops the authorized playback-managed encoding job. |
| GET | `/videos/{id}/{file}` | [video](../../server/src/api.rs#L379) | Partially implemented | Yes | Static direct play and byte ranges. Dynamic encoding uses HLS. |
| GET | `/videos/{id}/{source}/subtitles/{index}/{file}` | [subtitle](../../server/src/api.rs#L380) | Partially implemented | Yes | External text plus supported embedded ASS and text delivery. No arbitrary time slicing or subtitle HLS. |
| GET | `/videos/{id}/{source}/subtitles/{index}/0/{file}` | [subtitle](../../server/src/api.rs#L384) | Partially implemented | Yes | External text plus supported embedded ASS and text delivery. No arbitrary time slicing or subtitle HLS. |
| GET | `/videos/{id}/{source}/attachments/{index}` | [font_attachment](../../server/src/api.rs#L388) | Partially implemented | Yes | Recognized subtitle font attachments only. |
| GET | `/playback/bitratetest` | [bitrate_test](../../server/src/api.rs#L392) | Implemented | Yes | Returns bounded probe bytes for client bitrate estimation. |
| POST | `/sessions/playing` | [started](../../server/src/api.rs#L393) | Partially implemented | Yes | Tracks self playback for supported media. No remote targets or richer session behavior. |
| GET | `/sessions` | [playback_sessions::sessions](../../server/src/api.rs#L394) | Partially implemented | Yes | Active playback and dashboard rows, and same-account advertised live receiver discovery. |
| GET | `/serverdiagnostics` | [diagnostics::report](../../server/src/api.rs#L395) | Implemented | — | Admin report for active playback, recent errors and library indexing. |
| POST | `/sessions/playing/progress` | [progress](../../server/src/api.rs#L396) | Partially implemented | Yes | Updates progress and resume with supported playback event fields. |
| POST | `/sessions/playing/stopped` | [stopped](../../server/src/api.rs#L397) | Partially implemented | Yes | Updates watch state and resume, and ends supported playback sessions. |
| POST | `/sessions/capabilities` | [remote::capabilities](../../server/src/api.rs#L398) | Partially implemented | Yes | Advertises supported video playback and media control for the caller's session. |
| POST | `/sessions/capabilities/full` | [remote::full_capabilities](../../server/src/api.rs#L399) | Partially implemented | Yes | Stores the caller's video receiver capabilities. |
| POST | `/sessions/{id}/playing` | [remote::play](../../server/src/api.rs#L403) | Partially implemented | Yes | Sends one authorized movie or episode to a live same-account receiver with Play Now. |
| POST | `/sessions/{id}/playing/{command}` | [remote::transport](../../server/src/api.rs#L404) | Partially implemented | Yes | Sends Pause, Unpause, Stop or Seek to an eligible receiver. |
| POST | `/sessions/logout` | [accounts::logout](../../server/src/api.rs#L405) | Implemented | Yes | Revokes the session and cleans up live state. |
| GET | `/socket` | [tasks::socket](../../server/src/api.rs#L406) | Partially implemented | Yes | Keepalive, scan/task, catalog, user-data, SyncPlay and authenticated Play To commands. |
| GET | `/branding/configuration` | [branding](../../server/src/api.rs#L407) | Not implemented | Yes | Fixed blank branding with disabled splash screen. |
| GET | `/branding/css` | [inline](../../server/src/api.rs#L408) | Not implemented | Yes | Always empty CSS. |
| GET | `/quickconnect/enabled` | [inline](../../server/src/api.rs#L412) | Partially implemented | Yes | Quick Connect is always enabled. No administrator switch. |
| POST | `/quickconnect/initiate` | [quick_connect::initiate](../../server/src/api.rs#L413) | Implemented | Yes | Creates a short-lived Quick Connect request. |
| GET | `/quickconnect/connect` | [quick_connect::status](../../server/src/api.rs#L414) | Implemented | Yes | Checks pending/approved state by secret. |
| POST | `/quickconnect/authorize` | [quick_connect::authorize](../../server/src/api.rs#L415) | Implemented | Yes | Authenticated user approves a matching code. |
| POST | `/users/authenticatewithquickconnect` | [quick_connect::authenticate](../../server/src/api.rs#L416) | Implemented | Yes | Redeems the approved request for a local session. |
| GET | `/backup` | [backup::list](../../server/src/api.rs#L420) | Implemented | Yes | Lists administrator-visible Rust backup manifests. |
| POST | `/backup/create` | [backup::create](../../server/src/api.rs#L421) | Partially implemented | Yes | Creates a Rust-format online database and uploaded-poster backup. Optional upstream archive sections are unsupported. |
| GET | `/backup/manifest` | [backup::manifest](../../server/src/api.rs#L422) | Implemented | Yes | Inspects a managed Rust backup by filename or the listed path. |
| GET | `/backup/download` | [backup::download](../../server/src/api.rs#L423) | Implemented | — | Rust extension. Streams a managed backup attachment for administrators. |
| GET | `/items/{id}/metadataeditor` | [library::metadata_editor](../../server/src/api.rs#L424) | Partially implemented | Yes | Movie and series editor configuration for the title/overview workflow. Other settings and writable external ID fields are absent. |
| POST | `/videos/{id}/subtitles` | [subtitle_management::upload](../../server/src/api.rs#L425) | Partially implemented | Yes | Admin uploads validated UTF-8 SRT to an indexed movie or episode. Other formats and delegated permission are absent. |
| DELETE | `/videos/{id}/subtitles/{index}` | [subtitle_management::remove](../../server/src/api.rs#L430) | Partially implemented | Yes | Admin removes a service-owned subtitle by stream index. Indexed library sidecars remain read-only. |
| GET | `/items/{id}/remotesearch/subtitles/{value}` | [subtitle_management::search](../../server/src/api.rs#L434) | Partially implemented | Yes | Admin searches opt-in Open Subtitles for movies and episodes with optional fingerprint-match filtering. |
| POST | `/items/{id}/remotesearch/subtitles/{value}` | [subtitle_management::download](../../server/src/api.rs#L434) | Partially implemented | Yes | Admin saves a recent Open Subtitles result for the same indexed media source as managed SRT. |
| GET | `/search/hints` | [library::search_hints](../../server/src/api.rs#L438) | Partially implemented | Yes | Authorized Movie, Series and Episode title hints with type/parent scope and stable paging. Named entities, other media types and program flags are absent. |
| POST | `/playlists` | [lists::create_playlist](../../server/src/api.rs#L439) | Partially implemented | Yes | Creates a public or private video playlist with scoped media and optional collaborator roles. |
| GET | `/playlists/{id}` | [lists::get_playlist](../../server/src/api.rs#L440) | Partially implemented | Yes | Returns visible playlist metadata and accessible member IDs. |
| POST | `/playlists/{id}` | [lists::update_playlist](../../server/src/api.rs#L440) | Partially implemented | Yes | Updates playlist name, visibility and visible member order. Collaborator changes require ownership. |
| GET | `/playlists/{id}/items` | [lists::playlist_items](../../server/src/api.rs#L444) | Partially implemented | Yes | Returns paged authorized members and stable occurrence IDs. |
| POST | `/playlists/{id}/items` | [lists::playlist_members](../../server/src/api.rs#L444) | Partially implemented | Yes | Appends or removes video occurrences by entry ID with playlist write authorization. |
| DELETE | `/playlists/{id}/items` | [lists::playlist_members](../../server/src/api.rs#L444) | Partially implemented | Yes | Appends or removes video occurrences by entry ID with playlist write authorization. |
| POST | `/playlists/{id}/items/{entry}/move/{index}` | [lists::move_entry](../../server/src/api.rs#L450) | Partially implemented | Yes | Moves a named occurrence in visible order with an optional native precondition. |
| GET | `/playlists/{id}/users` | [lists::playlist_users](../../server/src/api.rs#L454) | Implemented | Yes | Owner can list collaborators and their roles. |
| GET | `/playlists/{id}/users/{user}` | [lists::playlist_user](../../server/src/api.rs#L455) | Implemented | Yes | Reads a permitted user's playlist role. |
| POST | `/playlists/{id}/users/{user}` | [lists::set_playlist_user](../../server/src/api.rs#L455) | Implemented | Yes | Owner can set viewer/editor permission for an active account. |
| DELETE | `/playlists/{id}/users/{user}` | [lists::remove_playlist_user](../../server/src/api.rs#L455) | Implemented | Yes | Owner can revoke a collaborator. |
| POST | `/playlists/{id}/share` | [lists::invite](../../server/src/api.rs#L461) | Implemented | — | Rust extension. Owner can share with an active account by exact username. |
| POST | `/collections` | [lists::create_collection](../../server/src/api.rs#L462) | Partially implemented | Yes | Creates a managed video collection with the independent collection permission. |
| POST | `/collections/{id}/items` | [lists::collection_members](../../server/src/api.rs#L463) | Partially implemented | Yes | Permitted collection membership changes, including deduplicated additions. |
| DELETE | `/collections/{id}/items` | [lists::collection_members](../../server/src/api.rs#L463) | Partially implemented | Yes | Permitted collection membership changes, including deduplicated additions. |
| GET | `/system/ping` | [health::ping](../../server/src/api.rs#L467) | Implemented | Yes | Stock application name as plain text. |
| POST | `/system/ping` | [health::ping](../../server/src/api.rs#L467) | Implemented | Yes | Stock application name as plain text. |
| GET | `/health` | [health::health](../../server/src/api.rs#L468) | Implemented | Yes | SQLite liveness check with stock Healthy/Unhealthy response. |
| GET | `/setup` | [setup::entry](../../server/src/api.rs#L469) | Implemented | — | Rust extension. No-store bootstrap entry exchanges the fragment via POST. |
| POST | `/setup` | [setup::claim](../../server/src/api.rs#L469) | Implemented | — | Rust extension. Validates the one-time private capability and issues the setup cookie. |
| GET | `/startup/configuration` | [setup::configuration](../../server/src/api.rs#L475) | Partially implemented | Yes | Claimed browser reads the wizard configuration with supported locale defaults. |
| POST | `/startup/configuration` | [setup::configure](../../server/src/api.rs#L475) | Partially implemented | Yes | Wizard form saves transient setup choices. Durable naming and defaults remain operator configuration. |
| GET | `/startup/user` | [setup::user](../../server/src/api.rs#L479) | Implemented | Yes | Claimed browser reads the current first-user name. |
| POST | `/startup/user` | [setup::create_user](../../server/src/api.rs#L479) | Implemented | Yes | Atomically creates the password-protected first administrator. |
| GET | `/startup/firstuser` | [setup::user](../../server/src/api.rs#L480) | Implemented | Yes | Claimed browser reads the current first-user name. |
| POST | `/startup/remoteaccess` | [setup::remote_access](../../server/src/api.rs#L481) | Partially implemented | Yes | Completes the wizard step while leaving deployment network policy under operator control. |
| POST | `/startup/complete` | [setup::complete](../../server/src/api.rs#L482) | Implemented | Yes | Retires setup authorization and starts library indexing. |
| GET | `/health/ready` | [health::readiness](../../server/src/api.rs#L483) | Implemented | — | Rust extension. Reports account availability and activity of the main library scan. |
| GET | `/` | [web_redirect](../../server/src/api.rs#L486) | Implemented | Yes | Redirects to the bundled Web entry point. |
| GET | `/web` | [web_redirect](../../server/src/api.rs#L487) | Implemented | Yes | Redirects to the bundled Web entry point. |
| GET | `/web/` | [web_index](../../server/src/api.rs#L488) | Implemented | Yes | Serves the optional Web build with a diagnostics entry point. |
| GET | `/web/server-diagnostics.html` | [diagnostics::page](../../server/src/api.rs#L489) | Implemented | — | Rust administrator playback and indexing diagnostics UI. |
| GET | `/web/server-diagnostics.js` | [diagnostics::script](../../server/src/api.rs#L490) | Implemented | — | Rust diagnostics UI script. |
| GET | `/web/server-diagnostics.css` | [diagnostics::styles](../../server/src/api.rs#L491) | Implemented | — | Rust diagnostics UI stylesheet. |
| GET | `/web/{*path}` | [web_asset](../../server/src/api.rs#L492) | Implemented | Yes | Serves assets from the configured Web directory. |
