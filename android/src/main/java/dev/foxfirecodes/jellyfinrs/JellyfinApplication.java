package dev.foxfirecodes.jellyfinrs;

import android.app.Application;
import java.io.File;

public final class JellyfinApplication extends Application {
    PlaybackTrace trace;

    @Override public void onCreate() {
        super.onCreate();
        trace = new PlaybackTrace(new File(getApplicationInfo().dataDir, "no_backup/playback-trace.json"));
    }
}
