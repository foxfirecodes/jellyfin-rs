package dev.foxfirecodes.jellyfinrs;

import android.os.Handler;
import android.os.HandlerThread;
import android.os.SystemClock;
import android.util.AtomicFile;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.EnumMap;
import java.util.List;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** A bounded journal of allowlisted events. Disk I/O stays on the diagnostics thread. */
final class PlaybackTrace {
    enum Event {
        STARTUP, ACTIVITY_DESTROYED, PLAYER, BACKGROUND, FOREGROUND, VISIBLE, ORIENTATION, FULLSCREEN,
        PIP, AUDIO_FOCUS, SURFACE, FIRST_FRAME, BUFFERING, LOADING, PLAYING, PLAYHEAD_MOVING, SEEK,
        AUDIO_OUTPUT_ENCODING, AUDIO_OUTPUT_CHANNELS, AUDIO_OUTPUT_SAMPLE_RATE,
        AUDIO_OUTPUT_INITIALIZED, AUDIO_OUTPUT_RELEASED,
        AUDIO_PLAY_REQUEST, AUDIO_PAUSE_REQUEST, AUDIO_POSITION_ADVANCING, AUDIO_UNDERRUN, AUDIO_UNDERRUN_BUFFER
    }

    private static final int MAX_EVENTS = 64;
    private static final int MAX_STARTUP_EVENTS = 32;
    private static final int MAX_PREVIOUS_SESSIONS = 3;
    private static final int MAX_FILE_BYTES = 64 * 1024;
    private static final long WINDOW_MS = 120_000;
    private static final long HISTORY_MS = 86_400_000;
    private static final long MAX_BACKGROUND_MS = 604_800_000;
    private final ArrayDeque<Entry> events = new ArrayDeque<>();
    private final ArrayDeque<Entry> startup = new ArrayDeque<>();
    private final EnumMap<Event, Integer> states = new EnumMap<>(Event.class);
    private final long launch = SystemClock.elapsedRealtime();
    private final AtomicFile file;
    private final Handler writer;
    private volatile List<SavedSession> previous = new ArrayList<>();
    private boolean writeQueued;
    private long backgroundAt = -1;
    private int lastBackgroundMs;
    private int lastPosition = -1;

    PlaybackTrace(File path) {
        file = new AtomicFile(path);
        HandlerThread thread = new HandlerThread("playback-trace", android.os.Process.THREAD_PRIORITY_BACKGROUND);
        thread.start();
        writer = new Handler(thread.getLooper());
        writer.post(this::load);
        add(Event.STARTUP, 1);
    }

    synchronized void add(Event event, int value) {
        long now = SystemClock.elapsedRealtime();
        if (event == Event.STARTUP) {
            if (startup.size() == MAX_STARTUP_EVENTS) startup.removeFirst();
            startup.addLast(new Entry(event, value, now));
        } else {
            expire(now);
            if (events.size() == MAX_EVENTS) events.removeFirst();
            events.addLast(new Entry(event, value, now));
        }
        if (!writeQueued) {
            writeQueued = true;
            writer.postDelayed(this::persist, event == Event.STARTUP ? 0 : 100);
        }
    }

    void state(Event event, boolean enabled) {
        state(event, enabled ? 1 : 0);
    }

    synchronized void state(Event event, int value) {
        Integer old = states.put(event, value);
        if (old == null || old != value) add(event, value);
    }

    synchronized void opening() {
        lastPosition = -1;
        for (Event event : new Event[] {Event.BUFFERING, Event.LOADING, Event.PLAYING, Event.PLAYHEAD_MOVING,
                Event.AUDIO_OUTPUT_ENCODING, Event.AUDIO_OUTPUT_CHANNELS, Event.AUDIO_OUTPUT_SAMPLE_RATE}) {
            states.remove(event);
        }
        add(Event.PLAYER, 1);
        state(Event.BUFFERING, false);
        state(Event.LOADING, true);
    }

    synchronized void background() {
        backgroundAt = SystemClock.elapsedRealtime();
        add(Event.BACKGROUND, 0);
    }

    synchronized void foreground() {
        long away = backgroundAt < 0 ? 0 : SystemClock.elapsedRealtime() - backgroundAt;
        backgroundAt = -1;
        if (away > 0) lastBackgroundMs = (int) Math.min(away, MAX_BACKGROUND_MS);
        add(Event.FOREGROUND, (int) Math.min(away, MAX_BACKGROUND_MS));
    }

    synchronized void playhead(int position, boolean moving) {
        state(Event.PLAYHEAD_MOVING, moving && lastPosition >= 0 && position > lastPosition);
        lastPosition = moving ? position : -1;
    }

    JSONObject capture() {
        long wall = System.currentTimeMillis();
        try {
            JSONArray history = new JSONArray();
            for (SavedSession session : previous) {
                long age = wall - session.savedAt;
                if (age >= 0 && age <= HISTORY_MS) {
                    history.put(new JSONObject(session.trace.toString()).put("checkpoint_ago_ms", age));
                }
            }
            return snapshot().put("version", 2).put("previous_sessions", history);
        } catch (JSONException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    private synchronized JSONObject snapshot() throws JSONException {
        long now = SystemClock.elapsedRealtime();
        expire(now);
        JSONArray list = new JSONArray();
        for (Entry entry : events) {
            list.put(new JSONObject().put("event", entry.event.name().toLowerCase(Locale.ROOT))
                .put("ago_ms", now - entry.time).put("value", entry.value));
        }
        JSONObject current = new JSONObject();
        for (Event event : states.keySet()) {
            current.put(event.name().toLowerCase(Locale.ROOT), states.get(event));
        }
        JSONArray phases = new JSONArray();
        for (Entry entry : startup) {
            phases.put(new JSONObject().put("phase", entry.value)
                .put("elapsed_ms", Math.min(entry.time - launch, HISTORY_MS)));
        }
        return new JSONObject().put("events", list).put("current", current).put("startup", phases)
            .put("last_background_ms", lastBackgroundMs);
    }

    private void load() {
        try (FileInputStream input = file.openRead()) {
            JSONObject disk = new JSONObject(new String(ControlApi.readBounded(input, MAX_FILE_BYTES),
                StandardCharsets.UTF_8));
            long wall = System.currentTimeMillis();
            List<SavedSession> recovered = new ArrayList<>();
            JSONArray history = disk.getJSONArray("sessions");
            // The final entry belongs to the last process. Preserve at most three prior runs.
            for (int i = Math.max(0, history.length() - MAX_PREVIOUS_SESSIONS); i < history.length(); i++) {
                JSONObject entry = history.getJSONObject(i);
                long savedAt = entry.getLong("saved_at");
                long age = wall - savedAt;
                if (age >= 0 && age <= HISTORY_MS) recovered.add(new SavedSession(savedAt, entry.getJSONObject("trace")));
            }
            previous = recovered;
        } catch (IOException | JSONException ignored) {
            // A missing or unreadable trace should never interfere with startup.
        }
    }

    private void persist() {
        JSONObject current;
        try {
            synchronized (this) {
                writeQueued = false;
                current = snapshot();
            }
            long wall = System.currentTimeMillis();
            JSONArray sessions = new JSONArray();
            for (SavedSession session : previous) {
                long age = wall - session.savedAt;
                if (age >= 0 && age <= HISTORY_MS) {
                    sessions.put(new JSONObject().put("saved_at", session.savedAt).put("trace", session.trace));
                }
            }
            sessions.put(new JSONObject().put("saved_at", wall).put("trace", current));
            byte[] data = new JSONObject().put("sessions", sessions).toString().getBytes(StandardCharsets.UTF_8);
            FileOutputStream output = file.startWrite();
            try {
                output.write(data);
                file.finishWrite(output);
            } catch (IOException error) {
                file.failWrite(output);
            }
        } catch (IOException | JSONException ignored) {
            // Preserve the last successful checkpoint if app-private storage is unavailable.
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

    private static final class SavedSession {
        final long savedAt;
        final JSONObject trace;

        SavedSession(long savedAt, JSONObject trace) {
            this.savedAt = savedAt;
            this.trace = trace;
        }
    }
}
