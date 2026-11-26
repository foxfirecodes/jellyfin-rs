package dev.foxfirecodes.jellyfinrs;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

final class ControlApi {
    private final String origin;

    ControlApi(String origin) {
        this.origin = origin;
    }

    HttpURLConnection connect(String path) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) URI.create(origin + path).toURL().openConnection();
        connection.setInstanceFollowRedirects(false);
        connection.setConnectTimeout(6000);
        connection.setReadTimeout(20000);
        connection.setUseCaches(false);
        return connection;
    }

    JSONObject json(String path) throws Exception {
        HttpURLConnection connection = connect(path);
        try {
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
