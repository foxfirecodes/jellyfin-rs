"""The allowlisted Android playback trace. User-entered report text is stored separately."""

BOOLEAN_EVENTS = frozenset({
    "visible", "fullscreen", "pip", "surface", "buffering", "loading", "playing", "playhead_moving",
})
MAX_BACKGROUND_MS = 7 * 24 * 60 * 60 * 1000
MAX_SESSION_AGE_MS = 24 * 60 * 60 * 1000
EVENT_RANGES = {
    **dict.fromkeys(BOOLEAN_EVENTS, (0, 1)),
    "player": (1, 5),
    "background": (0, 0),
    "foreground": (0, MAX_BACKGROUND_MS),
    "orientation": (0, 3),
    "audio_focus": (-3, 1),
    "first_frame": (0, 0),
    "seek": (0, 0),
}
SESSION_FIELDS = {"events", "current", "last_background_ms"}


def bounded(value, limits):
    return type(value) is int and limits[0] <= value <= limits[1]


def valid_trace(trace):
    if not isinstance(trace, dict) or not bounded(trace.get("version"), (1, 2)):
        return False
    if trace["version"] == 1:
        return trace.keys() == SESSION_FIELDS | {"version"} and valid_session(trace, EVENT_RANGES)
    fields = SESSION_FIELDS | {"startup"}
    if trace.keys() != fields | {"version", "previous_sessions"}:
        return False
    history = trace["previous_sessions"]
    if not isinstance(history, list) or len(history) > 3:
        return False
    event_ranges = EVENT_RANGES | {"activity_destroyed": (0, 0)}
    last_age = MAX_SESSION_AGE_MS
    for previous in history:
        if (not isinstance(previous, dict) or previous.keys() != fields | {"checkpoint_ago_ms"}
                or not bounded(previous["checkpoint_ago_ms"], (0, last_age))
                or not valid_startup(previous["startup"]) or not valid_session(previous, event_ranges)):
            return False
        last_age = previous["checkpoint_ago_ms"]
    return valid_startup(trace["startup"]) and valid_session(trace, event_ranges)


def valid_startup(phases):
    if not isinstance(phases, list) or not 1 <= len(phases) <= 32:
        return False
    previous = 0
    for checkpoint in phases:
        if (not isinstance(checkpoint, dict) or checkpoint.keys() != {"phase", "elapsed_ms"}
                or not bounded(checkpoint["phase"], (1, 20))
                or not bounded(checkpoint["elapsed_ms"], (previous, MAX_SESSION_AGE_MS))):
            return False
        previous = checkpoint["elapsed_ms"]
    return True


def valid_session(trace, event_ranges):
    if not bounded(trace["last_background_ms"], (0, MAX_BACKGROUND_MS)):
        return False
    current = trace["current"]
    if (not isinstance(current, dict) or not current.keys() <= BOOLEAN_EVENTS
            or not all(bounded(value, (0, 1)) for value in current.values())):
        return False
    events = trace["events"]
    if not isinstance(events, list) or len(events) > 64 or not (events or current or trace.get("startup")):
        return False
    last_age = 120_000
    for entry in events:
        if not isinstance(entry, dict) or entry.keys() != {"event", "ago_ms", "value"}:
            return False
        event = entry["event"]
        if (not isinstance(event, str) or event not in event_ranges
                or not bounded(entry["value"], event_ranges[event])
                or not bounded(entry["ago_ms"], (0, last_age))):
            return False
        last_age = entry["ago_ms"]
    return True
