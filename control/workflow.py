"""Run isolated integration jobs and promote tested releases from the local queue."""

import argparse
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from urllib.parse import urlsplit

from common import LINUX_APPIMAGE, data_dir, origin, signing_dir
from workflow_paseo import request_help
from workflow_queue import KINDS, MAX_LOG, WorkflowQueue


SCRIPT_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_URL = "http://127.0.0.1:8787"
MIN_FREE = 6 * 1024**3
CACHE_LIMIT = 15 * 1024**3
EMERGENCY_FREE = 2 * 1024**3


class JobError(Exception):
    pass


def git(repo, *args):
    return subprocess.run(["git", *args], cwd=repo, check=True, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True, timeout=30).stdout.strip()


def head(repo):
    return git(repo, "rev-parse", "HEAD")


def request(url, path, data=None):
    body = json.dumps(data).encode() if data is not None else None
    headers = {"Content-Type": "application/json"} if body is not None else {}
    with urlopen(Request(url + path, data=body, headers=headers), timeout=10) as response:
        return json.load(response)


def local_origin(value):
    value = origin(value)
    if urlsplit(value).hostname not in ("localhost", "127.0.0.1", "::1"):
        raise ValueError("Use the control server's loopback workflow origin")
    return value


def submit(args):
    root = Path(git(SCRIPT_ROOT, "rev-parse", "--show-toplevel"))
    kind = getattr(args, "kind", "integrate")
    if kind == "integrate" and git(root, "status", "--porcelain"):
        raise JobError("Commit the work before submitting it")
    revision = head(root) if kind == "integrate" else git(root, "rev-parse", "refs/heads/main")
    job = request(args.url, "/api/workflow/jobs", {
        "kind": kind, "revision": revision, "title": git(root, "show", "-s", "--format=%s", revision)[:240],
        "notes": getattr(args, "notes", ""), "agent": args.agent or os.environ.get("PASEO_AGENT_ID", ""),
    })
    print(f"{kind} {job['state']} for {revision[:12]} · {args.url}/workflow/{job['id']}", flush=True)
    if args.wait:
        while job["state"] in ("queued", "running"):
            time.sleep(2)
            job = request(args.url, f"/api/workflow/jobs/{job['id']}")
        print(job["result"])
        if job["state"] != "passed":
            raise JobError(f"Workflow job {job['id']} did not pass")


def changed_paths(repo, base, revision):
    raw = subprocess.check_output(["git", "diff", "--name-only", "--no-renames", "-z", base, revision],
                                  cwd=repo, timeout=30)
    return set(os.fsdecode(raw).split("\0")) - {""}


def integration_checks(paths):
    checks = []
    if any(path.startswith("control/") or path == "mise.toml" for path in paths):
        checks.append(("Tracker tests", [sys.executable, "-B", "-m", "unittest", "discover", "-s", "control"]))
    if any(not path.endswith(".md") and not path.startswith(("control/", "qa/"))
           for path in paths):
        checks.extend((("Rust formatting", ["cargo", "fmt", "--all", "--", "--check"]),
                       ("Rust workspace tests", ["cargo", "test", "--locked", "--workspace",
                                                  "--features", "flow-qa", "--", "--test-threads=1"])))
    if any(path.startswith("qa/visual/") and path.endswith(".py") for path in paths):
        checks.append(("Visual replay harness tests", ["uv", "run", "--script", "qa/visual/visual.py", "test"]))
    if "server/src/api.rs" in paths or any(path.startswith("qa/parity/") for path in paths):
        checks.append(("Parity inventories", [sys.executable, "-B", "qa/parity/inventory.py", "--check"]))
    return checks


def android_flows(repo, previous, revision):
    flows = ["pip-transition"]
    base = (previous or {}).get("revision", "")
    if not base or any(c not in "0123456789abcdef" for c in base) or not 12 <= len(base) <= 64:
        return flows + ["initial-resume", "episode-handoff", "pip-episode-handoff", "pip-dismiss-resume"]
    try:
        paths = changed_paths(repo, base, revision)
    except subprocess.SubprocessError:
        return flows + ["initial-resume", "episode-handoff", "pip-episode-handoff", "pip-dismiss-resume"]
    if any(path.startswith(("android/", "src/playback", "src/platform/android", "src/app/play_queue"))
           for path in paths):
        flows.extend(("initial-resume", "episode-handoff", "pip-episode-handoff", "pip-dismiss-resume"))
    return flows


class Runner:
    def __init__(self, repo, queue, url):
        self.repo, self.queue, self.url = repo.resolve(), queue, url
        self.git_common = Path(git(self.repo, "rev-parse", "--path-format=absolute", "--git-common-dir"))
        self.scratch = self.repo / ".workflow-runs"
        self.cache = self.repo / "target" / "workflow-cargo"
        self.log = bytearray()

    def record(self, chunk):
        self.log.extend(chunk)
        if len(self.log) > MAX_LOG:
            del self.log[:-MAX_LOG]

    def command(self, job_id, step, args, cwd, env, timeout=1500):
        self.queue.step(job_id, step)
        self.record(f"\n== {step} ==\n".encode())
        with subprocess.Popen(args, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              start_new_session=True) as child, selectors.DefaultSelector() as io:
            io.register(child.stdout, selectors.EVENT_READ)
            deadline = time.monotonic() + timeout
            next_space_check = time.monotonic()
            try:
                while True:
                    now = time.monotonic()
                    remaining = deadline - now
                    if remaining <= 0:
                        raise JobError(f"{step} timed out")
                    if now >= next_space_check:
                        if shutil.disk_usage(self.scratch).free < EMERGENCY_FREE:
                            raise JobError("Disk space fell below the workflow emergency reserve")
                        next_space_check = now + 2
                    if not io.select(min(remaining, 1)):
                        continue
                    data = os.read(child.stdout.fileno(), 8192)
                    if not data:
                        break
                    self.record(data)
                if child.wait(timeout=max(1, deadline - time.monotonic())):
                    raise JobError(f"{step} failed")
            finally:
                if child.poll() is None:
                    try:
                        os.killpg(child.pid, signal.SIGTERM)
                        child.wait(timeout=6)
                    except subprocess.TimeoutExpired:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass

    @contextmanager
    def checkout(self, base):
        with TemporaryDirectory(prefix="job-", dir=self.scratch) as directory:
            stage = Path(directory)
            checkout = stage / "checkout"
            git(self.repo, "-c", "core.hooksPath=/dev/null", "worktree", "add", "--detach", str(checkout), base)
            try:
                tmp = stage / "tmp"
                tmp.mkdir()
                original = self.repo / "original"
                if original.is_dir() and not (checkout / "original").exists():
                    (checkout / "original").mkdir()
                    for project in original.iterdir():
                        (checkout / "original" / project.name).symlink_to(project, target_is_directory=True)
                env = {**os.environ, "CARGO_TARGET_DIR": str(self.cache), "TMPDIR": str(tmp),
                       "PYTHONDONTWRITEBYTECODE": "1", "CARGO_INCREMENTAL": "0"}
                yield checkout, env
            finally:
                git(self.repo, "-c", "core.hooksPath=/dev/null", "worktree", "remove", "--force", str(checkout))

    def require_current_main(self, revision, *, clean=False):
        if git(self.repo, "rev-parse", "refs/heads/main") != revision:
            raise JobError("main moved during this job. Submit the current revision again.")
        if clean and (git(self.repo, "symbolic-ref", "--short", "HEAD") != "main"
                      or git(self.repo, "status", "--porcelain")):
            raise JobError("The integration checkout must be on a clean main")

    def integrate(self, job, checkout, env, base, revision):
        git(checkout, "-c", "core.hooksPath=/dev/null", "merge", "--no-edit", revision)
        candidate = head(checkout)
        self.command(job["id"], "Diff validation", ["git", "diff", "--check", base, candidate], checkout, env, 60)
        for step, command in integration_checks(changed_paths(checkout, base, candidate)):
            self.command(job["id"], step, command, checkout, env)
        self.require_current_main(base, clean=True)
        git(self.repo, "-c", "core.hooksPath=/dev/null", "merge", "--ff-only", candidate)
        return f"Integrated {candidate}"

    def android(self, job, checkout, env, revision):
        from release import APK_ABIS
        import release

        release.ROOT = checkout
        args = SimpleNamespace(keys=signing_dir(), data=self.queue.directory, code=None, version=None,
                               notes=job["notes"], notes_file=None, abi=[])
        verified = []
        short = git(checkout, "rev-parse", "--short=12", revision)

        def stage(apk, manifest, signer, previous):
            if manifest["revision"] != short or not set(APK_ABIS) <= release.apk_abis(apk):
                raise JobError("Android build revision or required ABI mismatch")
            flows = android_flows(checkout, previous, revision)
            command = ["uv", "run", "--script", "qa/visual/android.py", "--apk", str(apk),
                       "--output"]
            runs = [("Android landscape cutout PiP", ["pip-transition"], ["--pip-cutout"])]
            lifecycle = [flow for flow in flows if flow != "pip-transition"]
            if lifecycle:
                runs.append(("Android lifecycle replays", lifecycle, []))
            for index, (step, selected, flags) in enumerate(runs):
                output = Path(env["TMPDIR"]) / f"android-replay-{index}"
                flow_args = [arg for flow in selected for arg in ("--flow", flow)]
                self.command(job["id"], step, command + [str(output)] + flow_args + flags, checkout, env)
                results = json.loads((output / "results.json").read_text())
                passing = {row["flow"] for row in results
                           if row["role"] == "candidate" and row["status"] == "passed"}
                if not set(selected) <= passing:
                    raise JobError(f"{step}: required replay results are missing")
            self.require_current_main(revision)
            return {"workflow": True, "release": manifest, "signer": signer,
                    "tickets": [], "checks": [], "android_flows": flows, "evidence": None}

        def finished(receipt):
            release.verify_served_apk(self.url, receipt["release"], args.keys / "feed.pem")
            verified.append(receipt["release"])

        def build(command, signing_environment):
            launch = signing_environment | {key: env[key] for key in
                       ("CARGO_TARGET_DIR", "TMPDIR", "PYTHONDONTWRITEBYTECODE", "CARGO_INCREMENTAL")}
            launch.pop("JELLYFIN_QA_DEBUGGABLE", None)
            self.command(job["id"], "Build and sign Android", command, checkout, launch)

        release.publish(args, staged=stage, finished=finished, expected_revision=short, build=build)
        self.prune_apks()
        if verified:
            build = verified[0]
            return f"Published Android {build['version']} ({build['version_code']})"
        return "Android revision already published"

    def prune_apks(self):
        # Retain existing operator releases. Limit the new runner's history to four APKs.
        directory = self.queue.directory / "android"
        owned = []
        from release import lock

        with lock(directory):
            for path in directory.glob("*.ship.json"):
                if not path.name.removesuffix(".ship.json").isdecimal():
                    continue
                try:
                    receipt = json.loads(path.read_text())
                except (OSError, ValueError):
                    continue
                if receipt.get("workflow") is True:
                    owned.append((int(path.name.split(".", 1)[0]), path))
            for code, receipt in sorted(owned, reverse=True)[4:]:
                (directory / f"{code}.apk").unlink(missing_ok=True)
                receipt.unlink()

    def linux(self, job, checkout, env, revision):
        from publish_linux import publish
        self.command(job["id"], "Linux release build",
                     ["cargo", "build", "--release", "--locked", "--bin", "jellyfin-rs"], checkout, env)
        self.command(job["id"], "Linux AppImage", ["./scripts/build-linux-appimage.sh"], checkout, env)
        artifact = checkout / "dist" / LINUX_APPIMAGE
        with artifact.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        self.require_current_main(revision)
        publish(artifact, self.queue.directory)
        with urlopen(f"{self.url}/downloads/linux/{LINUX_APPIMAGE}", timeout=20) as served:
            if hashlib.file_digest(served, "sha256").hexdigest() != digest:
                raise JobError("Served AppImage checksum differs")
        return f"Published AppImage {digest}"

    def docker(self, job, checkout, env, revision):
        self.require_current_main(revision)
        # Build from the committed snapshot and verify both public tags.
        program = ("import sys; from pathlib import Path; sys.path.insert(0, sys.argv[1]); "
                   "from server_image import workflow_push; workflow_push(Path(sys.argv[2]), sys.argv[3])")
        command = [sys.executable, "-B", "-c", program, str(SCRIPT_ROOT / "control"), str(self.repo), revision]
        self.command(job["id"], "Docker build, push and verification", command, checkout, env)
        return f"Published Docker {revision[:12]}"

    def trim_cache(self):
        size = sum(path.lstat().st_blocks * 512 for path in self.cache.rglob("*") if not path.is_symlink())
        if size > CACHE_LIMIT or shutil.disk_usage(self.scratch).free < MIN_FREE:
            shutil.rmtree(self.cache, ignore_errors=True)

    def run_job(self, job):
        self.log.clear()
        cls = job["kind"]
        revision = git(self.repo, "rev-parse", "--verify", job["revision"] + "^{commit}")
        base = git(self.repo, "rev-parse", "refs/heads/main")
        self.trim_cache()
        if shutil.disk_usage(self.scratch).free < MIN_FREE:
            raise JobError("Free space is below the workflow build reserve")
        if cls != "integrate":
            self.require_current_main(revision)
            served = request(self.url, f"/api/workflow/jobs/{job['id']}")
            if served["state"] != "running" or served["revision"] != revision or served["kind"] != cls:
                raise JobError("Runner and tracker do not share the workflow state")
        with self.checkout(base if cls == "integrate" else revision) as (checkout, env):
            return (self.integrate(job, checkout, env, base, revision) if cls == "integrate"
                    else getattr(self, cls)(job, checkout, env, revision))

    def loop(self, once=False):
        if self.scratch.is_symlink() or self.cache.is_symlink():
            raise JobError("Workflow scratch and cache must be local directories")
        self.scratch.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (self.git_common / "jellyfin-workflow.lock").open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as exc:
                raise JobError("A workflow runner already owns this repository") from exc
            self.queue.recover()
            for job_directory in self.scratch.glob("job-*"):
                if job_directory.is_symlink() or not job_directory.is_dir():
                    continue
                checkout = job_directory / "checkout"
                if (checkout / ".git").is_file():
                    git(self.repo, "-c", "core.hooksPath=/dev/null", "worktree", "remove", "--force", str(checkout))
                shutil.rmtree(job_directory)
            while True:
                job = self.queue.claim()
                if job is not None:
                    try:
                        result = self.run_job(job)
                    except KeyboardInterrupt:
                        self.queue.finish(job["id"], "interrupted", "Workflow runner stopped",
                                          self.log.decode(errors="replace"))
                        raise
                    except (JobError, KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError) as exc:
                        if isinstance(exc, subprocess.CalledProcessError) and exc.stderr:
                            self.record(str(exc.stderr).encode())
                        self.queue.finish(job["id"], "failed", str(exc), self.log.decode(errors="replace"))
                        try:
                            request_help(self.queue.get(job["id"]), self.queue.settings(), self.repo, self.git_common)
                        except (OSError, subprocess.SubprocessError):
                            print(f"Could not notify Paseo for job #{job['id']}", flush=True)
                    else:
                        self.queue.finish(job["id"], "passed", result, self.log.decode(errors="replace"))
                    self.trim_cache()
                if once:
                    break
                if job is None:
                    time.sleep(2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    for name in ("submit", "release"):
        command = actions.add_parser(name)
        command.add_argument("--url", type=local_origin, default=os.environ.get("JELLYFIN_WORKFLOW_URL", DEFAULT_URL))
        command.add_argument("--agent", default="")
        command.add_argument("--wait", action="store_true")
        if name == "release":
            command.add_argument("kind", choices=KINDS[1:])
            command.add_argument("--notes", default="")
    worker = actions.add_parser("worker")
    worker.add_argument("--repo", type=Path, default=SCRIPT_ROOT)
    worker.add_argument("--data", type=Path, default=data_dir())
    worker.add_argument("--url", type=local_origin, default=os.environ.get("JELLYFIN_WORKFLOW_URL", DEFAULT_URL))
    worker.add_argument("--once", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)

    def stop(_signum, _frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, stop)
    try:
        if args.action == "worker":
            Runner(args.repo, WorkflowQueue(args.data.resolve()), args.url).loop(args.once)
        else:
            submit(args)
    except KeyboardInterrupt:
        return 130
    except HTTPError as exc:
        print(f"Workflow: {exc.code} {exc.read(1000).decode(errors='replace')}", file=sys.stderr)
        return 1
    except (JobError, OSError, subprocess.SubprocessError, ValueError) as exc:
        print(f"Workflow: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
