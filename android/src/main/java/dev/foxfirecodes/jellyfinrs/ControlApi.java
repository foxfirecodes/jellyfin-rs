package dev.foxfirecodes.jellyfinrs;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URISyntaxException;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import org.json.JSONObject;

final class ControlApi {
    private final String origin;

    ControlApi(String origin) {
        this.origin = origin;
    }

    static String parseOrigin(String value) {
        try {
            URI uri = new URI(value.trim());
            if (("http".equals(uri.getScheme()) || "https".equals(uri.getScheme()))
                    && uri.getHost() != null && uri.getUserInfo() == null
                    && uri.getPort() != 0 && uri.getPort() <= 65535
                    && uri.getRawQuery() == null && uri.getRawFragment() == null
                    && (uri.getPath().isEmpty() || "/".equals(uri.getPath()))) {
                return uri.getScheme() + "://" + uri.getAuthority().toLowerCase(Locale.ROOT);
            }
        } catch (URISyntaxException ignored) {
        }
        throw new IllegalArgumentException("Enter an HTTP or HTTPS server address, with no path.");
    }

    HttpURLConnection connect(String path) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) URI.create(origin + path).toURL().openConnection();
        connection.setInstanceFollowRedirects(false);
        connection.setConnectTimeout(6000);
        connection.setReadTimeout(20000);
        connection.setUseCaches(false);
        return connection;
    }

    JSONObject json(String path, JSONObject request) throws Exception {
        HttpURLConnection connection = connect(path);
        try {
            if (request != null) {
                byte[] bytes = request.toString().getBytes(StandardCharsets.UTF_8);
                connection.setRequestMethod("POST");
                connection.setDoOutput(true);
                connection.setRequestProperty("Content-Type", "application/json; charset=utf-8");
                connection.setFixedLengthStreamingMode(bytes.length);
                try (OutputStream body = connection.getOutputStream()) {
                    body.write(bytes);
                }
            }
            int status = connection.getResponseCode();
            if (status == 204) return null;
            if (status != 200 && status != 201) throw new IOException("Control server returned HTTP " + status);
            try (InputStream body = connection.getInputStream()) {
                return new JSONObject(new String(readBounded(body, 32768), StandardCharsets.UTF_8));
            }
        } finally {
            connection.disconnect();
        }
    }

    static byte[] readBounded(InputStream input, int limit) throws IOException {
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        byte[] buffer = new byte[8192];
        for (int count; (count = input.read(buffer)) != -1;) {
            if (output.size() + count > limit) throw new IOException("The file is too large");
            output.write(buffer, 0, count);
        }
        return output.toByteArray();
    }
}
