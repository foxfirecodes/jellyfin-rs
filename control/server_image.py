"""Build a committed Jellyfin server image and publish it to public GHCR."""

import argparse
from dataclasses import dataclass
import fcntl
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from uuid import uuid4

import release_hook


ROOT = Path(__file__).resolve().parent.parent
REPO = "foxfirecodes/jellyfin-rs"
IMAGE = f"ghcr.io/{REPO}"
PLATFORM = "linux/amd64"
REVISION_LABEL = "org.opencontainers.image.revision"
MANIFESTS = "application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def docker(*args, **kwargs):
    return subprocess.run(["docker", *args], cwd=ROOT, check=True, **kwargs)


def image_inputs_changed(revision):
    # The Docker context uses a deny-all rule followed by Git-compatible globs.
    allowlist = git("show", f"{revision}:.dockerignore").splitlines()
    includes = [f":(glob){line[1:]}" for line in allowlist if line.startswith("!")]
    return bool(git("diff-tree", "--root", "-r", "--diff-merges=first-parent", "--no-commit-id",
                    "--name-only", revision, "--", "Dockerfile", ".dockerignore",
                    "control/server_image.py", *includes))


def is_ancestor(older, newer):
    result = subprocess.run(["git", "merge-base", "--is-ancestor", older, newer], cwd=ROOT)
    if result.returncode not in (0, 1):
        result.check_returncode()
    return result.returncode == 0


def build(revision, builder=None):
    tag = f"{IMAGE}:sha-{revision}"
    with subprocess.Popen(["git", "archive", "--format=tar", revision],
                          cwd=ROOT, stdout=subprocess.PIPE) as archive:
        try:
            build_args = ("buildx", "build", "--builder", builder, "--load") if builder else ("build",)
            docker(*build_args, "--platform", PLATFORM, "--build-arg", f"REVISION={revision}",
                   "--tag", tag, "-", stdin=archive.stdout)
        finally:
            archive.stdout.close()
        if archive.wait():
            raise ValueError(f"Could not archive committed revision {revision}")
    built = docker("image", "inspect", tag, capture_output=True, text=True)
    config, = json.loads(built.stdout)
    if (config["Os"], config["Architecture"], config["Config"]["Labels"][REVISION_LABEL]) != (
        "linux", "amd64", revision,
    ):
        raise ValueError(f"Unexpected image platform or revision for {tag}")
    return config["Id"]


@dataclass(frozen=True)
class Published:
    revision: str
    digest: str
    config_id: str


def registry_image(tag):
    query = urlencode({"service": "ghcr.io", "scope": f"repository:{REPO}:pull"})
    with urlopen(f"https://ghcr.io/token?{query}", timeout=15) as response:
        token = json.load(response)["token"]

    def fetch(path):
        request = Request(f"https://ghcr.io/v2/{REPO}/{path}", headers={
            "Authorization": f"Bearer {token}", "Accept": MANIFESTS,
        })
        with urlopen(request, timeout=15) as response:
            body = response.read(4 * 1024 * 1024)
            return "sha256:" + sha256(body).hexdigest(), json.loads(body)

    try:
        digest, manifest = fetch(f"manifests/{tag}")
    except HTTPError as error:
        if error.code == 404:
            return None
        raise
    config_id = manifest["config"]["digest"]
    read_id, config = fetch(f"blobs/{config_id}")
    revision = config["config"].get("Labels", {}).get(REVISION_LABEL, "")
    if (read_id != config_id or (config["os"], config["architecture"]) != ("linux", "amd64")
            or not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", revision)):
        raise ValueError(f"Could not verify the shipped platform and source revision for {IMAGE}:{tag}")
    return Published(revision, digest, config_id)


def publish(revision, *, builder=None, guard=None):
    tag = f"sha-{revision}"
    published = registry_image(tag)
    if published is None:
        built = build(revision, builder) if builder else build(revision)
        if guard:
            guard()
        docker("push", f"{IMAGE}:{tag}")
        published = registry_image(tag)
        if published is None or published.config_id != built:
            raise ValueError(f"Anonymous registry check did not find the built image for {tag}")
    if published.revision != revision:
        raise ValueError(f"{IMAGE}:{tag} already points to a different revision")
    print(f"{IMAGE}:{tag} verified anonymously at {published.digest}", flush=True)

    latest = registry_image("latest")
    if latest is not None and not is_ancestor(latest.revision, revision):
        if is_ancestor(revision, latest.revision):
            print(f"Keeping newer :latest revision {latest.revision}", flush=True)
            return
        raise ValueError(f":latest revision {latest.revision} is outside this release history")
    if latest != published:
        if guard:
            guard()
        # Promote the existing manifest by digest. A local tag change cannot alter it.
        docker("buildx", "imagetools", "create", "--prefer-index=false", "--tag",
               f"{IMAGE}:latest", f"{IMAGE}@{published.digest}")
        if registry_image("latest") != published:
            raise ValueError("Anonymous :latest verification did not match the revision tag")
    print(f"{IMAGE}:latest verified anonymously at {published.digest}", flush=True)


def run(action, revision=None):
    if action == "auto" and not release_hook.setting(ROOT, release_hook.SERVER):
        return
    if revision is None and action in ("auto", "push") and git("branch", "--show-current") != "main":
        if action == "auto":
            return
        raise ValueError("Switch to main before publishing the server image")
    revision = revision or git("rev-parse", "HEAD")
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", revision):
        raise ValueError("Expected a full Git revision")
    if action == "auto" and not image_inputs_changed(revision):
        return
    # Git worktrees and manual releases use the same lock. Keep it through public verification.
    common = ROOT / git("rev-parse", "--git-common-dir")
    with (common / "jellyfin-server-image.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if action == "auto" and not release_hook.setting(ROOT, release_hook.SERVER):
            return
        if action == "build":
            build(revision)
            docker("tag", f"{IMAGE}:sha-{revision}", f"{IMAGE}:latest")
        elif is_ancestor(revision, "refs/heads/main"):
            publish(revision)
        else:
            raise ValueError(f"Revision {revision} is no longer on main")


def workflow_push(repo, revision):
    global ROOT
    ROOT = repo.resolve()

    def require_current():
        if git("rev-parse", "refs/heads/main") != revision:
            raise ValueError("main moved during the Docker release")

    require_current()
    tag = f"{IMAGE}:sha-{revision}"
    builder = f"jellyfin-workflow-{uuid4().hex[:12]}"
    common = Path(git("rev-parse", "--path-format=absolute", "--git-common-dir"))
    with (common / "jellyfin-server-image.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        existed = bool(docker("image", "ls", "-q", tag, capture_output=True).stdout.strip())
        docker("buildx", "create", "--name", builder, "--driver", "docker-container")
        try:
            publish(revision, builder=builder, guard=require_current)
        finally:
            try:
                docker("buildx", "rm", builder)
            finally:
                if not existed and docker("image", "ls", "-q", tag, capture_output=True).stdout.strip():
                    docker("image", "rm", tag)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("build", "push", "auto", "enable", "disable", "workflow-push"))
    parser.add_argument("revision", nargs="?", help=argparse.SUPPRESS)
    parser.add_argument("repository", nargs="?", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    action = args.action
    if action == "workflow-push":
        if not args.repository or not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", args.revision or ""):
            parser.error("Workflow publication requires its pinned main revision and repository")
    elif args.repository or args.revision and action != "auto":
        parser.error("A captured revision is only accepted from post-commit")
    try:
        if action == "workflow-push":
            workflow_push(args.repository, args.revision)
        elif action in ("enable", "disable"):
            enable = action == "enable"
            release_hook.configure(ROOT, ROOT / "scripts/android-post-commit", release_hook.SERVER, enable)
            print(f"Automatic server publishing {'enabled' if enable else 'disabled'} for {ROOT}")
        else:
            run(action, args.revision)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"Server image release: {error}", file=sys.stderr)
        if action in ("auto", "push"):
            print("Retry from main with mise run docker:push.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
