package dev.foxfirecodes.jellyfinrs;

import android.app.Activity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.concurrent.atomic.AtomicReference;

final class AssetPicker {
    private static final int PICK_ASSET = 1322;
    private final Activity activity;
    // JNI reads the display name, file bytes, and error. An empty row signals cancellation.
    private final AtomicReference<Object[]> result = new AtomicReference<>();
    private int limit;

    AssetPicker(Activity activity) { this.activity = activity; }

    void open(boolean image, int maxBytes) {
        result.set(null);
        activity.runOnUiThread(() -> {
            limit = maxBytes;
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.setType(image ? "image/*" : "*/*");
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            try {
                activity.startActivityForResult(intent, PICK_ASSET);
            } catch (RuntimeException error) {
                result.set(new Object[] {null, null, "Could not open the file picker"});
            }
        });
    }

    Object[] take() { return result.getAndSet(null); }

    void activityResult(int request, int status, Intent data) {
        if (request != PICK_ASSET) return;
        Uri uri = status == Activity.RESULT_OK && data != null ? data.getData() : null;
        if (uri == null) {
            result.set(new Object[3]);
            return;
        }
        int maxBytes = limit;
        new Thread(() -> read(uri, maxBytes), "asset-picker").start();
    }

    private void read(Uri uri, int maxBytes) {
        try {
            String name = "Selected file";
            try (Cursor cursor = activity.getContentResolver().query(
                    uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
                if (cursor != null && cursor.moveToFirst() && !cursor.isNull(0)) name = cursor.getString(0);
            }
            try (InputStream input = activity.getContentResolver().openInputStream(uri)) {
                if (input == null) throw new IOException("File unavailable");
                ByteArrayOutputStream output = new ByteArrayOutputStream();
                byte[] buffer = new byte[16384];
                for (int count; (count = input.read(buffer)) != -1;) {
                    if (output.size() + count > maxBytes) {
                        result.set(new Object[] {null, null, "Select a file under 20 MB"});
                        return;
                    }
                    output.write(buffer, 0, count);
                }
                result.set(new Object[] {name, output.toByteArray(), null});
            }
        } catch (IOException | RuntimeException error) {
            result.set(new Object[] {null, null, "Could not read the selected file"});
        }
    }
}
