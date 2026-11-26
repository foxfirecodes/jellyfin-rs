package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.app.Dialog;
import android.app.NativeActivity;
import android.content.Intent;
import android.graphics.Color;
import android.media.AudioManager;
import android.media.MediaPlayer;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.GestureDetector;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.Toast;
import android.widget.VideoView;
import java.util.ArrayList;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

public final class HostActivity extends NativeActivity {
    private static final int LOADING = 1, PLAYING = 2, STOPPED = 3, COMPLETE = 4, ERROR = 5;
    private final AtomicReference<String[]> credentials = new AtomicReference<>();
    private final AtomicReference<String> search = new AtomicReference<>();
    private final AtomicBoolean back = new AtomicBoolean();
    private final AtomicBoolean next = new AtomicBoolean();
    private final Handler handler = new Handler(Looper.getMainLooper());
    private ControlPanel control;
    private volatile long[] playback = {STOPPED, 0, 0, 0};
    private volatile int[] safeInsets = new int[4];
    private Dialog playerDialog;
    private AlertDialog playerMenu;
    private VideoControls controls;
    private VideoView video;
    private MediaPlayer mediaPlayer;
    private ProgressBar loading;
    private boolean prepared;
    private boolean fullscreen;
    private boolean nextAvailable;
    private float speed;
    private int position;
    private int pendingSeek = -1;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        control = new ControlPanel(this);
        control.checkOnStartup();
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

    public void showControl(String screen) {
        runOnUiThread(() -> control.show(screen));
    }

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
    public boolean takeNext() { return next.getAndSet(false); }

    public void setNextAvailable(boolean available) {
        runOnUiThread(() -> {
            nextAvailable = available;
            if (controls != null) controls.nextAvailable(prepared && available);
        });
    }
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
        fullscreen = false;
        speed = 1f;
        pendingSeek = -1;
        FrameLayout overlay = new FrameLayout(this);
        overlay.setBackgroundColor(Color.BLACK);
        overlay.setKeepScreenOn(true);
        video = new VideoView(this);
        VideoView opening = video;
        overlay.addView(video, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));
        loading = new ProgressBar(this);
        loading.setContentDescription("Loading");
        overlay.addView(loading, new FrameLayout.LayoutParams(dp(64), dp(64), Gravity.CENTER));
        controls = new VideoControls(this, title, new VideoControls.Actions() {
            @Override public void stop() { finishPlayer(STOPPED, 0); }
            @Override public void next() { if (prepared && nextAvailable) next.set(true); }
            @Override public void toggle() {
                if (!prepared) return;
                if (video.isPlaying()) video.pause(); else video.start();
                updatePlayer();
                keepControlsVisible();
            }
            @Override public void seek(int target) {
                if (prepared && video.getDuration() > 0) HostActivity.this.seek(target);
                keepControlsVisible();
            }
            @Override public void fullscreen() { setPlayerFullscreen(!fullscreen); }
            @Override public void speed() { chooseSpeed(); }
            @Override public void audio() { chooseTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO, "Audio tracks"); }
            @Override public void subtitles() { chooseTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_SUBTITLE, "Subtitles"); }
            @Override public void info() { showPlaybackInfo(); }
            @Override public void report() {
                if (playerDialog != null) {
                    if (prepared) {
                        video.pause();
                        updatePlayer();
                    }
                    control.report("playback", playerDialog.getWindow(), video);
                }
            }
        }, audioOnly);
        overlay.addView(controls, new FrameLayout.LayoutParams(-1, -1));
        GestureDetector gestures = new GestureDetector(this, new GestureDetector.SimpleOnGestureListener() {
            @Override public boolean onDown(MotionEvent event) { return true; }
            @Override public boolean onSingleTapConfirmed(MotionEvent event) {
                if (opening != video) return true;
                if (controls.isShown()) {
                    controls.setVisibility(View.INVISIBLE);
                } else {
                    keepControlsVisible();
                }
                return true;
            }
            @Override public boolean onDoubleTap(MotionEvent event) {
                if (opening != video || !prepared || controls.locked() || video.getDuration() <= 0) return true;
                float fraction = event.getX() / overlay.getWidth();
                if (fraction < 0.4f || fraction > 0.6f) {
                    int offset = fraction < 0.4f ? -10000 : 30000;
                    int last = Math.max(0, video.getDuration() - 250);
                    seek((int) Math.max(0, Math.min(last, (long) position + offset)));
                    keepControlsVisible();
                }
                return true;
            }
        });
        overlay.setOnTouchListener((view, event) -> gestures.onTouchEvent(event));
        // NativeActivity's EGL surface owns its window. Playback uses a dialog so
        // Android can composite the video surface and media controls above it.
        playerDialog = new Dialog(this, android.R.style.Theme_Material_NoActionBar);
        playerDialog.setContentView(overlay);
        playerDialog.setOnDismissListener(dialog -> {
            if (playerDialog == dialog) finishPlayer(STOPPED, 0);
        });
        playerDialog.show();
        Window window = playerDialog.getWindow();
        window.setLayout(-1, -1);
        window.setStatusBarColor(Color.BLACK);
        window.setNavigationBarColor(Color.BLACK);
        overlay.setOnApplyWindowInsetsListener((view, insets) -> {
            if (opening != video) return view.onApplyWindowInsets(insets);
            if (fullscreen) {
                controls.setPadding(insets.getStableInsetLeft(), insets.getStableInsetTop(),
                    insets.getStableInsetRight(), insets.getStableInsetBottom());
            } else {
                controls.setPadding(0, 0, 0, 0);
            }
            return view.onApplyWindowInsets(insets);
        });
        video.setOnPreparedListener(player -> {
            if (opening != video) return;
            mediaPlayer = player;
            prepared = true;
            player.setOnSeekCompleteListener(p -> {
                if (opening == video) pendingSeek = -1;
            });
            loading.setVisibility(View.GONE);
            controls.ready(video.getDuration(), hasTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_SUBTITLE));
            controls.nextAvailable(nextAvailable);
            if (start > 0) seek(start);
            video.start();
            if (!audioOnly && player.getVideoWidth() < player.getVideoHeight()) setPlayerFullscreen(true);
            keepControlsVisible();
            tick.run();
        });
        video.setOnInfoListener((player, info, extra) -> {
            if (opening != video) return false;
            if (info == MediaPlayer.MEDIA_INFO_BUFFERING_START) loading.setVisibility(View.VISIBLE);
            if (info == MediaPlayer.MEDIA_INFO_BUFFERING_END) loading.setVisibility(View.GONE);
            return false;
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
        controls.update(position, playing);
        controls.buffered(video.getBufferPercentage());
    }

    private void keepControlsVisible() {
        if (controls == null) return;
        controls.setVisibility(View.VISIBLE);
        handler.removeCallbacks(hideControls);
        handler.postDelayed(hideControls, 2500);
    }

    private final Runnable hideControls = () -> {
        if (video != null && video.isPlaying() && !controls.dragging()) {
            controls.setVisibility(View.INVISIBLE);
        }
    };

    private void setPlayerFullscreen(boolean enabled) {
        if (playerDialog == null) return;
        fullscreen = enabled;
        View decor = playerDialog.getWindow().getDecorView();
        int flags = View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY | View.SYSTEM_UI_FLAG_FULLSCREEN
            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_LAYOUT_STABLE;
        decor.setSystemUiVisibility(fullscreen ? flags : 0);
        decor.requestApplyInsets();
        controls.fullscreen(fullscreen);
        keepControlsVisible();
    }

    private boolean hasTrack(int type) {
        for (MediaPlayer.TrackInfo track : mediaPlayer.getTrackInfo()) {
            if (track.getTrackType() == type) return true;
        }
        return false;
    }

    private void chooseTrack(int type, String title) {
        if (!prepared) return;
        MediaPlayer player = mediaPlayer;
        ArrayList<Integer> indices = new ArrayList<>();
        ArrayList<String> labels = new ArrayList<>();
        if (type == MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_SUBTITLE) {
            indices.add(-1);
            labels.add("Off");
        }
        MediaPlayer.TrackInfo[] tracks = player.getTrackInfo();
        for (int i = 0; i < tracks.length; i++) {
            if (tracks[i].getTrackType() == type) {
                indices.add(i);
                String language = tracks[i].getLanguage();
                labels.add(language == null || "und".equals(language) ? "Track " + indices.size() : language);
            }
        }
        int selected = player.getSelectedTrack(type);
        if (labels.isEmpty()) {
            playerMenu(new AlertDialog.Builder(this).setTitle(title).setMessage("No audio tracks")
                .setPositiveButton("Close", null));
            return;
        }
        playerMenu(new AlertDialog.Builder(this).setTitle(title)
            .setSingleChoiceItems(labels.toArray(new String[0]), indices.indexOf(selected), (dialog, which) -> {
                if (mediaPlayer == player) {
                    int index = indices.get(which);
                    try {
                        if (index >= 0) player.selectTrack(index);
                        else if (selected >= 0) player.deselectTrack(selected);
                    } catch (IllegalArgumentException | IllegalStateException error) {
                        Toast.makeText(this, "Could not change the track", Toast.LENGTH_SHORT).show();
                    }
                }
                dialog.dismiss();
            }));
    }

    private void chooseSpeed() {
        if (!prepared) return;
        float[] options = {.5f, .75f, 1f, 1.25f, 1.5f, 1.75f, 2f};
        String[] labels = new String[options.length];
        int selected = -1;
        for (int i = 0; i < options.length; i++) {
            labels[i] = options[i] + "×";
            if (options[i] == speed) selected = i;
        }
        MediaPlayer player = mediaPlayer;
        playerMenu(new AlertDialog.Builder(this).setTitle("Playback speed")
            .setSingleChoiceItems(labels, selected, (dialog, which) -> {
                if (mediaPlayer == player) {
                    boolean playing = video.isPlaying();
                    try {
                        player.setPlaybackParams(player.getPlaybackParams().setSpeed(options[which]));
                        speed = options[which];
                        if (!playing) video.pause();
                        updatePlayer();
                    } catch (IllegalArgumentException | IllegalStateException error) {
                        Toast.makeText(this, "Could not change playback speed", Toast.LENGTH_SHORT).show();
                    }
                }
                dialog.dismiss();
            }));
    }

    private void showPlaybackInfo() {
        if (!prepared) return;
        playerMenu(new AlertDialog.Builder(this).setTitle("Playback information")
            .setMessage(mediaPlayer.getVideoWidth() + " × " + mediaPlayer.getVideoHeight())
            .setPositiveButton("Close", null));
    }

    private void playerMenu(AlertDialog.Builder builder) {
        handler.removeCallbacks(hideControls);
        AlertDialog menu = builder.create();
        VideoView opening = video;
        playerMenu = menu;
        menu.setOnDismissListener(dialog -> {
            if (playerMenu == menu) playerMenu = null;
            if (opening == video) keepControlsVisible();
        });
        menu.show();
    }

    private void finishPlayer(int reason, int error) {
        if (video == null) return;
        next.set(false);
        handler.removeCallbacks(tick);
        handler.removeCallbacks(hideControls);
        if (reason == COMPLETE && video.getDuration() > 0) position = video.getDuration();
        else if (prepared && pendingSeek < 0) position = Math.max(0, video.getCurrentPosition());
        playback = new long[] {reason, position, 0, error};
        VideoView closing = video;
        video = null;
        if (playerMenu != null) playerMenu.dismiss();
        mediaPlayer = null;
        prepared = false;
        closing.stopPlayback();
        Dialog dialog = playerDialog;
        playerDialog = null;
        controls = null;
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

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        control.activityResult(request, result, data);
    }

    @Override protected void onDestroy() {
        control.close();
        super.onDestroy();
    }

    private int dp(int value) { return Math.round(getResources().getDisplayMetrics().density * value); }
}
