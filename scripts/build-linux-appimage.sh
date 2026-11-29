#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ $(uname -sm) != "Linux x86_64" ]]; then
    echo "The AppImage build requires x86-64 Linux." >&2
    exit 1
fi

cargo_target=${CARGO_TARGET_DIR:-"$PWD/target"}
binary="$cargo_target/release/jellyfin-rs"
plugin_dir="$(pkg-config --variable=pluginsdir gstreamer-1.0)"
version="$(pkg-config --modversion gstreamer-1.0)"
local_plugins="$PWD/dist/linux-x86_64/gstreamer-1.0"
build="$PWD/target/appimage"
mkdir -p "$build" dist
stage="$(mktemp -d "$build/build.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
mkdir -m 700 "$stage/tmp"
export TMPDIR="$stage/tmp"

tool="$build/appimagetool-x86_64.AppImage"
tool_sha256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
verified() {
    [[ -f $1 ]] && printf '%s  %s\n' "$tool_sha256" "$1" | sha256sum --check --status
}
if ! verified "$tool"; then
    curl --fail --location --retry 2 --max-time 90 \
        https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
        --output "$stage/appimagetool"
    verified "$stage/appimagetool"
    chmod 0755 "$stage/appimagetool"
    mv -- "$stage/appimagetool" "$tool"
fi

appdir="$stage/JellyfinRust.AppDir"
plugins="$appdir/usr/bin/gstreamer-1.0"
licenses="$appdir/usr/share/licenses"
install -d "$plugins" "$licenses/gstreamer" "$licenses/appimage"
install -m 0755 "$binary" "$appdir/usr/bin/jellyfin-rs"
install -m 0644 assets/appimage/icon.png "$appdir/jellyfin-rust.png"
install -m 0644 assets/appimage/runtime.LICENSE "$licenses/appimage/LICENSE"
install -m 0644 android/media3/licenses/ffmpeg/COPYING.LGPLv2.1 "$licenses/gstreamer/COPYING.LGPLv2.1"
printf '%s\n' "GStreamer $version system plugins" \
    "Sources at https://gitlab.freedesktop.org/gstreamer/gstreamer/-/tree/$version" \
    > "$licenses/gstreamer/SOURCES.txt"
if [[ -f dist/linux-x86_64/licenses/gstreamer/SOURCES.txt ]]; then
    cat dist/linux-x86_64/licenses/gstreamer/SOURCES.txt >> "$licenses/gstreamer/SOURCES.txt"
fi

required=(coreelements isomp4 libav matroska playback pulseaudio soup typefindfunctions waylandsink)
optional=(adaptivedemux2 app assrender audioconvert audiofx audioresample autodetect flac id3demux
          mpegtsdemux mpg123 ogg opus subparse va videoconvertscale videoparsersbad vpx wavparse)
for name in "${required[@]}" "${optional[@]}"; do
    file="libgst$name.so"
    if [[ -f $plugin_dir/$file ]]; then
        install -m 0755 "$plugin_dir/$file" "$plugins/$file"
    elif [[ -f $local_plugins/$file ]]; then
        install -m 0755 "$local_plugins/$file" "$plugins/$file"
    fi
done
for name in "${required[@]}"; do
    if [[ ! -f $plugins/libgst$name.so ]]; then
        echo "Missing GStreamer plugin $name. Install the GStreamer runtime plugins listed in the README." >&2
        exit 1
    fi
done

cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
exec "$APPDIR/usr/bin/jellyfin-rs" "$@"
RUN
chmod 0755 "$appdir/AppRun"
cat > "$appdir/jellyfin-rust.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Jellyfin Rust
Exec=jellyfin-rs
Icon=jellyfin-rust
Categories=AudioVideo;Video;
Terminal=false
DESKTOP

# Use the runtime from the verified tool so the build uses a known runtime without a second download.
offset="$(APPIMAGELAUNCHER_DISABLE=1 "$tool" --appimage-offset)"
head -c "$offset" "$tool" > "$stage/runtime"
artifact="jellyfin-rs-linux-x86_64.AppImage"
ARCH=x86_64 APPIMAGELAUNCHER_DISABLE=1 APPIMAGE_EXTRACT_AND_RUN=1 \
    "$tool" --no-appstream --comp zstd --runtime-file "$stage/runtime" "$appdir" "$stage/$artifact"
mv -- "$stage/$artifact" "$PWD/dist/$artifact"
printf '%s\n' "$PWD/dist/$artifact"
