package dev.foxfirecodes.jellyfinrs;

import android.app.Activity;
import android.media.AudioAttributes;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioProfile;
import android.media.AudioTrack;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.os.Build;
import android.util.Log;
import android.view.Display;
import androidx.media3.decoder.ffmpeg.FfmpegLibrary;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import static android.media.MediaCodecInfo.CodecProfileLevel.*;

final class Media3DeviceProfile {
    private static final String[][] CONTAINERS = {
        {"mp4,m4v,mov,fmp4,3gp", "h264,hevc,av1,vp9,mpeg4,h263", "aac,mp3,ac3,eac3,ac4,alac,opus,flac"},
        {"mkv", "h264,hevc,av1,vp8,vp9,mpeg2video,mpeg4", "aac,mp2,mp3,ac3,eac3,dts,truehd,alac,opus,vorbis,flac,pcm_s16le,pcm_s24le"},
        {"webm", "av1,vp8,vp9", "opus,vorbis"},
        {"mpegts,ts,m2ts", "h264,hevc,mpeg2video", "aac,mp2,mp3,ac3,eac3,dts,truehd"},
        {"mpeg,mpg,mpegps", "h264,mpeg2video", "aac,mp2,mp3,ac3"},
        {"flv", "h264", "aac,mp3"},
        {"m4a", "", "aac,alac,flac,mp3"},
        {"aac", "", "aac"},
        {"mp3", "", "mp3"},
        {"flac", "", "flac"},
        {"ogg,opus", "", "flac,opus,vorbis"},
        {"wav", "", "pcm_s16le,pcm_s24le,pcm_s32le,pcm_alaw,pcm_mulaw"},
    };

    private static final String[][] VIDEO = {
        {"h264", "video/avc"}, {"hevc", "video/hevc"}, {"av1", "video/av01"},
        {"vp8", "video/x-vnd.on2.vp8"}, {"vp9", "video/x-vnd.on2.vp9"},
        {"mpeg2video", "video/mpeg2"}, {"mpeg4", "video/mp4v-es"}, {"h263", "video/3gpp"},
    };

    private static final String[][] AUDIO = {
        {"aac", "audio/mp4a-latm"}, {"mp2", "audio/mpeg-L2"}, {"mp3", "audio/mpeg"},
        {"flac", "audio/flac"}, {"opus", "audio/opus"}, {"vorbis", "audio/vorbis"}, {"alac", "audio/alac"},
        {"ac3", "audio/ac3"}, {"eac3", "audio/eac3", "audio/eac3-joc"}, {"ac4", "audio/ac4"},
        {"dts", "audio/vnd.dts"}, {"truehd", "audio/true-hd"},
    };

    static String capabilities(Activity activity) {
        Map<String, Set<Integer>> profiles = new HashMap<>();
        for (MediaCodecInfo decoder : new MediaCodecList(MediaCodecList.REGULAR_CODECS).getCodecInfos()) {
            if (decoder.isEncoder()) continue;
            for (String mime : decoder.getSupportedTypes()) {
                Set<Integer> supported = profiles.computeIfAbsent(mime, ignored -> new HashSet<>());
                for (MediaCodecInfo.CodecProfileLevel profile : decoder.getCapabilitiesForType(mime).profileLevels) {
                    supported.add(profile.profile);
                }
            }
        }

        @SuppressWarnings("deprecation")
        Display display = activity.getWindowManager().getDefaultDisplay();
        Set<Integer> hdr = new HashSet<>();
        if (display != null) {
            for (int type : display.getHdrCapabilities().getSupportedHdrTypes()) hdr.add(type);
        }
        Set<String> audio = new HashSet<>();
        for (String[] entry : AUDIO) {
            for (int i = 1; i < entry.length; i++) {
                if (profiles.containsKey(entry[i]) || FfmpegLibrary.supportsFormat(entry[i])) {
                    audio.add(entry[0]);
                    break;
                }
            }
        }
        // Media3 has PCM support independently of the MediaCodec list.
        for (String pcm : new String[] {"pcm_s16le", "pcm_s24le", "pcm_s32le"}) audio.add(pcm);
        AudioAttributes attributes = new AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MOVIE).build();
        addPassthrough(audio, attributes, "ac3", AudioFormat.ENCODING_AC3);
        addPassthrough(audio, attributes, "eac3", AudioFormat.ENCODING_E_AC3);
        addPassthrough(audio, attributes, "ac4", AudioFormat.ENCODING_AC4);
        addPassthrough(audio, attributes, "dts", AudioFormat.ENCODING_DTS);
        addPassthrough(audio, attributes, "truehd", AudioFormat.ENCODING_DOLBY_TRUEHD);

        int hlsChannels = hlsAudioChannels(activity.getSystemService(AudioManager.class), attributes);
        Log.i("JellyfinMedia3", "Profile audio " + audio + ", HLS channels " + hlsChannels + ", display HDR " + hdr);
        return buildProfile(profiles, hdr, audio, hlsChannels);
    }

    private static int hlsAudioChannels(AudioManager manager, AudioAttributes attributes) {
        if (Build.VERSION.SDK_INT < 33 || manager == null) return 2;
        List<AudioDeviceInfo> devices = manager.getAudioDevicesForAttributes(attributes);
        // Only advertise a routed 48 kHz PCM bed. Encoded passthrough support alone
        // says nothing about the PCM produced by the AAC decoder.
        if (devices.isEmpty()) return 2;
        for (AudioDeviceInfo device : devices) {
            boolean surround = false;
            for (AudioProfile profile : device.getAudioProfiles()) {
                if (profile.getFormat() != AudioFormat.ENCODING_PCM_16BIT) continue;
                for (int rate : profile.getSampleRates()) {
                    if (rate != 48000) continue;
                    for (int mask : profile.getChannelMasks()) {
                        if (mask == AudioFormat.CHANNEL_OUT_5POINT1
                                || mask == AudioFormat.CHANNEL_OUT_7POINT1_SURROUND) surround = true;
                    }
                }
            }
            if (!surround) return 2;
        }
        return 6;
    }

    static String buildProfile(Map<String, Set<Integer>> profiles, Set<Integer> hdr, Set<String> audio, int hlsChannels) {
        try {
            Set<String> video = new HashSet<>();
            JSONArray codecProfiles = new JSONArray();
            for (String[] entry : VIDEO) {
                String codec = entry[0];
                Set<Integer> supported = profiles.get(entry[1]);
                if (supported == null) continue;
                video.add(codec);
                boolean tenBit = tenBit(codec, supported);
                Set<String> ranges = new LinkedHashSet<>();
                ranges.add("SDR");
                // HEVC Main 10 can decode the PQ stream even when Android reports no HDR display.
                if (tenBit && (codec.equals("hevc") || hdr.contains(Display.HdrCapabilities.HDR_TYPE_HDR10)
                        || hdr.contains(Display.HdrCapabilities.HDR_TYPE_HDR10_PLUS))) {
                    ranges.add("HDR10");
                    // HDR10+ can use its HDR10 base on a PQ-capable display.
                    ranges.add("HDR10Plus");
                }
                if (tenBit && hdr.contains(Display.HdrCapabilities.HDR_TYPE_HLG)) ranges.add("HLG");
                if (codec.equals("hevc") && tenBit) {
                    // Media3 can use HEVC for the backward-compatible Dolby Vision Profile 8 base layer.
                    ranges.add("DOVIWithSDR");
                    if (ranges.contains("HDR10")) {
                        ranges.add("DOVIWithHDR10");
                        ranges.add("DOVIWithHDR10Plus");
                    }
                    if (ranges.contains("HLG")) ranges.add("DOVIWithHLG");
                }
                if (codec.equals("hevc") && hdr.contains(Display.HdrCapabilities.HDR_TYPE_DOLBY_VISION)) {
                    Set<Integer> dolby = profiles.get("video/dolby-vision");
                    if (dolby != null) {
                        if (dolby.contains(DolbyVisionProfileDvheStn)) ranges.add("DOVI");
                        if (dolby.contains(DolbyVisionProfileDvheSt)) {
                            ranges.add("DOVIWithHDR10");
                            ranges.add("DOVIWithHDR10Plus");
                            ranges.add("DOVIWithHLG");
                            ranges.add("DOVIWithSDR");
                        }
                        if (dolby.contains(DolbyVisionProfileDvheDtb)) {
                            ranges.add("DOVIWithEL");
                            ranges.add("DOVIWithELHDR10Plus");
                        }
                    }
                }
                JSONArray conditions = new JSONArray()
                    .put(condition("VideoRangeType", "EqualsAny", String.join("|", ranges)))
                    .put(condition("VideoBitDepth", "LessThanEqual", tenBit ? "10" : "8"));
                codecProfiles.put(new JSONObject().put("Type", "Video").put("Codec", codec).put("Conditions", conditions));
            }

            JSONArray direct = new JSONArray();
            for (String[] container : CONTAINERS) {
                String videoCodecs = intersection(container[1], video);
                String audioCodecs = intersection(container[2], audio);
                if (!audioCodecs.isEmpty()) {
                    direct.put(new JSONObject().put("Type", "Audio").put("Container", container[0])
                        .put("AudioCodec", audioCodecs));
                    if (!videoCodecs.isEmpty()) direct.put(new JSONObject().put("Type", "Video")
                        .put("Container", container[0]).put("VideoCodec", videoCodecs).put("AudioCodec", audioCodecs));
                }
            }
            JSONArray subtitles = new JSONArray();
            for (String codec : new String[] {"srt", "subrip", "vtt", "webvtt", "ttml", "ass", "ssa"}) {
                subtitles.put(subtitle(codec, "Embed")).put(subtitle(codec, "External"));
            }
            for (String codec : new String[] {"pgs", "pgssub", "dvbsub", "dvdsub", "vobsub", "sub", "eia_608", "eia_708", "mov_text"}) {
                subtitles.put(subtitle(codec, "Embed"));
            }

            JSONArray transcode = new JSONArray();
            String hlsVideoCodecs = video.contains("hevc") ? "h264,hevc" : "h264";
            // Keep upstream's TS path first. Media3 1.11.1 can reject fMP4 with negative decode times.
            for (String container : new String[] {"ts", "mp4"}) {
                transcode.put(new JSONObject().put("Type", "Video").put("Context", "Streaming")
                    .put("Protocol", "hls").put("Container", container).put("AudioCodec", "aac")
                    .put("VideoCodec", hlsVideoCodecs).put("MaxAudioChannels", Integer.toString(hlsChannels)));
            }
            transcode.put(new JSONObject().put("Type", "Audio").put("Context", "Streaming")
                .put("Protocol", "http").put("Container", "mp3").put("AudioCodec", "mp3").put("MaxAudioChannels", "2"));
            return new JSONObject().put("Name", "Jellyfin Rust Media3")
                .put("MaxStreamingBitrate", 120_000_000).put("MaxStaticBitrate", 200_000_000)
                .put("DirectPlayProfiles", direct).put("CodecProfiles", codecProfiles)
                .put("SubtitleProfiles", subtitles).put("TranscodingProfiles", transcode).toString();
        } catch (JSONException error) {
            throw new IllegalStateException("Could not construct Media3 device profile", error);
        }
    }

    private static boolean tenBit(String codec, Set<Integer> profiles) {
        switch (codec) {
            case "h264": return profiles.contains(AVCProfileHigh10);
            case "hevc": return hasProfile(profiles, HEVCProfileMain10, HEVCProfileMain10HDR10, HEVCProfileMain10HDR10Plus);
            case "vp9": return hasProfile(profiles, VP9Profile2, VP9Profile2HDR, VP9Profile2HDR10Plus,
                VP9Profile3, VP9Profile3HDR, VP9Profile3HDR10Plus);
            case "av1": return hasProfile(profiles, AV1ProfileMain10, AV1ProfileMain10HDR10, AV1ProfileMain10HDR10Plus);
            default: return false;
        }
    }

    private static boolean hasProfile(Set<Integer> profiles, int... candidates) {
        for (int candidate : candidates) if (profiles.contains(candidate)) return true;
        return false;
    }

    private static void addPassthrough(Set<String> supported, AudioAttributes attributes, String codec, int encoding) {
        if (Build.VERSION.SDK_INT < 29) return;
        for (int channels : new int[] {AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.CHANNEL_OUT_5POINT1,
                                       AudioFormat.CHANNEL_OUT_7POINT1_SURROUND}) {
            AudioFormat format = new AudioFormat.Builder().setEncoding(encoding).setSampleRate(48_000)
                .setChannelMask(channels).build();
            boolean bitstream = Build.VERSION.SDK_INT >= 33
                ? (AudioManager.getDirectPlaybackSupport(format, attributes) & AudioManager.DIRECT_PLAYBACK_BITSTREAM_SUPPORTED) != 0
                : AudioTrack.isDirectPlaybackSupported(format, attributes);
            if (bitstream) {
                supported.add(codec);
                return;
            }
        }
    }

    private static String intersection(String list, Set<String> supported) {
        ArrayList<String> codecs = new ArrayList<>();
        for (String codec : list.split(",")) if (supported.contains(codec)) codecs.add(codec);
        return String.join(",", codecs);
    }

    private static JSONObject condition(String property, String compare, String value) throws JSONException {
        return new JSONObject().put("Property", property).put("Condition", compare)
            .put("Value", value).put("IsRequired", false);
    }

    private static JSONObject subtitle(String codec, String method) throws JSONException {
        return new JSONObject().put("Format", codec).put("Method", method);
    }
}
