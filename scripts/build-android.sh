#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

host=linux-x86_64
default_sdk="$HOME/Android/sdk"
if [[ $(uname -s) == Darwin ]]; then
    host=darwin-x86_64
    default_sdk="$HOME/Library/Android/sdk"
fi
sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$default_sdk}}
ndk_version=27.3.13750724
build_tools_version=36.1.0
platform_version=android-36.1
ndk=${ANDROID_NDK_HOME:-$sdk/ndk/$ndk_version}
build_tools=${ANDROID_BUILD_TOOLS:-$sdk/build-tools/$build_tools_version}
platform=${ANDROID_PLATFORM:-$sdk/platforms/$platform_version}
adb="$sdk/platform-tools/adb"
apk="$PWD/dist/jellyfin-rs-debug.apk"
llvm="$ndk/toolchains/llvm/prebuilt/$host/bin"
if [[ -n ${JAVA_HOME:-} ]]; then export PATH="$JAVA_HOME/bin:$PATH"; fi

check_build_tools() {
    if [[ ! -x $llvm/llvm-ar || ! -x $build_tools/aapt2 || ! -f $platform/android.jar ]]; then
        echo "Check the NDK at $ndk, Build Tools at $build_tools, and platform at $platform. Run mise run android:setup for missing SDK packages." >&2
        exit 1
    fi
}

case ${1:-} in
    --setup)
        packages=()
        [[ -x $llvm/llvm-ar || -n ${ANDROID_NDK_HOME:-} ]] || packages+=("ndk;$ndk_version")
        [[ -x $build_tools/aapt2 || -n ${ANDROID_BUILD_TOOLS:-} ]] || packages+=("build-tools;$build_tools_version")
        [[ -f $platform/android.jar || -n ${ANDROID_PLATFORM:-} ]] || packages+=("platforms;$platform_version")
        [[ -x $adb ]] || packages+=(platform-tools)
        if (( ${#packages[@]} )); then
            sdkmanager="$sdk/cmdline-tools/latest/bin/sdkmanager"
            if [[ ! -x $sdkmanager ]]; then
                sdkmanager=$(command -v sdkmanager) || {
                    echo "Install Android SDK Command-line Tools in $sdk, or set ANDROID_SDK_ROOT to your SDK." >&2
                    exit 1
                }
            fi
            "$sdkmanager" --sdk_root="$sdk" --install "${packages[@]}"
        fi
        check_build_tools
        rustup target add aarch64-linux-android x86_64-linux-android
        exit 0
        ;;
    --install)
        if [[ ! -f $apk ]]; then
            echo "Build the APK first with mise run android:build." >&2
            exit 1
        fi
        if [[ ! -x $adb ]]; then
            echo "adb is missing from $sdk. Run mise run android:setup." >&2
            exit 1
        fi
        exec "$adb" install -r "$apk"
        ;;
esac

check_build_tools

root=$PWD
cargo_target=${CARGO_TARGET_DIR:-$root/target}
[[ $cargo_target = /* ]] || cargo_target="$root/$cargo_target"
build="$cargo_target/android-apk"
mkdir -p "$build" "$root/dist"
stage=$(mktemp -d "$build/package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/classes" "$stage/lib"
if [[ $# -eq 0 ]]; then set -- arm64-v8a x86_64; fi
for abi in "$@"; do
    case "$abi" in
        arm64-v8a) triple=aarch64-linux-android ;;
        x86_64) triple=x86_64-linux-android ;;
        *) echo "Unsupported ABI: $abi" >&2; exit 1 ;;
    esac
    cargo_triple=${triple//-/_}
    linker="$llvm/${triple}26-clang"
    target_env=$(printf '%s' "$cargo_triple" | tr '[:lower:]' '[:upper:]')
    env "CARGO_TARGET_${target_env}_LINKER=$linker" "CC_$cargo_triple=$linker" "AR_$cargo_triple=$llvm/llvm-ar" \
        cargo rustc --locked --release --lib --target "$triple" -- \
        -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384
    mkdir -p "$stage/lib/$abi"
    cp "$cargo_target/$triple/release/libjellyfin_rs.so" "$stage/lib/$abi/"
done

javac --release 8 -classpath "$platform/android.jar" -d "$stage/classes" \
    android/src/main/java/org/jellyfin/rust/HostActivity.java
find "$stage/classes" -name '*.class' -print0 | xargs -0 "$build_tools/d8" \
    --min-api 26 --lib "$platform/android.jar" --output "$stage"
"$build_tools/aapt2" link -I "$platform/android.jar" --manifest android/src/main/AndroidManifest.xml -o "$stage/unsigned.apk"
(cd "$stage" && zip -q -0 -r unsigned.apk classes.dex lib)
"$build_tools/zipalign" -P 16 -f 4 "$stage/unsigned.apk" "$stage/aligned.apk"
key="$build/debug.keystore"
if [[ ! -f $key ]]; then
    keytool -genkeypair -keystore "$key" -storepass android -keypass android -alias androiddebugkey \
        -dname 'CN=Android Debug,O=Android,C=US' -keyalg RSA -keysize 2048 -validity 10000
fi
"$build_tools/apksigner" sign --ks "$key" --ks-pass pass:android --key-pass pass:android \
    --v4-signing-enabled false --out "$apk" "$stage/aligned.apk"
"$build_tools/apksigner" verify "$apk"
printf '%s\n' "$apk"
