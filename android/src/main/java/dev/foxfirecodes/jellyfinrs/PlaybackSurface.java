package dev.foxfirecodes.jellyfinrs;

import android.animation.ValueAnimator;
import android.content.Context;
import android.graphics.Color;
import android.graphics.Rect;
import android.os.Build;
import android.view.Gravity;
import android.view.SurfaceView;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.TextView;

final class PlaybackSurface extends FrameLayout {
    abstract static class BitmapCaptions extends View {
        BitmapCaptions(Context context) { super(context); }
        abstract void bottomInset(float pixels);
    }

    private final SurfaceView surface;
    private final TextView captions;
    private BitmapCaptions bitmapCaptions;
    private int videoWidth;
    private int videoHeight;
    private final int[] windowLocation = new int[2];
    private final ValueAnimator captionMotion = new ValueAnimator();
    private int targetInset;

    PlaybackSurface(Context context) {
        super(context);
        surface = new SurfaceView(context);
        if (Build.VERSION.SDK_INT >= 34) {
            surface.setSurfaceLifecycle(SurfaceView.SURFACE_LIFECYCLE_FOLLOWS_ATTACHMENT);
        }
        addView(surface, new LayoutParams(-1, -1));

        captions = new TextView(context);
        captions.setTextColor(Color.WHITE);
        captions.setTextSize(18);
        captions.setGravity(Gravity.CENTER);
        captions.setShadowLayer(dp(3), 0, dp(1), Color.BLACK);
        LayoutParams caption = new LayoutParams(-1, -2, Gravity.BOTTOM);
        caption.setMargins(dp(12), 0, dp(12), dp(8));
        addView(captions, caption);
        captionMotion.setDuration(180);
        captionMotion.addUpdateListener(animation -> setCaptionInset((float) animation.getAnimatedValue()));
    }

    SurfaceView surface() { return surface; }

    void captionText(CharSequence text) { captions.setText(text); }

    void bitmapCaptions(BitmapCaptions bitmaps) {
        if (bitmaps == null) return;
        bitmapCaptions = bitmaps;
        bitmaps.bottomInset(-captions.getTranslationY());
        addView(bitmaps, indexOfChild(captions), new LayoutParams(-1, -1));
    }

    void avoidControls(int footerTop, boolean animate) {
        int inset = Math.max(0, getBottom() - footerTop);
        if (inset == targetInset && (animate || !captionMotion.isStarted())) return;
        targetInset = inset;
        captionMotion.cancel();
        if (animate) {
            captionMotion.setFloatValues(-captions.getTranslationY(), inset);
            captionMotion.start();
        } else {
            setCaptionInset(inset);
        }
    }

    private void setCaptionInset(float pixels) {
        captions.setTranslationY(-pixels);
        if (bitmapCaptions != null) bitmapCaptions.bottomInset(pixels);
    }

    @Override protected void onDetachedFromWindow() {
        captionMotion.cancel();
        setCaptionInset(targetInset);
        super.onDetachedFromWindow();
    }

    private int dp(int units) {
        return Math.round(units * getResources().getDisplayMetrics().density);
    }

    void aspectRatio(int width, int height) {
        if (width <= 0 || height <= 0 || (width == videoWidth && height == videoHeight)) return;
        videoWidth = width;
        videoHeight = height;
        // Scale the existing video buffer as the window changes size.
        surface.getHolder().setFixedSize(width, height);
        requestLayout();
    }

    boolean visibleBoundsOnScreen(Rect bounds) {
        if (!isAttachedToWindow() || !getGlobalVisibleRect(bounds)) return false;
        // The source hint belongs to the activity task, while this view lives in a dialog.
        getRootView().getLocationOnScreen(windowLocation);
        bounds.offset(windowLocation[0], windowLocation[1]);
        return true;
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int width = MeasureSpec.getSize(widthSpec);
        int height = MeasureSpec.getSize(heightSpec);
        if (videoWidth > 0 && videoHeight > 0) {
            if ((long) width * videoHeight > (long) height * videoWidth) {
                width = Math.round(height * (float) videoWidth / videoHeight);
            } else {
                height = Math.round(width * (float) videoHeight / videoWidth);
            }
        }
        super.onMeasure(MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY),
                        MeasureSpec.makeMeasureSpec(height, MeasureSpec.EXACTLY));
    }
}
