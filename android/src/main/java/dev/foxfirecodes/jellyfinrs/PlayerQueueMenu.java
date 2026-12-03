package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.content.Context;
import android.content.res.Configuration;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ListView;
import java.util.function.Consumer;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

final class PlayerQueueMenu {
    static final int OPEN = 0;
    static final int CLOSE = 1;
    static final int PLAY = 2;
    private static final int MOVE_UP = 3;
    private static final int MOVE_DOWN = 4;
    private static final int REMOVE = 5;
    private static final int REPEAT = 6;
    private static final int SHUFFLE = 7;
    private final AlertDialog dialog;
    private final Button repeat;
    private final Button shuffle;
    private final ListView list;
    private final ArrayAdapter<Entry> entries;
    private long scope;
    private boolean shown;

    private static final class Entry {
        final long id;
        final String title;
        final String status;

        Entry(long id, String title, String status) {
            this.id = id;
            this.title = title;
            this.status = status;
        }
    }

    PlayerQueueMenu(Context context, Consumer<long[]> edit) {
        LinearLayout content = new LinearLayout(context);
        content.setOrientation(LinearLayout.VERTICAL);
        int target = Math.round(48 * context.getResources().getDisplayMetrics().density);

        LinearLayout options = new LinearLayout(context);
        repeat = new Button(context);
        repeat.setAllCaps(false);
        repeat.setOnClickListener(view -> edit.accept(new long[] {scope, REPEAT, 0}));
        options.addView(repeat, new LinearLayout.LayoutParams(0, target, 1));
        shuffle = new Button(context);
        shuffle.setAllCaps(false);
        shuffle.setOnClickListener(view -> edit.accept(new long[] {scope, SHUFFLE, 0}));
        options.addView(shuffle, new LinearLayout.LayoutParams(0, target, 1));
        content.addView(options);

        list = new ListView(context);
        list.setItemsCanFocus(true);
        entries = new ArrayAdapter<Entry>(context, android.R.layout.simple_list_item_1) {
            @Override public long getItemId(int position) { return getItem(position).id; }
            @Override public boolean hasStableIds() { return true; }

            @Override public View getView(int position, View recycled, ViewGroup parent) {
                Entry entry = getItem(position);
                boolean playing = !entry.status.isEmpty();
                LinearLayout row = recycled != null ? (LinearLayout) recycled : createRow(context, target);
                Button title = (Button) row.getChildAt(0);
                title.setText(playing ? entry.status + " · " + entry.title : entry.title);
                title.setOnClickListener(playing ? null
                    : view -> edit.accept(new long[] {scope, PLAY, entry.id}));
                title.setClickable(!playing);
                title.setFocusable(!playing);
                bind(row, 1, "Move up ", position > 0, entry, MOVE_UP, edit);
                bind(row, 2, "Move down ", position + 1 < getCount(), entry, MOVE_DOWN, edit);
                bind(row, 3, "Remove ", !playing, entry, REMOVE, edit);
                row.getChildAt(3).setVisibility(playing ? View.INVISIBLE : View.VISIBLE);
                return row;
            }
        };
        entries.setNotifyOnChange(false);
        list.setAdapter(entries);
        content.addView(list, new LinearLayout.LayoutParams(-1, -2));
        dialog = new AlertDialog.Builder(context).setTitle("Play queue").setView(content)
            .setNegativeButton("Close", null).create();
    }

    void update(String data) {
        try {
            JSONObject snapshot = new JSONObject(data);
            scope = snapshot.getLong("scope");
            repeat.setText(snapshot.getString("repeat"));
            shuffle.setText(snapshot.getString("shuffle"));
            JSONArray rows = snapshot.getJSONArray("entries");
            entries.clear();
            int current = -1;
            for (int i = 0; i < rows.length(); i++) {
                JSONArray row = rows.getJSONArray(i);
                String status = row.getString(2);
                if (!status.isEmpty() && current < 0) current = i;
                entries.add(new Entry(row.getLong(0), row.getString(1), status));
            }
            entries.notifyDataSetChanged();
            entries.setNotifyOnChange(false);
            if (!shown) {
                shown = true;
                dialog.show();
                list.setSelection(Math.max(0, current));
            }
        } catch (JSONException error) {
            android.util.Log.e("JellyfinRust", "Could not display the play queue", error);
        }
    }

    private LinearLayout createRow(Context context, int target) {
        LinearLayout row = new LinearLayout(context);
        row.setGravity(Gravity.CENTER_VERTICAL);
        Button title = new Button(context, null, android.R.attr.borderlessButtonStyle);
        title.setAllCaps(false);
        title.setTextSize(14);
        boolean landscape = context.getResources().getConfiguration().orientation
            == Configuration.ORIENTATION_LANDSCAPE;
        title.setMaxLines(landscape ? 2 : 3);
        title.setEllipsize(TextUtils.TruncateAt.END);
        title.setPadding(target / 4, 0, target / 12, 0);
        title.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        row.addView(title, new LinearLayout.LayoutParams(0, landscape ? target : target * 4 / 3, 1));
        for (String symbol : new String[] {"↑", "↓", "×"}) {
            Button button = new Button(context, null, android.R.attr.borderlessButtonStyle);
            button.setPadding(0, 0, 0, 0);
            button.setText(symbol);
            row.addView(button, new LinearLayout.LayoutParams(target, target));
        }
        return row;
    }

    private void bind(LinearLayout row, int child, String label, boolean enabled,
            Entry entry, int action, Consumer<long[]> edit) {
        View button = row.getChildAt(child);
        button.setContentDescription(label + entry.title);
        button.setEnabled(enabled);
        button.setOnClickListener(view -> edit.accept(new long[] {scope, action, entry.id}));
    }

    Window window() { return dialog.getWindow(); }
    void onDismiss(Runnable closed) { dialog.setOnDismissListener(view -> closed.run()); }
    void dismiss() { dialog.dismiss(); }
}
