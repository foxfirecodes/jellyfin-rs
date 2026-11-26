import argparse
import base64
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
from tempfile import TemporaryDirectory

from common import MAX_APK, PACKAGE, data_dir, signing_dir


ROOT = Path(__file__).resolve().parent.parent
KEY_FILES = ("android.p12", "android.password", "feed.pem")


def lock(directory):
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    handle = (directory / ".lock").open("a")
    fcntl.flock(handle, fcntl.LOCK_EX)
    return handle


def initialize(keys):
    with lock(keys):
        existing = [name for name in KEY_FILES if (keys / name).exists()]
        if existing:
            if len(existing) != len(KEY_FILES):
                raise ValueError("Signing directory is incomplete. Restore the missing keys from your backup.")
            print(f"Signing keys already exist in {keys}")
            return
        with TemporaryDirectory(dir=keys) as stage_dir:
            stage = Path(stage_dir)
            password = stage / "android.password"
            password.write_text(secrets.token_urlsafe(32) + "\n")
            subprocess.run([
                "keytool", "-genkeypair", "-keystore", stage / "android.p12",
                "-storetype", "PKCS12", "-storepass:file", password, "-alias", "jellyfin-release",
                "-dname", "CN=Jellyfin Rust Release", "-keyalg", "RSA", "-keysize", "3072",
                "-validity", "10000",
            ], check=True)
            subprocess.run([
                "openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:3072",
                "-out", stage / "feed.pem", "-quiet",
            ], check=True)
            for name in KEY_FILES:
                (stage / name).replace(keys / name)
    print(f"Created signing keys in {keys}")


def b64(data):
    return base64.standard_b64encode(data).decode("ascii")


def build_revision():
    revision = subprocess.check_output(["git", "rev-parse", "--short=12", "HEAD"], cwd=ROOT, text=True).strip()
    if subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT):
        revision += "-dirty"
    return revision


def write_feed(stage, release, key):
    payload = json.dumps(release, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    signature = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", key], input=payload)
    feed = stage / "latest.json"
    feed.write_text(json.dumps({"payload": b64(payload), "signature": b64(signature)}))
    return feed


def publish(args):
    keys = args.keys.resolve()
    data = args.data.resolve()
    if keys.is_relative_to(data) or data.is_relative_to(keys):
        raise ValueError("Use separate directories for signing keys and control server data")
    if any(not (keys / name).is_file() for name in KEY_FILES):
        raise ValueError("Initialize the Android release keys first with mise run android:release-init")
    if not 0 < args.code <= 2_100_000_000:
        raise ValueError("Version code must be between 1 and 2100000000")
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._+\-]{0,47}", args.version):
        raise ValueError("Enter a version name such as 0.2.0")
    notes = args.notes_file.read_text().strip() if args.notes_file else args.notes
    if len(notes.encode("utf-8")) > 4000:
        raise ValueError("Release notes must be 4000 bytes or smaller")
    key = keys / "feed.pem"
    public_key = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    revision = build_revision()
    releases = data / "android"
    with lock(releases):
        apk_path = releases / f"{args.code}.apk"
        latest = releases / "latest.json"
        if latest.is_file():
            current = json.loads(base64.b64decode(json.loads(latest.read_bytes())["payload"]))
            if args.code <= current["version_code"]:
                raise ValueError(f"Use a version code higher than {current['version_code']}")
        if apk_path.exists():
            raise ValueError(f"{apk_path.name} already exists")
        with TemporaryDirectory(dir=releases) as stage_dir:
            stage = Path(stage_dir)
            apk = stage / apk_path.name
            env = {
                **os.environ,
                "JELLYFIN_APK_OUTPUT": str(apk),
                "JELLYFIN_APK_KEYSTORE": str(keys / "android.p12"),
                "JELLYFIN_APK_PASSWORD_FILE": str(keys / "android.password"),
                "JELLYFIN_APK_VERSION_CODE": str(args.code),
                "JELLYFIN_APK_VERSION_NAME": args.version,
                "JELLYFIN_APK_COMMIT": revision,
                "JELLYFIN_RELEASE_PUBLIC_KEY": b64(public_key),
            }
            subprocess.run([ROOT / "scripts/build-android.sh", *args.abi], cwd=ROOT, env=env, check=True)
            size = apk.stat().st_size
            if not 0 < size <= MAX_APK:
                raise ValueError("APK exceeds the updater's 160 MiB download limit")
            with apk.open("rb") as artifact:
                checksum = hashlib.file_digest(artifact, "sha256").hexdigest()
            release = {
                "schema": 1, "package": PACKAGE, "version_code": args.code, "version": args.version,
                "revision": revision, "size": size, "sha256": checksum, "notes": notes,
            }
            feed = write_feed(stage, release, key)
            apk.replace(apk_path)
            try:
                feed.replace(latest)
            except OSError:
                apk_path.unlink()
                raise
    print(f"Published {args.version} ({args.code}) from {revision}\n{apk_path}")


def main():
    parser = argparse.ArgumentParser(description="Sign and publish Jellyfin Rust Android releases")
    commands = parser.add_subparsers(dest="command", required=True)
    init = commands.add_parser("init")
    init.add_argument("--keys", type=Path, default=signing_dir())
    release = commands.add_parser("publish")
    release.add_argument("code", type=int)
    release.add_argument("version")
    release.add_argument("--data", type=Path, default=data_dir())
    release.add_argument("--keys", type=Path, default=signing_dir())
    release.add_argument("--abi", action="append", choices=("arm64-v8a", "x86_64"), default=[])
    notes = release.add_mutually_exclusive_group()
    notes.add_argument("--notes", default="")
    notes.add_argument("--notes-file", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    try:
        if args.command == "init":
            initialize(args.keys)
        else:
            publish(args)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Android release: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
