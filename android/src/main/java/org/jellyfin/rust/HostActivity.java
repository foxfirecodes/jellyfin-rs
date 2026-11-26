package org.jellyfin.rust;

import android.app.AlertDialog;
import android.app.Dialog;
import android.app.NativeActivity;
import android.graphics.Color;
import android.media.AudioManager;
import android.media.MediaPlayer;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.VideoView;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

public final class HostActivity extends NativeActivity {
    private static final int LOADING = 1, PLAYING = 2, STOPPED = 3, COMPLETE = 4, ERROR = 5;
    private final AtomicReference<String[]> credentials = new AtomicReference<>();
    private final AtomicReference<String> search = new AtomicReference<>();
    private final AtomicBoolean back = new AtomicBoolean();
    private final Handler handler = new Handler(Looper.getMainLooper());
    private volatile long[] playback = {STOPPED, 0, 0, 0};
    private volatile int[] safeInsets = new int[4];
    private Dialog playerDialog;
    private LinearLayout controls;
    private VideoView video;
    private MediaPlayer mediaPlayer;
    private Button toggle;
    private SeekBar timeline;
    private TextView clock;
    private TextView loading;
    private boolean prepared;
    private boolean dragging;
    private int position;
    private int pendingSeek = -1;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        setVolumeControlStream(AudioManager.STREAM_MUSIC);
        View decor = getWindow().getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            safeInsets = new int[] {
                insets.getStableInsetTop(), insets.getStableInsetRight(),
                insets.getStableInsetBottom(), insets.getStableInsetLeft()
            };
            return view.onApplyWindowInsets(insets);
        });
        decor.requestApplyInsets();
    }

    public int[] safeInsets() { return safeInsets; }

    public void showLogin(String lastServer, String lastName) {
        runOnUiThread(() -> {
            LinearLayout fields = form();
            EditText server = field(fields, "Server address", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI, lastServer);
            EditText name = field(fields, "Username", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS, lastName);
            EditText password = field(fields, "Password", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD, "");
            new AlertDialog.Builder(this).setTitle("Connect to Jellyfin").setView(fields)
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Connect", (dialog, which) -> credentials.set(new String[] {
                    server.getText().toString(), name.getText().toString(), password.getText().toString()
                })).show();
        });
    }

    public String[] takeCredentials() { return credentials.getAndSet(null); }

    public void showSearch(String current) {
        runOnUiThread(() -> {
            LinearLayout fields = form();
            EditText term = field(fields, "Movies, shows, episodes", InputType.TYPE_CLASS_TEXT, current);
            AlertDialog dialog = new AlertDialog.Builder(this).setTitle("Search").setView(fields)
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Search", (view, which) -> search.set(term.getText().toString())).create();
            term.requestFocus();
            dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
            dialog.show();
        });
    }

    public String takeSearch() { return search.getAndSet(null); }
    public boolean takeBack() { return back.getAndSet(false); }
    public void finishHost() { runOnUiThread(this::finish); }

    private LinearLayout form() {
        LinearLayout form = new LinearLayout(this);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(dp(24), dp(8), dp(24), 0);
        return form;
    }

    private EditText field(LinearLayout form, String hint, int type, String value) {
        EditText field = new EditText(this);
        field.setHint(hint);
        field.setSingleLine(true);
        field.setInputType(type);
        field.setText(value);
        form.addView(field);
        return field;
    }

    public void openPlayer(String url, String title, long startMs, boolean audioOnly) {
        int start = (int) Math.min(startMs, Integer.MAX_VALUE);
        playback = new long[] {LOADING, start, 0, 0};
        runOnUiThread(() -> showPlayer(url, title, start, audioOnly));
    }

    public long[] playbackStatus() { return playback; }
    public void closePlayer() { runOnUiThread(() -> finishPlayer(STOPPED, 0)); }

    private void showPlayer(String url, String title, int start, boolean audioOnly) {
        position = start;
        prepared = false;
        dragging = false;
        pendingSeek = -1;
        FrameLayout overlay = new FrameLayout(this);
        overlay.setBackgroundColor(Color.BLACK);
        overlay.setKeepScreenOn(true);
        overlay.setClickable(true);
        overlay.setOnClickListener(v -> controls.setVisibility(controls.isShown() ? View.GONE : View.VISIBLE));
        video = new VideoView(this);
        overlay.addView(video, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));

        loading = new TextView(this);
        loading.setText("Loading…");
        loading.setTextColor(Color.WHITE);
        overlay.addView(loading, new FrameLayout.LayoutParams(-2, -2, Gravity.CENTER));
        controls = new LinearLayout(this);
        controls.setOrientation(LinearLayout.VERTICAL);
        controls.setPadding(dp(12), dp(8), dp(12), dp(12));
        controls.setBackgroundColor(0xc022232b);
        controls.setClickable(true);
        TextView label = new TextView(this);
        label.setText(title);
        label.setTextColor(Color.WHITE);
        label.setTextSize(16);
        controls.addView(label);
        timeline = new SeekBar(this);
        timeline.setContentDescription("Seek");
        timeline.setEnabled(false);
        controls.addView(timeline);
        LinearLayout buttons = new LinearLayout(this);
        Button close = new Button(this);
        close.setText("Back");
        close.setOnClickListener(v -> finishPlayer(STOPPED, 0));
        buttons.addView(close);
        toggle = new Button(this);
        toggle.setText("Pause");
        toggle.setEnabled(false);
        toggle.setOnClickListener(v -> {
            if (video.isPlaying()) video.pause(); else video.start();
            updatePlayer();
        });
        buttons.addView(toggle);
        clock = new TextView(this);
        clock.setPadding(dp(12), 0, 0, 0);
        clock.setTextColor(Color.WHITE);
        buttons.addView(clock);
        controls.addView(buttons);
        overlay.addView(controls, new FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM));
        // NativeActivity's EGL surface owns its window. Playback uses a dialog so
        // Android can composite the video surface and media controls above it.
        playerDialog = new Dialog(this, android.R.style.Theme_Material_NoActionBar);
        playerDialog.setContentView(overlay);
        playerDialog.setOnDismissListener(dialog -> {
            if (playerDialog == dialog) finishPlayer(STOPPED, 0);
        });
        playerDialog.show();
        playerDialog.getWindow().setLayout(-1, -1);

        timeline.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onStartTrackingTouch(SeekBar bar) { dragging = true; }
            @Override public void onProgressChanged(SeekBar bar, int value, boolean fromUser) {
                if (fromUser) setClock(value, bar.getMax());
            }
            @Override public void onStopTrackingTouch(SeekBar bar) {
                dragging = false;
                if (prepared) seek(bar.getProgress());
            }
        });
        VideoView opening = video;
        video.setOnPreparedListener(player -> {
            if (opening != video) return;
            mediaPlayer = player;
            prepared = true;
            player.setOnSeekCompleteListener(p -> {
                if (opening == video) pendingSeek = -1;
            });
            if (audioOnly) {
                loading.setText(title);
                loading.setTextSize(24);
            } else {
                loading.setVisibility(View.GONE);
            }
            timeline.setMax(Math.max(0, video.getDuration()));
            timeline.setEnabled(video.getDuration() > 0);
            toggle.setEnabled(true);
            if (start > 0) seek(start);
            video.start();
            tick.run();
        });
        video.setOnCompletionListener(player -> {
            if (opening == video) finishPlayer(COMPLETE, 0);
        });
        video.setOnErrorListener((player, what, extra) -> {
            if (opening == video) finishPlayer(ERROR, extra == 0 ? what : extra);
            return true;
        });
        video.setVideoURI(Uri.parse(url));
    }

    private void seek(int target) {
        position = target;
        pendingSeek = target;
        mediaPlayer.seekTo(target, MediaPlayer.SEEK_CLOSEST);
        updatePlayer();
    }

    private final Runnable tick = new Runnable() {
        @Override public void run() {
            if (video == null || !prepared) return;
            updatePlayer();
            handler.postDelayed(this, 250);
        }
    };

    private void updatePlayer() {
        if (!prepared || video == null) return;
        if (pendingSeek < 0) position = Math.max(0, video.getCurrentPosition());
        boolean playing = video.isPlaying();
        playback = new long[] {PLAYING, position, playing ? 0 : 1, 0};
        toggle.setText(playing ? "Pause" : "Play");
        if (!dragging) {
            timeline.setProgress(position);
            setClock(position, timeline.getMax());
        }
    }

    private void setClock(int value, int duration) {
        clock.setText(formatTime(value) + " / " + formatTime(duration));
    }

    private static String formatTime(int millis) {
        int seconds = millis / 1000;
        return String.format(java.util.Locale.ROOT, "%d:%02d", seconds / 60, seconds % 60);
    }

    private void finishPlayer(int reason, int error) {
        if (video == null) return;
        handler.removeCallbacks(tick);
        if (reason == COMPLETE && video.getDuration() > 0) position = video.getDuration();
        else if (prepared && pendingSeek < 0) position = Math.max(position, video.getCurrentPosition());
        playback = new long[] {reason, position, 0, error};
        VideoView closing = video;
        video = null;
        mediaPlayer = null;
        prepared = false;
        closing.stopPlayback();
        Dialog dialog = playerDialog;
        playerDialog = null;
        dialog.dismiss();
    }

    @Override public void onBackPressed() {
        if (video != null) finishPlayer(STOPPED, 0);
        else back.set(true);
    }

    @Override protected void onPause() {
        if (video != null && prepared) {
            video.pause();
            updatePlayer();
        }
        super.onPause();
    }

    @Override protected void onStop() {
        finishPlayer(STOPPED, 0);
        super.onStop();
    }

    private int dp(int value) { return Math.round(getResources().getDisplayMetrics().density * value); }
}
