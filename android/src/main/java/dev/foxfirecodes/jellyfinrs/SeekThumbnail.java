package dev.foxfirecodes.jellyfinrs;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Rect;
import android.graphics.RectF;
import android.os.SystemClock;
import android.view.View;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.SynchronousQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import org.json.JSONException;
import org.json.JSONObject;

final class SeekThumbnail extends View {
    private static final class Source {
        final String template;
        final int width, height, columns, rows;
        final long samples, interval;

        Source(JSONObject json) throws JSONException {
            template = json.getString("template");
            width = json.getInt("Width");
            height = json.getInt("Height");
            columns = json.getInt("TileWidth");
            rows = json.getInt("TileHeight");
            samples = json.getLong("ThumbnailCount");
            interval = json.getLong("Interval");
        }
    }
    private static final class Tile {
        final Source source;
        final long index;

        Tile(Source source, long index) {
            this.source = source;
            this.index = index;
        }

        boolean matches(Tile other) {
            return other != null && source == other.source && index == other.index;
        }
    }
    private static final class Cell {
        final Tile tile;
        final int column, row;

        Cell(Tile tile, int column, int row) {
            this.tile = tile;
            this.column = column;
            this.row = row;
        }
    }
    private static final int MAX_BYTES = 8_388_608;
    private static final ThreadPoolExecutor LOADER = new ThreadPoolExecutor(
        0, 1, 20, TimeUnit.SECONDS, new SynchronousQueue<>());

    private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
    private final Runnable changed;
    private Source source;
    private Cell target;
    private Tile pending;
    private Tile cached;
    private Bitmap bitmap;
    private Tile failed;
    private long retryAt;

    SeekThumbnail(Context context, Runnable changed) {
        super(context);
        this.changed = changed;
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        setVisibility(INVISIBLE);
    }

    void setSource(JSONObject json) {
        try {
            source = json == null ? null : new Source(json);
        } catch (JSONException invalid) {
            source = null;
        }
        cached = null;
        bitmap = null;
        clearTarget();
    }

    void target(int millis) {
        if (source == null) return;
        long sample = Math.min(Math.max(millis, 0) / source.interval, source.samples - 1);
        int perTile = source.columns * source.rows;
        int local = (int) (sample % perTile);
        target = new Cell(new Tile(source, sample / perTile), local % source.columns, local / source.columns);
        update();
    }

    void clearTarget() {
        target = null;
        setVisibility(INVISIBLE);
    }

    @Override protected void onDetachedFromWindow() {
        clearTarget();
        super.onDetachedFromWindow();
    }

    private void update() {
        boolean ready = target != null && target.tile.matches(cached) && bitmap != null;
        setVisibility(ready ? VISIBLE : INVISIBLE);
        if (ready) {
            invalidate();
            return;
        }
        if (target == null || pending != null
                || (target.tile.matches(failed) && SystemClock.uptimeMillis() < retryAt)) return;
        Tile requested = target.tile;
        try {
            LOADER.execute(() -> {
                Bitmap result = load(requested);
                post(() -> {
                    pending = null;
                    if (target != null && target.tile.matches(requested)) {
                        if (result == null) {
                            failed = requested;
                            retryAt = SystemClock.uptimeMillis() + 2_000;
                        } else {
                            bitmap = result;
                            cached = requested;
                        }
                    }
                    update();
                    changed.run();
                });
            });
            pending = requested;
        } catch (RejectedExecutionException busy) {
            removeCallbacks(continuePreview);
            postDelayed(continuePreview, 100);
        }
    }

    private final Runnable continuePreview = this::refresh;

    private void refresh() {
        update();
        changed.run();
    }

    private static Bitmap load(Tile tile) {
        HttpURLConnection connection = null;
        try {
            String offer = tile.source.template.replace("/__tile__.jpg?", "/" + tile.index + ".jpg?");
            connection = (HttpURLConnection) new URL(offer).openConnection();
            connection.setConnectTimeout(5_000);
            connection.setReadTimeout(8_000);
            connection.setInstanceFollowRedirects(false);
            if (connection.getResponseCode() != 200 || connection.getContentLengthLong() > MAX_BYTES)
                return null;
            try (InputStream stream = connection.getInputStream()) {
                ByteArrayOutputStream data = new ByteArrayOutputStream();
                byte[] buffer = new byte[8192];
                long deadline = SystemClock.uptimeMillis() + 8_000;
                for (int n; (n = stream.read(buffer)) != -1; ) {
                    if (data.size() + n > MAX_BYTES || SystemClock.uptimeMillis() > deadline) return null;
                    data.write(buffer, 0, n);
                }
                byte[] bytes = data.toByteArray();
                BitmapFactory.Options bounds = new BitmapFactory.Options();
                bounds.inJustDecodeBounds = true;
                BitmapFactory.decodeByteArray(bytes, 0, bytes.length, bounds);
                if (bounds.outWidth != tile.source.width * tile.source.columns
                        || bounds.outHeight != tile.source.height * tile.source.rows) return null;
                return BitmapFactory.decodeByteArray(bytes, 0, bytes.length);
            }
        } catch (IOException failure) {
            return null;
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    @Override protected void onDraw(Canvas canvas) {
        if (target == null || !target.tile.matches(cached) || bitmap == null) return;
        int left = target.column * source.width;
        int top = target.row * source.height;
        float height = Math.min(getHeight(), (float) getWidth() * source.height / source.width);
        float width = height * source.width / source.height;
        float margin = (getWidth() - width) / 2;
        canvas.drawBitmap(bitmap, new Rect(left, top, left + source.width, top + source.height),
            new RectF(margin, getHeight() - height, margin + width, getHeight()), paint);
    }
}
