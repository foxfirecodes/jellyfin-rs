# Run Jellyfin Rust in Docker

The Linux amd64 image listens on port 8096. It includes stock Jellyfin Web 12.4 and Jellyfin FFmpeg and FFprobe 8.1.3 from the pinned reference image. It runs as UID/GID 1000 by default and uses software transcoding.

## Build and tag

From the root of a clean checkout, tag the image with the revision it contains.

```sh
rev=$(git rev-parse HEAD)
image="ghcr.io/foxfirecodes/jellyfin-rs:sha-$rev"
docker build --platform linux/amd64 --build-arg "REVISION=$rev" --tag "$image" .
```

The tag also works locally. To publish a tested image, use an authorized GHCR login with package write access and run `docker push "$image"`. For a new package, set its visibility to **Public** in Package settings. Confirm access with an anonymous pull and then pin the manifest digest in Compose. [GitHub Container Registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry)

## Compose with Traefik

Copy [compose.example.yaml](compose.example.yaml) to your deployment directory and set these values in its Compose environment. Use absolute host paths for the binds. The external network and HTTPS entrypoint are those of your existing Traefik instance. The router uses Traefik's TLS configuration. If your setup selects an ACME resolver on each router, add the `traefik.http.routers.jellyfin-rs.tls.certresolver` label with its name. The proxy routes to container port 8096, so the service needs no host port mapping.

```dotenv
JELLYFIN_IMAGE=ghcr.io/foxfirecodes/jellyfin-rs@sha256:YOUR_PUBLISHED_DIGEST
JELLYFIN_HOSTNAME=jellyfin-rs.example.test
TRAEFIK_NETWORK=proxy
TRAEFIK_HTTPS_ENTRYPOINT=websecure
JELLYFIN_UID=1000
JELLYFIN_GID=1000
JELLYFIN_MEDIA=/srv/media
JELLYFIN_DATA=/srv/jellyfin-rs/config
JELLYFIN_TRANSCODES=/srv/jellyfin-rs/cache
```

Create the data and cache directories before starting Compose and give the selected UID/GID read and write access. Give it read and traverse access to the media tree. The container mounts the media read-only. Back up `/data` for the SQLite database, accounts, library configuration and watch state. `/transcodes` is disk-backed job scratch and can be cleared while the server is stopped. Bare-metal `serve` can use `--transcode-dir` to separate this scratch as well.

Create the first admin and start the service from the deployment directory.

```sh
read -rs -p 'Jellyfin admin password: ' jellyfin_password
printf '\n'
printf '%s\n' "$jellyfin_password" | docker compose run --rm --no-deps -T jellyfin \
  add-user --data /data --admin admin
unset jellyfin_password
docker compose up -d jellyfin
```

Sign in at `https://jellyfin-rs.example.test/web/`. In **Dashboard → Libraries → Add Media Library**, add each folder by its container path. For example, use **Movies** for `/media/Movies` and **Shows** for `/media/Shows` and `/media/Anime`. Give each library its own name. Use **Scan All Libraries** to discover changes. For a deployment that binds media at `/library`, use the matching `/library/…` paths. [Server behavior](../specs/media-server.md#named-libraries)
