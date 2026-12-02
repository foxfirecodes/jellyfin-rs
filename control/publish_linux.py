import argparse
import shutil
from pathlib import Path
from tempfile import TemporaryDirectory

from common import LINUX_APPIMAGE, data_dir


def publish(source, directory):
    release = directory / "linux" / LINUX_APPIMAGE
    with source.open("rb") as image:
        # Type 2 AppImage, with a 64-bit little-endian x86 ELF runtime.
        header = image.read(20)
        if (header[:6] != b"\x7fELF\x02\x01" or header[8:11] != b"AI\x02"
                or header[18:20] != b"\x3e\x00"):
            raise ValueError("Expected an x86-64 AppImage")
        image.seek(0)
        release.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        with TemporaryDirectory(dir=release.parent) as stage:
            staged = Path(stage) / LINUX_APPIMAGE
            with staged.open("wb") as output:
                shutil.copyfileobj(image, output)
            staged.chmod(0o600)
            staged.replace(release)
    return release


def main():
    parser = argparse.ArgumentParser(description="Publish the Linux AppImage to the private tracker")
    parser.add_argument("appimage", nargs="?", type=Path, default=Path("dist") / LINUX_APPIMAGE)
    parser.add_argument("--data", type=Path, default=data_dir())
    args = parser.parse_args()
    try:
        print(publish(args.appimage, args.data))
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
