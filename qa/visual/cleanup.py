"""Let cancellation unwind the cleanup scopes of a test run."""

from contextlib import ExitStack, contextmanager
import signal


@contextmanager
def cleanup_on_signal():
    def interrupted(signum, _frame):
        raise SystemExit(128 + signum)

    with ExitStack() as stack:
        for signum in (signal.SIGTERM, signal.SIGHUP):
            previous = signal.signal(signum, interrupted)
            stack.callback(signal.signal, signum, previous)
        yield
