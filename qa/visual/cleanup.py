"""Let cancellation unwind the cleanup scopes of a test run."""

from contextlib import ExitStack, contextmanager, suppress
import os
import signal
import subprocess


@contextmanager
def cleanup_on_signal():
    def interrupted(signum, _frame):
        raise SystemExit(128 + signum)

    with ExitStack() as stack:
        for signum in (signal.SIGTERM, signal.SIGHUP):
            previous = signal.signal(signum, interrupted)
            stack.callback(signal.signal, signum, previous)
        yield


def stop_process_group(child, timeout):
    """Give a new-session child time to exit, then stop any remaining helpers."""
    child.terminate()
    try:
        child.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        pass
    finally:
        with suppress(ProcessLookupError):
            os.killpg(child.pid, signal.SIGKILL)
        child.wait()
