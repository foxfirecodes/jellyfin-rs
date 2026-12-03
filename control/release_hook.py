"""Manage the shared local post-commit hook without coupling the two publishers."""

import subprocess


ANDROID = "jellyfin.androidAutoShip"
SERVER = "jellyfin.serverAutoPublish"


def setting(root, key, *, default=False):
    result = subprocess.run(["git", "config", "--local", "--bool", "--get", key],
                            cwd=root, capture_output=True, text=True)
    if result.returncode == 1:
        return default
    result.check_returncode()
    return result.stdout.strip() == "true"


def configure(root, hook, key, enable):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

    path = root / git("rev-parse", "--git-path", "hooks/post-commit")
    owned = path.is_symlink() and path.resolve() == hook
    if not owned and (path.exists() or path.is_symlink()):
        raise ValueError(f"{path} already exists. Integrate the release commands into that hook to preserve it.")

    if enable and not owned and key == SERVER:
        # Installing the server hook on its own must not enable Android shipping.
        git("config", "--local", ANDROID, "false")
    git("config", "--local", key, "true" if enable else "false")
    if enable and not owned:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(hook)
    if owned and not setting(root, ANDROID, default=True) and not setting(root, SERVER):
        path.unlink()
