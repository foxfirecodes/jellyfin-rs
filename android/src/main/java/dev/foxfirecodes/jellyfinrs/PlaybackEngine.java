package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.media.AudioAttributes;
import android.media.MediaPlayer;
import android.net.Uri;
import android.os.Handler;
import android.util.Log;
import android.view.Surface;
import java.io.IOException;
import java.util.ArrayList;
import org.json.JSONArray;
import org.json.JSONException;

final class PlaybackEngine {
    static final int AUDIO = MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO;
    static final int SUBTITLE = MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_SUBTITLE;
    static final int FIRST_FRAME = MediaPlayer.MEDIA_INFO_VIDEO_RENDERING_START;
    static final int BUFFERING_START = MediaPlayer.MEDIA_INFO_BUFFERING_START;
    static final int BUFFERING_END = MediaPlayer.MEDIA_INFO_BUFFERING_END;
    static final int UNKNOWN_ERROR = MediaPlayer.MEDIA_ERROR_UNKNOWN;

    interface Listener {
        void ready();
        void size(int width, int height);
        void text(String text);
        void seekDone();
        void mediaChanged();
        void buffer(int percent);
        void info(int info);
        void ended();
        void error(int code);
    }

    static final class Track {
        final int id;
        final int type;
        final String language;
        Track(int id, int type, String language) {
            this.id = id;
            this.type = type;
            this.language = language;
        }
    }

    private static boolean gstInitialized;
    private final MediaPlayer platform;
    private final Handler handler;
    private final Listener listener;
    private long nativePlayer;
    private int position, duration, width, height;
    private boolean playing, playRequested, buffering;
    private final Runnable poll = this::poll;

    PlaybackEngine(Context context, String url, boolean audioOnly, AudioAttributes attributes,
                   Handler handler, Listener listener) throws IOException {
        this.handler = handler;
        this.listener = listener;
        if (BuildInfo.GSTREAMER) {
            platform = null;
            if (!gstInitialized) {
                try {
                    System.loadLibrary("gstreamer_android");
                    System.loadLibrary("jellyfin_rs");
                    Class.forName("org.freedesktop.gstreamer.GStreamer")
                        .getMethod("init", Context.class).invoke(null, context);
                    gstInitialized = true;
                } catch (ReflectiveOperationException | LinkageError error) {
                    throw new IOException("Could not initialize GStreamer", error);
                }
            }
            nativePlayer = create(url, audioOnly);
            if (nativePlayer == 0) throw new IOException("Could not create GStreamer player");
        } else {
            platform = new MediaPlayer();
            try {
                platform.setAudioAttributes(attributes);
                platform.setDataSource(context, Uri.parse(url));
                platform.setOnPreparedListener(player -> listener.ready());
                platform.setOnVideoSizeChangedListener((player, w, h) -> listener.size(w, h));
                platform.setOnTimedTextListener((player, text) -> listener.text(text == null ? "" : text.getText()));
                platform.setOnSeekCompleteListener(player -> listener.seekDone());
                platform.setOnBufferingUpdateListener((player, percent) -> listener.buffer(percent));
                platform.setOnInfoListener((player, info, extra) -> { listener.info(info); return false; });
                platform.setOnCompletionListener(player -> listener.ended());
                platform.setOnErrorListener((player, what, extra) -> {
                    listener.error(extra == 0 ? what : extra);
                    return true;
                });
            } catch (IOException | IllegalArgumentException | IllegalStateException error) {
                platform.release();
                throw error;
            }
        }
    }

    void prepareAsync() {
        if (platform != null) platform.prepareAsync();
        else handler.post(poll);
    }

    void setSurface(Surface surface) {
        if (platform != null) platform.setSurface(surface);
        else setNativeSurface(nativePlayer, surface);
    }

    void start() {
        if (platform != null) platform.start();
        else {
            playRequested = true;
            command(nativePlayer, 0, 0);
        }
    }

    void pause() {
        if (platform != null) platform.pause();
        else {
            playRequested = false;
            playing = false;
            command(nativePlayer, 1, 0);
        }
    }

    void seekTo(int millis) {
        if (platform != null) platform.seekTo(millis, MediaPlayer.SEEK_CLOSEST);
        else command(nativePlayer, 2, millis);
    }

    void setVolume(float volume) {
        if (platform != null) platform.setVolume(volume, volume);
        else command(nativePlayer, 3, volume);
    }

    void setSpeed(float rate) {
        if (platform != null) platform.setPlaybackParams(platform.getPlaybackParams().setSpeed(rate));
        else command(nativePlayer, 4, rate);
    }

    int getCurrentPosition() { return platform != null ? platform.getCurrentPosition() : position; }
    int getDuration() { return platform != null ? platform.getDuration() : duration; }
    int getVideoWidth() { return platform != null ? platform.getVideoWidth() : width; }
    int getVideoHeight() { return platform != null ? platform.getVideoHeight() : height; }
    boolean isPlaying() { return platform != null ? platform.isPlaying() : playing; }

    Track[] getTrackInfo() {
        ArrayList<Track> tracks = new ArrayList<>();
        if (platform != null) {
            MediaPlayer.TrackInfo[] list = platform.getTrackInfo();
            for (int i = 0; i < list.length; i++) {
                int type = list[i].getTrackType();
                if (type == MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_TIMEDTEXT) type = SUBTITLE;
                else if (type != AUDIO) continue;
                tracks.add(new Track(i, type, list[i].getLanguage()));
            }
        } else {
            try {
                JSONArray list = new JSONArray(nativeTracks(nativePlayer));
                for (int i = 0; i < list.length(); i++) {
                    JSONArray entry = list.getJSONArray(i);
                    tracks.add(new Track(entry.getInt(0), entry.getInt(1), entry.optString(2, "")));
                }
            } catch (JSONException error) {
                Log.w("JellyfinPlayer", "Invalid GStreamer track list", error);
            }
        }
        return tracks.toArray(new Track[0]);
    }

    int getSelectedTrack(int type) {
        if (platform != null) {
            return platform.getSelectedTrack(type == SUBTITLE
                ? MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_TIMEDTEXT : type);
        }
        return selectedTrack(nativePlayer, type);
    }

    void selectTrack(int type, int index, int previous) {
        if (platform == null) command(nativePlayer, type == AUDIO ? 5 : 6, index);
        else if (index >= 0) platform.selectTrack(index);
        else if (previous >= 0) platform.deselectTrack(previous);
    }

    void release() {
        if (platform != null) platform.release();
        else if (nativePlayer != 0) {
            handler.removeCallbacks(poll);
            long player = nativePlayer;
            nativePlayer = 0;
            destroy(player);
        }
    }

    private void poll() {
        if (nativePlayer == 0) return;
        long[] sample = snapshot(nativePlayer);
        if (sample == null || (sample[0] & 16) != 0) {
            listener.error(UNKNOWN_ERROR);
            return;
        }
        int events = (int) sample[0];
        position = (int) sample[1];
        int previousDuration = duration;
        duration = (int) sample[2];
        // Advertise PLAYING once the pipeline starts. Preserve the intent while it buffers.
        if (playRequested && sample[6] != 0 && position > 0) playing = true;
        int percent = (int) sample[3];
        width = (int) sample[4];
        height = (int) sample[5];
        if ((events & 8) != 0) {
            listener.ended();
            return;
        }
        if ((events & 32) != 0) listener.size(width, height);
        if ((events & 1) != 0) listener.ready();
        else if ((events & 64) != 0 || duration != previousDuration) listener.mediaChanged();
        if (nativePlayer == 0) return;
        if ((events & 2) != 0) listener.seekDone();
        if ((events & 4) != 0) listener.info(FIRST_FRAME);
        if (nativePlayer == 0) return;
        listener.buffer(percent);
        boolean nowBuffering = percent < 100;
        if (buffering != nowBuffering) {
            buffering = nowBuffering;
            listener.info(buffering ? BUFFERING_START : BUFFERING_END);
        }
        if (nativePlayer != 0) handler.postDelayed(poll, 65);
    }

    private static native long create(String url, boolean audioOnly);
    private static native void destroy(long player);
    private static native void setNativeSurface(long player, Surface surface);
    private static native void command(long player, int action, double value);
    private static native long[] snapshot(long player);
    private static native String nativeTracks(long player);
    private static native int selectedTrack(long player, int type);
}
