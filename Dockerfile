FROM jellyfin/jellyfin:12.4@sha256:fea863d0cd9ec445985d9c75fc6ed64e38a1d2766cf0c250a33d553f4fc1b771 AS jellyfin

FROM jellyfin AS web
COPY server/web/home-episode-images.pl /home-episode-images.pl
RUN perl /home-episode-images.pl /jellyfin/jellyfin-web

FROM rust:1.98.0-slim-trixie@sha256:17d1ba895198f9934c6314ec5346a0d5115372f3243390c3d731e242f35c2f27 AS build
WORKDIR /source
# The locked workspace also needs the client and winit manifests and target entry points.
COPY Cargo.toml Cargo.lock build.rs ./
COPY src/ src/
COPY vendor/winit/ vendor/winit/
COPY crates/jellyfin-protocol/ crates/jellyfin-protocol/
COPY server/ server/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release -p jellyfin-server

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
# Runtime dependencies from the pinned jellyfin-ffmpeg8 package on Debian 13.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
       ca-certificates fontconfig fonts-dejavu-core libbluray2 libbz2-1.0 libelf1t64 \
       libexpat1 libgcc-s1 libgmp10 libgnutls30t64 libmp3lame0 libopenmpt0t64 \
       libopus0 libpciaccess0 libstdc++6 libudev1 libvorbis0a libvorbisenc2 \
       libvpx9 libwebp7 libwebpmux3 libx264-164 libx265-215 libzstd1 libzvbi0t64 \
       ocl-icd-libopencl1 \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0700 -o 1000 -g 1000 /data /transcodes
COPY --from=web /jellyfin/jellyfin-web/ /usr/share/jellyfin/web/
COPY --from=jellyfin /usr/lib/jellyfin-ffmpeg/ /usr/lib/jellyfin-ffmpeg/
COPY --from=jellyfin /usr/share/doc/jellyfin-ffmpeg8/ /usr/share/doc/jellyfin-ffmpeg8/
COPY --from=build /source/target/release/jellyfin-server /usr/local/bin/jellyfin-server
COPY server/data/anibridge-MIT.txt /usr/share/doc/jellyfin-server/anibridge-MIT.txt
ENV PATH="/usr/lib/jellyfin-ffmpeg:${PATH}" TMPDIR=/transcodes \
    JELLYFIN_RS_DATA_DIR=/data JELLYFIN_RS_WEB_DIR=/usr/share/jellyfin/web JELLYFIN_RS_TRANSCODE_DIR=/transcodes
RUN ffmpeg -version && ffprobe -version && jellyfin-server --help
ARG REVISION=unknown
LABEL org.opencontainers.image.title="Jellyfin Rust Media Server" \
      org.opencontainers.image.source="https://github.com/foxfirecodes/jellyfin-rs" \
      org.opencontainers.image.revision="${REVISION}"
USER 1000:1000
EXPOSE 8096/tcp
ENTRYPOINT ["/usr/local/bin/jellyfin-server"]
CMD ["serve", "--listen", "0.0.0.0:8096"]
