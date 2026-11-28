"""Own the process group of a private X11 test desktop."""

from contextlib import ExitStack, contextmanager, suppress
import os
from pathlib import Path
import signal
import subprocess
import sys


@contextmanager
def x11_session(command, **options):
    def interrupted(signum, _frame):
        raise SystemExit(128 + signum)

    with ExitStack() as stack:
        for signum in (signal.SIGTERM, signal.SIGHUP):
            previous = signal.signal(signum, interrupted)
            stack.callback(signal.signal, signum, previous)
        launcher = Path(__file__).with_suffix(".sh")
        process = subprocess.Popen([str(launcher), *map(str, command)], start_new_session=True, **options)
        try:
            yield process
        finally:
            # The launcher or app can exit while Qt and D-Bus helpers are still alive.
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pass
            finally:
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=4)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(f"Usage: {Path(sys.argv[0]).name} COMMAND [ARGUMENTS ...]")
    try:
        with x11_session(sys.argv[1:]) as process:
            code = process.wait()
    except KeyboardInterrupt:
        code = 130
    sys.exit(code if code >= 0 else 128 - code)
