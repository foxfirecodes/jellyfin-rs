package dev.foxfirecodes.jellyfinrs.atmosqa;

import android.app.Activity;
import android.media.AudioFormat;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.Gravity;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import androidx.media3.common.AudioAttributes;
import androidx.media3.common.C;
import androidx.media3.common.MediaItem;
import androidx.media3.common.PlaybackException;
import androidx.media3.common.Player;
import androidx.media3.common.util.UnstableApi;
import androidx.media3.exoplayer.ExoPlayer;
import androidx.media3.exoplayer.analytics.AnalyticsListener;
import androidx.media3.exoplayer.audio.AudioSink;

@UnstableApi
public final class ResumeActivity extends Activity {
    private static final String TAG = "AtmosResumeQA";
    private static final long PAUSE_AT_MS = 3072;
    private static final long PAUSE_FOR_MS = 1200;
    private static final long PRIME_MS = 1216;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private ExoPlayer player;
    private TextView status;
    private Button normal;
    private Button primed;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout screen = new LinearLayout(this);
        screen.setOrientation(LinearLayout.VERTICAL);
        screen.setGravity(Gravity.CENTER);
        TextView title = new TextView(this);
        title.setText("Atmos Resume Test");
        title.setTextSize(32);
        screen.addView(title);
        LinearLayout buttons = new LinearLayout(this);
        normal = new Button(this);
        normal.setText("Normal resume");
        normal.setOnClickListener(view -> startTrial(false));
        buttons.addView(normal);
        primed = new Button(this);
        primed.setText("Primed resume");
        primed.setOnClickListener(view -> startTrial(true));
        buttons.addView(primed);
        screen.addView(buttons);
        status = new TextView(this);
        status.setGravity(Gravity.CENTER);
        status.setTextSize(19);
        status.setText("Listen to the first sound after the pause.");
        screen.addView(status);
        setContentView(screen);
        normal.requestFocus();
    }

    private void startTrial(boolean prime) {
        if (player != null) return;
        String trial = prime ? "primed" : "normal";
        Button trigger = prime ? primed : normal;
        normal.setEnabled(false);
        primed.setEnabled(false);
        status.setText("Playing the lead-in…");
        ExoPlayer current = new ExoPlayer.Builder(this)
            .setAudioAttributes(new AudioAttributes.Builder()
                .setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MOVIE).build(), true)
            .build();
        player = current;
        current.addAnalyticsListener(new AnalyticsListener() {
            @Override public void onAudioTrackInitialized(EventTime time, AudioSink.AudioTrackConfig config) {
                if (player != current) return;
                Log.i(TAG, trial + " output encoding=" + config.encoding + " rate=" + config.sampleRate
                    + " mask=" + config.channelConfig + " offload=" + config.offload);
                if (config.encoding != AudioFormat.ENCODING_E_AC3
                        && config.encoding != AudioFormat.ENCODING_E_AC3_JOC) {
                    handler.post(() -> {
                        if (player == current) finishTrial(trigger, "DD+ passthrough is unavailable on this output.");
                    });
                }
            }

            @Override public void onAudioTrackReleased(EventTime time, AudioSink.AudioTrackConfig config) {
                Log.i(TAG, trial + " output released at " + time.currentPlaybackPositionMs + " ms");
            }

            @Override public void onAudioPositionAdvancing(EventTime time, long startMs) {
                Log.i(TAG, trial + " output advancing at " + time.currentPlaybackPositionMs + " ms");
            }

            @Override public void onAudioUnderrun(EventTime time, int bytes, long bufferMs, long elapsedMs) {
                Log.i(TAG, trial + " output underrun at " + time.currentPlaybackPositionMs
                    + " ms, " + elapsedMs + " ms since feed");
            }
        });
        current.addListener(new Player.Listener() {
            @Override public void onPlaybackStateChanged(int state) {
                if (player == current && state == Player.STATE_ENDED) {
                    Log.i(TAG, trial + " complete at " + current.getCurrentPosition() + " ms");
                    finishTrial(trigger, (prime ? "Primed" : "Normal") + " trial complete.");
                }
            }

            @Override public void onPlayerError(PlaybackException error) {
                if (player != current) return;
                Log.e(TAG, trial + " playback failed: " + error.getErrorCodeName(), error);
                handler.post(() -> {
                    if (player == current) finishTrial(trigger, "Playback failed. " + error.getErrorCodeName());
                });
            }
        });
        current.setMediaItem(MediaItem.fromUri("asset:///" + trial + ".mka"));
        current.createMessage((type, payload) -> {
            if (player != current) return;
            current.pause();
            long pauseWallTime = SystemClock.elapsedRealtime();
            Log.i(TAG, trial + " paused at " + current.getCurrentPosition() + " ms");
            status.setText("Paused…");
            handler.postDelayed(() -> {
                if (player != current) return;
                status.setText(prime ? "Priming Atmos…" : "Listen now");
                Log.i(TAG, trial + " resumed at " + current.getCurrentPosition() + " ms after "
                    + (SystemClock.elapsedRealtime() - pauseWallTime) + " ms");
                current.play();
            }, PAUSE_FOR_MS);
        }).setLooper(getMainLooper()).setPosition(PAUSE_AT_MS).send();
        if (prime) {
            current.createMessage((type, payload) -> {
                if (player == current) {
                    status.setText("Listen now");
                    Log.i(TAG, trial + " reached the original audio at " + current.getCurrentPosition() + " ms");
                }
            }).setLooper(getMainLooper()).setPosition(PAUSE_AT_MS + PRIME_MS).send();
        }
        current.prepare();
        current.play();
    }

    private void finishTrial(Button trigger, String message) {
        releaseTrial();
        status.setText(message);
        trigger.requestFocus();
    }

    private void releaseTrial() {
        handler.removeCallbacksAndMessages(null);
        if (player != null) {
            ExoPlayer current = player;
            player = null;
            current.release();
        }
        normal.setEnabled(true);
        primed.setEnabled(true);
    }

    @Override protected void onStop() {
        if (player != null) {
            releaseTrial();
            status.setText("Trial cancelled.");
        }
        super.onStop();
    }
}
