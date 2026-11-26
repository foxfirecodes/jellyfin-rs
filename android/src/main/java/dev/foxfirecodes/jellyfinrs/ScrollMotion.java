package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.view.ViewConfiguration;
import android.widget.OverScroller;

final class ScrollMotion {
    private final ViewConfiguration configuration;
    private final OverScroller scroller;

    ScrollMotion(Context context) {
        configuration = ViewConfiguration.get(context);
        scroller = new OverScroller(context);
    }

    int touchSlop() {
        return configuration.getScaledTouchSlop();
    }

    boolean fling(int speed, int position, int limit) {
        int max = configuration.getScaledMaximumFlingVelocity();
        speed = Math.max(-max, Math.min(max, speed));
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
