package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.SystemClock;
import android.text.SpannableStringBuilder;
import android.text.Spanned;
import android.text.TextUtils;
import android.text.style.StyleSpan;
import android.view.Gravity;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import org.json.JSONArray;
import org.json.JSONException;

final class PlaybackInfoPanel extends LinearLayout {
    private final TextView details;
    private JSONArray server = new JSONArray();
    private long lastUpdate;

    PlaybackInfoPanel(Context context) {
        super(context);
        setOrientation(VERTICAL);
        GradientDrawable background = new GradientDrawable();
        background.setColor(0xee131720);
        background.setCornerRadius(dp(8));
        setBackground(background);
        setPadding(dp(14), 0, dp(14), dp(10));

        LinearLayout header = new LinearLayout(context);
        header.setGravity(Gravity.CENTER_VERTICAL);
        TextView title = new TextView(context);
        title.setText("Playback information");
        title.setTextColor(Color.WHITE);
        title.setTextSize(16);
        title.setTypeface(null, Typeface.BOLD);
        header.addView(title, new LayoutParams(0, -2, 1));
        Button close = new Button(context, null, android.R.attr.borderlessButtonStyle);
        close.setText("Close");
        close.setTextColor(Color.WHITE);
        close.setOnClickListener(view -> setVisibility(GONE));
        header.addView(close);
        addView(header, new LayoutParams(-1, -2));

        ScrollView scroll = new ScrollView(context);
        scroll.setScrollbarFadingEnabled(false);
        details = new TextView(context);
        details.setTextColor(0xffe0e4ee);
        details.setTextSize(14);
        details.setLineSpacing(dp(3), 1f);
        scroll.addView(details);
        addView(scroll, new LayoutParams(-1, -2, 1f));
        setVisibility(GONE);
    }

    void serverDetails(String value) {
        try {
            server = new JSONArray(value);
        } catch (JSONException error) {
            server = new JSONArray();
        }
    }

    void update(PlaybackEngine engine, boolean force) {
        long now = SystemClock.elapsedRealtime();
        if (!isShown() || (!force && now - lastUpdate < 1000)) return;
        lastUpdate = now;
        SpannableStringBuilder text = new SpannableStringBuilder();
        appendServerRow(text, 0);
        int firstSourceRow = 1;
        JSONArray second = server.optJSONArray(1);
        if (second != null && "Playback fallback".equals(second.optString(0))) {
            appendServerRow(text, 1);
            firstSourceRow++;
        }
        engine.playbackDetails((label, value) -> append(text, label, value));
        for (int i = firstSourceRow; i < server.length(); i++) appendServerRow(text, i);
        if (!TextUtils.equals(details.getText(), text)) details.setText(text);
    }

    private void appendServerRow(SpannableStringBuilder text, int index) {
        JSONArray row = server.optJSONArray(index);
        if (row != null) append(text, row.optString(0), row.optString(1));
    }

    private static void append(SpannableStringBuilder text, String label, String value) {
        if (value == null || value.isEmpty()) return;
        if (text.length() > 0) text.append('\n');
        int start = text.length();
        text.append(label);
        text.setSpan(new StyleSpan(Typeface.BOLD), start, text.length(), Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
        text.append("  ").append(value);
    }

    private int dp(int units) {
        return Math.round(units * getResources().getDisplayMetrics().density);
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int width = Math.min(MeasureSpec.getSize(widthSpec), dp(450));
        super.onMeasure(MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY), heightSpec);
    }
}
