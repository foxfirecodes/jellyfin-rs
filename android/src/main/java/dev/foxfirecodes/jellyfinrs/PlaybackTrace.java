package dev.foxfirecodes.jellyfinrs;

import android.os.SystemClock;
import java.util.ArrayDeque;
import java.util.EnumMap;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** A short in-memory history of playback state. Capture and record on the UI thread. */
final class PlaybackTrace {
    enum Event {
        PLAYER, BACKGROUND, FOREGROUND, VISIBLE, ORIENTATION, FULLSCREEN, PIP,
        AUDIO_FOCUS, SURFACE, FIRST_FRAME, BUFFERING, LOADING, PLAYING, PLAYHEAD_MOVING, SEEK
    }

    private static final int MAX_EVENTS = 64;
    private static final long WINDOW_MS = 120_000;
    private static final long MAX_BACKGROUND_MS = 604_800_000;
    private final ArrayDeque<Entry> events = new ArrayDeque<>();
    private final EnumMap<Event, Integer> states = new EnumMap<>(Event.class);
    private long backgroundAt = -1;
    private int lastBackgroundMs;
    private int lastPosition = -1;
    private boolean sawPlayback;

    void add(Event event, int value) {
        long now = SystemClock.elapsedRealtime();
        expire(now);
        if (events.size() == MAX_EVENTS) events.removeFirst();
        events.addLast(new Entry(event, value, now));
    }

    void state(Event event, boolean enabled) {
        int value = enabled ? 1 : 0;
        Integer old = states.put(event, value);
        if (old == null || old != value) add(event, value);
    }

    void opening() {
        sawPlayback = true;
        lastPosition = -1;
        for (Event event : new Event[] {Event.BUFFERING, Event.LOADING, Event.PLAYING, Event.PLAYHEAD_MOVING}) {
            states.remove(event);
        }
        add(Event.PLAYER, 1);
        state(Event.BUFFERING, false);
        state(Event.LOADING, true);
    }

    void background() {
        backgroundAt = SystemClock.elapsedRealtime();
        add(Event.BACKGROUND, 0);
    }

    void foreground() {
        long away = backgroundAt < 0 ? 0 : SystemClock.elapsedRealtime() - backgroundAt;
        backgroundAt = -1;
        if (away > 0) lastBackgroundMs = (int) Math.min(away, MAX_BACKGROUND_MS);
        add(Event.FOREGROUND, (int) Math.min(away, MAX_BACKGROUND_MS));
    }

    void playhead(int position, boolean moving) {
        state(Event.PLAYHEAD_MOVING, moving && lastPosition >= 0 && position > lastPosition);
        lastPosition = moving ? position : -1;
    }

    JSONObject capture() {
        long now = SystemClock.elapsedRealtime();
        expire(now);
        if (!sawPlayback) return null;
        JSONArray list = new JSONArray();
        try {
            for (Entry entry : events) {
                list.put(new JSONObject().put("event", entry.event.name().toLowerCase(Locale.ROOT))
                    .put("ago_ms", now - entry.time).put("value", entry.value));
            }
            JSONObject current = new JSONObject();
            for (Event event : states.keySet()) {
                current.put(event.name().toLowerCase(Locale.ROOT), states.get(event));
            }
            return new JSONObject().put("version", 1).put("events", list)
                .put("current", current).put("last_background_ms", lastBackgroundMs);
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    private void expire(long now) {
        while (!events.isEmpty() && now - events.peekFirst().time > WINDOW_MS) events.removeFirst();
    }

    private static final class Entry {
        final Event event;
        final int value;
        final long time;

        Entry(Event event, int value, long time) {
            this.event = event;
            this.value = value;
            this.time = time;
        }
    }
}
