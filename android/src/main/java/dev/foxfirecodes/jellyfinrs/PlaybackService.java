package dev.foxfirecodes.jellyfinrs;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.graphics.Bitmap;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.IBinder;
import android.os.SystemClock;
import java.lang.ref.WeakReference;

public final class PlaybackService extends Service {
    private static final String CHANNEL = "playback";
    private static final String PLAY = "play";
    private static final String PAUSE = "pause";
    private static final int NOTIFICATION = 1;
    private static WeakReference<HostActivity> owner = new WeakReference<>(null);
    private static PlaybackService running;
    private MediaSession session;
    private boolean setup;
    private boolean playing;
    private long position;
    private long updatedAt;
    private float rate;
    private long actions;
    private boolean seekable;

    static boolean start(HostActivity activity) {
        owner = new WeakReference<>(activity);
        try {
            activity.startForegroundService(new Intent(activity, PlaybackService.class));
            return true;
        } catch (IllegalStateException | SecurityException error) {
            owner.clear();
            return false;
        }
    }

    static HostActivity owner() { return owner.get(); }

    static void update(HostActivity activity, boolean playing, int position, float speed) {
        if (running != null && owner() == activity && running.setup) {
            running.publish(activity, playing, position, speed);
        }
    }

    static void updateMetadata(HostActivity activity) {
        if (running != null && owner() == activity && running.setup) {
            running.setMetadata(activity);
            running.showNotification();
        }
    }

    static void stop(HostActivity activity) {
        if (owner() != activity) return;
        owner.clear();
        activity.stopService(new Intent(activity, PlaybackService.class));
    }

    @Override public void onCreate() {
        super.onCreate();
        running = this;
        NotificationChannel channel = new NotificationChannel(CHANNEL, "Playback", NotificationManager.IMPORTANCE_LOW);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
        session = new MediaSession(this, "Jellyfin Rust");
        session.setCallback(new MediaSession.Callback() {
            @Override public void onPlay() { command(true); }
            @Override public void onPause() { command(false); }
            @Override public void onStop() {
                HostActivity activity = owner();
                if (activity != null) activity.closePlayer();
            }
            @Override public void onSeekTo(long position) {
                HostActivity activity = owner();
                if (activity != null) activity.backgroundSeek(position);
            }
            @Override public void onSkipToNext() {
                HostActivity activity = owner();
                if (activity != null) activity.skipTrack(true);
            }
            @Override public void onSkipToPrevious() {
                HostActivity activity = owner();
                if (activity != null) activity.skipTrack(false);
            }
        });
    }

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        HostActivity activity = owner();
        if (activity == null || !activity.hasBackgroundPlayback()) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (intent != null && PLAY.equals(intent.getAction())) {
            command(true);
            return START_NOT_STICKY;
        }
        if (intent != null && PAUSE.equals(intent.getAction())) {
            command(false);
            return START_NOT_STICKY;
        }
        setMetadata(activity);
        session.setActive(true);
        setup = false;
        publish(activity, activity.backgroundPlaying(), activity.backgroundPosition(), activity.backgroundSpeed());
        return START_NOT_STICKY;
    }

    private void setMetadata(HostActivity activity) {
        MediaMetadata.Builder metadata = new MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, activity.backgroundTitle())
            .putString(MediaMetadata.METADATA_KEY_DISPLAY_TITLE, activity.backgroundTitle())
            .putString(MediaMetadata.METADATA_KEY_ARTIST, activity.backgroundSubtitle())
            .putString(MediaMetadata.METADATA_KEY_DISPLAY_SUBTITLE, activity.backgroundSubtitle())
            .putLong(MediaMetadata.METADATA_KEY_DURATION, activity.backgroundDuration());
        Bitmap artwork = activity.backgroundArtwork();
        if (artwork != null) {
            metadata.putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, artwork);
            metadata.putBitmap(MediaMetadata.METADATA_KEY_DISPLAY_ICON, artwork);
        }
        seekable = activity.backgroundDuration() > 0;
        session.setMetadata(metadata.build());
    }

    private void command(boolean play) {
        HostActivity activity = owner();
        if (activity != null) activity.backgroundPlay(play);
    }

    private void publish(HostActivity activity, boolean playing, int position, float speed) {
        long now = SystemClock.elapsedRealtime();
        float newRate = playing ? speed : 0f;
        long newActions = PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE
            | PlaybackState.ACTION_PLAY_PAUSE | PlaybackState.ACTION_STOP
            | (seekable ? PlaybackState.ACTION_SEEK_TO : 0)
            | (activity.canSkipTrack(true) ? PlaybackState.ACTION_SKIP_TO_NEXT : 0)
            | (activity.canSkipTrack(false) ? PlaybackState.ACTION_SKIP_TO_PREVIOUS : 0);
        boolean stateChanged = !setup || this.playing != playing;
        long expected = this.position + (long) ((now - updatedAt) * rate);
        if (!stateChanged && rate == newRate && actions == newActions && Math.abs(expected - position) < 1200) return;
        this.playing = playing;
        this.position = position;
        rate = newRate;
        actions = newActions;
        updatedAt = now;
        session.setPlaybackState(new PlaybackState.Builder()
            .setActions(actions)
            .setState(playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                position, rate, now).build());
        if (stateChanged) showNotification();
        setup = true;
    }

    private void showNotification() {
        Intent launch = new Intent(this, HostActivity.class)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        PendingIntent reopen = PendingIntent.getActivity(this, 0, launch, PendingIntent.FLAG_IMMUTABLE);
        Intent command = new Intent(this, PlaybackService.class).setAction(playing ? PAUSE : PLAY);
        PendingIntent change = PendingIntent.getService(this, 0, command, PendingIntent.FLAG_IMMUTABLE);
        session.setSessionActivity(reopen);
        MediaMetadata metadata = session.getController().getMetadata();
        startForeground(NOTIFICATION, new Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentTitle(metadata.getString(MediaMetadata.METADATA_KEY_TITLE))
            .setContentText(metadata.getString(MediaMetadata.METADATA_KEY_DISPLAY_SUBTITLE))
            .setLargeIcon(metadata.getBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART))
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setContentIntent(reopen)
            .setOngoing(playing)
            .addAction(new Notification.Action.Builder(
                playing ? android.R.drawable.ic_media_pause : android.R.drawable.ic_media_play,
                playing ? "Pause" : "Play", change).build())
            .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken()).setShowActionsInCompactView(0))
            .build());
    }

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public void onDestroy() {
        if (running == this) running = null;
        session.release();
        stopForeground(STOP_FOREGROUND_REMOVE);
        super.onDestroy();
    }
}
