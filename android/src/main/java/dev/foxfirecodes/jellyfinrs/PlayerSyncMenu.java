package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.content.Context;
import android.view.View;
import android.view.Window;
import android.widget.ArrayAdapter;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.function.Consumer;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

final class PlayerSyncMenu {
    private final AlertDialog dialog;
    private final TextView details;
    private final ArrayAdapter<String> labels;
    private final ArrayList<String> actions = new ArrayList<>();

    PlayerSyncMenu(Context context, Consumer<String> select) {
        LinearLayout content = new LinearLayout(context);
        content.setOrientation(LinearLayout.VERTICAL);
        int inset = Math.round(24 * context.getResources().getDisplayMetrics().density);
        details = new TextView(context);
        details.setPadding(inset, 0, inset, inset / 2);
        content.addView(details);
        ListView list = new ListView(context);
        labels = new ArrayAdapter<>(context, android.R.layout.simple_list_item_1);
        labels.setNotifyOnChange(false);
        list.setAdapter(labels);
        list.setOnItemClickListener((parent, view, index, id) -> select.accept(actions.get(index)));
        content.addView(list, new LinearLayout.LayoutParams(-1, -2));
        dialog = new AlertDialog.Builder(context).setTitle("SyncPlay")
            .setView(content).setNegativeButton("Close", (view, which) -> select.accept("close"))
            .setOnCancelListener(view -> select.accept("close")).create();
    }

    void update(String data) {
        try {
            JSONObject snapshot = new JSONObject(data);
            JSONArray rows = snapshot.getJSONArray("rows");
            String text = snapshot.getString("details");
            details.setText(text);
            details.setVisibility(text.isEmpty() ? View.GONE : View.VISIBLE);
            actions.clear();
            labels.clear();
            for (int index = 0; index < rows.length(); index++) {
                JSONArray row = rows.getJSONArray(index);
                labels.add(row.getString(0));
                actions.add(row.getString(1));
            }
            labels.notifyDataSetChanged();
            labels.setNotifyOnChange(false);
            if (!dialog.isShowing()) dialog.show();
        } catch (JSONException error) {
            android.util.Log.e("JellyfinRust", "Could not display SyncPlay controls", error);
        }
    }

    void dismiss() { dialog.dismiss(); }
    Window window() { return dialog.getWindow(); }
}
