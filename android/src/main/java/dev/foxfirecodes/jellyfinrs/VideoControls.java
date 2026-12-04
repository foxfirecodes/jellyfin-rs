package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.app.AlertDialog;
import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorFilter;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.graphics.drawable.StateListDrawable;
import android.media.AudioFormat;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.ImageButton;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;
import java.util.Locale;
import org.json.JSONObject;
import org.json.JSONException;

final class VideoControls extends FrameLayout {
    private static final int ACCENT = 0xff00a4dc;
    private static final int CONTROL_SIZE = 42;
    private static final float TV_SCALE = 0.8f;
    private final boolean television;
    private final Actions actions;
    private final FrameLayout chrome;
    private final View bottomBar;
    private final ImageButton syncPlay;
    private final ImageButton queue;
    private final boolean local;
    private final ImageButton lock;
    private final ImageButton toggle;
    private final ImageButton previous;
    private final ImageButton next;
    private final ImageButton fullscreen;
    private final ImageButton subtitles;
    private final ImageButton speed;
    private final ImageButton quality;
    private final ChapterTimeline timeline;
    private final ImageButton chapters;
    private final TextView elapsed;
    private final TextView duration;
    private final TextView seekPreview;
    private final SeekThumbnail seekThumbnail;
    private final Runnable hideSeekPreview;
    private float previewX;
    private float previewY;
    private boolean locked;
    private boolean paused;
    private boolean dragging;
    private int wakeKey = KeyEvent.KEYCODE_UNKNOWN;

    interface Actions {
        void stop();
        void previous();
        void next();
        void toggle();
        void seek(int position);
        void chapters(AlertDialog.Builder menu);
        void fullscreen();
        void audio();
        void subtitles();
        void speed();
        void quality();
        void info();
        void syncPlay();
        void queue();
        void report();
    }

    VideoControls(Context context, String title, Actions actions, boolean audioOnly, boolean synced,
                  boolean local, boolean television) {
        super(context);
        this.local = local;
        this.television = television;
        this.actions = actions;
        if (television) {
            setBackground(new GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,
                new int[] {0x90000000, 0x00000000, 0x00000000, 0xe0000000}));
        } else {
            setBackgroundColor(0x60000000);
        }
        FrameLayout visibleControls = new FrameLayout(context);
        chrome = visibleControls;
        addView(visibleControls, new LayoutParams(-1, -1));
        timeline = new ChapterTimeline(context);
        LinearLayout header = row();
        if (television) header.setPadding(dp(40), dp(18), dp(40), 0);
        ImageButton back = button("Back", Icon.BACK, 24, actions::stop);
        header.addView(back, new LinearLayout.LayoutParams(dp(56), dp(56)));
        TextView heading = text(television ? 24 : 20);
        heading.setText(title);
        heading.setPadding(dp(4), 0, 0, 0);
        heading.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        heading.setSingleLine();
        heading.setEllipsize(TextUtils.TruncateAt.END);
        header.addView(heading, new LinearLayout.LayoutParams(0, -2, 1));
        syncPlay = button("SyncPlay", Icon.GROUP, 24, actions::syncPlay);
        syncPlay.setVisibility(local ? GONE : VISIBLE);
        if (synced) syncPlay.setColorFilter(ACCENT);
        header.addView(syncPlay, new LinearLayout.LayoutParams(dp(48), dp(56)));
        queue = button("Play queue", Icon.QUEUE, 24, actions::queue);
        queue.setVisibility(synced || local ? GONE : VISIBLE);
        header.addView(queue, new LinearLayout.LayoutParams(dp(48), dp(56)));
        chapters = button("Chapters", Icon.CHAPTERS, 24, () -> {
            if (timeline.isEnabled()) {
                actions.chapters(timeline.chooser(target -> {
                    if (timeline.isEnabled()) actions.seek(target);
                }));
            }
        });
        chapters.setVisibility(GONE);
        header.addView(chapters, new LinearLayout.LayoutParams(dp(48), dp(56)));
        ImageButton report = button("Report playback issue", Icon.FLAG, 24, actions::report);
        header.addView(report, new LinearLayout.LayoutParams(dp(48), dp(56)));
        visibleControls.addView(header, new LayoutParams(-1, dp(television ? 74 : 56), Gravity.TOP));

        toggle = button("Pause", Icon.PAUSE, 42, actions::toggle);
        toggle.setId(View.generateViewId());
        toggle.setEnabled(false);
        visibleControls.addView(toggle, new LayoutParams(dp(television ? 76 : 66), dp(television ? 76 : 66), Gravity.CENTER));
        previous = button("Previous track", Icon.PREVIOUS, 32, actions::previous);
        previous.setVisibility(local ? GONE : VISIBLE);
        LayoutParams previousLayout = new LayoutParams(dp(56), dp(56), Gravity.CENTER);
        previous.setTranslationX(-dp(85));
        visibleControls.addView(previous, previousLayout);
        next = button("Next track", Icon.NEXT, 32, actions::next);
        next.setVisibility(local ? GONE : VISIBLE);
        next.setTranslationX(dp(85));
        visibleControls.addView(next, new LayoutParams(dp(56), dp(56), Gravity.CENTER));
        trackAvailability(false, false);

        LinearLayout footer = new LinearLayout(context);
        bottomBar = footer;
        footer.setOrientation(LinearLayout.VERTICAL);
        LinearLayout progress = row();
        progress.setPadding(dp(television ? 44 : 12), 0, dp(television ? 44 : 12), 0);
        elapsed = text(14);
        elapsed.setText("00:00");
        progress.addView(elapsed);
        timeline.setId(View.generateViewId());
        timeline.setContentDescription("Seek");
        timeline.setPadding(dp(11), 0, dp(11), 0);
        timeline.setProgressTintList(ColorStateList.valueOf(ACCENT));
        timeline.setProgressBackgroundTintList(ColorStateList.valueOf(0xff333333));
        timeline.setSecondaryProgressTintList(ColorStateList.valueOf(0xffcccccc));
        timeline.setThumb(seekThumb(16));
        timeline.setEnabled(false);
        LinearLayout.LayoutParams timelineLayout = new LinearLayout.LayoutParams(0, dp(television ? 40 : 26), 1);
        timelineLayout.setMargins(dp(8), 0, dp(8), 0);
        progress.addView(timeline, timelineLayout);
        duration = text(14);
        duration.setText("00:00");
        progress.addView(duration);
        LinearLayout.LayoutParams progressLayout = new LinearLayout.LayoutParams(-1, -2);
        progressLayout.bottomMargin = dp(4);
        footer.addView(progress, progressLayout);

        LinearLayout tools = row();
        tools.setPadding(dp(television ? 44 : 8 + CONTROL_SIZE), 0, dp(television ? 44 : 8), dp(television ? 20 : 8));
        ImageButton audio = button("Audio tracks", Icon.AUDIO, 24, actions::audio);
        audio.setId(View.generateViewId());
        subtitles = button("Subtitles", Icon.SUBTITLES, 24, actions::subtitles);
        speed = button("Playback speed", Icon.SPEED, 24, actions::speed);
        speed.setEnabled(false);
        tools.addView(audio, square());
        tools.addView(subtitles, square());
        tools.addView(speed, square());
        quality = button("Quality", Icon.QUALITY, 24, actions::quality);
        qualityAvailable(false);
        if (!audioOnly) tools.addView(quality, square());
        tools.addView(new View(context), new LinearLayout.LayoutParams(0, 1, 1));
        tools.addView(button("Playback information", Icon.INFO, 24, actions::info), square());
        fullscreen = button("Full screen", Icon.FULLSCREEN, 26, actions::fullscreen);
        if (!audioOnly && !television) {
            LinearLayout.LayoutParams fullscreenLayout = square();
            fullscreenLayout.leftMargin = dp(8);
            tools.addView(fullscreen, fullscreenLayout);
        }
        footer.addView(tools);
        LayoutParams footerLayout = new LayoutParams(-1, -2, Gravity.BOTTOM);
        visibleControls.addView(footer, footerLayout);

        seekPreview = text(13);
        seekPreview.setPadding(dp(7), dp(4), dp(7), dp(4));
        GradientDrawable previewBackground = new GradientDrawable();
        previewBackground.setColor(0xff181818);
        previewBackground.setCornerRadius(dp(4));
        seekPreview.setBackground(previewBackground);
        seekPreview.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        seekThumbnail = new SeekThumbnail(context, this::layoutSeekPreview);
        visibleControls.addView(seekThumbnail, new LayoutParams(dp(144), dp(90), Gravity.TOP | Gravity.LEFT));
        hideSeekPreview = () -> {
            seekPreview.setVisibility(INVISIBLE);
            seekThumbnail.clearTarget();
        };
        hideSeekPreview.run();
        visibleControls.addView(seekPreview, new LayoutParams(-2, -2, Gravity.TOP | Gravity.LEFT));

        lock = button("Lock controls", Icon.LOCK, 24, this::toggleLock);
        LayoutParams lockLayout = new LayoutParams(dp(CONTROL_SIZE), dp(CONTROL_SIZE), Gravity.BOTTOM | Gravity.START);
        lockLayout.setMargins(dp(8), 0, 0, dp(8));
        if (!television) {
            addView(lock, lockLayout);
        } else {
            previous.setId(View.generateViewId());
            next.setId(View.generateViewId());
            toggle.setNextFocusLeftId(previous.getId());
            toggle.setNextFocusRightId(next.getId());
            previous.setNextFocusRightId(toggle.getId());
            next.setNextFocusLeftId(toggle.getId());
            previous.setNextFocusDownId(timeline.getId());
            next.setNextFocusDownId(timeline.getId());
            timeline.setFocusable(true);
            timeline.setBackground(null);
            timeline.setDefaultFocusHighlightEnabled(false);
            timeline.setOnFocusChangeListener((view, focused) ->
                timeline.setThumb(seekThumb(focused ? 20 : 16)));
            for (View action : new View[] {back, syncPlay, queue, chapters, report}) {
                action.setNextFocusDownId(toggle.getId());
            }
            timeline.setNextFocusDownId(audio.getId());
            setRemoteSegment(null);
        }

        timeline.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onStartTrackingTouch(SeekBar bar) {
                dragging = true;
                showSeekPreview(bar.getProgress(), false);
            }
            @Override public void onProgressChanged(SeekBar bar, int value, boolean fromUser) {
                if (fromUser) {
                    elapsed.setText(clock(value));
                    showSeekPreview(value, !dragging);
                    if (!dragging) actions.seek(value);
                }
            }
            @Override public void onStopTrackingTouch(SeekBar bar) {
                dragging = false;
                showSeekPreview(bar.getProgress(), true);
                actions.seek(bar.getProgress());
            }
        });
        timeline.setOnHoverListener((view, event) -> {
            if (dragging) return false;
            if (event.getActionMasked() == MotionEvent.ACTION_HOVER_EXIT) {
                clearSeekPreview();
            } else if (timeline.isEnabled() && seekTrackWidth() > 0) {
                float fraction = (event.getX() - timeline.getPaddingLeft()) / seekTrackWidth();
                fraction = Math.max(0f, Math.min(1f, fraction));
                if (timeline.getLayoutDirection() == LAYOUT_DIRECTION_RTL) fraction = 1f - fraction;
                showSeekPreview(Math.round(timeline.getMax() * fraction), false);
            }
            return false;
        });
    }

    private GradientDrawable seekThumb(int size) {
        GradientDrawable thumb = new GradientDrawable();
        thumb.setShape(GradientDrawable.OVAL);
        thumb.setSize(dp(size), dp(size));
        thumb.setColor(ACCENT);
        return thumb;
    }

    private int seekTrackWidth() {
        return timeline.getWidth() - timeline.getPaddingLeft() - timeline.getPaddingRight();
    }

    private void showSeekPreview(int millis, boolean linger) {
        if (!timeline.isEnabled() || timeline.getMax() == 0 || seekTrackWidth() <= 0) return;
        Rect track = new Rect();
        timeline.getDrawingRect(track);
        chrome.offsetDescendantRectToMyCoords(timeline, track);
        float fraction = (float) millis / timeline.getMax();
        if (timeline.getLayoutDirection() == LAYOUT_DIRECTION_RTL) fraction = 1f - fraction;
        previewX = track.left + timeline.getPaddingLeft() + seekTrackWidth() * fraction;
        previewY = track.top - dp(4);
        seekPreview.setText(clock(millis));
        seekPreview.setVisibility(VISIBLE);
        seekThumbnail.target(millis);
        layoutSeekPreview();
        removeCallbacks(hideSeekPreview);
        if (linger) postDelayed(hideSeekPreview, 1200);
    }

    private void layoutSeekPreview() {
        if (seekPreview.getVisibility() != VISIBLE) return;
        seekPreview.measure(MeasureSpec.UNSPECIFIED, MeasureSpec.UNSPECIFIED);
        boolean pictureReady = seekThumbnail.getVisibility() == VISIBLE;
        float labelWidth = seekPreview.getMeasuredWidth();
        float width = pictureReady ? Math.max(labelWidth, seekThumbnail.getLayoutParams().width) : labelWidth;
        float center = Math.max(width / 2f, Math.min(chrome.getWidth() - width / 2f, previewX));
        seekPreview.setX(center - labelWidth / 2f);
        seekPreview.setY(previewY - seekPreview.getMeasuredHeight());
        if (pictureReady) {
            seekThumbnail.setX(center - seekThumbnail.getLayoutParams().width / 2f);
            seekThumbnail.setY(seekPreview.getY() - seekThumbnail.getLayoutParams().height - dp(3));
        }
    }

    private void clearSeekPreview() {
        removeCallbacks(hideSeekPreview);
        hideSeekPreview.run();
    }

    @Override protected void onVisibilityChanged(View changedView, int visibility) {
        super.onVisibilityChanged(changedView, visibility);
        if (changedView == this && visibility != VISIBLE && seekThumbnail != null) clearSeekPreview();
    }

    void waitingForMedia() {
        clearSeekPreview();
        toggle.setEnabled(false);
        timeline.setEnabled(false);
        speed.setEnabled(false);
        trackAvailability(false, false);
    }

    void ready(int total, boolean hasSubtitles, boolean sync) {
        boolean firstReady = !toggle.isEnabled();
        toggle.setEnabled(true);
        syncStatus(sync, true);
        timeline.setMax(Math.max(0, total));
        if (television) timeline.setKeyProgressIncrement(10_000);
        timeline.setEnabled(total > 0);
        duration.setText(clock(total));
        subtitles.setVisibility(hasSubtitles ? VISIBLE : GONE);
        if (television && firstReady) focusTransport();
    }

    void setAudioOutputEncoding(int encoding) {
        if (television) {
            // A system click mixed into DD+ playback can cause an audible dropout on resume.
            toggle.setSoundEffectsEnabled(encoding != AudioFormat.ENCODING_E_AC3
                && encoding != AudioFormat.ENCODING_E_AC3_JOC);
        }
    }

    void focusTransport() {
        if (toggle.isEnabled()) toggle.requestFocus();
    }

    void setRemoteSegment(View prompt) {
        toggle.setNextFocusDownId(prompt == null ? timeline.getId() : prompt.getId());
        if (prompt == null) {
            timeline.setNextFocusUpId(toggle.getId());
        } else {
            prompt.setNextFocusUpId(toggle.getId());
            prompt.setNextFocusDownId(timeline.getId());
            timeline.setNextFocusUpId(prompt.getId());
        }
    }

    boolean remoteKey(KeyEvent event) {
        int key = event.getKeyCode();
        if (event.getAction() == KeyEvent.ACTION_UP && key == wakeKey) {
            wakeKey = KeyEvent.KEYCODE_UNKNOWN;
            return true;
        }
        if (key == KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE || key == KeyEvent.KEYCODE_MEDIA_PLAY
                || key == KeyEvent.KEYCODE_MEDIA_PAUSE) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0
                    && toggle.isEnabled()
                    && (key == KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE || (key == KeyEvent.KEYCODE_MEDIA_PLAY) == paused)) {
                actions.toggle();
            }
            return true;
        }
        if (event.getAction() == KeyEvent.ACTION_DOWN && getVisibility() != VISIBLE
                && (HostActivity.isDirectionalKey(key) || HostActivity.isSelectKey(key))) {
            wakeKey = key;
            return true;
        }
        return key == wakeKey;
    }

    void syncStatus(boolean synced, boolean prepared) {
        if (synced) syncPlay.setColorFilter(ACCENT);
        else syncPlay.clearColorFilter();
        queue.setVisibility(synced || local ? GONE : VISIBLE);
        speed.setEnabled(prepared && !synced);
    }

    void setTimeline(String data) {
        try {
            JSONObject details = new JSONObject(data);
            timeline.setChapters(details.getJSONArray("chapters"));
            seekThumbnail.setSource(details.optJSONObject("tiles"));
        } catch (JSONException invalid) {
            timeline.setChapters(null);
            seekThumbnail.setSource(null);
        }
        chapters.setVisibility(timeline.hasChapters() ? VISIBLE : GONE);
    }

    void qualityAvailable(boolean available) {
        quality.setVisibility(available ? VISIBLE : GONE);
    }

    void update(int position, boolean playing) {
        boolean isPaused = !playing;
        if (paused != isPaused) {
            paused = isPaused;
            toggle.setImageDrawable(new Glyph(playing ? Icon.PAUSE : Icon.PLAY, dp(42)));
            toggle.setContentDescription(playing ? "Pause" : "Play");
        }
        if (!dragging) {
            timeline.setProgress(position);
            elapsed.setText(clock(position));
        }
    }

    void buffered(int percent) {
        timeline.setSecondaryProgress((int) (timeline.getMax() * (long) percent / 100));
    }

    boolean dragging() { return dragging; }
    boolean locked() { return locked; }

    int bottomBarTop() {
        if (locked || !isShown()) return Integer.MAX_VALUE;
        return getTop() + chrome.getTop() + bottomBar.getTop();
    }

    void trackAvailability(boolean hasPrevious, boolean hasNext) {
        previous.setEnabled(hasPrevious);
        previous.setAlpha(hasPrevious ? 1f : 0.3f);
        next.setEnabled(hasNext);
        next.setAlpha(hasNext ? 1f : 0.3f);
    }

    private void toggleLock() {
        locked = !locked;
        chrome.setVisibility(locked ? GONE : VISIBLE);
        lock.setContentDescription(locked ? "Unlock controls" : "Lock controls");
        lock.setImageDrawable(new Glyph(locked ? Icon.UNLOCK : Icon.LOCK, dp(24)));
    }

    void fullscreen(boolean enabled) {
        fullscreen.setImageDrawable(new Glyph(enabled ? Icon.EXIT_FULLSCREEN : Icon.FULLSCREEN, dp(26)));
        fullscreen.setContentDescription(enabled ? "Exit full screen" : "Full screen");
    }

    private LinearLayout row() {
        LinearLayout row = new LinearLayout(getContext());
        row.setGravity(Gravity.CENTER_VERTICAL);
        return row;
    }

    private TextView text(int size) {
        TextView text = new TextView(getContext());
        text.setTextSize(size * (television ? TV_SCALE : 1f));
        text.setTextColor(Color.WHITE);
        return text;
    }

    private ImageButton button(String description, Icon icon, int glyphSize, Runnable action) {
        ImageButton button = new ImageButton(getContext());
        GradientDrawable mask = new GradientDrawable();
        mask.setShape(GradientDrawable.OVAL);
        mask.setColor(Color.WHITE);
        button.setBackground(television ? focusBackground()
            : new RippleDrawable(ColorStateList.valueOf(0x38ffffff), null, mask));
        button.setImageDrawable(new Glyph(icon, dp(glyphSize)));
        button.setScaleType(android.widget.ImageView.ScaleType.CENTER);
        button.setContentDescription(description);
        button.setOnClickListener(view -> action.run());
        return button;
    }

    private StateListDrawable focusBackground() {
        GradientDrawable focused = new GradientDrawable();
        focused.setColor(0x38ffffff);
        focused.setCornerRadius(dp(28));
        StateListDrawable background = new StateListDrawable();
        background.addState(new int[] {android.R.attr.state_enabled, android.R.attr.state_focused}, focused);
        background.addState(new int[0], new android.graphics.drawable.ColorDrawable(Color.TRANSPARENT));
        return background;
    }

    private LinearLayout.LayoutParams square() {
        int size = dp(television ? 52 : CONTROL_SIZE);
        return new LinearLayout.LayoutParams(size, size);
    }

    private int dp(int units) {
        return Math.round(units * (television ? TV_SCALE : 1f) * getResources().getDisplayMetrics().density);
    }

    static String clock(int millis) {
        int seconds = Math.max(0, millis / 1000);
        if (seconds >= 3600)
            return String.format(Locale.ROOT, "%d:%02d:%02d", seconds / 3600, seconds / 60 % 60, seconds % 60);
        return String.format(Locale.ROOT, "%02d:%02d", seconds / 60, seconds % 60);
    }

    private enum Icon { BACK, PLAY, PAUSE, PREVIOUS, NEXT, FULLSCREEN, EXIT_FULLSCREEN, LOCK, UNLOCK, AUDIO, SUBTITLES, SPEED, QUALITY, INFO, FLAG, GROUP, QUEUE, CHAPTERS }

    private static final class Glyph extends Drawable {
        private final Icon icon;
        private final int size;
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);

        Glyph(Icon icon, int size) {
            this.icon = icon;
            this.size = size;
            paint.setColor(Color.WHITE);
            paint.setStrokeWidth(1.8f);
        }

        @Override public void draw(Canvas canvas) {
            canvas.save();
            canvas.translate(getBounds().left, getBounds().top);
            canvas.scale(getBounds().width() / 24f, getBounds().height() / 24f);
            switch (icon) {
                case BACK:
                    canvas.drawLine(4, 12, 20, 12, paint);
                    canvas.drawLine(4, 12, 11, 5, paint);
                    canvas.drawLine(4, 12, 11, 19, paint);
                    break;
                case PLAY:
                    triangle(canvas, 8, 5, 19, 12, 8, 19);
                    break;
                case PAUSE:
                    canvas.drawRect(6, 5, 10, 19, paint);
                    canvas.drawRect(14, 5, 18, 19, paint);
                    break;
                case PREVIOUS:
                    canvas.drawRect(6, 6, 8, 18, paint);
                    triangle(canvas, 9, 12, 18, 6, 18, 18);
                    break;
                case NEXT:
                    canvas.drawRect(16, 6, 18, 18, paint);
                    triangle(canvas, 15, 12, 6, 6, 6, 18);
                    break;
                case FULLSCREEN:
                case EXIT_FULLSCREEN:
                    for (int x : new int[] {-1, 1}) {
                        for (int y : new int[] {-1, 1}) {
                            int corner = icon == Icon.FULLSCREEN ? 8 : 3;
                            int edge = icon == Icon.FULLSCREEN ? 3 : 8;
                            canvas.drawLine(12 + x * corner, 12 + y * corner, 12 + x * edge, 12 + y * corner, paint);
                            canvas.drawLine(12 + x * corner, 12 + y * corner, 12 + x * corner, 12 + y * edge, paint);
                        }
                    }
                    break;
                case LOCK:
                case UNLOCK:
                    paint.setStyle(Paint.Style.STROKE);
                    int left = icon == Icon.UNLOCK ? 11 : 8;
                    canvas.drawArc(left, 3, left + 8, 12, 180, 180, false, paint);
                    canvas.drawLine(left, 7.5f, left, 10, paint);
                    canvas.drawLine(left + 8, 7.5f, left + 8, 10, paint);
                    canvas.drawRoundRect(5, 10, 19, 21, 2, 2, paint);
                    paint.setStyle(Paint.Style.FILL);
                    canvas.drawCircle(12, 15.5f, 1.4f, paint);
                    break;
                case AUDIO:
                    canvas.drawCircle(8, 17, 4, paint);
                    canvas.drawRect(10, 4, 12, 17, paint);
                    canvas.drawRect(12, 4, 18, 8, paint);
                    break;
                case GROUP:
                    for (int x : new int[] {7, 17}) {
                        canvas.drawCircle(x, 7, 3.5f, paint);
                        canvas.drawRoundRect(x - 4, 12, x + 4, 20, 3, 3, paint);
                    }
                    break;
                case QUEUE:
                    for (int y : new int[] {6, 12, 18}) {
                        canvas.drawCircle(4, y, 1.2f, paint);
                        canvas.drawLine(8, y, 21, y, paint);
                    }
                    break;
                case CHAPTERS:
                    canvas.drawLine(3, 12, 21, 12, paint);
                    for (int x : new int[] {5, 12, 19}) canvas.drawLine(x, 8, x, 16, paint);
                    break;
                case FLAG:
                    canvas.drawRect(5, 3, 7, 21, paint);
                    Path flag = new Path();
                    flag.moveTo(7, 4);
                    flag.lineTo(19, 5);
                    flag.lineTo(16, 9);
                    flag.lineTo(19, 13);
                    flag.lineTo(7, 12);
                    flag.close();
                    canvas.drawPath(flag, paint);
                    break;
                case SUBTITLES:
                    paint.setStyle(Paint.Style.STROKE);
                    canvas.drawRoundRect(3, 5, 21, 19, 2, 2, paint);
                    paint.setStyle(Paint.Style.FILL);
                    canvas.drawLine(6, 14, 10, 14, paint);
                    canvas.drawLine(12, 14, 18, 14, paint);
                    canvas.drawLine(6, 16, 18, 16, paint);
                    break;
                case QUALITY:
                    canvas.drawRect(4, 14, 7, 20, paint);
                    canvas.drawRect(10.5f, 9, 13.5f, 20, paint);
                    canvas.drawRect(17, 4, 20, 20, paint);
                    break;
                case SPEED:
                case INFO:
                    paint.setStyle(Paint.Style.STROKE);
                    if (icon == Icon.SPEED) {
                        canvas.drawArc(3, 3, 21, 21, -90, 177, false, paint);
                        for (int start = 102; start < 270; start += 50) {
                            canvas.drawArc(3, 3, 21, 21, start, 33, false, paint);
                        }
                    } else {
                        canvas.drawCircle(12, 12, 9, paint);
                    }
                    paint.setStyle(Paint.Style.FILL);
                    if (icon == Icon.SPEED) triangle(canvas, 10, 8, 16, 12, 10, 16);
                    else {
                        canvas.drawCircle(12, 8, 1.15f, paint);
                        canvas.drawRect(11, 10.5f, 13, 17, paint);
                    }
                    break;
            }
            canvas.restore();
        }

        private void triangle(Canvas canvas, float x, float y, float x2, float y2, float x3, float y3) {
            Path path = new Path();
            path.moveTo(x, y);
            path.lineTo(x2, y2);
            path.lineTo(x3, y3);
            path.close();
            canvas.drawPath(path, paint);
        }

        @Override public int getIntrinsicWidth() { return size; }
        @Override public int getIntrinsicHeight() { return size; }
        @Override public void setAlpha(int alpha) { paint.setAlpha(alpha); }
        @Override public void setColorFilter(ColorFilter filter) { paint.setColorFilter(filter); }
        @Override public int getOpacity() { return PixelFormat.TRANSLUCENT; }
    }
}
