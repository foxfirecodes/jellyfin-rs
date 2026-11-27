"""The allowlisted Android playback trace. User-entered report text is stored separately."""

BOOLEAN_EVENTS = frozenset({
    "visible", "fullscreen", "pip", "surface", "buffering", "loading", "playing", "playhead_moving",
})
MAX_BACKGROUND_MS = 7 * 24 * 60 * 60 * 1000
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


def bounded(value, limits):
    return type(value) is int and limits[0] <= value <= limits[1]


def valid_trace(trace):
    if (not isinstance(trace, dict) or trace.keys() != {"version", "events", "current", "last_background_ms"}
            or not bounded(trace["version"], (1, 1))
            or not bounded(trace["last_background_ms"], (0, MAX_BACKGROUND_MS))):
        return False
    current = trace["current"]
    if (not isinstance(current, dict) or not current.keys() <= BOOLEAN_EVENTS
            or not all(bounded(value, (0, 1)) for value in current.values())):
        return False
    events = trace["events"]
    if not isinstance(events, list) or len(events) > 64 or not (events or current):
        return False
    last_age = 120_000
    for entry in events:
        if not isinstance(entry, dict) or entry.keys() != {"event", "ago_ms", "value"}:
            return False
        event = entry["event"]
        if (not isinstance(event, str) or event not in EVENT_RANGES
                or not bounded(entry["value"], EVENT_RANGES[event])
                or not bounded(entry["ago_ms"], (0, last_age))):
            return False
        last_age = entry["ago_ms"]
    return True
