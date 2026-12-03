package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.widget.SeekBar;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.function.IntConsumer;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

final class ChapterTimeline extends SeekBar {
    private static final class Chapter {
        final int millis;
        final String name;

        Chapter(int millis, String name) {
            this.millis = millis;
            this.name = name;
        }
    }

    private final Paint marks = new Paint(Paint.ANTI_ALIAS_FLAG);
    private List<Chapter> chapters = Collections.emptyList();

    ChapterTimeline(Context context) {
        super(context);
        marks.setColor(Color.WHITE);
        marks.setStrokeWidth(getResources().getDisplayMetrics().density * 1.5f);
    }

    void setChapters(JSONArray entries) {
        List<Chapter> parsed = new ArrayList<>();
        try {
            for (int i = 0; entries != null && i < entries.length(); i++) {
                JSONObject entry = entries.getJSONObject(i);
                long millis = entry.getLong("millis");
                if (millis >= 0 && millis <= Integer.MAX_VALUE) {
                    parsed.add(new Chapter((int) millis, entry.getString("name")));
                }
            }
        } catch (JSONException invalid) {
            parsed.clear();
        }
        chapters = parsed;
        invalidate();
    }

    boolean hasChapters() { return !chapters.isEmpty(); }

    AlertDialog.Builder chooser(IntConsumer seek) {
        List<Chapter> available = new ArrayList<>();
        List<String> labels = new ArrayList<>();
        for (Chapter chapter : chapters) {
            if (chapter.millis >= getMax()) continue;
            available.add(chapter);
            labels.add(VideoControls.clock(chapter.millis) + "   " + chapter.name);
        }
        return new AlertDialog.Builder(getContext()).setTitle("Chapters")
            .setItems(labels.toArray(new String[0]), (dialog, index) -> seek.accept(available.get(index).millis));
    }

    @Override protected synchronized void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        int duration = getMax();
        if (duration <= 0) return;
        float height = getResources().getDisplayMetrics().density * 4f;
        float center = getHeight() / 2f;
        int width = getWidth() - getPaddingLeft() - getPaddingRight();
        for (Chapter chapter : chapters) {
            if (chapter.millis <= 0 || chapter.millis >= duration) continue;
            float fraction = (float) chapter.millis / duration;
            if (getLayoutDirection() == LAYOUT_DIRECTION_RTL) fraction = 1f - fraction;
            float x = getPaddingLeft() + width * fraction;
            canvas.drawLine(x, center - height, x, center + height, marks);
        }
    }
}
