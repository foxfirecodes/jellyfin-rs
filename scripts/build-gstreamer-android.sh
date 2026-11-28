#!/usr/bin/env bash
set -euo pipefail

ndk=$1
sdk=$2
abi=$3
stage=$4
root=$(realpath "$(dirname "$0")/..")
build="$stage/gst-$abi"
mkdir -p "$build/pkgconfig"
cd "$build"

"$ndk/ndk-build" -j4 NDK_PROJECT_PATH=. APP_BUILD_SCRIPT="$root/android/gstreamer/Android.mk" \
    APP_PLATFORM=android-26 APP_ABI="$abi" APP_SUPPORT_FLEXIBLE_PAGE_SIZES=true \
    GSTREAMER_ROOT="$sdk" GSTREAMER_JAVA_SRC_DIR="$stage/gst-java" GSTREAMER_ASSETS_DIR="$stage/assets"

cp "libs/$abi/libgstreamer_android.so" "$stage/lib/$abi/"

# The SDK links its archives and statically registered plugins into one library.
# Point the Rust sys crates at that library rather than linking private copies.
for module in glib-2.0 gobject-2.0 gio-2.0 gstreamer{,-base,-app,-video,-play}-1.0; do
    version=$(sed -n 's/^Version: //p' "$sdk/lib/pkgconfig/$module.pc")
    cat > "pkgconfig/$module.pc" <<EOF
Name: $module
Description: Bundled Android GStreamer SDK
Version: $version
Libs: -L"$stage/lib/$abi" -lgstreamer_android
EOF
done
