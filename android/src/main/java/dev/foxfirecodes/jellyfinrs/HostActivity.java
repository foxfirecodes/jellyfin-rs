package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.app.Dialog;
import android.app.NativeActivity;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.graphics.Color;
import android.media.AudioManager;
import android.media.MediaPlayer;
import android.net.Uri;
import android.os.Bundle;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.GestureDetector;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.Window;
import android.view.WindowManager;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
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
    private final MediaExports mediaExports = new MediaExports(this);
    private final AtomicReference<String[]> credentials = new AtomicReference<>();
    private final AtomicReference<String> search = new AtomicReference<>();
    private final AtomicReference<String> syncGroupName = new AtomicReference<>();
    private final AtomicReference<String> syncMenuAction = new AtomicReference<>();
    private final AtomicBoolean back = new AtomicBoolean();
    private final java.util.concurrent.ArrayBlockingQueue<long[]> transport =
        new java.util.concurrent.ArrayBlockingQueue<>(32);
    private final Handler handler = new Handler(Looper.getMainLooper());
    private ControlPanel control;
    private volatile long[] playback = {STOPPED, 0, 0, 0};
    private volatile int[] safeInsets = new int[4];
    private Dialog playerDialog;
    private AlertDialog playerMenu;
    private PlayerSyncMenu playerSyncMenu;
    private VideoControls controls;
    private VideoView video;
    private MediaPlayer mediaPlayer;
    private ProgressBar loading;
    private boolean prepared;
    private boolean foreground;
    private boolean opened;
    private boolean playWhenReady;
    private boolean syncPlaying;
    private boolean buffering;
    private boolean fullscreen;
    private boolean ownsPlaybackOrientation;
    private int browsingOrientation;
    private Runnable unregisterBack;
    private boolean nextAvailable;
    private boolean previousAvailable;
    private float speed;
    private int position;
    private int pendingSeek = -1;
    private int inFlightSeek = -1;
    private long playbackKey;
    private static native void checkpointPlayback(long key, long position);
    static native String controlOrigin(String address);
    static native long sendFeedback(String address, String report) throws java.io.IOException;
    private ScrollMotion scrollMotion;

    // The Rust UI thread owns the fling scroller.
    private ScrollMotion scrollMotion() {
        if (scrollMotion == null) scrollMotion = new ScrollMotion(this);
        return scrollMotion;
    }

    public int scrollTouchSlop() { return scrollMotion().touchSlop(); }
    public boolean flingScroll(int speed, int position, int limit) {
        return scrollMotion().fling(speed, position, limit);
    }
    public int scrollFlingPosition() { return scrollMotion().position(); }

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        if (Build.VERSION.SDK_INT >= 33) {
            OnBackInvokedDispatcher backDispatcher = getOnBackInvokedDispatcher();
            OnBackInvokedCallback callback = this::onBackPressed;
            backDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
            unregisterBack = () -> backDispatcher.unregisterOnBackInvokedCallback(callback);
        }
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

    public void promptSyncGroup() {
        runOnUiThread(() -> {
            LinearLayout fields = form();
            EditText name = field(fields, "Group name", InputType.TYPE_CLASS_TEXT, "Watch together");
            name.setFilters(new android.text.InputFilter[] {new android.text.InputFilter.LengthFilter(100)});
            name.setSelectAllOnFocus(true);
            new AlertDialog.Builder(this).setTitle("Create SyncPlay group").setView(fields)
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Create", (dialog, which) -> syncGroupName.set(name.getText().toString()))
                .show();
        });
    }

    public String takeSyncGroupName() { return syncGroupName.getAndSet(null); }

    public void showSyncNotice(String message) {
        runOnUiThread(() -> {
            if (foreground) Toast.makeText(this, message, Toast.LENGTH_SHORT).show();
        });
    }

    public String takePlayerSyncAction() { return syncMenuAction.getAndSet(null); }

    public void showPlayerSyncMenu(String data) {
        runOnUiThread(() -> {
            if (data.isEmpty() || video == null) {
                closePlayerSyncMenu();
                return;
            }
            if (playerSyncMenu == null) {
                handler.removeCallbacks(hideControls);
                playerSyncMenu = new PlayerSyncMenu(this, syncMenuAction::set);
            }
            playerSyncMenu.update(data);
        });
    }

    private void closePlayerSyncMenu() {
        if (playerSyncMenu == null) return;
        playerSyncMenu.dismiss();
        playerSyncMenu = null;
        keepControlsVisible();
    }
    public boolean takeBack() { return back.getAndSet(false); }
    public void setTrackAvailability(boolean hasPrevious, boolean hasNext) {
        runOnUiThread(() -> {
            previousAvailable = hasPrevious;
            nextAvailable = hasNext;
            if (controls != null) controls.trackAvailability(prepared && hasPrevious, prepared && hasNext);
        });
    }
    public void finishHost() { runOnUiThread(this::finish); }
    public void copyMediaLink(String url) { mediaExports.copyLink(url); }
    public void saveMedia(String url, String authorization, String filename) {
        mediaExports.save(url, authorization, filename);
    }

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

    public void openPlayer(String url, String title, long startMs, boolean audioOnly, long key, boolean sync) {
        int start = (int) Math.min(startMs, Integer.MAX_VALUE);
        playback = new long[] {LOADING, start, 0, 0};
        transport.clear();
        runOnUiThread(() -> showPlayer(url, title, start, audioOnly, key, sync));
    }

    public long[] playbackStatus() { return playback; }
    public long[] takePlaybackIntent() { return transport.poll(); }

    public void detachSyncPlayer(long key) {
        runOnUiThread(() -> {
            if (key != playbackKey || video == null) return;
            syncPlaying = false;
            controls.syncStatus(false, prepared);
        });
    }

    public void syncControl(long key, int pause, long target) {
        runOnUiThread(() -> {
            if (key != playbackKey || !prepared || !syncPlaying) return;
            if (pause == 1) {
                playWhenReady = false;
                if (video.isPlaying()) video.pause();
            }
            if (target >= 0) seek((int) Math.min(target, Integer.MAX_VALUE));
            if (pause == 0) {
                playWhenReady = true;
                if (foreground && !video.isPlaying()) video.start();
            }
            updatePlayer();
            if (pause == 1) keepControlsVisible();
        });
    }

    private void userSeek(int target) {
        if (syncPlaying) transport.offer(new long[] {2, target});
        else seek(target);
    }
    public void closePlayer(boolean transitioning) {
        runOnUiThread(() -> finishPlayer(STOPPED, 0, transitioning));
    }

    public void releasePlaybackOrientation() {
        runOnUiThread(() -> {
            if (video == null) restoreBrowsingOrientation();
        });
    }

    private void showPlayer(String url, String title, int start, boolean audioOnly, long key, boolean sync) {
        position = start;
        playbackKey = key;
        prepared = false;
        opened = false;
        syncPlaying = sync;
        buffering = false;
        playWhenReady = !sync;
        boolean continuing = ownsPlaybackOrientation;
        if (!continuing) {
            browsingOrientation = getRequestedOrientation();
            ownsPlaybackOrientation = true;
        }
        fullscreen = !audioOnly && (!continuing || fullscreen);
        speed = 1f;
        pendingSeek = -1;
        inFlightSeek = -1;
        FrameLayout overlay = new FrameLayout(this);
        overlay.setBackgroundColor(Color.BLACK);
        overlay.setKeepScreenOn(true);
        video = new VideoView(this);
        VideoView opening = video;
        opening.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override public void surfaceCreated(SurfaceHolder holder) {}
            @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {}
            @Override public void surfaceDestroyed(SurfaceHolder holder) {
                if (opening != video) return;
                prepared = false;
                mediaPlayer = null;
                playback = new long[] {LOADING, position, 0, 0};
            }
        });
        overlay.addView(video, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));
        loading = new ProgressBar(this);
        loading.setContentDescription("Loading");
        overlay.addView(loading, new FrameLayout.LayoutParams(dp(64), dp(64), Gravity.CENTER));
        controls = new VideoControls(this, title, new VideoControls.Actions() {
            @Override public void stop() { finishPlayer(STOPPED, 0); }
            @Override public void previous() { if (prepared && previousAvailable) transport.offer(new long[] {4, 0}); }
            @Override public void next() { if (prepared && nextAvailable) transport.offer(new long[] {3, 0}); }
            @Override public void toggle() {
                if (!prepared) return;
                if (syncPlaying) {
                    transport.offer(new long[] {1, video.isPlaying() ? 1 : 0});
                    keepControlsVisible();
                    return;
                }
                playWhenReady = !video.isPlaying();
                if (playWhenReady) video.start(); else video.pause();
                updatePlayer();
                keepControlsVisible();
            }
            @Override public void seek(int target) {
                if (prepared && video.getDuration() > 0) userSeek(target);
                keepControlsVisible();
            }
            @Override public void fullscreen() { setPlayerFullscreen(!fullscreen); }
            @Override public void speed() { if (!syncPlaying) chooseSpeed(); }
            @Override public void audio() { chooseTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO, "Audio tracks"); }
            @Override public void subtitles() { chooseTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_SUBTITLE, "Subtitles"); }
            @Override public void info() { showPlaybackInfo(); }
            @Override public void syncPlay() { syncMenuAction.set("open"); }
            @Override public void report() {
                if (playerDialog != null) {
                    if (prepared && !syncPlaying) {
                        playWhenReady = false;
                        video.pause();
                        updatePlayer();
                    }
                    control.report("playback", playerDialog.getWindow(), video);
                }
            }
        }, audioOnly, sync);
        overlay.addView(controls, new FrameLayout.LayoutParams(-1, -1));
        GestureDetector gestures = new GestureDetector(this, new GestureDetector.SimpleOnGestureListener() {
            private int firstSide;
            private int lastSide;
            private long lastSkipTime = -1;
            private long consumedDownTime = -1;

            private int side(MotionEvent event) {
                float fraction = event.getX() / overlay.getWidth();
                return fraction < 0.4f ? -1 : fraction > 0.6f ? 1 : 0;
            }

            private boolean skip(MotionEvent event, int side) {
                if (side == 0 || opening != video || !prepared || controls.locked()) return false;
                int duration = video.getDuration();
                if (duration <= 0) return false;
                samplePosition();
                int offset = side < 0 ? -10_000 : 30_000;
                userSeek((int) Math.max(0, Math.min(Math.max(0, duration - 250), (long) position + offset)));
                lastSide = side;
                lastSkipTime = event.getEventTime();
                consumedDownTime = event.getDownTime();
                keepControlsVisible();
                return true;
            }

            @Override public boolean onDown(MotionEvent event) { return true; }
            @Override public boolean onSingleTapUp(MotionEvent event) {
                int side = side(event);
                if (lastSkipTime >= 0 && side == lastSide
                        && event.getEventTime() - lastSkipTime <= ViewConfiguration.getDoubleTapTimeout()) {
                    return skip(event, side);
                }
                lastSkipTime = -1;
                return false;
            }
            @Override public boolean onSingleTapConfirmed(MotionEvent event) {
                if (opening != video || event.getDownTime() == consumedDownTime) return true;
                if (controls.isShown()) {
                    controls.setVisibility(View.INVISIBLE);
                } else {
                    keepControlsVisible();
                }
                return true;
            }
            @Override public boolean onDoubleTap(MotionEvent event) {
                firstSide = side(event);
                return true;
            }
            @Override public boolean onDoubleTapEvent(MotionEvent event) {
                if (event.getActionMasked() == MotionEvent.ACTION_UP && side(event) == firstSide) {
                    skip(event, firstSide);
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
            opened = true;
            pendingSeek = -1;
            inFlightSeek = -1;
            player.setOnSeekCompleteListener(p -> {
                if (opening != video || p != mediaPlayer) return;
                if (pendingSeek != inFlightSeek) {
                    sendSeek();
                } else {
                    pendingSeek = -1;
                    inFlightSeek = -1;
                    updatePlayer();
                }
            });
            loading.setVisibility(View.GONE);
            controls.ready(video.getDuration(), hasTrack(MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_SUBTITLE), syncPlaying);
            controls.trackAvailability(previousAvailable, nextAvailable);
            if (position > 0) seek(position);
            if (foreground && playWhenReady) video.start(); else video.pause();
            if (!audioOnly) setPlayerFullscreen(fullscreen);
            keepControlsVisible();
            handler.removeCallbacks(tick);
            if (foreground) tick.run();
        });
        video.setOnInfoListener((player, info, extra) -> {
            if (opening != video) return false;
            if (info == MediaPlayer.MEDIA_INFO_BUFFERING_START) {
                buffering = true;
                loading.setVisibility(View.VISIBLE);
            } else if (info == MediaPlayer.MEDIA_INFO_BUFFERING_END) {
                buffering = false;
                loading.setVisibility(View.GONE);
            }
            updatePlayer();
            return false;
        });
        video.setOnCompletionListener(player -> {
            if (opening == video) finishPlayer(COMPLETE, 0, nextAvailable);
        });
        video.setOnErrorListener((player, what, extra) -> {
            if (opening == video) finishPlayer(ERROR, extra == 0 ? what : extra);
            return true;
        });
        video.setVideoURI(Uri.parse(url));
        if (audioOnly && getRequestedOrientation() != browsingOrientation) {
            setRequestedOrientation(browsingOrientation);
        } else if (continuing && fullscreen) {
            setPlayerFullscreen(true);
        }
    }

    private void seek(int target) {
        position = target;
        pendingSeek = target;
        if (inFlightSeek < 0) sendSeek();
        updatePlayer();
    }

    private void sendSeek() {
        inFlightSeek = pendingSeek;
        mediaPlayer.seekTo(inFlightSeek, MediaPlayer.SEEK_CLOSEST);
    }

    private final Runnable tick = new Runnable() {
        @Override public void run() {
            if (!foreground || video == null || !prepared) return;
            updatePlayer();
            handler.postDelayed(this, 250);
        }
    };

    private void samplePosition() {
        if (!prepared || pendingSeek >= 0) return;
        // VideoView returns zero after losing its player, including on a decoder error.
        int sample = video.getCurrentPosition();
        if (sample > 0) position = sample;
    }

    private void updatePlayer() {
        if (!prepared || video == null) return;
        samplePosition();
        boolean playing = video.isPlaying();
        playback = new long[] {PLAYING, position, playing ? 0 : 1, buffering || pendingSeek >= 0 ? 1 : 0};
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
        if (mediaPlayer != null && mediaPlayer.getVideoWidth() > 0) {
            int orientation = browsingOrientation;
            if (mediaPlayer.getVideoWidth() >= mediaPlayer.getVideoHeight()) {
                orientation = enabled ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                    : ActivityInfo.SCREEN_ORIENTATION_PORTRAIT;
            }
            if (getRequestedOrientation() != orientation) setRequestedOrientation(orientation);
        }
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
        finishPlayer(reason, error, false);
    }

    private void finishPlayer(int reason, int error, boolean transitioning) {
        if (video == null) return;
        transport.clear();
        handler.removeCallbacks(tick);
        handler.removeCallbacks(hideControls);
        if (reason == COMPLETE && video.getDuration() > 0) position = video.getDuration();
        else if (reason != ERROR) samplePosition();
        playback = new long[] {reason, position, 0, error};
        VideoView closing = video;
        video = null;
        closePlayerSyncMenu();
        if (playerMenu != null) playerMenu.dismiss();
        mediaPlayer = null;
        prepared = false;
        closing.stopPlayback();
        Dialog dialog = playerDialog;
        playerDialog = null;
        controls = null;
        dialog.dismiss();
        if (!transitioning) restoreBrowsingOrientation();
    }

    private void restoreBrowsingOrientation() {
        if (!ownsPlaybackOrientation) return;
        ownsPlaybackOrientation = false;
        if (getRequestedOrientation() != browsingOrientation) setRequestedOrientation(browsingOrientation);
    }

    @Override public void onBackPressed() {
        if (video != null) finishPlayer(STOPPED, 0);
        else back.set(true);
    }

    @Override protected void onPause() {
        foreground = false;
        if (video != null) {
            playWhenReady = false;
            if (prepared) {
                video.pause();
                updatePlayer();
            }
            if (opened) checkpointPlayback(playbackKey, position);
        }
        handler.removeCallbacks(tick);
        handler.removeCallbacks(hideControls);
        super.onPause();
    }

    @Override protected void onResume() {
        super.onResume();
        foreground = true;
        if (video != null) {
            keepControlsVisible();
            if (prepared) tick.run();
        }
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        control.activityResult(request, result, data);
        mediaExports.activityResult(request, result, data);
    }

    @Override protected void onDestroy() {
        finishPlayer(STOPPED, 0);
        restoreBrowsingOrientation();
        if (unregisterBack != null) unregisterBack.run();
        control.close();
        super.onDestroy();
    }

    private int dp(int value) { return Math.round(getResources().getDisplayMetrics().density * value); }
}
