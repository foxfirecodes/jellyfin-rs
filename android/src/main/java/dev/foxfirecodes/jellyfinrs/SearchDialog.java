package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.text.Editable;
import android.text.InputFilter;
import android.text.TextWatcher;
import android.view.View;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import java.util.concurrent.atomic.AtomicReference;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

final class SearchDialog implements TextWatcher {
    private final String id;
    private final EditText term;
    private final LinearLayout hints;
    private final AlertDialog dialog;
    private final AtomicReference<String> events;
    private int revision;
    private boolean finished;
    private boolean television;

    SearchDialog(String id, LinearLayout fields, EditText term, AtomicReference<String> events) {
        this.id = id;
        this.term = term;
        this.events = events;
        ScrollView scroll = new ScrollView(term.getContext());
        hints = new LinearLayout(term.getContext());
        hints.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(hints);
        fields.addView(scroll);
        dialog = new AlertDialog.Builder(term.getContext()).setTitle("Search").setView(fields)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Search", (view, which) -> finish("submit", null))
            .create();
        dialog.setOnDismissListener(view -> finish("close", null));
        term.setFilters(new InputFilter[] {new InputFilter.LengthFilter(256)});
        term.addTextChangedListener(this);
    }

    AlertDialog show(boolean television) {
        this.television = television;
        if (television) term.setId(View.generateViewId());
        term.requestFocus();
        dialog.getWindow().setSoftInputMode(television
            ? WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN
            : WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
        dialog.show();
        updateFocusOrder();
        send("change", null);
        return dialog;
    }

    void dismiss() {
        dialog.dismiss();
    }

    void render(String value) {
        if (finished) return;
        try {
            JSONObject result = new JSONObject(value);
            if (!id.equals(result.getString("dialog")) || revision != result.getInt("revision")
                || !term.getText().toString().equals(result.getString("term"))) return;
            hints.removeAllViews();
            JSONArray rows = result.getJSONArray("rows");
            int shown = revision;
            for (int i = 0; i < rows.length(); i++) {
                JSONObject row = rows.getJSONObject(i);
                String item = row.getString("id");
                Button choice = new Button(term.getContext(), null, android.R.attr.borderlessButtonStyle);
                if (television) choice.setId(View.generateViewId());
                choice.setText(row.getString("label"));
                choice.setAllCaps(false);
                choice.setOnClickListener(view -> {
                    if (revision != shown || finished) return;
                    finish("select", item);
                    dismiss();
                });
                hints.addView(choice);
            }
        } catch (JSONException ignored) {
            hints.removeAllViews();
        }
        updateFocusOrder();
    }

    @Override public void beforeTextChanged(CharSequence text, int start, int count, int after) {}
    @Override public void onTextChanged(CharSequence text, int start, int before, int count) {}

    @Override public void afterTextChanged(Editable text) {
        revision++;
        hints.removeAllViews();
        updateFocusOrder();
        if (!finished) send("change", null);
    }

    private void updateFocusOrder() {
        if (!television || !dialog.isShowing()) return;
        View previous = term;
        for (int i = 0; i < hints.getChildCount(); i++) {
            View hint = hints.getChildAt(i);
            previous.setNextFocusDownId(hint.getId());
            hint.setNextFocusUpId(previous.getId());
            previous = hint;
        }
        View submit = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        previous.setNextFocusDownId(submit.getId());
        submit.setNextFocusUpId(previous.getId());
    }

    private void finish(String action, String item) {
        if (finished) return;
        finished = true;
        send(action, item);
    }

    private void send(String action, String item) {
        try {
            events.set(new JSONObject().put("dialog", id).put("revision", revision)
                .put("term", term.getText().toString()).put("action", action)
                .put("item", item).toString());
        } catch (JSONException ignored) {
            // All keys are constants and every value is an integer or string.
        }
    }
}
