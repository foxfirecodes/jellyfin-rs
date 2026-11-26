package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.os.Build;
import android.view.SurfaceView;

final class PlaybackSurface extends SurfaceView {
    private int videoWidth;
    private int videoHeight;

    PlaybackSurface(Context context) {
        super(context);
        if (Build.VERSION.SDK_INT >= 34) setSurfaceLifecycle(SURFACE_LIFECYCLE_FOLLOWS_ATTACHMENT);
    }

    void aspectRatio(int width, int height) {
        if (width <= 0 || height <= 0 || (width == videoWidth && height == videoHeight)) return;
        videoWidth = width;
        videoHeight = height;
        // Scale the existing video buffer as the window changes size.
        getHolder().setFixedSize(width, height);
        requestLayout();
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
        setMeasuredDimension(width, height);
    }
}
