import os
from pathlib import Path
from urllib.parse import urlsplit


PACKAGE = "dev.foxfirecodes.jellyfinrs"
LINUX_APPIMAGE = "jellyfin-rs-linux-x86_64.AppImage"
LINUX_DOWNLOAD_PATH = f"/downloads/linux/{LINUX_APPIMAGE}"
MAX_APK = 160 * 1024 * 1024
MAX_SCREENSHOT = 5 * 1024 * 1024
KINDS = {"bug": "Bug", "parity": "Parity gap", "request": "Feature request"}
PROJECTS = {"desktop": "Desktop", "android": "Android", "server": "Server"}
PRIORITIES = ("p0", "p1", "p2", "p3")
STATUSES = ("new", "triaged", "blocked", "closed")


def data_dir():
    base = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    return Path(os.environ.get("JELLYFIN_CONTROL_DATA") or base / "jellyfin-rs-control").expanduser()


def signing_dir():
    base = Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state")
    return Path(os.environ.get("JELLYFIN_SIGNING_DIR") or base / "jellyfin-rs-signing").expanduser()


def origin(value):
    parts = urlsplit(value.strip())
    if (parts.scheme not in ("http", "https") or not parts.hostname or parts.username is not None
            or parts.path not in ("", "/") or parts.query or parts.fragment
            or any(char.isspace() for char in parts.netloc)):
        raise ValueError("Use an HTTP or HTTPS server origin, such as http://jellyfin-control:8787")
    # Reading .port validates an explicitly supplied port.
    port = parts.port
    if port == 0:
        raise ValueError("The control server port must be between 1 and 65535")
    return f"{parts.scheme}://{parts.netloc.lower()}"
