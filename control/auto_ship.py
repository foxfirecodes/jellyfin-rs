"""Publish commits explicitly marked as Android fixes on the release branch."""

import argparse
from pathlib import Path
import re
import shutil
import subprocess
import sys

from release import ROOT
from ship import FLOW_NAMES


HOOK = ROOT / "scripts/android-post-commit"
PLAYBACK_FILES = {
    "android/src/main/AndroidManifest.xml",
    "android/media3/build.gradle",
    "src/platform/android.rs",
    "src/playback.rs",
}
PLAYER_CLASSES = {"HostActivity", "Media3DeviceProfile", "PlaybackEngine",
                  "PlaybackService", "PlaybackSurface", "VideoControls"}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True, encoding="utf-8").strip()


def trailer(key, revision):
    return git("show", "-s", f"--format=%(trailers:key={key},valueonly,unfold)", revision)


def values(text):
    return re.split(r"[,\s]+", text.strip()) if text.strip() else []


def release_arguments(release, extra_flows, paths):
    tickets = values(release)
    if tickets == ["no-tickets"]:
        args = ["--no-tickets"]
    elif 1 <= len(set(tickets)) <= 100 and all(re.fullmatch(r"[1-9][0-9]{0,17}", item) for item in tickets):
        args = [arg for ticket in dict.fromkeys(tickets) for arg in ("--ticket", ticket)]
    else:
        raise ValueError("Android-Release needs ticket IDs or no-tickets")

    flows = set(values(extra_flows))
    if flows.difference((*FLOW_NAMES, "all")):
        raise ValueError("Unknown Android-QA flow. Use " + ", ".join((*FLOW_NAMES, "all")))
    for path in paths:
        if (path in PLAYBACK_FILES or path.startswith("src/playback/")
                or path.startswith("android/src/main/java/") and Path(path).stem in PLAYER_CLASSES):
            flows.add("all")
        if path == "src/app/play_queue.rs":
            flows.add("episode-handoff")
    for flow in ("all",) if "all" in flows else FLOW_NAMES:
        if flow in flows:
            args.extend(("--android-flow", flow))
    return args


def run():
    if git("branch", "--show-current") != "main":
        return 0
    revision = git("rev-parse", "HEAD")
    release = trailer("Android-Release", revision)
    if not release:
        return 0
    short = git("rev-parse", "--short=12", revision)
    paths = git("show", "--first-parent", "--format=", "--name-only", revision).splitlines()
    args = release_arguments(release, trailer("Android-QA", revision), paths)
    mise = shutil.which("mise") or Path.home() / ".local/bin/mise"
    return subprocess.run([
        mise, "run", "ship", "--", "--from-commit", short,
        "--notes", "Verified Android fixes and improvements.", *args,
    ], cwd=ROOT, check=False).returncode


def configure(enable):
    path = ROOT / git("rev-parse", "--git-path", "hooks/post-commit")
    owned = path.is_symlink() and path.resolve() == HOOK
    if not owned and (path.exists() or path.is_symlink()):
        raise ValueError(f"{path} already exists. Add the auto-ship command to that hook to preserve it.")
    if enable and not owned:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(HOOK)
    elif not enable and owned:
        path.unlink()
    print(f"Automatic Android publishing {'enabled' if enable else 'disabled'} for {ROOT}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", nargs="?", default="run", choices=("enable", "disable", "run"))
    args = parser.parse_args()
    try:
        if args.action == "run":
            result = run()
            if result:
                print("Android auto-publish stopped. Retry with mise run android:auto-ship.", file=sys.stderr)
            return result
        configure(args.action == "enable")
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Android auto-publish: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
