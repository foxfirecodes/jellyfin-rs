package dev.foxfirecodes.jellyfinrs;

import static dev.foxfirecodes.jellyfinrs.PlaybackTrace.Event.*;

import android.app.AlertDialog;
import android.app.Dialog;
import android.app.NativeActivity;
import android.app.PictureInPictureParams;
import android.app.PictureInPictureUiState;
import android.app.UiModeManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.Rect;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.InputType;
import android.util.Rational;
import android.view.DisplayCutout;
import android.view.GestureDetector;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.WindowMetrics;
import android.view.inputmethod.EditorInfo;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;
import java.util.ArrayList;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

public final class HostActivity extends NativeActivity {
    private static final int LOADING = 1, PLAYING = 2, STOPPED = 3, COMPLETE = 4, ERROR = 5;
    private static final long CANCEL_TRANSITION = 5;
    private final MediaExports mediaExports = new MediaExports(this);
    private final AssetPicker assetPicker = new AssetPicker(this);
    private final AtomicReference<String[]> credentials = new AtomicReference<>();
    private final AtomicReference<String> quickConnectServer = new AtomicReference<>();
    private final AtomicReference<String> quickConnectCode = new AtomicReference<>();
    private final AtomicBoolean quickConnectCancelled = new AtomicBoolean();
    private AlertDialog quickConnectStatus;
    private TextView quickConnectMessage;
    private TextView quickConnectDisplayCode;
    private AlertDialog quickConnectApproval;
    private EditText quickConnectApprovalCode;
    private final AtomicReference<String> search = new AtomicReference<>();
    private SearchDialog searchDialog;
    private final AtomicReference<String> syncGroupName = new AtomicReference<>();
    private final AtomicReference<String> syncMenuAction = new AtomicReference<>();
    private final AtomicReference<long[]> qualityChange = new AtomicReference<>();
    private final AtomicBoolean back = new AtomicBoolean();
    private final AtomicBoolean refreshPage = new AtomicBoolean();
    private static final long STALE_BACKGROUND_MS = 60_000;
    private long stoppedAt = -1;
    private final java.util.concurrent.ArrayBlockingQueue<long[]> transport =
        new java.util.concurrent.ArrayBlockingQueue<>(32);
    private final Handler handler = new Handler(Looper.getMainLooper());
    private volatile PlaybackTrace trace;
    private ControlPanel control;
    private volatile long[] playback = {STOPPED, 0, 0, 0, 1};
    private volatile long playbackRevision;
    private org.json.JSONArray qualityOptions = new org.json.JSONArray();
    private int qualitySelection;
    private boolean qualityPending;
    private boolean qualityReplacing;
    private volatile int[] safeInsets = new int[4];
    private volatile boolean television;
    private Dialog playerDialog;
    private AlertDialog playerMenu;
    private PlayerSyncMenu playerSyncMenu;
    private final java.util.concurrent.ArrayBlockingQueue<long[]> queueActions =
        new java.util.concurrent.ArrayBlockingQueue<>(32);
    private PlayerQueueMenu playerQueueMenu;
    private VideoControls controls;
    private SegmentPrompt segmentPrompt;
    private PlaybackInfoPanel playerInfo;
    private PlaybackSurface video;
    private Surface mainSurface;
    private Surface displayedSurface;
    private PlaybackEngine mediaPlayer;
    private ProgressBar loading;
    private ImageView loadingArtwork;
    private boolean prepared;
    private boolean foreground;
    private boolean started;
    private boolean background;
    private boolean playWhenReady;
    private boolean syncPlaying;
    private boolean buffering;
    private boolean fullscreen;
    private boolean enteredFromPortrait;
    private int playbackOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
    private boolean pipSupported;
    private boolean pip;
    private PictureInPictureParams lastPipParams;
    private boolean audioOnly;
    private boolean needsFrame;
    private boolean primingFrame;
    private boolean renderedFirstFrame;
    private AudioFocusRequest audioFocus;
    private boolean focusHeld;
    private boolean focusAllowed;
    private boolean ducked;
    private String mediaTitle;
    private String mediaSubtitle;
    private Bitmap mediaArt;
    private int buffered;
    private long lastCheckpoint;
    private int orientation;
    private Runnable unregisterBack;
    private boolean nextAvailable;
    private boolean previousAvailable;
    private float speed;
    private int position;
    private int pendingSeek = -1;
    private int inFlightSeek = -1;
    private volatile long playbackKey;
    private volatile PlaybackFailure playbackFailure;

    private static final class PlaybackFailure {
        final long key;
        final String details;

        PlaybackFailure(long key, String details) {
            this.key = key;
            this.details = details;
        }
    }

    private static native void checkpointPlayback(long key, long position, boolean paused);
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
        trace = ((JellyfinApplication) getApplication()).trace;
        trace.add(STARTUP, 2);
        UiModeManager mode = (UiModeManager) getSystemService(Context.UI_MODE_SERVICE);
        television = getPackageManager().hasSystemFeature(PackageManager.FEATURE_LEANBACK)
            || mode.getCurrentModeType() == Configuration.UI_MODE_TYPE_TELEVISION;
        if (television) getWindow().addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
        super.onCreate(state);
        orientation = getResources().getConfiguration().orientation;
        trace.add(ORIENTATION, orientation);
        pipSupported = !television && getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE);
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
        trace.add(STARTUP, 3);
    }

    public boolean isTelevision() { return television; }

    static boolean isDirectionalKey(int key) {
        return key >= KeyEvent.KEYCODE_DPAD_UP && key <= KeyEvent.KEYCODE_DPAD_RIGHT;
    }

    static boolean isSelectKey(int key) {
        return key == KeyEvent.KEYCODE_DPAD_CENTER || key == KeyEvent.KEYCODE_ENTER
            || key == KeyEvent.KEYCODE_NUMPAD_ENTER;
    }

    public void traceStartup(int checkpoint) { trace.add(STARTUP, checkpoint); }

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
            AlertDialog dialog = new AlertDialog.Builder(this).setTitle("Connect to Jellyfin").setView(fields)
                .setNegativeButton("Cancel", null)
                .setNeutralButton("Use Quick Connect", null)
                .setPositiveButton("Connect", (view, which) -> credentials.set(new String[] {
                    server.getText().toString(), name.getText().toString(), password.getText().toString()
                })).create();
            if (television) {
                server.setId(View.generateViewId());
                name.setId(View.generateViewId());
                password.setId(View.generateViewId());
                server.setNextFocusDownId(name.getId());
                server.setNextFocusForwardId(name.getId());
                name.setNextFocusUpId(server.getId());
                name.setNextFocusDownId(password.getId());
                name.setNextFocusForwardId(password.getId());
                password.setNextFocusUpId(name.getId());
                server.setImeOptions(EditorInfo.IME_ACTION_NEXT);
                name.setImeOptions(EditorInfo.IME_ACTION_NEXT);
                password.setImeOptions(EditorInfo.IME_ACTION_DONE);
                server.requestFocus();
                dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);
            }
            dialog.show();
            if (television) {
                View connect = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
                password.setNextFocusDownId(connect.getId());
                connect.setNextFocusUpId(password.getId());
                View cancel = dialog.getButton(AlertDialog.BUTTON_NEGATIVE);
                View quickConnect = dialog.getButton(AlertDialog.BUTTON_NEUTRAL);
                connect.setNextFocusLeftId(cancel.getId());
                cancel.setNextFocusLeftId(quickConnect.getId());
                quickConnect.setNextFocusRightId(cancel.getId());
                quickConnect.setNextFocusUpId(server.getId());
                navigateRemoteFields(dialog);
            }
            dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> {
                String address = server.getText().toString().trim();
                if (address.isEmpty()) {
                    server.setError("Enter the Jellyfin server address");
                    return;
                }
                quickConnectServer.set(address);
                dialog.dismiss();
            });
        });
    }

    public String[] takeCredentials() { return credentials.getAndSet(null); }

    public String takeQuickConnectServer() { return quickConnectServer.getAndSet(null); }
    public String takeQuickConnectCode() { return quickConnectCode.getAndSet(null); }
    public boolean takeQuickConnectCancel() { return quickConnectCancelled.getAndSet(false); }

    public void showQuickConnect(String message, String code) {
        runOnUiThread(() -> {
            if (quickConnectStatus == null) {
                LinearLayout fields = form();
                quickConnectMessage = new TextView(this);
                quickConnectMessage.setTextSize(16);
                fields.addView(quickConnectMessage);
                quickConnectDisplayCode = new TextView(this);
                quickConnectDisplayCode.setTextSize(36);
                quickConnectDisplayCode.setGravity(Gravity.CENTER);
                fields.addView(quickConnectDisplayCode);
                quickConnectStatus = new AlertDialog.Builder(this).setTitle("Quick Connect")
                    .setView(fields)
                    .setOnCancelListener(dialog -> quickConnectCancelled.set(true))
                    .setNegativeButton("Cancel", (dialog, which) -> quickConnectCancelled.set(true))
                    .show();
            }
            quickConnectMessage.setText(message);
            quickConnectDisplayCode.setText(code);
            quickConnectDisplayCode.setVisibility(code.isEmpty() ? View.GONE : View.VISIBLE);
        });
    }

    public void dismissQuickConnect() {
        runOnUiThread(() -> {
            if (quickConnectStatus != null) {
                quickConnectStatus.dismiss();
                quickConnectStatus = null;
                quickConnectMessage = null;
                quickConnectDisplayCode = null;
            }
        });
    }

    public void promptQuickConnectApproval() {
        runOnUiThread(() -> {
            if (quickConnectApproval != null) return;
            LinearLayout fields = form();
            EditText code = field(fields, "Six-digit code", InputType.TYPE_CLASS_NUMBER, "");
            code.setFilters(new android.text.InputFilter[] {new android.text.InputFilter.LengthFilter(6)});
            AlertDialog dialog = new AlertDialog.Builder(this).setTitle("Quick Connect")
                .setView(fields)
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Authorize", null).create();
            quickConnectApproval = dialog;
            quickConnectApprovalCode = code;
            dialog.setOnDismissListener(view -> {
                quickConnectApproval = null;
                quickConnectApprovalCode = null;
            });
            if (television) {
                code.setId(View.generateViewId());
                code.requestFocus();
                dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);
            }
            dialog.show();
            View authorize = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
            if (television) {
                code.setNextFocusDownId(authorize.getId());
                authorize.setNextFocusUpId(code.getId());
                navigateRemoteFields(dialog);
            }
            authorize.setOnClickListener(view -> {
                dialog.setCancelable(false);
                dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(false);
                view.setEnabled(false);
                code.setEnabled(false);
                quickConnectCode.set(code.getText().toString());
            });
        });
    }

    public void finishQuickConnectApproval(String error) {
        runOnUiThread(() -> {
            AlertDialog dialog = quickConnectApproval;
            if (dialog == null) return;
            if (error.isEmpty()) {
                dialog.dismiss();
                Toast.makeText(this, "Device approved", Toast.LENGTH_SHORT).show();
            } else {
                dialog.setCancelable(true);
                dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(true);
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
                quickConnectApprovalCode.setEnabled(true);
                quickConnectApprovalCode.setError(error);
            }
        });
    }

    private void navigateRemoteFields(AlertDialog dialog) {
        dialog.setOnKeyListener((view, key, event) -> {
            if (event.getAction() != KeyEvent.ACTION_DOWN || (key != KeyEvent.KEYCODE_DPAD_UP
                    && key != KeyEvent.KEYCODE_DPAD_DOWN)) return false;
            View current = dialog.getCurrentFocus();
            if (!(current instanceof EditText)) return false;
            WindowInsets insets = current.getRootWindowInsets();
            if (Build.VERSION.SDK_INT >= 30 && insets != null
                    && insets.isVisible(WindowInsets.Type.ime())) return false;
            int direction = key == KeyEvent.KEYCODE_DPAD_UP ? View.FOCUS_UP : View.FOCUS_DOWN;
            View next = current.focusSearch(direction);
            return next != null && next.requestFocus(direction);
        });
    }

    public void showSearch(String id, String current) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            if (searchDialog != null) searchDialog.dismiss();
            LinearLayout fields = form();
            EditText term = field(fields, "Movies, shows, episodes", InputType.TYPE_CLASS_TEXT, current);
            searchDialog = new SearchDialog(id, fields, term, search);
            AlertDialog dialog = searchDialog.show(television);
            if (television) navigateRemoteFields(dialog);
        });
    }

    public void renderSearchHints(String hints) {
        runOnUiThread(() -> {
            if (searchDialog != null) searchDialog.render(hints);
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
            if (data.isEmpty() || (video == null && !television)) {
                closePlayerSyncMenu();
                return;
            }
            if (playerSyncMenu == null) {
                handler.removeCallbacks(hideControls);
                playerSyncMenu = new PlayerSyncMenu(this, syncMenuAction::set);
            }
            playerSyncMenu.update(data);
            if (video != null) applyPlayerInsets(playerSyncMenu.window());
        });
    }

    private void closePlayerSyncMenu() {
        if (playerSyncMenu == null) return;
        playerSyncMenu.dismiss();
        playerSyncMenu = null;
        keepControlsVisible();
    }

    public long[] takePlayerQueueAction() { return queueActions.poll(); }

    private void openPlayerQueueMenu() {
        if (playerQueueMenu != null || syncPlaying || pip) return;
        if (!queueActions.offer(new long[] {0, PlayerQueueMenu.OPEN, 0})) return;
        PlayerQueueMenu menu = new PlayerQueueMenu(this, action -> {
            if (queueActions.offer(action) && action[1] == PlayerQueueMenu.PLAY) closePlayerQueueMenu();
        });
        menu.onDismiss(() -> {
            if (playerQueueMenu == menu) closePlayerQueueMenu();
        });
        playerQueueMenu = menu;
        handler.removeCallbacks(hideControls);
    }

    public void showPlayerQueueMenu(String data) {
        runOnUiThread(() -> {
            if (data.isEmpty()) {
                closePlayerQueueMenu();
                return;
            }
            if (playerQueueMenu == null || video == null || pip || syncPlaying) return;
            playerQueueMenu.update(data);
            applyPlayerInsets(playerQueueMenu.window());
        });
    }

    private void closePlayerQueueMenu() {
        PlayerQueueMenu menu = playerQueueMenu;
        if (menu == null) return;
        playerQueueMenu = null;
        menu.dismiss();
        queueActions.offer(new long[] {0, PlayerQueueMenu.CLOSE, 0});
        if (video != null) keepControlsVisible();
    }
    public boolean takeBack() { return back.getAndSet(false); }
    public boolean takePageRefresh() { return refreshPage.getAndSet(false); }
    public void setTrackAvailability(boolean hasPrevious, boolean hasNext) {
        runOnUiThread(() -> {
            previousAvailable = hasPrevious;
            nextAvailable = hasNext;
            if (controls != null) controls.trackAvailability(canSkipTrack(false), canSkipTrack(true));
            if (prepared && background) updatePlayer();
        });
    }
    public void finishHost() { runOnUiThread(this::finish); }
    public void copyMediaLink(String url) { mediaExports.copyLink(url); }
    public void pickAsset(boolean image, int maxBytes) { assetPicker.open(image, maxBytes); }
    public Object[] takeAsset() { return assetPicker.take(); }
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

    public void openPlayer(String title, String cardTitle, String cardSubtitle,
                           long startMs, boolean audioOnly, long key, boolean sync, boolean local) {
        int start = (int) Math.min(startMs, Integer.MAX_VALUE);
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            mediaTitle = cardTitle;
            mediaSubtitle = cardSubtitle;
            mediaArt = null;
            if (local) {
                previousAvailable = false;
                nextAvailable = false;
            }
            showPlayer(title, start, audioOnly, key, sync, local);
        });
    }

    public String media3Capabilities() { return Media3DeviceProfile.capabilities(this); }

    public void loadPlayer(String url, String options, String details, long key,
            long revision, long start, boolean paused) {
        runOnUiThread(() -> {
            if (key != playbackKey) return;
            if (video != null && (revision == 0 ? mediaPlayer == null
                    : playback[0] != STOPPED && playback[0] != COMPLETE)) {
                if (revision != 0) {
                    playback = new long[] {LOADING, start, paused ? 1 : 0, 0, paused ? 1 : 0};
                    playbackRevision = revision;
                    replacePlayer((int) start, paused);
                }
                playerInfo.serverDetails(details);
                preparePlayer(url, options);
            } else {
                playbackRevision = revision;
            }
        });
    }

    private void replacePlayer(int start, boolean paused) {
        qualityReplacing = true;
        playbackFailure = null;
        handler.removeCallbacks(tick);
        handler.removeCallbacks(finishFrame);
        prepared = false;
        buffering = false;
        buffered = 0;
        position = start;
        playWhenReady = !paused;
        pendingSeek = -1;
        inFlightSeek = -1;
        needsFrame = true;
        primingFrame = false;
        renderedFirstFrame = false;
        focusAllowed = false;
        if (focusHeld) getSystemService(AudioManager.class).abandonAudioFocusRequest(audioFocus);
        focusHeld = false;
        ducked = false;
        PlaybackEngine outgoing = mediaPlayer;
        mediaPlayer = null;
        if (outgoing != null) outgoing.release();
        displayedSurface = null;
        video.captionText("");
        controls.waitingForMedia();
        if (segmentPrompt != null) segmentPrompt.setVisibility(View.GONE);
        controls.qualityAvailable(false);
        controls.update(position, false);
        setLoading(true);
    }

    public long[] takeQualityChange() { return qualityChange.getAndSet(null); }

    public void setPlayerTimeline(long key, long revision, String data) {
        runOnUiThread(() -> {
            if (key == playbackKey && revision == playbackRevision && video != null)
                controls.setTimeline(data);
        });
    }

    public void setPlayerSegment(long key, long revision, String label, long start, long end,
                                 boolean automatic) {
        runOnUiThread(() -> {
            if (key != playbackKey || revision != playbackRevision || segmentPrompt == null) return;
            if (automatic) skipSegment(start, end, 0);
            else segmentPrompt.setPrompt(label, start, end);
            updateSegmentPrompt();
        });
    }

    private void skipSegment(long start, long end, int minimumRemaining) {
        if (!prepared || pendingSeek >= 0 || buffering || mediaPlayer.getDuration() <= 0) return;
        samplePosition();
        if (start <= position && end - position > minimumRemaining)
            userSeek((int) Math.min(end, mediaPlayer.getDuration()));
    }

    private void updateSegmentPrompt() {
        if (segmentPrompt == null) return;
        boolean wasVisible = segmentPrompt.isShown();
        boolean wasFocused = segmentPrompt.hasFocus();
        segmentPrompt.update(position, prepared && pendingSeek < 0 && !buffering
            && !pip && !isInPictureInPictureMode() && !controls.locked());
        if (television && wasVisible != segmentPrompt.isShown()) {
            controls.setRemoteSegment(segmentPrompt.isShown() ? segmentPrompt : null);
            if (wasFocused && !segmentPrompt.isShown() && controls.isShown()) controls.focusTransport();
        }
    }

    public void setPlayerQuality(long key, String options, int selection) {
        runOnUiThread(() -> {
            if (key != playbackKey || video == null) return;
            try {
                qualityOptions = new org.json.JSONArray(options);
            } catch (org.json.JSONException error) {
                qualityOptions = new org.json.JSONArray();
            }
            qualitySelection = selection;
            qualityPending = false;
            qualityReplacing = false;
            controls.qualityAvailable(prepared && qualityOptions.length() > 0 && !syncPlaying);
        });
    }

    public void setPlayerArtwork(long key, byte[] bytes) {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(bytes, 0, bytes.length, bounds);
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0 || Math.max(bounds.outWidth, bounds.outHeight) > 1024) return;
        Bitmap art = BitmapFactory.decodeByteArray(bytes, 0, bytes.length);
        if (art == null) return;
        int largest = Math.max(art.getWidth(), art.getHeight());
        Bitmap card = largest <= 384 ? art : Bitmap.createScaledBitmap(art,
            Math.max(1, Math.round(art.getWidth() * 384f / largest)),
            Math.max(1, Math.round(art.getHeight() * 384f / largest)), true);
        runOnUiThread(() -> {
            if (key != playbackKey || video == null) return;
            if (loadingArtwork.getVisibility() != View.GONE) loadingArtwork.setImageBitmap(art);
            mediaArt = card;
            PlaybackService.updateMetadata(this);
        });
    }

    public long[] playbackStatus(long key, long revision) {
        return playbackKey == key && playbackRevision == revision
            ? playback : new long[] {LOADING, 0, 0, 0, 1};
    }
    public String playbackFailure(long key) {
        PlaybackFailure failure = playbackFailure;
        return failure != null && failure.key == key ? failure.details : null;
    }
    org.json.JSONObject playbackTrace() { return trace.capture(); }
    public long[] takePlaybackIntent() { return transport.poll(); }

    public void detachSyncPlayer(long key) {
        runOnUiThread(() -> {
            if (key != playbackKey || video == null) return;
            syncPlaying = false;
            controls.syncStatus(false, prepared);
            startMediaSession();
            updatePip();
        });
    }

    public void syncControl(long key, int pause, long target) {
        runOnUiThread(() -> {
            if (key != playbackKey || !prepared || !syncPlaying) return;
            if (pause == 1) {
                playWhenReady = false;
                applyPlayIntent();
            }
            if (target >= 0) seek((int) Math.min(target, Integer.MAX_VALUE));
            if (pause == 0) {
                playWhenReady = true;
                applyPlayIntent();
            }
            updatePlayer();
            if (pause == 1) keepControlsVisible();
        });
    }

    private void userSeek(int target) {
        if (syncPlaying) transport.offer(new long[] {2, target});
        else seek(target);
    }

    public void remoteTransport(long key, long revision, int command, long value) {
        runOnUiThread(() -> {
            if (key != playbackKey || revision != playbackRevision || syncPlaying
                    || !prepared || mediaPlayer == null || qualityReplacing) return;
            if (command == 0 || command == 1) {
                playLocally(command == 1);
            } else if (command == 2 && backgroundDuration() > 0) {
                userSeek((int) Math.max(0, Math.min(value, backgroundDuration())));
            }
        });
    }
    public void closePlayer() {
        runOnUiThread(this::exitPlayer);
    }

    public void closePlayer(long key, boolean transition) {
        runOnUiThread(() -> {
            if (key == playbackKey) finishPlayer(STOPPED, 0, transition);
        });
    }

    public void dismissPlayerTransition() {
        runOnUiThread(() -> {
            if (waitingForReplacement()) finishPlayer(STOPPED, 0);
        });
    }

    private boolean waitingForReplacement() {
        return playerDialog != null && !qualityReplacing
            && (playback[0] == STOPPED || playback[0] == COMPLETE || playback[0] == ERROR);
    }

    private void exitPlayer() {
        boolean cancel = waitingForReplacement();
        finishPlayer(STOPPED, 0);
        if (cancel) transport.offer(new long[] {CANCEL_TRANSITION, 0});
    }

    private void showPlayer(String title, int start, boolean audioOnly, long key, boolean sync,
                            boolean local) {
        if (waitingForReplacement() && this.audioOnly != audioOnly) finishPlayer(STOPPED, 0);
        boolean continuing = waitingForReplacement();
        closePlayerQueueMenu();
        trace.opening();
        position = start;
        playbackFailure = null;
        qualityChange.set(null);
        qualityOptions = new org.json.JSONArray();
        qualityPending = false;
        qualityReplacing = false;
        playback = new long[] {LOADING, start, 0, 0, 1};
        playbackRevision = 0;
        playbackKey = key;
        transport.removeIf(intent -> intent[0] != CANCEL_TRANSITION);
        prepared = false;
        buffered = 0;
        lastCheckpoint = 0;
        syncPlaying = sync;
        buffering = false;
        playWhenReady = !sync && (!continuing || started || pip || isInPictureInPictureMode());
        this.audioOnly = audioOnly;
        if (!continuing) fullscreen = !audioOnly && (television || orientation == Configuration.ORIENTATION_LANDSCAPE);
        needsFrame = false;
        primingFrame = false;
        renderedFirstFrame = false;
        ducked = false;
        speed = 1f;
        pendingSeek = -1;
        inFlightSeek = -1;
        FrameLayout overlay = new FrameLayout(this);
        overlay.setBackgroundColor(Color.BLACK);
        overlay.setKeepScreenOn(true);
        video = new PlaybackSurface(this);
        PlaybackSurface opening = video;
        opening.surface().getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override public void surfaceCreated(SurfaceHolder holder) { setSurface(holder.getSurface()); }
            @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {}
            @Override public void surfaceDestroyed(SurfaceHolder holder) { setSurface(null); }
            private void setSurface(Surface surface) {
                if (video != opening) return;
                mainSurface = surface;
                updateSurface();
            }
        });
        overlay.addView(video, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));
        loadingArtwork = new ImageView(this);
        loadingArtwork.setScaleType(ImageView.ScaleType.FIT_CENTER);
        overlay.addView(loadingArtwork, new FrameLayout.LayoutParams(-1, -1));
        loading = new ProgressBar(this);
        loading.setContentDescription("Loading");
        overlay.addView(loading, new FrameLayout.LayoutParams(dp(64), dp(64), Gravity.CENTER));
        controls = new VideoControls(this, title, new VideoControls.Actions() {
            @Override public void stop() { exitPlayer(); }
            @Override public void previous() { skipTrack(false); }
            @Override public void next() { skipTrack(true); }
            @Override public void toggle() {
                if (!prepared) return;
                if (syncPlaying) {
                    transport.offer(new long[] {1, playWhenReady ? 1 : 0});
                    keepControlsVisible();
                    return;
                }
                playWhenReady = !playWhenReady;
                applyPlayIntent();
                updatePlayer();
                keepControlsVisible();
            }
            @Override public void seek(int target) {
                if (prepared && mediaPlayer.getDuration() > 0) userSeek(target);
                keepControlsVisible();
            }
            @Override public void chapters(AlertDialog.Builder menu) { playerMenu(menu); }
            @Override public void fullscreen() { toggleFullscreen(); }
            @Override public void speed() { if (!syncPlaying) chooseSpeed(); }
            @Override public void quality() { chooseQuality(); }
            @Override public void audio() { chooseTrack(PlaybackEngine.AUDIO, "Audio tracks"); }
            @Override public void subtitles() { chooseTrack(PlaybackEngine.SUBTITLE, "Subtitles"); }
            @Override public void info() { showPlaybackInfo(); }
            @Override public void syncPlay() { syncMenuAction.set("open"); }
            @Override public void queue() { openPlayerQueueMenu(); }
            @Override public void report() {
                if (playerDialog != null) {
                    org.json.JSONObject recent = playbackTrace();
                    if (prepared && !syncPlaying) {
                        playWhenReady = false;
                        applyPlayIntent();
                        updatePlayer();
                    }
                    control.report("playback", playerDialog.getWindow(), opening.surface(), recent);
                }
            }
        }, audioOnly, sync, local, television);
        overlay.addView(controls, new FrameLayout.LayoutParams(-1, -1));
        segmentPrompt = null;
        if (!local && !audioOnly) {
            segmentPrompt = new SegmentPrompt(this, this::skipSegment);
            if (television) segmentPrompt.setId(View.generateViewId());
            FrameLayout.LayoutParams skipLayout =
                new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.END);
            skipLayout.setMarginEnd(dp(16));
            skipLayout.bottomMargin = dp(96);
            overlay.addView(segmentPrompt, skipLayout);
        }
        playerInfo = new PlaybackInfoPanel(this);
        FrameLayout.LayoutParams infoLayout = new FrameLayout.LayoutParams(-1, -2, Gravity.TOP | Gravity.END);
        infoLayout.setMargins(dp(12), dp(56), dp(12), dp(82));
        overlay.addView(playerInfo, infoLayout);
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
                int duration = mediaPlayer.getDuration();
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
        if (!continuing) {
            playerDialog = new Dialog(this, android.R.style.Theme_Material_NoActionBar) {
                @Override public boolean dispatchKeyEvent(KeyEvent event) {
                    if (television && event.getKeyCode() == KeyEvent.KEYCODE_BACK) {
                        if (event.getAction() == KeyEvent.ACTION_UP && !event.isCanceled()) {
                            onBackPressed();
                        }
                        return true;
                    }
                    if (television && controls != null && controls.remoteKey(event)) {
                        keepControlsVisible();
                        return true;
                    }
                    if (television && controls != null && event.getAction() == KeyEvent.ACTION_DOWN
                            && (isDirectionalKey(event.getKeyCode()) || isSelectKey(event.getKeyCode()))) {
                        keepControlsVisible();
                    }
                    return super.dispatchKeyEvent(event);
                }

                @Override public void onBackPressed() {
                    if (television) backFromPlayer();
                    else super.onBackPressed();
                }

                @Override public void onWindowFocusChanged(boolean focused) {
                    super.onWindowFocusChanged(focused);
                    if (focused && playerDialog == this) applyPlayerInsets();
                }
            };
            playerDialog.setOnDismissListener(dialog -> {
                if (playerDialog == dialog) exitPlayer();
            });
        }
        ViewTreeObserver.OnPreDrawListener positionCaptions = () -> {
            if (opening != video) return true;
            opening.avoidControls(controls.bottomBarTop(), !pip);
            return true;
        };
        opening.addOnLayoutChangeListener((view, l, t, r, b, oldL, oldT, oldR, oldB) -> {
            if (opening == video) updatePip();
        });
        overlay.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override public void onViewAttachedToWindow(View view) {
                view.getViewTreeObserver().addOnPreDrawListener(positionCaptions);
            }

            @Override public void onViewDetachedFromWindow(View view) {
                view.getViewTreeObserver().removeOnPreDrawListener(positionCaptions);
            }
        });
        playerDialog.setContentView(overlay);
        Window window = playerDialog.getWindow();
        window.setWindowAnimations(0);
        window.setLayout(-1, -1);
        window.setStatusBarColor(Color.BLACK);
        window.setNavigationBarColor(Color.BLACK);
        overlay.setOnApplyWindowInsetsListener((view, insets) -> {
            if (opening != video) return view.onApplyWindowInsets(insets);
            DisplayCutout cutout = Build.VERSION.SDK_INT >= 28 ? insets.getDisplayCutout() : null;
            int left = cutout == null ? 0 : cutout.getSafeInsetLeft();
            int top = cutout == null ? 0 : cutout.getSafeInsetTop();
            int right = cutout == null ? 0 : cutout.getSafeInsetRight();
            int bottom = cutout == null ? 0 : cutout.getSafeInsetBottom();
            controls.setPadding(left, top, right, Math.max(bottom, fullscreen ? dp(8) : 0));
            return view.onApplyWindowInsets(insets);
        });
        if (!continuing) playerDialog.show();
        setPlayerFullscreen(fullscreen);
        if (pip) hideControlsForPip();
    }

    private void preparePlayer(String url, String options) {
        PlaybackSurface opening = video;
        long revision = playbackRevision;
        AudioAttributes attributes = new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(audioOnly ? AudioAttributes.CONTENT_TYPE_MUSIC : AudioAttributes.CONTENT_TYPE_MOVIE).build();
        PlaybackEngine media;
        try {
            media = new PlaybackEngine(this, url, audioOnly, attributes, handler, trace, new PlaybackEngine.Listener() {
                private boolean current() {
                    return video == opening && playbackRevision == revision && mediaPlayer != null;
                }
                @Override public void size(int width, int height) {
                    if (current()) opening.aspectRatio(width, height);
                }
                @Override public void text(CharSequence text) {
                    if (current()) opening.captionText(text);
                }
                @Override public void ready() {
                    if (!current()) return;
                    prepared = true;
                    trace.add(PLAYER, 2);
                    if (audioOnly || syncPlaying) setLoading(false);
                    controls.ready(mediaPlayer.getDuration(), hasTrack(PlaybackEngine.SUBTITLE), syncPlaying);
                    controls.qualityAvailable(!qualityReplacing && !syncPlaying && qualityOptions.length() > 0);
                    controls.trackAvailability(previousAvailable, nextAvailable);
                    if (speed != 1f) mediaPlayer.setSpeed(speed);
                    if (position > 0 && !qualityReplacing) seek(position);
                    applyPlayIntent();
                    keepControlsVisible();
                    if (background) PlaybackService.updateMetadata(HostActivity.this);
                    startMediaSession();
                    updatePip();
                    handler.removeCallbacks(tick);
                    tick.run();
                }
                @Override public void seekDone() {
                    if (!current()) return;
                    if (pendingSeek != inFlightSeek) {
                        sendSeek();
                    } else {
                        pendingSeek = -1;
                        inFlightSeek = -1;
                        revealVideo();
                        updatePlayer();
                        if (background && !foreground) checkpoint();
                    }
                }
                @Override public void mediaChanged() {
                    if (!current() || !prepared) return;
                    controls.ready(mediaPlayer.getDuration(), hasTrack(PlaybackEngine.SUBTITLE), syncPlaying);
                    if (background) PlaybackService.updateMetadata(HostActivity.this);
                }
                @Override public void audioOutputChanged(int encoding) {
                    if (current()) controls.setAudioOutputEncoding(encoding);
                }
                @Override public void buffer(int percent) {
                    if (current()) buffered = percent;
                }
                @Override public void info(int info) {
                    if (!current()) return;
                    if (info == PlaybackEngine.FIRST_FRAME) {
                        renderedFirstFrame = true;
                        trace.add(FIRST_FRAME, 0);
                        revealVideo();
                        if (pendingSeek < 0) finishFrame.run();
                    } else if (info == PlaybackEngine.BUFFERING_START) {
                        buffering = true;
                        trace.state(BUFFERING, true);
                        if (playWhenReady || renderedFirstFrame || audioOnly || syncPlaying) setLoading(true);
                    } else if (info == PlaybackEngine.BUFFERING_END) {
                        buffering = false;
                        trace.state(BUFFERING, false);
                        if (renderedFirstFrame || audioOnly || syncPlaying) setLoading(false);
                    }
                    updatePlayer();
                }
                @Override public void ended() {
                    if (!current()) return;
                    if (qualityReplacing) playerError(PlaybackEngine.UNKNOWN_ERROR, null);
                    else finishPlayer(COMPLETE, 0, !syncPlaying && nextAvailable);
                }
                @Override public void error(int code, String details) {
                    if (!current()) return;
                    playerError(code, details);
                }
            }, options, qualityReplacing ? position : -1);
        } catch (IllegalArgumentException | IllegalStateException error) {
            android.util.Log.w("JellyfinPlayer", "Could not open the player", error);
            playerError(PlaybackEngine.UNKNOWN_ERROR, null);
            return;
        }
        mediaPlayer = media;
        opening.bitmapCaptions(media.bitmapSubtitles());
        audioFocus = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN).setAudioAttributes(attributes)
            .setOnAudioFocusChangeListener(change -> {
                if (mediaPlayer != media) return;
                trace.add(AUDIO_FOCUS, change);
                focusHeld = change != AudioManager.AUDIOFOCUS_LOSS;
                // Android usually ducks media itself. Keep playing if it delegates ducking to us.
                ducked = change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK;
                focusAllowed = change == AudioManager.AUDIOFOCUS_GAIN || ducked;
                if (!focusHeld && !syncPlaying) playWhenReady = false;
                applyPlayIntent();
                applyPlayerVolume();
                updatePlayer();
            }, handler).build();
        try {
            updateSurface();
            media.prepareAsync();
        } catch (IllegalArgumentException | IllegalStateException error) {
            playerError(PlaybackEngine.UNKNOWN_ERROR, null);
        }
    }

    private void playerError(int code, String details) {
        if (details != null) playbackFailure = new PlaybackFailure(playbackKey, details);
        if (qualityReplacing) {
            handler.removeCallbacks(tick);
            prepared = false;
            playback = new long[] {ERROR, position, 1, code, playWhenReady ? 0 : 1};
        } else {
            finishPlayer(ERROR, code);
        }
    }

    private void revealVideo() {
        if (!renderedFirstFrame || pendingSeek >= 0) return;
        loadingArtwork.setImageDrawable(null);
        loadingArtwork.setVisibility(View.GONE);
        if (!buffering) setLoading(false);
    }

    private void setLoading(boolean visible) {
        loading.setVisibility(visible ? View.VISIBLE : View.GONE);
        trace.state(PlaybackTrace.Event.LOADING, visible);
    }

    private void applyPlayIntent() {
        if (!prepared) return;
        boolean playing = playWhenReady && (foreground || background);
        if (playing && !focusHeld) {
            focusAllowed = getSystemService(AudioManager.class).requestAudioFocus(audioFocus)
                == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
            focusHeld = focusAllowed;
            trace.add(AUDIO_FOCUS, focusAllowed ? AudioManager.AUDIOFOCUS_GAIN : 0);
            if (!focusAllowed && !syncPlaying) {
                playWhenReady = false;
                setLoading(false);
                if (foreground) Toast.makeText(this, "Could not start audio. Tap Play to retry.", Toast.LENGTH_SHORT).show();
            }
        }
        if (playing && focusAllowed) {
            if (primingFrame) finishFrame.run();
            needsFrame = false;
            if (!mediaPlayer.isPlayRequested()) {
                if (!audioOnly && !syncPlaying && !renderedFirstFrame) setLoading(true);
                mediaPlayer.start();
            }
        } else if (foreground && needsFrame && !primingFrame) {
            // Starting the decoder briefly paints the replacement surface even when paused.
            primingFrame = true;
            applyPlayerVolume();
            handler.postDelayed(finishFrame, 250);
            mediaPlayer.start();
        } else if (!primingFrame) {
            if (mediaPlayer.isPlayRequested()) mediaPlayer.pause();
        }
        updatePip();
    }

    private final Runnable finishFrame = () -> {
        if (!primingFrame || mediaPlayer == null) return;
        primingFrame = false;
        needsFrame = false;
        if ((!foreground && !background) || !playWhenReady || !focusAllowed) mediaPlayer.pause();
        applyPlayerVolume();
    };

    private void applyPlayerVolume() {
        float volume = primingFrame ? 0f : ducked ? 0.2f : 1f;
        mediaPlayer.setVolume(volume);
    }

    private void seek(int target) {
        trace.add(SEEK, 0);
        position = target;
        pendingSeek = target;
        video.captionText("");
        if (inFlightSeek < 0) sendSeek();
        updatePlayer();
    }

    private void sendSeek() {
        inFlightSeek = pendingSeek;
        mediaPlayer.seekTo(inFlightSeek);
    }

    private final Runnable tick = new Runnable() {
        @Override public void run() {
            if (video == null || !prepared || (!foreground && !background)) return;
            updatePlayer();
            trace.playhead(position, backgroundPlaying() && pendingSeek < 0);
            if (!foreground && SystemClock.elapsedRealtime() - lastCheckpoint >= 4000) checkpoint();
            handler.postDelayed(this, 250);
        }
    };

    private void samplePosition() {
        if (!prepared || pendingSeek >= 0 || primingFrame) return;
        int sample = mediaPlayer.getCurrentPosition();
        if (sample > 0) position = sample;
    }

    private void updatePlayer() {
        if (!prepared || video == null) return;
        samplePosition();
        boolean playing = backgroundPlaying();
        trace.state(PlaybackTrace.Event.PLAYING, playing);
        playback = new long[] {PLAYING, position, playing ? 0 : 1,
            buffering || pendingSeek >= 0 || (qualityReplacing && displayedSurface != null && !renderedFirstFrame) ? 1 : 0,
            playWhenReady ? 0 : 1};
        controls.update(position, playing);
        controls.buffered(buffered);
        updateSegmentPrompt();
        playerInfo.update(mediaPlayer, false);
        if (background) PlaybackService.update(this, playing, position, speed);
    }

    private void keepControlsVisible() {
        if (controls == null || pip) return;
        boolean wasHidden = controls.getVisibility() != View.VISIBLE;
        controls.setVisibility(View.VISIBLE);
        if (television && wasHidden) controls.focusTransport();
        handler.removeCallbacks(hideControls);
        handler.postDelayed(hideControls, television ? 6000 : 2500);
    }

    private final Runnable hideControls = () -> {
        if (backgroundPlaying() && !controls.dragging()) {
            controls.setVisibility(View.INVISIBLE);
        }
    };

    private void setPlayerFullscreen(boolean enabled) {
        if (playerDialog == null) return;
        fullscreen = enabled && !audioOnly;
        trace.state(FULLSCREEN, fullscreen);
        applyPlayerInsets();
        controls.fullscreen(fullscreen);
    }

    private void toggleFullscreen() {
        if (fullscreen) {
            releaseFullscreen();
            setPlayerFullscreen(false);
        } else {
            enteredFromPortrait = orientation == Configuration.ORIENTATION_PORTRAIT;
            playbackOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE;
            requestPlayerOrientation();
            setPlayerFullscreen(true);
        }
        keepControlsVisible();
    }

    private void releaseFullscreen() {
        if (playbackOrientation == ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE) {
            // Android can keep the last landscape rotation after an orientation override.
            playbackOrientation = started && !pip && enteredFromPortrait
                && orientation == Configuration.ORIENTATION_LANDSCAPE
                ? ActivityInfo.SCREEN_ORIENTATION_PORTRAIT : ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
        }
        enteredFromPortrait = false;
        requestPlayerOrientation();
    }

    private void requestPlayerOrientation() {
        // Android ignores this request while pinned and uses it to lay out the expanding task.
        if (getRequestedOrientation() != playbackOrientation) {
            setRequestedOrientation(playbackOrientation);
        }
    }

    private void applyPlayerInsets() {
        applyPlayerInsets(playerDialog.getWindow());
        if (playerMenu != null) applyPlayerInsets(playerMenu.getWindow());
        if (playerQueueMenu != null) applyPlayerInsets(playerQueueMenu.window());
        if (playerSyncMenu != null) applyPlayerInsets(playerSyncMenu.window());
    }

    private void applyPlayerInsets(Window window) {
        if (!audioOnly) window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController insets = window.getInsetsController();
            if (insets != null && !audioOnly) {
                insets.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                insets.hide(WindowInsets.Type.statusBars());
                if (fullscreen) insets.hide(WindowInsets.Type.navigationBars());
                else insets.show(WindowInsets.Type.navigationBars());
            }
        } else {
            int flags = View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY | View.SYSTEM_UI_FLAG_FULLSCREEN;
            if (fullscreen) flags |= View.SYSTEM_UI_FLAG_HIDE_NAVIGATION;
            window.getDecorView().setSystemUiVisibility(audioOnly ? 0 : flags);
        }
        window.getDecorView().requestApplyInsets();
    }

    private void updateSurface() {
        if (mediaPlayer == null || audioOnly) return;
        // PiP pauses the activity while its video window is still visible.
        Surface surface = started || pip || isInPictureInPictureMode() ? mainSurface : null;
        if (displayedSurface == surface) return;
        displayedSurface = surface;
        trace.state(SURFACE, surface != null);
        mediaPlayer.setSurface(surface);
        if (surface != null && prepared && !backgroundPlaying()) {
            // The first-frame notification is for this player, not each attached surface.
            needsFrame = true;
            seek(position);
            applyPlayIntent();
        }
    }

    boolean hasBackgroundPlayback() { return video != null && background; }
    String backgroundTitle() { return mediaTitle; }
    String backgroundSubtitle() { return mediaSubtitle; }
    Bitmap backgroundArtwork() { return mediaArt; }
    int backgroundDuration() { return prepared ? mediaPlayer.getDuration() : 0; }
    int backgroundPosition() { return position; }
    float backgroundSpeed() { return speed; }
    boolean backgroundPlaying() { return prepared && !primingFrame && mediaPlayer.isPlaying(); }

    boolean canSkipTrack(boolean next) {
        return prepared && (next ? nextAvailable : previousAvailable);
    }

    void skipTrack(boolean next) {
        if (canSkipTrack(next)) transport.offer(new long[] {next ? 3 : 4, 0});
    }

    void backgroundPlay(boolean play) {
        if (!acceptsMediaControls()) return;
        if (syncPlaying) {
            transport.offer(new long[] {1, play ? 0 : 1});
            return;
        }
        playLocally(play);
    }

    private void playLocally(boolean play) {
        playWhenReady = play;
        if (!prepared) return;
        applyPlayIntent();
        updatePlayer();
        checkpoint();
    }

    private void pauseHiddenVideo() {
        if (!started && !pip && !isInPictureInPictureMode() && !audioOnly && playWhenReady) {
            // Losing the local display is not a group transport command.
            playLocally(false);
        }
    }

    private boolean acceptsMediaControls() {
        return hasBackgroundPlayback() && prepared
            && (!syncPlaying || foreground || pip || isInPictureInPictureMode());
    }

    void backgroundSeek(long seekMs) {
        if (!acceptsMediaControls() || backgroundDuration() <= 0) return;
        userSeek((int) Math.max(0, Math.min(seekMs, backgroundDuration())));
    }

    private void startMediaSession() {
        if (prepared && foreground && !background && (!syncPlaying || !audioOnly)) {
            background = PlaybackService.start(this);
        }
    }

    private boolean canEnterPip() {
        return prepared && background && !audioOnly && playWhenReady && focusAllowed;
    }

    private PictureInPictureParams pipParams(boolean enabled) {
        PictureInPictureParams.Builder builder = new PictureInPictureParams.Builder();
        if (Build.VERSION.SDK_INT >= 31) {
            builder.setAutoEnterEnabled(enabled).setSeamlessResizeEnabled(true);
        }
        if (enabled) {
            if (Build.VERSION.SDK_INT >= 33) builder.setTitle(mediaTitle).setSubtitle(mediaSubtitle);
            int width = mediaPlayer.getVideoWidth();
            int height = mediaPlayer.getVideoHeight();
            if (width > 0 && height > 0) {
                float ratio = (float) width / height;
                if (ratio >= 1f / 2.39f && ratio <= 2.39f) builder.setAspectRatio(new Rational(width, height));
            }
            Rect source = new Rect();
            if (video.visibleBoundsOnScreen(source)) {
                if (Build.VERSION.SDK_INT >= 30) {
                    // The player is a dialog, but Android offsets the hint by the activity bounds.
                    WindowMetrics metrics = getWindowManager().getCurrentWindowMetrics();
                    Rect window = metrics.getBounds();
                    if (fullscreen) fitPipSourceToLauncher(source, metrics);
                    source.offset(-window.left, -window.top);
                }
                builder.setSourceRectHint(source);
            }
        }
        return builder.build();
    }

    private static void fitPipSourceToLauncher(Rect source, WindowMetrics metrics) {
        WindowInsets windowInsets = metrics.getWindowInsets();
        Insets cutout = windowInsets.getInsetsIgnoringVisibility(WindowInsets.Type.displayCutout());
        if (cutout.left == 0 && cutout.right == 0) return;
        // Launcher can reveal the navigation bar and offset the crop by the left and top cutout insets.
        // Keep the hint inside the playing image both before and after that offset.
        Insets edges = windowInsets.getInsetsIgnoringVisibility(WindowInsets.Type.navigationBars()
            | WindowInsets.Type.displayCutout());
        Rect crop = new Rect(metrics.getBounds());
        crop.inset(edges.left, edges.top, edges.right, edges.bottom);
        if (!crop.intersect(source)) return;
        crop.inset(0, 0, cutout.left, cutout.top);
        if (crop.isEmpty() || crop.equals(source)) return;
        float aspect = (float) source.width() / source.height();
        int width = Math.min(crop.width(), Math.round(crop.height() * aspect));
        int height = Math.min(crop.height(), Math.round(crop.width() / aspect));
        int left = crop.left + (crop.width() - width) / 2;
        int top = crop.top + (crop.height() - height) / 2;
        source.set(left, top, left + width, top + height);
    }

    private void updatePip() {
        // Keep the fullscreen hint while Android moves the task to its pinned bounds.
        if (!pipSupported || Build.VERSION.SDK_INT < 31 || !foreground || pip
                || isInPictureInPictureMode()) return;
        PictureInPictureParams params = pipParams(canEnterPip());
        if (params.equals(lastPipParams)) return;
        setPictureInPictureParams(params);
        lastPipParams = params;
    }

    private void checkpoint() {
        lastCheckpoint = SystemClock.elapsedRealtime();
        checkpointPlayback(playbackKey, position, !backgroundPlaying());
    }

    @Override public void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        if (config.orientation != orientation) {
            orientation = config.orientation;
            trace.add(ORIENTATION, orientation);
            if (playbackOrientation == ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
                && orientation == Configuration.ORIENTATION_PORTRAIT) {
                playbackOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
                requestPlayerOrientation();
            }
            setPlayerFullscreen(playbackOrientation == ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                || orientation == Configuration.ORIENTATION_LANDSCAPE);
        }
    }

    private boolean hasTrack(int type) {
        for (PlaybackEngine.Track track : mediaPlayer.getTrackInfo()) {
            if (track.type == type) return true;
        }
        return false;
    }

    private void chooseTrack(int type, String title) {
        if (qualityPending || qualityReplacing) return;
        if (!prepared) return;
        PlaybackEngine player = mediaPlayer;
        ArrayList<Integer> indices = new ArrayList<>();
        ArrayList<String> labels = new ArrayList<>();
        if (type == PlaybackEngine.SUBTITLE) {
            indices.add(-1);
            labels.add("Off");
        }
        for (PlaybackEngine.Track track : player.getTrackInfo()) {
            if (track.type == type) {
                indices.add(track.id);
                String language = track.language;
                labels.add(language == null || language.isEmpty() || "und".equals(language)
                    ? "Track " + indices.size() : language);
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
                        player.selectTrack(type, index);
                        if (type == PlaybackEngine.SUBTITLE) video.captionText("");
                    } catch (IllegalArgumentException | IllegalStateException error) {
                        Toast.makeText(this, "Could not change the track", Toast.LENGTH_SHORT).show();
                    }
                }
                dialog.dismiss();
            }));
    }

    private void chooseQuality() {
        if (!prepared || syncPlaying || qualityReplacing || qualityOptions.length() == 0) return;
        int[] ids = new int[qualityOptions.length()];
        String[] labels = new String[qualityOptions.length()];
        int selected = -1;
        for (int i = 0; i < labels.length; i++) {
            org.json.JSONArray option = qualityOptions.optJSONArray(i);
            ids[i] = option.optInt(0);
            labels[i] = option.optString(1);
            if (ids[i] == qualitySelection) selected = i;
        }
        PlaybackEngine player = mediaPlayer;
        playerMenu(new AlertDialog.Builder(this).setTitle("Quality")
            .setSingleChoiceItems(labels, selected, (dialog, which) -> {
                if (mediaPlayer == player && prepared) {
                    qualityPending = true;
                    qualityChange.set(new long[] {playbackKey, ids[which],
                        player.qualityTrack(PlaybackEngine.AUDIO), player.qualityTrack(PlaybackEngine.SUBTITLE)});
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
        PlaybackEngine player = mediaPlayer;
        playerMenu(new AlertDialog.Builder(this).setTitle("Playback speed")
            .setSingleChoiceItems(labels, selected, (dialog, which) -> {
                if (mediaPlayer == player) {
                    boolean playing = player.isPlaying();
                    try {
                        player.setSpeed(options[which]);
                        speed = options[which];
                        if (!playing) player.pause();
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
        playerInfo.setVisibility(playerInfo.isShown() ? View.GONE : View.VISIBLE);
        playerInfo.update(mediaPlayer, true);
        keepControlsVisible();
    }

    private void playerMenu(AlertDialog.Builder builder) {
        handler.removeCallbacks(hideControls);
        AlertDialog menu = builder.create();
        PlaybackSurface opening = video;
        View previousFocus = television ? playerDialog.getCurrentFocus() : null;
        playerMenu = menu;
        menu.setOnDismissListener(dialog -> {
            if (playerMenu == menu) playerMenu = null;
            if (opening == video) {
                keepControlsVisible();
                if (previousFocus != null && previousFocus.isShown() && previousFocus.isEnabled()) {
                    previousFocus.requestFocus();
                }
            }
        });
        menu.show();
        if (television && menu.getListView() != null) menu.getListView().requestFocus();
        applyPlayerInsets(menu.getWindow());
    }

    private void finishPlayer(int reason, int error) {
        finishPlayer(reason, error, false);
    }

    private void finishPlayer(int reason, int error, boolean transition) {
        if (video == null) return;
        boolean pinned = pip || isInPictureInPictureMode();
        boolean keepWindow = (transition || reason == ERROR) && (started || pinned);
        transport.clear();
        handler.removeCallbacks(tick);
        handler.removeCallbacks(hideControls);
        handler.removeCallbacks(finishFrame);
        if (reason == COMPLETE && mediaPlayer.getDuration() > 0) position = mediaPlayer.getDuration();
        else if (reason != ERROR) samplePosition();
        playback = new long[] {reason, position, 0, error, 1};
        qualityReplacing = false;
        qualityPending = false;
        trace.add(PLAYER, reason);
        trace.state(PlaybackTrace.Event.PLAYING, false);
        trace.state(BUFFERING, false);
        trace.state(SURFACE, false);
        trace.playhead(position, false);
        if (background) {
            checkpointPlayback(playbackKey, position, true);
            // Keep the media session available while replacing an episode in PiP.
            if (!keepWindow || !pinned) {
                PlaybackService.stop(this);
                background = false;
            }
        }
        if (focusHeld) getSystemService(AudioManager.class).abandonAudioFocusRequest(audioFocus);
        focusHeld = false;
        focusAllowed = false;
        mainSurface = null;
        displayedSurface = null;
        closePlayerSyncMenu();
        closePlayerQueueMenu();
        if (playerMenu != null) playerMenu.dismiss();
        playerInfo.setVisibility(View.GONE);
        if (mediaPlayer != null) mediaPlayer.release();
        mediaPlayer = null;
        prepared = false;
        if (segmentPrompt != null) segmentPrompt.setVisibility(View.GONE);
        mediaArt = null;
        // Rust can retry a failed direct stream with a transcode in the same window.
        if (keepWindow) {
            video.setVisibility(View.INVISIBLE);
            loadingArtwork.setImageDrawable(null);
            loadingArtwork.setVisibility(View.GONE);
            setLoading(true);
            controls.waitingForMedia();
            keepControlsVisible();
            if (background) PlaybackService.update(this, false, position, speed);
            updatePip();
            return;
        }
        video = null;
        trace.state(PlaybackTrace.Event.LOADING, false);
        loadingArtwork = null;
        releaseFullscreen();
        Dialog dialog = playerDialog;
        playerDialog = null;
        controls = null;
        segmentPrompt = null;
        playerInfo = null;
        dialog.dismiss();
        updatePip();
        if (isInPictureInPictureMode() && !isFinishing()) finish();
    }

    private void backFromPlayer() {
        if (television && playerInfo != null && playerInfo.isShown()) {
            playerInfo.setVisibility(View.GONE);
        } else if (television && controls != null && controls.isShown()) {
            handler.removeCallbacks(hideControls);
            controls.setVisibility(View.INVISIBLE);
        } else {
            exitPlayer();
        }
    }

    @Override public void onBackPressed() {
        if (video != null) backFromPlayer();
        else back.set(true);
    }

    @Override protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        startMediaSession();
        if (Build.VERSION.SDK_INT < 31 && pipSupported && canEnterPip()) {
            enterPictureInPictureMode(pipParams(true));
        }
    }

    @Override public void onPictureInPictureModeChanged(boolean inPip, Configuration config) {
        super.onPictureInPictureModeChanged(inPip, config);
        boolean wasPip = pip;
        pip = inPip;
        trace.state(PIP, inPip);
        if (video == null) return;
        if (inPip) {
            closePlayerSyncMenu();
            closePlayerQueueMenu();
            if (playerMenu != null) playerMenu.dismiss();
            hideControlsForPip();
        }
        if (wasPip && !inPip) pauseHiddenVideo();
        updateSegmentPrompt();
        updateSurface();
    }

    @Override public void onPictureInPictureUiStateChanged(PictureInPictureUiState state) {
        super.onPictureInPictureUiStateChanged(state);
        if (Build.VERSION.SDK_INT >= 35 && state.isTransitioningToPip() && video != null) {
            hideControlsForPip();
        }
    }

    private void hideControlsForPip() {
        controls.setVisibility(View.INVISIBLE);
        if (segmentPrompt != null) segmentPrompt.setVisibility(View.GONE);
        playerInfo.setVisibility(View.GONE);
        video.avoidControls(controls.bottomBarTop(), false);
    }

    @Override protected void onPause() {
        trace.background();
        foreground = false;
        if (video != null) {
            if (!background) playWhenReady = false;
            if (primingFrame) finishFrame.run();
            if (prepared) {
                applyPlayIntent();
                updatePlayer();
                checkpoint();
            }
        }
        if (!background) handler.removeCallbacks(tick);
        handler.removeCallbacks(hideControls);
        super.onPause();
    }

    @Override protected void onStart() {
        super.onStart();
        if (stoppedAt >= 0 && SystemClock.elapsedRealtime() - stoppedAt >= STALE_BACKGROUND_MS) {
            refreshPage.set(true);
        }
        stoppedAt = -1;
        started = true;
        trace.state(VISIBLE, true);
        updateSurface();
    }

    @Override protected void onStop() {
        stoppedAt = SystemClock.elapsedRealtime();
        started = false;
        trace.state(VISIBLE, false);
        pauseHiddenVideo();
        updateSurface();
        super.onStop();
    }

    @Override protected void onResume() {
        super.onResume();
        foreground = true;
        trace.foreground();
        if (video != null) {
            requestPlayerOrientation();
            applyPlayerInsets();
            updateSurface();
            applyPlayIntent();
            if (!backgroundPlaying()) keepControlsVisible();
            handler.removeCallbacks(tick);
            if (prepared) tick.run();
        } else {
            updatePip();
        }
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        control.activityResult(request, result, data);
        mediaExports.activityResult(request, result, data);
        assetPicker.activityResult(request, result, data);
    }

    @Override protected void onDestroy() {
        trace.add(ACTIVITY_DESTROYED, 0);
        finishPlayer(STOPPED, 0);
        if (unregisterBack != null) unregisterBack.run();
        control.close();
        super.onDestroy();
    }

    private int dp(int value) { return Math.round(getResources().getDisplayMetrics().density * value); }
}
