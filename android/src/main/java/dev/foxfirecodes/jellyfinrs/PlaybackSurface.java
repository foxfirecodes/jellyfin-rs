package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.view.SurfaceView;

final class PlaybackSurface extends SurfaceView {
    private int videoWidth;
    private int videoHeight;

    PlaybackSurface(Context context) {
        super(context);
    }

    void aspectRatio(int width, int height) {
        videoWidth = width;
        videoHeight = height;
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
