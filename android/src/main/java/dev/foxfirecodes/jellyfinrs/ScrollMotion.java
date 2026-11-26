package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.os.SystemClock;
import android.view.MotionEvent;
import android.view.VelocityTracker;
import android.view.ViewConfiguration;
import android.widget.OverScroller;

final class ScrollMotion {
    private final ViewConfiguration configuration;
    private final OverScroller scroller;
    private final VelocityTracker tracker = VelocityTracker.obtain();
    private long downTime;

    ScrollMotion(Context context) {
        configuration = ViewConfiguration.get(context);
        scroller = new OverScroller(context);
    }

    int touchSlop() {
        return configuration.getScaledTouchSlop();
    }

    void track(int action, float x, float y) {
        long now = SystemClock.uptimeMillis();
        if (action == MotionEvent.ACTION_DOWN) {
            downTime = now;
            tracker.clear();
            scroller.forceFinished(true);
        }
        MotionEvent event = MotionEvent.obtain(downTime, now, action, x, y, 0);
        try {
            tracker.addMovement(event);
        } finally {
            event.recycle();
        }
    }

    boolean fling(boolean horizontal, int position, int limit) {
        tracker.computeCurrentVelocity(1000, configuration.getScaledMaximumFlingVelocity());
        int speed = Math.round(-(horizontal ? tracker.getXVelocity() : tracker.getYVelocity()));
        if (Math.abs(speed) < configuration.getScaledMinimumFlingVelocity()
                || (speed < 0 && position <= 0) || (speed > 0 && position >= limit)) {
            return false;
        }
        scroller.fling(0, position, 0, speed, 0, 0, 0, limit);
        return true;
    }

    int position() {
        return scroller.computeScrollOffset() ? scroller.getCurrY() : -1;
    }
}
