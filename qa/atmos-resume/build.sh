#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 3 || ! -f $1 ]]; then
    echo "Usage: $0 FILE SAMPLE_START_SECONDS SILENCE_START_SECONDS" >&2
    exit 2
fi
source_file=$(realpath "$1")
sample_start=$2
silence_start=$3

cd "$(dirname "$0")/../.."
source_dir=$PWD/qa/atmos-resume
build=$PWD/target/atmos-resume
apk=$PWD/dist/atmos-resume-test.apk
sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/sdk}}
tools=${ANDROID_BUILD_TOOLS:-$sdk/build-tools/36.1.0}
android_jar=${ANDROID_PLATFORM:-$sdk/platforms/android-36.1}/android.jar
key=${XDG_STATE_HOME:-$HOME/.local/state}/jellyfin-rs/android/debug.keystore
if [[ ! -f $key ]]; then
    echo "Build the Jellyfin debug APK once to initialize $key." >&2
    exit 1
fi
if [[ -n ${JAVA_HOME:-} ]]; then export PATH="$JAVA_HOME/bin:$PATH"; fi

umask 077
mkdir -p "$build" dist
stage=$(mktemp -d "$build/package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$stage"/{assets,classes,dex,tmp}
export TMPDIR=$stage/tmp

# 32 ms per Dolby Digital Plus syncframe at 48 kHz with six blocks.
ffmpeg -v error -i "$source_file" -ss "$sample_start" -map 0:a:0 -frames:a 220 \
    -c:a copy -f eac3 "$stage/sample.eac3"
ffmpeg -v error -i "$source_file" -ss "$silence_start" -map 0:a:0 -frames:a 38 \
    -c:a copy -f eac3 "$stage/quiet.eac3"

check_frames() {
    local clip=$1 count=$2
    local format
    format=$(ffprobe -v error -show_entries stream=profile,sample_rate,channels -of csv=p=0 "$clip")
    if [[ $format != 'Dolby Digital Plus + Dolby Atmos,48000,6' ]]; then
        echo "Expected 48 kHz, 5.1 Dolby Digital Plus with Atmos." >&2
        return 1
    fi
    ffprobe -v error -show_entries packet=duration_time,size -of csv=p=0 "$clip" |
        awk -F, -v count="$count" '
            $1 != "0.032000" { bad = 1 }
            NR <= 96 { prefix_bytes += $2 }
            END {
                if (bad || NR != count) {
                    print "Unexpected Dolby Digital Plus frame duration or count." > "/dev/stderr"
                    exit 1
                }
                print prefix_bytes
            }
        '
}
split=$(check_frames "$stage/sample.eac3" 220)
check_frames "$stage/quiet.eac3" 38 >/dev/null
ffmpeg -hide_banner -nostats -i "$stage/quiet.eac3" -af volumedetect -f null - 2>&1 |
    awk '/max_volume/ { if ($(NF - 1) <= -75) quiet = 1 } END {
        if (!quiet) {
            print "The selected lead-in is audible. Pick a quieter window." > "/dev/stderr"
            exit 1
        }
    }'

head -c "$split" "$stage/sample.eac3" >"$stage/primed.eac3"
cat "$stage/quiet.eac3" >>"$stage/primed.eac3"
tail -c "+$((split + 1))" "$stage/sample.eac3" >>"$stage/primed.eac3"
ffmpeg -v error -i "$stage/sample.eac3" -c:a copy "$stage/assets/normal.mka"
ffmpeg -v error -i "$stage/primed.eac3" -c:a copy "$stage/assets/primed.mka"

gradle --no-daemon --gradle-user-home "$PWD/target/android-apk/media3-gradle" \
    --project-cache-dir "$build/project-cache" --project-dir android/media3 \
    -Pmedia3Output="$stage/dependencies" stageDependencies
classpath=$android_jar
jars=()
resources=()
for dependency in "$stage/dependencies"/*; do
    case "${dependency##*/}" in
        media3-ffmpeg-decoder-*) continue ;;
        *.jar) jar=$dependency ;;
        *.aar)
            unpacked=$stage/${dependency##*/}
            unzip -q "$dependency" -d "$unpacked"
            jar=$unpacked/classes.jar
            if [[ -d $unpacked/res ]]; then
                "$tools/aapt2" compile --dir "$unpacked/res" -o "$unpacked/resources.zip"
                resources+=(-R "$unpacked/resources.zip")
            fi
            ;;
        *) continue ;;
    esac
    classpath+=:$jar
    jars+=("$jar")
done
"$tools/aapt2" link -I "$android_jar" --manifest "$source_dir/AndroidManifest.xml" \
    --auto-add-overlay --extra-packages androidx.media3.exoplayer --java "$stage/resources" \
    "${resources[@]}" -A "$stage/assets" -o "$stage/unsigned.apk"
javac --release 8 -classpath "$classpath" -d "$stage/classes" \
    "$source_dir/ResumeActivity.java" "$stage"/resources/androidx/media3/exoplayer/R.java
jar cf "$stage/activity.jar" -C "$stage/classes" .
"$tools/d8" --min-api 26 --lib "$android_jar" --output "$stage/dex" "$stage/activity.jar" "${jars[@]}"
(cd "$stage/dex" && zip -q -0 "$stage/unsigned.apk" classes*.dex)
"$tools/zipalign" -f 4 "$stage/unsigned.apk" "$stage/aligned.apk"
"$tools/apksigner" sign --ks "$key" --ks-key-alias androiddebugkey --ks-pass pass:android \
    --v4-signing-enabled false --out "$stage/signed.apk" "$stage/aligned.apk"
"$tools/apksigner" verify "$stage/signed.apk"
install -m 600 "$stage/signed.apk" "$apk"
printf '%s\n' "$apk"
