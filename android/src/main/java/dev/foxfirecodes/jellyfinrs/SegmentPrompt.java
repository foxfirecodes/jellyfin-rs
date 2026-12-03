package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.widget.Button;

final class SegmentPrompt extends Button {
    private static final int MINIMUM_REMAINING_MS = 1000;

    interface Skip {
        void seek(long start, long end, int minimumRemaining);
    }

    private long start;
    private long end;

    SegmentPrompt(Context context, Skip action) {
        super(context);
        setAllCaps(false);
        setVisibility(GONE);
        setOnClickListener(view -> action.seek(start, end, MINIMUM_REMAINING_MS));
    }

    void setPrompt(String label, long start, long end) {
        setText(label);
        this.start = start;
        this.end = end;
    }

    void update(int position, boolean available) {
        setVisibility(available && start <= position && end - position > MINIMUM_REMAINING_MS
            ? VISIBLE : GONE);
    }
}
