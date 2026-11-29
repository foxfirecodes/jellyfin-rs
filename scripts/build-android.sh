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
apk="${JELLYFIN_APK_OUTPUT:-$PWD/dist/jellyfin-rs-debug.apk}"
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
        rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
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
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
mkdir -p "$stage/classes" "$stage/lib" "$stage/tmp"
export TMPDIR="$stage/tmp"
if [[ $# -eq 0 ]]; then set -- arm64-v8a armeabi-v7a x86_64; fi
for abi in "$@"; do
    case "$abi" in
        arm64-v8a) triple=aarch64-linux-android ;;
        armeabi-v7a) triple=armv7-linux-androideabi ;;
        x86_64) triple=x86_64-linux-android ;;
        *) echo "Unsupported ABI: $abi" >&2; exit 1 ;;
    esac
    cargo_triple=${triple//-/_}
    linker="$llvm/${triple}26-clang"
    if [[ $abi == armeabi-v7a ]]; then
        linker="$llvm/armv7a-linux-androideabi26-clang"
    fi
    target_env=$(printf '%s' "$cargo_triple" | tr '[:lower:]' '[:upper:]')
    mkdir -p "$stage/lib/$abi"
    env "CARGO_TARGET_${target_env}_LINKER=$linker" "CC_$cargo_triple=$linker" "AR_$cargo_triple=$llvm/llvm-ar" \
        cargo rustc --locked --release --lib --target "$triple" -- \
        -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384
    cp "$cargo_target/$triple/release/libjellyfin_rs.so" "$stage/lib/$abi/"
done

public_key=${JELLYFIN_RELEASE_PUBLIC_KEY:-}
revision=${JELLYFIN_APK_COMMIT:-$(git rev-parse --short=12 HEAD 2>/dev/null || printf unknown)}
if [[ ! $public_key =~ ^[A-Za-z0-9+/=]*$ || ! $revision =~ ^[A-Za-z0-9-]+$ ]]; then
    echo "Invalid release build metadata." >&2
    exit 1
fi
cat > "$stage/BuildInfo.java" <<EOF
package dev.foxfirecodes.jellyfinrs;
final class BuildInfo {
    static final String REVISION = "$revision";
    static final String RELEASE_PUBLIC_KEY = "$public_key";
}
EOF

media3_jars=()
resource_flags=(--auto-add-overlay --extra-packages androidx.media3.exoplayer --java "$stage/resource-java")
if [[ ${JELLYFIN_QA_DEBUGGABLE:-0} == 1 ]]; then resource_flags+=(--debug-mode); fi
classpath="$platform/android.jar"
"$build_tools/aapt2" compile --dir android/src/main/res -o "$stage/resources.zip"
resource_flags+=(-R "$stage/resources.zip")
gradle --no-daemon --gradle-user-home "$build/media3-gradle" \
    --project-cache-dir "$build/media3-project-cache" --project-dir android/media3 \
    -Pmedia3Output="$stage/dependencies" stageDependencies
mkdir -p "$stage/aar" "$stage/resource-java" "$stage/assets/licenses"
for dependency in "$stage/dependencies"/*; do
    case "$dependency" in
        *.jar) media3_jars+=("$dependency") ;;
        *.aar)
            dir="$stage/aar/$(basename "$dependency" .aar)"
            unzip -q "$dependency" -d "$dir"
            media3_jars+=("$dir/classes.jar")
            if [[ $(basename "$dependency") == media3-ffmpeg-decoder-*.aar ]]; then
                for abi in "$@"; do
                    cp "$dir/jni/$abi/libffmpegJNI.so" "$stage/lib/$abi/"
                done
                cp -R android/media3/licenses/ffmpeg "$stage/assets/licenses/"
            fi
            if [[ -d $dir/res ]]; then
                "$build_tools/aapt2" compile --dir "$dir/res" -o "$dir/resources.zip"
                resource_flags+=(-R "$dir/resources.zip")
            fi
            ;;
    esac
done
for jar in "${media3_jars[@]}"; do classpath+=":$jar"; done

"$build_tools/aapt2" link -I "$platform/android.jar" --manifest android/src/main/AndroidManifest.xml "${resource_flags[@]}" \
    --version-code "${JELLYFIN_APK_VERSION_CODE:-1}" --version-name "${JELLYFIN_APK_VERSION_NAME:-0.1.0-dev}" \
    -o "$stage/unsigned.apk"
resource_sources=()
while IFS= read -r -d '' source; do
    resource_sources+=("$source")
done < <(find "$stage/resource-java" -name '*.java' -print0)
javac --release 8 -classpath "$classpath" -d "$stage/classes" \
    android/src/main/java/dev/foxfirecodes/jellyfinrs/*.java "$stage/BuildInfo.java" \
    "${resource_sources[@]}"
find "$stage/classes" -name '*.class' -print0 | xargs -0 "$build_tools/d8" \
    --min-api 26 --lib "$platform/android.jar" --output "$stage" "${media3_jars[@]}"
apk_entries=(lib assets)
for dex in "$stage"/classes*.dex; do apk_entries+=("${dex##*/}"); done
(cd "$stage" && zip -q -0 -r unsigned.apk "${apk_entries[@]}")
"$build_tools/zipalign" -P 16 -f 4 "$stage/unsigned.apk" "$stage/aligned.apk"
if [[ -n ${JELLYFIN_APK_KEYSTORE:-} ]]; then
    key="$JELLYFIN_APK_KEYSTORE"
    pass="file:${JELLYFIN_APK_PASSWORD_FILE:?Set the release key password file}"
    alias=jellyfin-release
else
    key="${XDG_STATE_HOME:-$HOME/.local/state}/jellyfin-rs/android/debug.keystore"
    pass=pass:android
    alias=androiddebugkey
    if [[ ! -f $key ]]; then
        (
            umask 077
            mkdir -p "${key%/*}"
            key_stage=$(mktemp -d "${key%/*}/.debug-key.XXXXXX")
            trap 'rm -rf "$key_stage"' EXIT
            staged_key="$key_stage/debug.keystore"
            legacy_key="$root/target/android-apk/debug.keystore"
            if [[ ! -f $legacy_key ]]; then legacy_key="$build/debug.keystore"; fi
            if [[ -f $legacy_key ]]; then
                install -m 600 "$legacy_key" "$staged_key"
            else
                keytool -genkeypair -keystore "$staged_key" -storepass android -keypass android -alias "$alias" \
                    -dname 'CN=Android Debug,O=Android,C=US' -keyalg RSA -keysize 2048 -validity 10000
            fi
            # Publish a complete key and reuse the winner if two builds initialize it together.
            if ! ln "$staged_key" "$key" 2>/dev/null && [[ ! -f $key ]]; then
                printf 'Could not save the Android debug key at %s\n' "$key" >&2
                exit 1
            fi
        )
    fi
fi
"$build_tools/apksigner" sign --ks "$key" --ks-key-alias "$alias" --ks-pass "$pass" \
    --v4-signing-enabled false --out "$apk" "$stage/aligned.apk"
"$build_tools/apksigner" verify "$apk"
printf '%s\n' "$apk"
