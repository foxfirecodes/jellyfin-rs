package dev.foxfirecodes.jellyfinrs;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.net.Uri;
import android.os.PersistableBundle;
import android.provider.DocumentsContract;
import android.widget.Toast;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;

final class MediaExports {
    private static final int SAVE_MEDIA = 1321;
    private final Activity activity;
    private Pending pending;

    private static final class Pending {
        final String url;
        final String authorization;

        Pending(String url, String authorization) {
            this.url = url;
            this.authorization = authorization;
        }
    }

    MediaExports(Activity activity) {
        this.activity = activity;
    }

    void copyLink(String url) {
        activity.runOnUiThread(() -> {
            ClipboardManager clipboard = activity.getSystemService(ClipboardManager.class);
            ClipData clip = ClipData.newPlainText("Jellyfin stream URL", url);
            PersistableBundle extras = new PersistableBundle();
            extras.putBoolean("android.content.extra.IS_SENSITIVE", true);
            clip.getDescription().setExtras(extras);
            clipboard.setPrimaryClip(clip);
            toast("Stream URL copied");
        });
    }

    void save(String url, String authorization, String filename) {
        activity.runOnUiThread(() -> {
            if (pending != null) return;
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("application/octet-stream");
            intent.putExtra(Intent.EXTRA_TITLE, filename);
            pending = new Pending(url, authorization);
            try {
                activity.startActivityForResult(intent, SAVE_MEDIA);
            } catch (RuntimeException error) {
                pending = null;
                toast("Could not open the file picker");
            }
        });
    }

    void activityResult(int request, int result, Intent data) {
        if (request != SAVE_MEDIA) return;
        Pending selected = pending;
        pending = null;
        if (selected == null || result != Activity.RESULT_OK || data == null || data.getData() == null) return;
        Uri destination = data.getData();
        toast("Downloading episode");
        new Thread(() -> transfer(selected, destination), "episode-download").start();
    }

    private void transfer(Pending request, Uri destination) {
        HttpURLConnection connection = null;
        try {
            connection = (HttpURLConnection) new URL(request.url).openConnection();
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(5_000);
            connection.setReadTimeout(60_000);
            connection.setRequestProperty("Authorization", request.authorization);
            if (connection.getResponseCode() != HttpURLConnection.HTTP_OK) {
                throw new IOException("Jellyfin did not return a media file");
            }
            try (InputStream input = connection.getInputStream();
                 OutputStream output = activity.getContentResolver().openOutputStream(destination, "w")) {
                if (output == null) throw new IOException("File unavailable");
                byte[] buffer = new byte[64 * 1024];
                for (int count; (count = input.read(buffer)) != -1;) output.write(buffer, 0, count);
            }
            toast("Episode downloaded");
        } catch (IOException | RuntimeException error) {
            try {
                DocumentsContract.deleteDocument(activity.getContentResolver(), destination);
            } catch (Exception ignored) {}
            toast("Could not download episode");
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private void toast(String text) {
        activity.runOnUiThread(() -> Toast.makeText(activity, text, Toast.LENGTH_SHORT).show());
    }
}
