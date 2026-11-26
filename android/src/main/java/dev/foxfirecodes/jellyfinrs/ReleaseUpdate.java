package dev.foxfirecodes.jellyfinrs;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import android.util.Base64;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.nio.charset.StandardCharsets;
import java.security.KeyFactory;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.spec.X509EncodedKeySpec;
import java.util.Arrays;
import org.json.JSONObject;

final class ReleaseUpdate {
    static final String APK_MIME = "application/vnd.android.package-archive";
    private static final int MAX_APK = 160 * 1024 * 1024;
    final long code;
    final String version;
    final String notes;
    private final long size;
    private final byte[] checksum;

    private ReleaseUpdate(JSONObject release) throws Exception {
        code = release.getLong("version_code");
        version = release.getString("version");
        notes = release.getString("notes");
        size = release.getLong("size");
        String hash = release.getString("sha256");
        if (code < 1 || code > 2100000000 || size < 1 || size > MAX_APK
                || !version.matches("[a-zA-Z0-9][a-zA-Z0-9._+\\-]{0,47}")
                || !hash.matches("[0-9a-f]{64}") || notes.length() > 4000) {
            throw new IOException("Invalid Android release metadata");
        }
        checksum = new byte[32];
        for (int i = 0; i < checksum.length; i++) {
            checksum[i] = (byte) Integer.parseInt(hash.substring(2 * i, 2 * i + 2), 16);
        }
    }

    static ReleaseUpdate available(Context context, ControlApi api) throws Exception {
        if (BuildInfo.RELEASE_PUBLIC_KEY.isEmpty()) {
            throw new IOException("Install a signed release to enable in-app updates");
        }
        JSONObject envelope = api.json("/api/releases/android", null);
        if (envelope == null) return null;
        byte[] body = Base64.decode(envelope.getString("payload"), Base64.DEFAULT);
        byte[] signature = Base64.decode(envelope.getString("signature"), Base64.DEFAULT);
        byte[] key = Base64.decode(BuildInfo.RELEASE_PUBLIC_KEY, Base64.DEFAULT);
        Signature verifier = Signature.getInstance("SHA256withRSA");
        verifier.initVerify(KeyFactory.getInstance("RSA").generatePublic(new X509EncodedKeySpec(key)));
        verifier.update(body);
        if (!verifier.verify(signature)) throw new IOException("The release signature is invalid");
        JSONObject release = new JSONObject(new String(body, StandardCharsets.UTF_8));
        if (release.getInt("schema") != 1 || !context.getPackageName().equals(release.getString("package"))) {
            throw new IOException("The release is for a different app");
        }
        ReleaseUpdate update = new ReleaseUpdate(release);
        return update.code > versionCode(installed(context, 0)) ? update : null;
    }

    static PackageInfo installed(Context context, int flags) throws PackageManager.NameNotFoundException {
        return context.getPackageManager().getPackageInfo(context.getPackageName(), flags);
    }

    static long versionCode(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }

    String filename() {
        return "jellyfin-rs-" + version + ".apk";
    }

    void save(Context context, ControlApi api, Uri document) throws Exception {
        File file = File.createTempFile("jellyfin-update-", ".apk", context.getCacheDir());
        try {
            download(file, api);
            checkApk(context, file);
            ContentResolver files = context.getContentResolver();
            if (document == null) {
                saveToDownloads(files, file);
            } else {
                copyApk(files, document, file);
            }
        } finally {
            file.delete();
        }
    }

    private void download(File file, ControlApi api) throws Exception {
        HttpURLConnection connection = api.connect("/downloads/android/" + code + ".apk");
        try {
            if (connection.getResponseCode() != 200) throw new IOException("Could not download the APK");
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long received = 0;
            try (InputStream source = connection.getInputStream(); OutputStream target = new FileOutputStream(file)) {
                byte[] buffer = new byte[64 * 1024];
                for (int count; (count = source.read(buffer)) != -1;) {
                    received += count;
                    if (received > size) throw new IOException("APK size differs from the signed release");
                    digest.update(buffer, 0, count);
                    target.write(buffer, 0, count);
                }
            }
            if (received != size || !MessageDigest.isEqual(digest.digest(), checksum)) {
                throw new IOException("APK does not match the signed release");
            }
        } finally {
            connection.disconnect();
        }
    }

    private void checkApk(Context context, File file) throws Exception {
        // Android also verifies the signing identity when the user installs the APK.
        int flags = Build.VERSION.SDK_INT >= 28 ? PackageManager.GET_SIGNING_CERTIFICATES
            : PackageManager.GET_SIGNATURES;
        PackageInfo current = installed(context, flags);
        PackageInfo apk = context.getPackageManager().getPackageArchiveInfo(file.getPath(), flags);
        if (apk == null || !current.packageName.equals(apk.packageName) || versionCode(apk) != code
                || !version.equals(apk.versionName) || code <= versionCode(current)) {
            throw new IOException("APK package or version differs from the signed release");
        }
        android.content.pm.Signature[] actual = signers(apk);
        if (actual == null || actual.length == 0 || !Arrays.equals(signers(current), actual)) {
            throw new IOException("The APK has a different signing certificate");
        }
    }

    private static android.content.pm.Signature[] signers(PackageInfo info) {
        if (Build.VERSION.SDK_INT >= 28) {
            return info.signingInfo == null ? null : info.signingInfo.getApkContentsSigners();
        }
        return info.signatures;
    }

    private void saveToDownloads(ContentResolver files, File file) throws IOException {
        if (Build.VERSION.SDK_INT < 29) throw new IOException("Choose where to save the update");
        ContentValues values = new ContentValues();
        values.put(MediaStore.Downloads.DISPLAY_NAME, filename());
        values.put(MediaStore.Downloads.MIME_TYPE, APK_MIME);
        values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
        values.put(MediaStore.Downloads.IS_PENDING, 1);
        Uri destination = files.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
        if (destination == null) throw new IOException("Could not create the download");
        boolean saved = false;
        try {
            copyApk(files, destination, file);
            ContentValues finished = new ContentValues();
            finished.put(MediaStore.Downloads.IS_PENDING, 0);
            saved = files.update(destination, finished, null, null) == 1;
            if (!saved) throw new IOException("Could not finish saving the APK");
        } finally {
            if (!saved) files.delete(destination, null, null);
        }
    }

    private static void copyApk(ContentResolver files, Uri destination, File file) throws IOException {
        try (InputStream source = new FileInputStream(file);
                OutputStream output = files.openOutputStream(destination, "w")) {
            if (output == null) throw new IOException("Could not open the APK destination");
            byte[] buffer = new byte[64 * 1024];
            for (int count; (count = source.read(buffer)) != -1;) output.write(buffer, 0, count);
        }
    }
}
