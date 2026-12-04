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
from zipfile import ZipFile

from common import MAX_APK, PACKAGE, data_dir, signing_dir


ROOT = Path(__file__).resolve().parent.parent
APK_ABIS = ("arm64-v8a", "armeabi-v7a", "x86_64")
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


def verified_feed(encoded, key):
    envelope = json.loads(encoded)
    payload = base64.b64decode(envelope["payload"], validate=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout"])
    with TemporaryDirectory() as temporary:
        directory = Path(temporary)
        (directory / "feed.pub").write_bytes(public)
        (directory / "feed.sig").write_bytes(base64.b64decode(envelope["signature"], validate=True))
        subprocess.run([
            "openssl", "dgst", "-sha256", "-verify", directory / "feed.pub",
            "-signature", directory / "feed.sig",
        ], input=payload, stdout=subprocess.DEVNULL, check=True)
    release = json.loads(payload)
    if release.get("schema") != 1 or release.get("package") != PACKAGE:
        raise ValueError("Android feed has an unexpected package or schema")
    return release


def apk_signer(apk):
    sdk = Path(os.environ.get("ANDROID_SDK_ROOT") or os.environ.get("ANDROID_HOME")
               or Path.home() / "Android/sdk")
    tools = Path(os.environ.get("ANDROID_BUILD_TOOLS", sdk / "build-tools/36.1.0"))
    output = subprocess.check_output([tools / "apksigner", "verify", "--print-certs", apk], text=True)
    fingerprints = re.findall(r"^Signer #\d+ certificate SHA-256 digest: ([a-fA-F0-9]{64})$", output, re.M)
    if len(fingerprints) != 1:
        raise ValueError("Expected exactly one APK signer")
    return fingerprints[0].lower()


def apk_abis(apk):
    with ZipFile(apk) as archive:
        return {member.split("/")[1] for member in archive.namelist()
                if re.fullmatch(r"lib/[^/]+/libjellyfin_rs\.so", member)}


def increment_version(current):
    if not current:
        return "0.1.0"
    match = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)", current["version"])
    if not match:
        raise ValueError("Supply --version to follow a nonstandard version name")
    major, minor, patch = map(int, match.groups())
    return f"{major}.{minor}.{patch + 1}"


def publish(args, *, staged=None, finished=None, expected_revision=None, build=None):
    if staged is None:
        raise ValueError("Queue Android releases through the workflow runner")
    keys = args.keys.resolve()
    data = args.data.resolve()
    if keys.is_relative_to(data) or data.is_relative_to(keys):
        raise ValueError("Use separate directories for signing keys and control server data")
    if any(not (keys / name).is_file() for name in KEY_FILES):
        raise ValueError("Initialize the Android release keys first with mise run android:release-init")
    notes = args.notes_file.read_text().strip() if args.notes_file else args.notes
    if len(notes.encode("utf-8")) > 4000:
        raise ValueError("Release notes must be 4000 bytes or smaller")
    key = keys / "feed.pem"
    public_key = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    revision = build_revision()
    if staged is not None and revision.endswith("-dirty"):
        raise ValueError("Commit the source changes before batching a release")
    if expected_revision is not None and revision != expected_revision:
        raise ValueError("The checkout moved after the Android release was selected")
    releases = data / "android"
    with lock(releases):
        latest = releases / "latest.json"
        current = verified_feed(latest.read_bytes(), key) if latest.is_file() else None
        receipt_path = releases / f"{current['version_code']}.ship.json" if current else None
        existing = json.loads(receipt_path.read_text()) if receipt_path and receipt_path.is_file() else {}
        if (expected_revision is not None and current and current["revision"] == revision
                and existing.get("release") == current
                and "pip-transition" in existing.get("android_flows", [])
                and set(APK_ABIS) <= apk_abis(releases / f"{current['version_code']}.apk")):
            print(f"Revision {revision} is already published as build {current['version_code']}", flush=True)
            if finished is not None:
                finished(existing)
            return
        code = args.code if args.code is not None else (current["version_code"] if current else 0) + 1
        version = args.version if args.version is not None else increment_version(current)
        if not 0 < code <= 2_100_000_000:
            raise ValueError("Version code must be between 1 and 2100000000")
        if current and code <= current["version_code"]:
            raise ValueError(f"Use a version code higher than {current['version_code']}")
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._+\-]{0,47}", version):
            raise ValueError("Enter a version name such as 0.2.0")
        apk_path = releases / f"{code}.apk"
        receipt_path = releases / f"{code}.ship.json"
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
                "JELLYFIN_APK_VERSION_CODE": str(code),
                "JELLYFIN_APK_VERSION_NAME": version,
                "JELLYFIN_APK_COMMIT": revision,
                "JELLYFIN_RELEASE_PUBLIC_KEY": b64(public_key),
            }
            command = [ROOT / "scripts/build-android.sh", *args.abi]
            if build is None:
                subprocess.run(command, cwd=ROOT, env=env, check=True)
            else:
                build(command, env)
            size = apk.stat().st_size
            if not 0 < size <= MAX_APK:
                raise ValueError("APK exceeds the updater's 160 MiB download limit")
            signer = apk_signer(apk)
            if not set(APK_ABIS) <= apk_abis(apk):
                raise ValueError("Android releases require arm64-v8a, armeabi-v7a and x86_64")
            if current:
                previous = releases / f"{current['version_code']}.apk"
                if signer != apk_signer(previous):
                    raise ValueError("APK signer differs from the currently published Android build")
                if not apk_abis(previous) <= apk_abis(apk):
                    raise ValueError("Android release is missing an ABI supported by the current build")
            with apk.open("rb") as artifact:
                checksum = hashlib.file_digest(artifact, "sha256").hexdigest()
            release = {
                "schema": 1, "package": PACKAGE, "version_code": code, "version": version,
                "revision": revision, "size": size, "sha256": checksum, "notes": notes,
            }
            feed = write_feed(stage, release, key)
            if verified_feed(feed.read_bytes(), key) != release:
                raise ValueError("Signed feed differs from the staged release")
            receipt = staged(apk, release, signer, current)
            if receipt.get("release") != release or "pip-transition" not in receipt.get("android_flows", []):
                raise ValueError("Passing PiP entry and expand evidence is required for this exact APK")
            with apk.open("rb") as artifact:
                if hashlib.file_digest(artifact, "sha256").hexdigest() != checksum:
                    raise ValueError("The signed APK changed during verification")
            if build_revision() != revision:
                raise ValueError("Source changed while the signed candidate was verified")
            staged_receipt = stage / receipt_path.name
            staged_receipt.write_text(json.dumps(receipt, indent=2) + "\n")
            staged_receipt.replace(receipt_path)
            apk.replace(apk_path)
            try:
                feed.replace(latest)
            except OSError:
                apk_path.unlink()
                receipt_path.unlink()
                raise
        print(f"Published {version} ({code}) from {revision}\n{apk_path}", flush=True)
        if finished is not None:
            finished(receipt)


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
    release.add_argument("--abi", action="append", choices=APK_ABIS, default=[])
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
