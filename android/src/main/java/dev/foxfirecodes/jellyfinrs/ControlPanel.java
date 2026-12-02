package dev.foxfirecodes.jellyfinrs;

import android.app.AlertDialog;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.text.InputFilter;
import android.text.InputType;
import android.util.Base64;
import android.view.PixelCopy;
import android.view.SurfaceView;
import android.view.View;
import android.view.Window;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.Spinner;
import android.widget.TextView;
import android.widget.Toast;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Consumer;
import org.json.JSONObject;

final class ControlPanel {
    private static final int PICK_SCREENSHOT = 8931;
    private static final int SAVE_UPDATE = 8932;
    private static final int MAX_SCREENSHOT = 5 * 1024 * 1024;
    private static final String[] KINDS = {"bug", "parity", "request"};
    private final HostActivity activity;
    private final SharedPreferences settings;
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private ReportForm pendingPick;
    private Consumer<Uri> pendingSave;
    private boolean checking;
    private boolean downloading;

    ControlPanel(HostActivity activity) {
        this.activity = activity;
        settings = activity.getSharedPreferences("control", 0);
    }

    void close() {
        main.removeCallbacksAndMessages(null);
        worker.shutdownNow();
    }

    void checkOnStartup() {
        if (!server().isEmpty() && !BuildInfo.RELEASE_PUBLIC_KEY.isEmpty()) {
            main.postDelayed(() -> check(false), 1800);
        }
    }

    void show(String screen) {
        String[] actions = {"Check for updates", "Report a problem", "Open tickets", "Control server"};
        new AlertDialog.Builder(activity).setTitle("Updates & feedback")
            .setItems(actions, (dialog, choice) -> {
                if (choice == 0) withServer(() -> check(true));
                if (choice == 1) report(screen, activity.getWindow());
                if (choice == 2) withServer(() -> browse(ticketLink("/")));
                if (choice == 3) configure(() -> show(screen));
            }).setNegativeButton("Close", null).show();
    }

    void report(String screen, Window source) {
        report(screen, source, null, activity.playbackTrace());
    }

    void report(String screen, Window source, SurfaceView video, JSONObject trace) {
        View decor = source.getDecorView();
        int width = decor.getWidth();
        int height = decor.getHeight();
        if (width <= 0 || height <= 0) {
            report(screen, null, trace);
            return;
        }
        float scale = Math.min(1f, 1440f / Math.max(width, height));
        Bitmap frame = Bitmap.createBitmap(Math.max(1, Math.round(width * scale)),
            Math.max(1, Math.round(height * scale)), Bitmap.Config.ARGB_8888);
        try {
            PixelCopy.request(source, frame, result -> {
                if (!alive()) return;
                if (result == PixelCopy.SUCCESS && video != null) {
                    withVideo(frame, video, scale, shot -> report(screen, shot, trace));
                } else {
                    report(screen, result == PixelCopy.SUCCESS ? frame : null, trace);
                }
            }, main);
        } catch (IllegalArgumentException error) {
            report(screen, null, trace);
        }
    }

    private void withVideo(Bitmap window, SurfaceView video, float scale, Consumer<Bitmap> ready) {
        if (video.getWidth() <= 0 || video.getHeight() <= 0 || !video.getHolder().getSurface().isValid()) {
            ready.accept(window);
            return;
        }
        int[] position = new int[2];
        video.getLocationInWindow(position);
        Bitmap image = Bitmap.createBitmap(Math.max(1, Math.round(video.getWidth() * scale)),
            Math.max(1, Math.round(video.getHeight() * scale)), Bitmap.Config.ARGB_8888);
        try {
            PixelCopy.request(video, image, result -> {
                if (!alive()) return;
                if (result != PixelCopy.SUCCESS) {
                    ready.accept(window);
                    return;
                }
                // The video surface sits behind the window. Composite it below
                // the window pixels so the transport and its dimmer keep their alpha.
                Bitmap screenshot = Bitmap.createBitmap(window.getWidth(), window.getHeight(), Bitmap.Config.ARGB_8888);
                Canvas canvas = new Canvas(screenshot);
                canvas.drawColor(Color.BLACK);
                canvas.drawBitmap(image, Math.round(position[0] * scale), Math.round(position[1] * scale), null);
                canvas.drawBitmap(window, 0, 0, null);
                ready.accept(screenshot);
            }, main);
        } catch (IllegalArgumentException error) {
            ready.accept(window);
        }
    }

    private void report(String screen, Bitmap screenshot, JSONObject trace) {
        withServer(() -> new ReportForm(screen, screenshot, trace).open());
    }

    private String installedBuild() throws PackageManager.NameNotFoundException {
        PackageInfo installed = ReleaseUpdate.installed(activity, 0);
        return installed.versionName + " (" + ReleaseUpdate.versionCode(installed) + ") · " + BuildInfo.REVISION;
    }

    private String ticketLink(String path) {
        try {
            return Uri.parse(path).buildUpon().appendQueryParameter("client_build", installedBuild()).build().toString();
        } catch (PackageManager.NameNotFoundException error) {
            return path;
        }
    }

    private String server() {
        return settings.getString("origin", "");
    }

    private void withServer(Runnable action) {
        if (server().isEmpty()) configure(action);
        else action.run();
    }

    private void configure(Runnable after) {
        LinearLayout fields = column();
        EditText address = field("Server address", server(), 250, true);
        address.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        fields.addView(address);
        AlertDialog dialog = new AlertDialog.Builder(activity).setTitle("Control server")
            .setView(fields).setNegativeButton("Cancel", null).setPositiveButton("Save", null)
            .setNeutralButton("Forget", (view, which) -> settings.edit().remove("origin").apply()).show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            try {
                settings.edit().putString("origin", HostActivity.controlOrigin(text(address))).apply();
                dialog.dismiss();
                after.run();
            } catch (IllegalArgumentException error) {
                address.setError(error.getMessage());
            }
        });
    }

    private void browse(String path) {
        try {
            activity.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(server() + path)));
        } catch (ActivityNotFoundException error) {
            toast("Open " + server() + path + " in a browser");
        }
    }

    private void check(boolean manual) {
        if (checking || downloading || pendingSave != null || !alive()) return;
        String source = server();
        checking = true;
        if (manual) toast("Checking for updates…");
        background(() -> ReleaseUpdate.available(activity, new ControlApi(source)), update -> {
            checking = false;
            if (!source.equals(server())) return;
            if (update != null) {
                new AlertDialog.Builder(activity).setTitle("Update to " + update.version)
                    .setMessage(update.notes.isEmpty() ? "Android build " + update.code : update.notes)
                    .setNegativeButton("Later", null)
                    .setPositiveButton("Download APK", (dialog, which) -> chooseDownload(source, update)).show();
            } else if (manual) {
                toast("You're up to date");
            }
        }, error -> {
            checking = false;
            if (manual && source.equals(server())) {
                new AlertDialog.Builder(activity).setTitle("Update check failed").setMessage(message(error))
                    .setPositiveButton("Close", null).show();
            }
        });
    }

    private void chooseDownload(String source, ReleaseUpdate update) {
        if (Build.VERSION.SDK_INT >= 29) {
            download(source, update, null);
            return;
        }
        Intent picker = new Intent(Intent.ACTION_CREATE_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType(ReleaseUpdate.APK_MIME)
            .putExtra(Intent.EXTRA_TITLE, update.filename());
        try {
            pendingSave = destination -> download(source, update, destination);
            activity.startActivityForResult(picker, SAVE_UPDATE);
        } catch (ActivityNotFoundException error) {
            pendingSave = null;
            toast("Android couldn't open the file picker");
        }
    }

    private void download(String source, ReleaseUpdate update, Uri destination) {
        if (downloading || !source.equals(server())) return;
        downloading = true;
        LinearLayout progress = column();
        progress.addView(new ProgressBar(activity));
        AlertDialog dialog = new AlertDialog.Builder(activity).setTitle("Downloading update")
            .setView(progress).setCancelable(false).show();
        background(() -> {
            update.save(activity, new ControlApi(source), destination);
            return null;
        }, result -> {
            downloading = false;
            dialog.dismiss();
            AlertDialog.Builder saved = new AlertDialog.Builder(activity).setTitle("Verified APK saved")
                .setMessage(destination == null
                    ? "Open the Jellyfin Rust APK in Downloads to install it."
                    : "Open the saved APK in Files to install it.")
                .setNegativeButton("Done", null);
            if (destination == null) {
                saved.setPositiveButton("Open Downloads", (d, which) -> {
                    try {
                        activity.startActivity(new Intent(DownloadManager.ACTION_VIEW_DOWNLOADS));
                    } catch (ActivityNotFoundException error) {
                        toast("Open Downloads in Files");
                    }
                });
            }
            saved.show();
        }, error -> {
            downloading = false;
            dialog.dismiss();
            new AlertDialog.Builder(activity).setTitle("Download failed").setMessage(message(error))
                .setPositiveButton("Close", null).show();
        });
    }

    boolean activityResult(int request, int result, Intent data) {
        if (request == SAVE_UPDATE) {
            Consumer<Uri> save = pendingSave;
            pendingSave = null;
            if (save != null && result == android.app.Activity.RESULT_OK && data != null && data.getData() != null) {
                save.accept(data.getData());
            }
            return true;
        }
        if (request != PICK_SCREENSHOT) return false;
        ReportForm report = pendingPick;
        pendingPick = null;
        if (report != null && result == android.app.Activity.RESULT_OK && data != null && data.getData() != null) {
            Uri source = data.getData();
            background(() -> decodeImage(source), image -> {
                if (report.dialog.isShowing()) report.setScreenshot(image, true);
            }, error -> toast(message(error)));
        }
        return true;
    }

    private Bitmap decodeImage(Uri source) throws IOException {
        byte[] data;
        try (InputStream input = activity.getContentResolver().openInputStream(source)) {
            if (input == null) throw new IOException("Could not open the screenshot");
            data = ControlApi.readBounded(input, 16 * 1024 * 1024);
        }
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(data, 0, data.length, options);
        if (options.outWidth <= 0 || options.outHeight <= 0) throw new IOException("Could not read the screenshot");
        options.inSampleSize = 1;
        while (Math.max(options.outWidth, options.outHeight) / options.inSampleSize > 1600) {
            options.inSampleSize *= 2;
        }
        options.inJustDecodeBounds = false;
        Bitmap image = BitmapFactory.decodeByteArray(data, 0, data.length, options);
        if (image == null) throw new IOException("Could not read the screenshot");
        return image;
    }

    private final class ReportForm {
        final String screen;
        final String submission = UUID.randomUUID().toString();
        final CheckBox attach = new CheckBox(activity);
        final CheckBox attachTrace = new CheckBox(activity);
        final JSONObject trace;
        final ImageView preview = new ImageView(activity);
        final TextView status = new TextView(activity);
        AlertDialog dialog;
        Bitmap screenshot;

        ReportForm(String screen, Bitmap screenshot, JSONObject trace) {
            this.screen = screen;
            this.screenshot = screenshot;
            this.trace = trace;
        }

        void open() {
            LinearLayout fields = column();
            Spinner project = new Spinner(activity);
            project.setId(View.generateViewId());
            project.setAdapter(new ArrayAdapter<>(activity, android.R.layout.simple_spinner_dropdown_item,
                new String[] {"Android", "Server"}));
            TextView projectLabel = new TextView(activity);
            projectLabel.setText("Project");
            projectLabel.setLabelFor(project.getId());
            fields.addView(projectLabel);
            fields.addView(project);
            Spinner kind = new Spinner(activity);
            ArrayAdapter<String> kinds = new ArrayAdapter<>(activity, android.R.layout.simple_spinner_dropdown_item,
                new String[] {"Bug", "Parity gap", "Feature request"});
            kind.setContentDescription("Report type");
            kind.setAdapter(kinds);
            fields.addView(kind);
            EditText title = field("Title", "", 140, true);
            EditText description = field("What happened or what's missing?", "", 8000, false);
            fields.addView(title);
            fields.addView(description);
            if (trace != null) {
                attachTrace.setText("Attach playback trace");
                fields.addView(attachTrace);
                Button inspect = new Button(activity);
                inspect.setText("Preview trace");
                inspect.setOnClickListener(v -> new AlertDialog.Builder(activity).setTitle("Playback trace")
                    .setMessage(tracePreview(trace)).setPositiveButton("Done", null).show());
                fields.addView(inspect);
            }
            attach.setText("Attach screenshot");
            fields.addView(attach);
            preview.setScaleType(ImageView.ScaleType.FIT_CENTER);
            preview.setContentDescription("Screenshot preview");
            fields.addView(preview, new LinearLayout.LayoutParams(-1, dp(122)));
            setScreenshot(screenshot, false);
            Button choose = new Button(activity);
            choose.setText("Choose screenshot");
            choose.setOnClickListener(v -> {
                Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                pick.setType("image/*");
                pick.addCategory(Intent.CATEGORY_OPENABLE);
                try {
                    activity.startActivityForResult(pick, PICK_SCREENSHOT);
                    pendingPick = this;
                } catch (ActivityNotFoundException error) {
                    toast("Android couldn't open the image picker");
                }
            });
            fields.addView(choose);
            fields.addView(status);
            ScrollView scroller = new ScrollView(activity);
            scroller.addView(fields);
            dialog = new AlertDialog.Builder(activity).setTitle("Report a problem")
                .setView(scroller).setNegativeButton("Cancel", null).setPositiveButton("Send report", null).show();
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                String subject = text(title);
                if (subject.isEmpty()) {
                    title.setError("Enter a title");
                    return;
                }
                String target = project.getSelectedItemPosition() == 0 ? "android" : "server";
                send(target, KINDS[kind.getSelectedItemPosition()], subject, text(description),
                    attach.isChecked() ? screenshot : null, attachTrace.isChecked() ? trace : null);
            });
        }

        void setScreenshot(Bitmap image, boolean checked) {
            screenshot = image;
            attach.setVisibility(image == null ? View.GONE : View.VISIBLE);
            preview.setVisibility(image == null ? View.GONE : View.VISIBLE);
            attach.setChecked(checked);
            preview.setImageBitmap(image);
        }

        void send(String project, String kind, String title, String description, Bitmap evidence,
                  JSONObject diagnostics) {
            Button button = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
            Button cancel = dialog.getButton(AlertDialog.BUTTON_NEGATIVE);
            button.setEnabled(false);
            cancel.setEnabled(false);
            dialog.setCancelable(false);
            status.setText("Sending…");
            String origin = server();
            background(() -> {
                JSONObject report = new JSONObject();
                report.put("submission", submission);
                report.put("project", project);
                report.put("kind", kind);
                report.put("title", title);
                report.put("description", description);
                report.put("client_build", installedBuild());
                report.put("device", Build.MODEL + " · Android " + Build.VERSION.RELEASE);
                report.put("screen", screen);
                if (evidence != null) report.put("screenshot", encode(evidence));
                if (diagnostics != null) report.put("trace", diagnostics);
                return HostActivity.sendFeedback(origin, report.toString());
            }, id -> {
                dialog.dismiss();
                new AlertDialog.Builder(activity).setTitle("Report #" + id + " sent")
                    .setNegativeButton("Done", null)
                    .setPositiveButton("Open ticket", (d, which) -> browse(ticketLink("/tickets/" + id))).show();
            }, error -> {
                status.setText(message(error));
                button.setEnabled(true);
                cancel.setEnabled(true);
                dialog.setCancelable(true);
            });
        }
    }

    private static String tracePreview(JSONObject trace) {
        try {
            return trace.toString(2);
        } catch (org.json.JSONException error) {
            return trace.toString();
        }
    }

    private static String encode(Bitmap frame) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        if (!frame.compress(Bitmap.CompressFormat.PNG, 100, bytes)) throw new IOException("Could not encode the screenshot");
        if (bytes.size() > MAX_SCREENSHOT) {
            bytes.reset();
            if (!frame.compress(Bitmap.CompressFormat.JPEG, 90, bytes) || bytes.size() > MAX_SCREENSHOT) {
                throw new IOException("The screenshot exceeds 5 MB");
            }
        }
        return Base64.encodeToString(bytes.toByteArray(), Base64.NO_WRAP);
    }

    private LinearLayout column() {
        LinearLayout column = new LinearLayout(activity);
        column.setOrientation(LinearLayout.VERTICAL);
        column.setPadding(dp(24), dp(10), dp(24), dp(8));
        return column;
    }

    private EditText field(String label, String value, int limit, boolean singleLine) {
        EditText field = new EditText(activity);
        field.setHint(label);
        field.setText(value);
        field.setSingleLine(singleLine);
        field.setFilters(new InputFilter[] {new InputFilter.LengthFilter(limit)});
        if (!singleLine) field.setMinLines(3);
        return field;
    }

    private static String text(EditText field) {
        return field.getText().toString().trim();
    }

    private int dp(int value) {
        return Math.round(value * activity.getResources().getDisplayMetrics().density);
    }

    private boolean alive() {
        return !activity.isFinishing() && !activity.isDestroyed();
    }

    private void toast(String text) {
        Toast.makeText(activity, text, Toast.LENGTH_LONG).show();
    }

    private static String message(Exception error) {
        if (error instanceof IOException && error.getMessage() != null) return error.getMessage();
        return "Could not complete the request to the control server";
    }

    private interface Work<T> { T run() throws Exception; }

    private <T> void background(Work<T> work, Consumer<T> success, Consumer<Exception> failure) {
        worker.execute(() -> {
            try {
                T result = work.run();
                main.post(() -> { if (alive()) success.accept(result); });
            } catch (Exception error) {
                main.post(() -> { if (alive()) failure.accept(error); });
            }
        });
    }
}
