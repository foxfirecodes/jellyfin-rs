# Run Jellyfin Rust in Docker

The Linux amd64 image listens on port 8096. It includes stock Jellyfin Web 12.4 and Jellyfin FFmpeg and FFprobe 8.1.3 from the pinned reference image. It runs as UID/GID 1000 by default and uses software transcoding. The image sets `JELLYFIN_RS_DATA_DIR=/data` for `serve` and `add-user`, and `JELLYFIN_RS_WEB_DIR=/usr/share/jellyfin/web` and `JELLYFIN_RS_TRANSCODE_DIR=/transcodes` for `serve`. Set the environment variables to override the image defaults. CLI flags take precedence over the environment.

## Build and tag

From the root of the checkout, build the committed source for both the standard deployment tag and a revision tag.

```sh
mise run docker:build
image=ghcr.io/foxfirecodes/jellyfin-rs:latest
```

To publish from `main`, sign in to GHCR with package write access and run `mise run docker:push`. The task publishes `:sha-<full commit>`, promotes its manifest to `:latest`, and verifies both anonymously. Retrying reuses an already-published revision tag. Compose can follow `:latest` with a normal pull or pin the manifest digest for an exact deployment. [GitHub Container Registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry)

On the local release checkout, `mise run docker:auto-publish -- enable` installs or reuses the post-commit hook. Commits on `main` that change the Docker build inputs or server build script publish automatically. Documentation and client changes outside the Docker context skip the build. The build uses the committed tree. This checkout and its worktrees serialize releases, and an older revision leaves a newer `:latest` in place. Run `mise run docker:push` to retry from `main`, or use `mise run docker:auto-publish -- disable` to turn off server publishing independently of Android.

## Compose with Traefik

Copy [compose.example.yaml](compose.example.yaml) to your deployment directory and set these values in its Compose environment. Use absolute host paths for the binds. The external network and HTTPS entrypoint are those of your existing Traefik instance. The router uses Traefik's TLS configuration. If your setup selects an ACME resolver on each router, add the `traefik.http.routers.jellyfin-rs.tls.certresolver` label with its name. The proxy routes to container port 8096, so the service needs no host port mapping.

```dotenv
JELLYFIN_IMAGE=ghcr.io/foxfirecodes/jellyfin-rs:latest
JELLYFIN_HOSTNAME=jellyfin-rs.example.test
TRAEFIK_NETWORK=proxy
TRAEFIK_HTTPS_ENTRYPOINT=websecure
JELLYFIN_UID=1000
JELLYFIN_GID=1000
JELLYFIN_MEDIA=/srv/media
JELLYFIN_DATA=/srv/jellyfin-rs/config
JELLYFIN_TRANSCODES=/srv/jellyfin-rs/cache
```

Create the data and cache directories before starting Compose and give the selected UID/GID read and write access. Give it read and traverse access to the media tree. The container mounts the media read-only. Use the managed backup workflow to capture the running service's accounts, library configuration and watch state from `/data`. `/transcodes` is disk-backed job scratch and can be cleared while the server is stopped. Bare-metal `serve` can use `--transcode-dir` to separate this scratch as well.

Create the first admin and start the service from the deployment directory.

```sh
read -rs -p 'Jellyfin admin password: ' jellyfin_password
printf '\n'
printf '%s\n' "$jellyfin_password" | docker compose run --rm --no-deps -T jellyfin \
  add-user --admin admin
unset jellyfin_password
docker compose up -d jellyfin
```

Sign in at `https://jellyfin-rs.example.test/web/`. In **Dashboard → Libraries → Add Media Library**, add each folder by its container path. For example, use **Movies** for `/media/Movies` and **Shows** for `/media/Shows` and `/media/Anime`. Give each library its own name. Use the card's **⋯ → Scan library** to scan that library, or **Scan All Libraries** to scan every root. For a deployment that binds media at `/library`, use the matching `/library/…` paths. [Server behavior](../specs/media-server.md#named-libraries)

Use **Dashboard → Users → Add User** to create additional accounts and select their libraries. The same dashboard manages their passwords, administrator role, disabled status and SyncPlay access. [Account behavior](../specs/media-server.md#account-management)

### Browser bootstrap

As an alternative to `add-user --admin`, use a one-off container with a fresh data directory and a loopback-published port. Run as the same UID/GID and use the same media mounts you intend to use in Compose.

```sh
docker run --rm --user 1000:1000 -p 127.0.0.1:8096:8096 \
  --mount type=bind,source=/srv/jellyfin-rs/config,target=/data \
  --mount type=bind,source=/srv/jellyfin-rs/cache,target=/transcodes \
  --mount type=bind,source=/srv/media,target=/media,readonly \
  "$image" serve --listen 0.0.0.0:8096 --setup --setup-media-root /media
```

Read `setup-capability` from the host data mount and open `http://127.0.0.1:8096/setup#CAPABILITY` privately in your browser. Add the first administrator and libraries, finish the wizard, then stop the one-off container and start the regular service with the same data and media binds. Keep bootstrap on a trusted operator connection. If an administrator uses an HTTPS reverse proxy for setup, keep Web and the setup endpoints on the same origin and preserve the original `Host` header. Forwarded headers confer no setup authorization. The wizard's remote-access step leaves network exposure under operator control. [Setup and interrupted recovery](../specs/media-server.md#browser-first-run-setup)

## Startup and logs

HTTP and sign-in become available while configured libraries reconcile. The server restores its saved browse data from `/data/server.db`. New media appears as it is verified, including episodes in Shows or Anime. Open **Dashboard → Scheduled Tasks → Scan Media Library** to check progress. A fresh library may be temporarily empty. A replaced file may be visible before its new media version is ready to play.

Use `GET /health` for the HTTP and database liveness check and `GET /health/ready` to check that accounts can sign in. A ready server can report `Indexing: true` while media is being loaded. [Probe responses](../specs/media-server.md#startup-and-readiness)

```sh
docker compose logs --timestamps --tail=100 --follow jellyfin-rs
```

Use your Compose service name in the command. The supplied example uses `jellyfin`. The logs include listener readiness, library scan counts and durations, and the shutdown signal and completion. To include filenames and media tool errors for a troubleshooting run, add `JELLYFIN_RS_LOG: debug` to the service's `environment` and recreate it. Treat debug logs as private.

## Backup and recovery

Use **Dashboard → Backups → Create Backup** with the default options to capture the running service. The archive appears under `backups/` in the data bind. Copy it to private storage outside that bind. An administrator can also download it over the API using the backup filename displayed in Web.

```sh
umask 077
curl --fail --get 'https://jellyfin-rs.example.test/Backup/Download' \
  --header "X-Emby-Token: $jellyfin_admin_token" \
  --data-urlencode 'path=jellyfin-rust-backup-ID.tar.gz' \
  --output jellyfin-rust-backup-ID.tar.gz
```

For container recovery, bind the archive read-only and bind the **parent** of the new data directory. Use the original service UID/GID, and ensure that account can write to the parent. Use a pinned Rust server image that supports the archive's schema. The directory named `recovered` must not exist.

```sh
docker run --rm --user 1000:1000 \
  --mount type=bind,source=/srv/backups/jellyfin-rust-backup-ID.tar.gz,target=/backup.tar.gz,readonly \
  --mount type=bind,source=/srv/jellyfin-rs,target=/restore \
  "$image" restore --archive /backup.tar.gz --data /restore/recovered
```

For cutover, stop the old instance, set `JELLYFIN_DATA` to `/srv/jellyfin-rs/recovered`, and start Compose with the original media mounts and service configuration. Remount the original media roots at their original container paths to satisfy the saved root identity. Back up the Compose configuration, secrets and media separately. Accounts keep their passwords and must sign in again. [Archive contents and recovery behavior](../specs/media-server.md#managed-backups-and-restore)

## Linux hardware transcoding

The image can use a Linux render node for supported video transcodes, including Intel integrated graphics through VA-API. Get the node's group ID with `stat -c '%g' /dev/dri/renderD128` and add these settings to the service. Use that numeric group ID for `RENDER_GID`.

```yaml
devices:
  - /dev/dri/renderD128:/dev/dri/renderD128
group_add:
  - "${RENDER_GID}"
command: ["serve", "--listen", "0.0.0.0:8096", "--vaapi-device", "/dev/dri/renderD128"]
```

Retain any other required `serve` flags. The startup log shows whether VA-API initialized and native HDR tone mapping passed its probe. Direct Play and stream copy serve existing video. For video encoding, the server uses the device for supported stages and keeps AAC and muxing on the CPU. [Transcoding behavior](../specs/media-server.md)

## Online metadata

To enable TMDB, save its **API Read Access Token** in a private file readable by the server UID. Mount it read-only using a Compose secret and add the following to the existing Compose file. [TMDB application authentication](https://developer.themoviedb.org/docs/authentication-application)

```yaml
services:
  jellyfin:
    environment:
      JELLYFIN_RS_TMDB_TOKEN_FILE: /run/secrets/tmdb_read_token
    secrets:
      - tmdb_read_token
secrets:
  tmdb_read_token:
    file: ./secrets/tmdb-read-token
```

After recreating the `jellyfin-rs` service, use **Dashboard → Libraries → Scan All Libraries** when the startup scan is idle. For one movie, use its **⋯ → Refresh metadata → Search for missing metadata** action, then reopen the details page after the item refresh completes. Movies, Shows and Anime can use online titles, overviews and artwork wherever local fields are missing. The server looks up names and years and stores results under `/data/tmdb-v1`. Keep the token file out of Git. Fresh lookups require outbound HTTPS to the TMDB API and image CDN. `docker compose logs --tail=100 jellyfin-rs` shows the lookup outcome. `JELLYFIN_RS_LOG=debug` adds the exact search title and year to those private logs. [Matching, refresh and caching behavior](../specs/media-server.md#online-metadata)

### Series metadata providers

In stock Jellyfin Web, open **Dashboard → Libraries → ⋯ → Manage library**. For Anime, put **AniList** first under **Metadata downloaders (TV Shows)** and enable **TheTVDB** under **Metadata downloaders (Episodes)**. For Shows, you can put **TheTVDB** first under **TV Shows** as well. Keep **TheMovieDb** enabled for fallback if you configured its token. Save, then scan the library. Settings are stored in `server.db` and take effect without a restart.

**Identify** on a series accepts the IDs of its enabled series providers. Each library opts in before any titles are sent to AniList or TheTVDB. Media can stay mounted read-only. Cached series artwork lives under `/data/series-metadata-v1`.

An AniList series keeps its title, overview and artwork from AniList. TheTVDB supplies episode titles, summaries, dates and stills where the bundled AniBridge index gives a single aired episode. Group files under the folder for their AniList entry and use that entry's episode numbering for a flat folder or Season 1. An explicitly filed later season or special can use its mapped TheTVDB aired numbers. Local NFO metadata and artwork take precedence. [Episode mapping rules](../specs/media-server.md#thetvdb-and-anilist-for-shows)

Recurring library scans are opt-in under **Dashboard → Scheduled Tasks → Scan Media Library**. Timer runs reconcile the files and look up eligible metadata gaps. A healthy saved item makes no provider requests. Use **Replace all metadata** when you want to renew a saved match. [Automatic scan behavior](../specs/media-server.md#automatic-scan-provider-policy)

AniList uses public GraphQL with no credentials. TheTVDB uses the Jellyfin Rust v4 project key included in the server. End users enable it in their library without applying for a key. If the project's access model requires a subscriber PIN, mount the subscriber's private PIN as a readable secret and set `JELLYFIN_RS_TVDB_PIN_FILE` to its container path. A project-licensed key uses no PIN. Maintainers can override the project key privately with `JELLYFIN_RS_TVDB_KEY_FILE` for development and project builds. [TheTVDB project authentication](https://support.thetvdb.com/kb/faq.php?id=81) · [AniList API terms](https://docs.anilist.co/guide/terms-of-use)

## Open Subtitles

The server can search and download SRT subtitles on demand through Open Subtitles for local movies and episodes. Set `JELLYFIN_RS_OPENSUBTITLES_API_KEY`, `JELLYFIN_RS_OPENSUBTITLES_USERNAME` and `JELLYFIN_RS_OPENSUBTITLES_PASSWORD` in the service environment. Each also accepts a `_FILE` suffix that points to a readable secret file and takes precedence over the direct setting. Use an OpenSubtitles.com API key and account. Without a key, the provider is disabled and local uploads still work.

The provider receives the search language and relevant media identifiers, including the media fingerprint when available. The server downloads the selected SRT into its data directory without writing to the library mount. Search and download run only when an authorized administrator requests them. [Managed subtitle editor](../specs/media-server.md#managed-subtitle-editor) · [OpenSubtitles.com API implementation in Jellyfin's plugin](https://github.com/jellyfin/jellyfin-plugin-opensubtitles/blob/v25/Jellyfin.Plugin.OpenSubtitles/OpenSubtitlesHandler/OpenSubtitlesApi.cs)

## Smoke test a local image

With FFmpeg, Chromium, Docker Compose and `traefik:v3.7.12` available locally, run from the repository root.

```sh
umask 077
uv run --script qa/server/docker_image.py "$image" --evidence .private/server-qa/docker-image
```

The test uses disposable media and a loopback HTTPS proxy with Traefik's file provider. It checks stock Web administration and playback, WebSocket delivery, the read-only media mount, transcode scratch cleanup, and library IDs and watch state across container recreation.

Run `uv run --script qa/server/async_startup.py "$image" --evidence .private/server-qa/async-startup` to measure HTTP and stock Web readiness during a held FFprobe, check scan progress and graceful shutdown, and verify media access and saved state after a restart.

Run `uv run --script qa/server/durable_catalogue.py "$image" --legacy LEGACY_IMAGE --evidence .private/server-qa/durable-catalogue` with the prior schema 6 image locally available. It exercises progressive episodes in stock Web, probe reuse, source reconciliation, cancelled indexing and cache recovery.

Run `uv run --script qa/server/library_refresh.py "$image" --evidence .private/server-qa/library-refresh/current` for the stock Web library-card action, scoped indexing, and overlapping requests. Use `--pinned` in place of the image for the Jellyfin 12.4 baseline.

## Credits

[![The Movie Database](https://www.themoviedb.org/assets/v4/logos/v2/blue_short-8e7b30f73a4020692ccca9c88bafe5dcb6f8a62a4c6bc55cd9ba82bb2cd95f6c.svg)](https://www.themoviedb.org)

This product uses the TMDB API but is not endorsed or certified by TMDB. [TMDB attribution guidance](https://developer.themoviedb.org/docs/faq)

[Metadata provided by TheTVDB](https://thetvdb.com/). TheTVDB-backed item details include this link. [TheTVDB attribution guidance](https://www.thetvdb.com/api-information)

The bundled episode crosswalk is derived from [AniBridge mappings v3](https://github.com/anibridge/anibridge-mappings/releases/tag/v3). [MIT notice](data/anibridge-MIT.txt)
