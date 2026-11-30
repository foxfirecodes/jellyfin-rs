package dev.foxfirecodes.jellyfinrs;

import static dev.foxfirecodes.jellyfinrs.PlaybackTrace.Event.*;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.media.AudioAttributes;
import android.net.Uri;
import android.os.Handler;
import android.text.SpannableStringBuilder;
import android.util.Log;
import android.view.Surface;
import androidx.media3.common.C;
import androidx.media3.common.ColorInfo;
import androidx.media3.common.Format;
import androidx.media3.common.MediaItem;
import androidx.media3.common.MimeTypes;
import androidx.media3.common.PlaybackException;
import androidx.media3.common.Player;
import androidx.media3.common.TrackSelectionOverride;
import androidx.media3.common.TrackSelectionParameters;
import androidx.media3.common.Tracks;
import androidx.media3.common.VideoSize;
import androidx.media3.common.text.Cue;
import androidx.media3.common.text.CueGroup;
import androidx.media3.common.util.UnstableApi;
import androidx.media3.datasource.HttpDataSource;
import androidx.media3.decoder.ffmpeg.FfmpegLibrary;
import androidx.media3.exoplayer.DefaultRenderersFactory;
import androidx.media3.exoplayer.ExoPlayer;
import androidx.media3.exoplayer.ExoPlaybackException;
import androidx.media3.exoplayer.analytics.AnalyticsListener;
import androidx.media3.exoplayer.audio.AudioSink;
import androidx.media3.exoplayer.DecoderCounters;
import androidx.media3.exoplayer.DecoderReuseEvaluation;
import androidx.media3.exoplayer.mediacodec.MediaCodecDecoderException;
import androidx.media3.exoplayer.mediacodec.MediaCodecRenderer.DecoderInitializationException;
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector;
import androidx.media3.exoplayer.mediacodec.MediaCodecUtil;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.function.BiConsumer;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

@UnstableApi
final class PlaybackEngine {
    static final int AUDIO = C.TRACK_TYPE_AUDIO;
    static final int SUBTITLE = C.TRACK_TYPE_TEXT;
    static final int FIRST_FRAME = 1;
    static final int BUFFERING_START = 2;
    static final int BUFFERING_END = 3;
    static final int UNKNOWN_ERROR = PlaybackException.ERROR_CODE_UNSPECIFIED;

    interface Listener {
        void ready();
        void size(int width, int height);
        void text(CharSequence text);
        void seekDone();
        void mediaChanged();
        void audioOutputChanged(int encoding);
        void buffer(int percent);
        void info(int info);
        void ended();
        void error(int code, String details);
    }

    static final class Track {
        final int id;
        final int type;
        final String language;
        Track(int id, int type, String language) {
            this.id = id;
            this.type = type;
            this.language = language;
        }
    }

    private static final int UNSET = -2;
    private static final String SIDECAR_PREFIX = "jellyfin-subtitle-";
    private static final String TAG = "JellyfinMedia3";
    private final ExoPlayer player;
    private final Handler handler;
    private final PlaybackTrace trace;
    private final Listener listener;
    private final BitmapCaptions bitmapCaptions;
    private final boolean audioOnly;
    private final Runnable poll = this::poll;
    private boolean ready, buffering, seeking, released, renderedFirstFrame;
    private int initialAudio = UNSET, initialSubtitle = UNSET;
    private String initialSidecar;
    private String videoDecoder, audioDecoder;
    private Format videoFormat, audioFormat;
    private volatile AudioDecoderRetry audioRetry;

    PlaybackEngine(Context context, String url, boolean audioOnly, AudioAttributes attributes,
                         Handler handler, PlaybackTrace trace, Listener listener, String options, long startMs) {
        this.handler = handler;
        this.trace = trace;
        this.listener = listener;
        this.audioOnly = audioOnly;
        bitmapCaptions = new BitmapCaptions(context);
        MediaItem.Builder item = new MediaItem.Builder().setUri(url);
        if (!options.isEmpty()) {
            try {
                JSONObject parsed = new JSONObject(options);
                initialAudio = parsed.optInt("audio", UNSET);
                initialSubtitle = parsed.optInt("subtitle", UNSET);
                initialSidecar = parsed.optString("sidecar", "");
                JSONArray subtitles = parsed.getJSONArray("subtitles");
                ArrayList<MediaItem.SubtitleConfiguration> sidecars = new ArrayList<>();
                for (int i = 0; i < subtitles.length(); i++) {
                    JSONObject subtitle = subtitles.getJSONObject(i);
                    String id = subtitle.getString("id");
                    sidecars.add(new MediaItem.SubtitleConfiguration.Builder(Uri.parse(subtitle.getString("url")))
                        .setId(id).setMimeType(subtitle.getString("mime"))
                        .setSelectionFlags(id.equals(initialSidecar) ? C.SELECTION_FLAG_DEFAULT : 0)
                        .setLanguage(subtitle.optString("language", "")).setLabel(subtitle.optString("label", "")).build());
                }
                item.setSubtitleConfigurations(sidecars);
            } catch (JSONException error) {
                throw new IllegalArgumentException("Invalid Media3 playback options", error);
            }
        }
        androidx.media3.common.AudioAttributes audio = new androidx.media3.common.AudioAttributes.Builder()
            .setUsage(attributes.getUsage()).setContentType(attributes.getContentType()).build();
        DefaultRenderersFactory renderers = new DefaultRenderersFactory(context)
            .setExtensionRendererMode(DefaultRenderersFactory.EXTENSION_RENDERER_MODE_ON)
            .setEnableDecoderFallback(true)
            .setMediaCodecSelector((mime, secure, tunneling) -> {
                AudioDecoderRetry retry = audioRetry;
                if (retry != null && (mime.equals(retry.mime) || mime.equals(retry.alternateMime))) {
                    return Collections.emptyList();
                }
                return MediaCodecSelector.DEFAULT.getDecoderInfos(mime, secure, tunneling);
            });
        player = new ExoPlayer.Builder(context, renderers)
            .setAudioAttributes(audio, false)
            .setWakeMode(C.WAKE_MODE_LOCAL)
            .build();
        player.setTrackSelectionParameters(player.getTrackSelectionParameters().buildUpon()
            .setTrackTypeDisabled(C.TRACK_TYPE_VIDEO, audioOnly)
            .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, initialSubtitle == -1)
            .build());
        player.addListener(new Player.Listener() {
            @Override public void onPlaybackStateChanged(int state) {
                if (released) return;
                boolean nextBuffering = state == Player.STATE_BUFFERING;
                if (nextBuffering != buffering) {
                    buffering = nextBuffering;
                    listener.info(buffering ? BUFFERING_START : BUFFERING_END);
                }
                if (state == Player.STATE_READY) {
                    if (audioRetry != null && audioRetry.preparing) {
                        audioRetry.preparing = false;
                        if (!player.getCurrentTracks().isTypeSelected(C.TRACK_TYPE_AUDIO)) {
                            listener.error(audioRetry.code, audioRetry.details + "\nAudio retry found no playable audio track");
                            return;
                        }
                    }
                    if (!ready) {
                        ready = true;
                        listener.ready();
                    } else {
                        listener.mediaChanged();
                    }
                    finishSeek();
                } else if (state == Player.STATE_ENDED) {
                    listener.ended();
                }
            }
            @Override public void onTracksChanged(Tracks tracks) {
                if (released) return;
                selectInitialTracks();
                listener.mediaChanged();
            }
            @Override public void onVideoSizeChanged(VideoSize size) {
                if (!released) {
                    int width = Math.round(size.width * size.pixelWidthHeightRatio);
                    bitmapCaptions.setVideoWidth(width);
                    listener.size(width, size.height);
                }
            }
            @Override public void onRenderedFirstFrame() {
                if (released) return;
                renderedFirstFrame = true;
                listener.info(FIRST_FRAME);
            }
            @Override public void onCues(CueGroup cues) {
                if (released) return;
                bitmapCaptions.setCues(cues.cues);
                SpannableStringBuilder text = new SpannableStringBuilder();
                for (Cue cue : cues.cues) {
                    if (cue.text == null) continue;
                    if (text.length() != 0) text.append('\n');
                    text.append(cue.text);
                }
                listener.text(text);
            }
            @Override public void onPlayerError(PlaybackException error) {
                if (!released) {
                    String details = failureDetails(error);
                    Log.w(TAG, details);
                    if (retryAudioDecoder(error, details)) return;
                    listener.error(error.errorCode, audioRetry == null ? details
                        : audioRetry.details + "\nAudio retry failed\n" + details);
                }
            }
        });
        player.addAnalyticsListener(new AnalyticsListener() {
            @Override public void onVideoDecoderInitialized(EventTime time, String name, long initializedAt, long duration) {
                videoDecoder = name;
            }
            @Override public void onAudioDecoderInitialized(EventTime time, String name, long initializedAt, long duration) {
                audioDecoder = name;
            }
            @Override public void onVideoInputFormatChanged(EventTime time, Format format, DecoderReuseEvaluation reuse) {
                videoFormat = format;
                Log.i(TAG, "Video " + format.sampleMimeType + " " + format.width + "x" + format.height
                    + " " + format.colorInfo);
            }
            @Override public void onAudioInputFormatChanged(EventTime time, Format format, DecoderReuseEvaluation reuse) {
                audioFormat = format;
                Log.i(TAG, "Audio " + format.sampleMimeType + " " + format.channelCount + " channels");
            }
            @Override public void onAudioTrackInitialized(EventTime time, AudioSink.AudioTrackConfig config) {
                if (released) return;
                listener.audioOutputChanged(config.encoding);
                int channels = Integer.bitCount(config.channelConfig);
                trace.state(AUDIO_OUTPUT_ENCODING, Math.max(0, config.encoding));
                trace.state(AUDIO_OUTPUT_CHANNELS, channels);
                trace.state(AUDIO_OUTPUT_SAMPLE_RATE, Math.max(0, Math.min(768_000, config.sampleRate)));
                trace.add(AUDIO_OUTPUT_INITIALIZED, Math.max(0, Math.min(16 * 1024 * 1024, config.bufferSize)));
                Log.i(TAG, "Audio output encoding=" + config.encoding + " channels=" + channels
                    + " rate=" + config.sampleRate + " offload=" + config.offload);
            }
            @Override public void onAudioTrackReleased(EventTime time, AudioSink.AudioTrackConfig config) {
                if (!released) trace.add(AUDIO_OUTPUT_RELEASED, 0);
            }
            @Override public void onAudioDisabled(EventTime time, DecoderCounters counters) {
                // A track release can arrive after its replacement has initialized.
                if (!released) listener.audioOutputChanged(C.ENCODING_INVALID);
            }
            @Override public void onAudioPositionAdvancing(EventTime time, long playoutStartSystemTimeMs) {
                if (!released) trace.add(AUDIO_POSITION_ADVANCING, 0);
            }
            @Override public void onAudioUnderrun(EventTime time, int bufferSize, long bufferSizeMs, long elapsedMs) {
                if (released) return;
                int sinceFeed = audioDuration(elapsedMs);
                int buffered = audioDuration(player.getTotalBufferedDuration());
                trace.add(AUDIO_UNDERRUN, sinceFeed);
                trace.add(AUDIO_UNDERRUN_BUFFER, buffered);
                Log.w(TAG, "Audio underrun sinceFeedMs=" + sinceFeed + " sinkBufferMs=" + audioDuration(bufferSizeMs)
                    + " mediaBufferedMs=" + buffered);
            }
        });
        MediaItem media = item.build();
        if (startMs >= 0) player.setMediaItem(media, startMs);
        else player.setMediaItem(media);
    }

    void prepareAsync() { player.prepare(); handler.post(poll); }
    void setSurface(Surface surface) { player.setVideoSurface(surface); }
    void start() {
        trace.add(AUDIO_PLAY_REQUEST, audioDuration(player.getTotalBufferedDuration()));
        player.play();
    }
    void pause() {
        trace.add(AUDIO_PAUSE_REQUEST, audioDuration(player.getTotalBufferedDuration()));
        player.pause();
    }

    private static int audioDuration(long value) {
        return (int) Math.max(-1, Math.min(600_000, value));
    }
    void seekTo(int millis) {
        seeking = true;
        player.seekTo(millis);
        handler.post(this::finishSeek);
    }
    void setVolume(float volume) { player.setVolume(volume); }
    void setSpeed(float rate) { player.setPlaybackSpeed(rate); }
    int getCurrentPosition() { return millis(player.getCurrentPosition()); }
    int getDuration() { return millis(player.getDuration()); }
    int getVideoWidth() { return player.getVideoSize().width; }
    int getVideoHeight() { return player.getVideoSize().height; }
    boolean isPlaying() { return player.isPlaying(); }
    boolean isPlayRequested() { return player.getPlayWhenReady(); }
    PlaybackSurface.BitmapCaptions bitmapSubtitles() { return bitmapCaptions; }

    private boolean retryAudioDecoder(PlaybackException error, String details) {
        if (audioRetry != null || !(error instanceof ExoPlaybackException)
                || (error.errorCode != PlaybackException.ERROR_CODE_DECODING_FAILED
                    && error.errorCode != PlaybackException.ERROR_CODE_DECODER_INIT_FAILED)) {
            return false;
        }
        ExoPlaybackException exo = (ExoPlaybackException) error;
        Format format = exo.rendererFormat;
        if (exo.type != ExoPlaybackException.TYPE_RENDERER || !"MediaCodecAudioRenderer".equals(exo.rendererName)
                || format == null || format.drmInitData != null || !MimeTypes.isAudio(format.sampleMimeType)
                || !FfmpegLibrary.supportsFormat(format.sampleMimeType)) {
            return false;
        }
        audioRetry = new AudioDecoderRetry(format, error.errorCode, details);
        audioDecoder = null;
        Log.i(TAG, "Retrying the current stream with FFmpeg audio for " + format.sampleMimeType);
        // Media3 retains the current source, position, track preferences and play intent on prepare.
        handler.post(() -> {
            if (!released) player.prepare();
        });
        return true;
    }

    private static final class AudioDecoderRetry {
        final String mime, alternateMime, details;
        final int code;
        boolean preparing = true;

        AudioDecoderRetry(Format format, int code, String details) {
            this.mime = format.sampleMimeType;
            this.alternateMime = MediaCodecUtil.getAlternativeCodecMimeType(format);
            this.code = code;
            this.details = details;
        }
    }

    private String failureDetails(PlaybackException error) {
        StringBuilder details = new StringBuilder(error.getErrorCodeName())
            .append(" (").append(error.errorCode).append(')');
        String phase = seeking ? "During seek"
            : renderedFirstFrame || (audioOnly && ready) ? "During playback"
            : audioOnly ? "Before playback started" : "Before first video frame";
        details.append(String.format(Locale.ROOT, "\n%s · %.1f s", phase, player.getCurrentPosition() / 1000.0));
        if (error instanceof ExoPlaybackException) {
            ExoPlaybackException exo = (ExoPlaybackException) error;
            if (exo.type == ExoPlaybackException.TYPE_RENDERER) {
                appendDiagnostic(details, "\nRenderer ", exo.rendererName);
                Format format = exo.rendererFormat;
                if (format != null) {
                    appendDiagnostic(details, "\nInput ", format.sampleMimeType);
                    appendDiagnostic(details, " · ", format.codecs);
                    if (format.width > 0 && format.height > 0) {
                        details.append(" · ").append(format.width).append(" × ").append(format.height);
                    }
                    if (format.colorInfo != null) details.append(" · ").append(format.colorInfo.toLogString());
                    if (format.channelCount > 0) details.append(" · ").append(format.channelCount).append(" ch");
                    if (format.sampleRate > 0) details.append(" · ").append(format.sampleRate).append(" Hz");
                    details.append("\nRenderer format support ").append(C.getFormatSupportString(exo.rendererFormatSupport));
                    if (format.equals(videoFormat)) {
                        appendDiagnostic(details, "\nLast video decoder ", videoDecoder);
                    } else if (format.equals(audioFormat)) {
                        appendDiagnostic(details, "\nLast audio decoder ", audioDecoder);
                    }
                }
            }
        }
        // Exception messages and data specs can contain the authenticated media URL.
        Throwable cause = error.getCause();
        for (int depth = 0; cause != null && depth < 5; depth++, cause = cause.getCause()) {
            details.append(depth == 0 ? "\nCause " : " → ").append(cause.getClass().getSimpleName());
            if (cause instanceof MediaCodecDecoderException) {
                MediaCodecDecoderException decoder = (MediaCodecDecoderException) cause;
                if (decoder.codecInfo != null) appendDiagnostic(details, " · ", decoder.codecInfo.name);
                appendDiagnostic(details, " · ", decoder.diagnosticInfo);
                if (decoder.errorCode != 0) details.append(" · codec code ").append(decoder.errorCode);
            } else if (cause instanceof DecoderInitializationException) {
                DecoderInitializationException decoder = (DecoderInitializationException) cause;
                if (decoder.codecInfo != null) appendDiagnostic(details, " · ", decoder.codecInfo.name);
                appendDiagnostic(details, " · ", decoder.diagnosticInfo);
            } else if (cause instanceof HttpDataSource.InvalidResponseCodeException) {
                details.append(" · HTTP ").append(((HttpDataSource.InvalidResponseCodeException) cause).responseCode);
            }
        }
        return details.toString();
    }

    private static void appendDiagnostic(StringBuilder details, String prefix, String value) {
        if (value != null && value.matches("[A-Za-z0-9_.+,/ -]{1,160}")) details.append(prefix).append(value);
    }

    void playbackDetails(BiConsumer<String, String> row) {
        row.accept("Player", "Media3 / ExoPlayer");
        if (audioRetry != null) row.accept("Audio decoder retry", audioRetry.details);
        int width = getVideoWidth(), height = getVideoHeight();
        if (width > 0 && height > 0) row.accept("Decoded size", width + " × " + height);
        row.accept("Buffer ahead", String.format(Locale.ROOT, "%.1f s", player.getTotalBufferedDuration() / 1000.0));
        if (videoFormat != null) {
            row.accept("Video output", "Android SurfaceView");
            row.accept("Video codec", videoFormat.sampleMimeType);
            row.accept("Video decoder", videoDecoder);
            ColorInfo color = videoFormat.colorInfo;
            String range = "Unknown";
            if (color != null) {
                switch (color.colorTransfer) {
                    case C.COLOR_TRANSFER_ST2084: range = "HDR (PQ)"; break;
                    case C.COLOR_TRANSFER_HLG: range = "HDR (HLG)"; break;
                    case C.COLOR_TRANSFER_SDR:
                    case C.COLOR_TRANSFER_SRGB: range = "SDR"; break;
                }
            }
            row.accept("Decoder input color", color == null ? range : range + " · " + color.toLogString());
            if (videoFormat.frameRate > 0) row.accept("Video frame rate", String.format(Locale.ROOT, "%.2f fps", videoFormat.frameRate));
            DecoderCounters counters = player.getVideoDecoderCounters();
            if (counters != null) {
                counters.ensureUpdated();
                row.accept("Dropped frames", String.valueOf(counters.droppedBufferCount));
            }
        }
        if (audioFormat != null) {
            row.accept("Audio codec", audioFormat.sampleMimeType);
            row.accept("Audio decoder", audioDecoder);
            if (audioFormat.channelCount > 0 && audioFormat.sampleRate > 0) {
                row.accept("Audio format", audioFormat.channelCount + " ch · " + audioFormat.sampleRate + " Hz");
            }
        }
        for (Tracks.Group group : player.getCurrentTracks().getGroups()) {
            if (group.getType() == C.TRACK_TYPE_TEXT && group.isSelected()) {
                for (int i = 0; i < group.length; i++) {
                    if (!group.isTrackSelected(i)) continue;
                    Format text = group.getTrackFormat(i);
                    row.accept("Selected subtitles", text.label != null ? text.label : text.language);
                }
            }
        }
    }

    private static int millis(long value) { return (int) Math.min(Integer.MAX_VALUE, Math.max(0, value)); }

    private void finishSeek() {
        if (!released && seeking && player.getPlaybackState() == Player.STATE_READY) {
            seeking = false;
            listener.seekDone();
        }
    }

    private void poll() {
        if (released) return;
        listener.buffer(player.getBufferedPercentage());
        handler.postDelayed(poll, 250);
    }

    private ArrayList<Choice> choices() {
        ArrayList<Choice> choices = new ArrayList<>();
        for (Tracks.Group group : player.getCurrentTracks().getGroups()) {
            if (group.getType() != C.TRACK_TYPE_AUDIO && group.getType() != C.TRACK_TYPE_TEXT) continue;
            for (int track = 0; track < group.length; track++) choices.add(new Choice(group, track));
        }
        return choices;
    }

    Track[] getTrackInfo() {
        ArrayList<Track> tracks = new ArrayList<>();
        ArrayList<Choice> choices = choices();
        for (int id = 0; id < choices.size(); id++) {
            Choice choice = choices.get(id);
            if (!choice.supported()) continue;
            Format format = choice.group.getTrackFormat(choice.track);
            String label = format.label == null || format.label.isEmpty() ? format.language : format.label;
            tracks.add(new Track(id, choice.group.getType(), label));
        }
        return tracks.toArray(new Track[0]);
    }

    int getSelectedTrack(int type) {
        ArrayList<Choice> choices = choices();
        for (int id = 0; id < choices.size(); id++) {
            Choice choice = choices.get(id);
            if (choice.group.getType() == type && choice.group.isTrackSelected(choice.track)) return id;
        }
        return -1;
    }

    long qualityTrack(int type) {
        int ordinal = 0;
        for (Choice choice : choices()) {
            if (choice.group.getType() != type) continue;
            boolean selected = choice.group.isTrackSelected(choice.track);
            String id = type == SUBTITLE ? sidecarId(choice) : null;
            if (id != null) {
                if (selected) {
                    try {
                        return -2L - Integer.parseInt(id.substring(SIDECAR_PREFIX.length()));
                    } catch (NumberFormatException ignored) {
                        return -1;
                    }
                }
            } else {
                if (selected) return ordinal;
                ordinal++;
            }
        }
        return -1;
    }

    private String sidecarId(Choice choice) {
        String id = choice.group.getTrackFormat(choice.track).id;
        if (id == null) return null;
        // Media3's merging period prefixes each child's Format ID with its period index.
        String track = id.substring(id.lastIndexOf(':') + 1);
        return track.startsWith(SIDECAR_PREFIX) ? track : null;
    }

    void selectTrack(int type, int index) {
        if (type == SUBTITLE) bitmapCaptions.setCues(Collections.emptyList());
        if (index < 0 && type == SUBTITLE) {
            player.setTrackSelectionParameters(player.getTrackSelectionParameters().buildUpon()
                .clearOverridesOfType(type).setTrackTypeDisabled(type, true).build());
        } else {
            ArrayList<Choice> choices = choices();
            if (index < 0 || index >= choices.size()) throw new IllegalArgumentException("Missing track");
            Choice choice = choices.get(index);
            if (choice.group.getType() != type || !choice.supported()) throw new IllegalArgumentException("Unsupported track");
            applyTrack(player.getTrackSelectionParameters().buildUpon(), choice);
        }
    }

    private void selectInitialTracks() {
        if (initialAudio < 0 && initialSubtitle < 0 && (initialSidecar == null || initialSidecar.isEmpty())) return;
        int audio = 0, text = 0;
        for (Choice choice : choices()) {
            if (choice.group.getType() == C.TRACK_TYPE_AUDIO) {
                if (audio++ == initialAudio) {
                    initialAudio = UNSET;
                    applyTrack(player.getTrackSelectionParameters().buildUpon(), choice);
                }
            } else {
                String id = sidecarId(choice);
                if (id != null) {
                    if (id.equals(initialSidecar)) {
                        initialSidecar = null;
                        applyTrack(player.getTrackSelectionParameters().buildUpon(), choice);
                    }
                } else if (text++ == initialSubtitle) {
                    initialSubtitle = UNSET;
                    applyTrack(player.getTrackSelectionParameters().buildUpon(), choice);
                }
            }
        }
    }

    private void applyTrack(TrackSelectionParameters.Builder parameters, Choice choice) {
        if (!choice.supported()) return;
        player.setTrackSelectionParameters(parameters.setTrackTypeDisabled(choice.group.getType(), false)
            .setOverrideForType(new TrackSelectionOverride(choice.group.getMediaTrackGroup(), choice.track)).build());
    }

    void release() {
        released = true;
        bitmapCaptions.setCues(Collections.emptyList());
        handler.removeCallbacks(poll);
        player.release();
    }

    private static final class BitmapCaptions extends PlaybackSurface.BitmapCaptions {
        private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
        private final RectF destination = new RectF();
        private List<Cue> cues = Collections.emptyList();
        private int videoWidth;
        private float bottomInset;

        BitmapCaptions(Context context) {
            super(context);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        }

        void setCues(List<Cue> cues) {
            this.cues = cues;
            invalidate();
        }

        void setVideoWidth(int width) {
            videoWidth = width;
            invalidate();
        }

        @Override void bottomInset(float pixels) {
            bottomInset = pixels;
            invalidate();
        }

        @Override protected void onDraw(Canvas canvas) {
            if (videoWidth <= 0) return;
            float width = getWidth(), height = getHeight();
            float scale = width / videoWidth;
            for (Cue cue : cues) {
                if (cue.bitmap == null) continue;
                float w = cue.size == Cue.DIMEN_UNSET ? cue.bitmap.getWidth() * scale : cue.size * width;
                float h = cue.bitmapHeight == Cue.DIMEN_UNSET
                    ? w * cue.bitmap.getHeight() / cue.bitmap.getWidth() : cue.bitmapHeight * height;
                float x = (cue.position == Cue.DIMEN_UNSET ? 0.5f : cue.position) * width;
                float y = (cue.line == Cue.DIMEN_UNSET ? 0.9f : cue.line) * height;
                x -= anchor(cue.positionAnchor, w);
                y -= anchor(cue.lineAnchor, h);
                if (bottomInset > 0) {
                    y -= Math.min(Math.max(0, y), Math.max(0, y + h - (height - bottomInset)));
                }
                destination.set(x, y, x + w, y + h);
                canvas.drawBitmap(cue.bitmap, null, destination, paint);
            }
        }

        private static float anchor(int anchor, float size) {
            return anchor == Cue.ANCHOR_TYPE_START ? 0 : anchor == Cue.ANCHOR_TYPE_END ? size : size / 2f;
        }
    }

    private static final class Choice {
        final Tracks.Group group;
        final int track;
        Choice(Tracks.Group group, int track) { this.group = group; this.track = track; }
        boolean supported() { return group.isTrackSupported(track); }
    }
}
