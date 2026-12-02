"""Curated HTTP inputs, fixture recipes and expected decisions for the matrix."""

from dataclasses import dataclass, field


@dataclass(frozen=True)
class Case:
    name: str
    asset: str
    profile: str
    transport: str
    video: str
    audio: str
    budget: int = 8_000_000
    size: tuple[int, int] = (640, 360)
    options: dict = field(default_factory=dict)
    # Fields here describe observable output, independent of the offer returned by the server.
    expected_video: str = "h264"
    expected_audio: str | None = "aac"
    channels: int = 2
    tone: int = 440
    colors: tuple | None = None
    offer_only: bool = False


TAGGED = ("tv", "bt709", "bt709", "bt709")
PQ_COLOR = ("tv", "bt2020nc", "smpte2084", "bt2020")
UNKNOWN = ("tv", None, None, None)
PARTIAL = ("tv", "bt709", None, None)
COLOR_KEYS = ("color_range", "color_space", "color_transfer", "color_primaries")
COLOR_FLAGS = ("-color_range", "-colorspace", "-color_trc", "-color_primaries")


def color_flags(values):
    return [word for key, value in zip(COLOR_FLAGS, values) for word in (key, value or "unknown")]


QUICK = (
    Case("avc-range", "avc.mp4", "chromium-web", "range", "copy", "copy"),
    Case("avc-copy-fmp4", "wrapper.flv", "firefox-web-aac", "mp4", "copy", "copy"),
    Case("avc-copy-ts", "wrapper.flv", "media3-phone-ts", "ts", "copy", "copy",
         options={"EnableDirectPlay": False}),
    Case("avc-audio-select", "tracks.mkv", "firefox-web-aac", "mp4", "copy", "aac",
         options={"AudioStreamIndex": 2}, tone=880),
    Case("avc-resize", "avc.mp4", "avc-width-control", "mp4", "h264", "copy", size=(320, 180)),
    Case("hdr-8", "pq.mkv", "firefox-web-aac", "mp4", "h264", "aac", size=(1920, 1080), colors=TAGGED),
    Case("reject-ts-opus", "wrapper.flv", "opus-ts-control", "reject", "-", "-"),
    Case("reject-disabled", "pq.mkv", "firefox-web-aac", "reject", "-", "-",
         options={"EnableTranscoding": False}),
)
UHD_BENCH = Case("hdr-40", "pq.mkv", "firefox-web-aac", "mp4", "h264", "aac",
                 budget=40_000_000, size=(3840, 2160), colors=TAGGED)

# Direct Play / copy / encode are explicit expectations even when codecs match.
EXTENDED = (
    Case("hevc-audio-ts", "native.mkv", "media3-phone", "ts", "copy", "aac",
         size=(640, 272), options={"AudioStreamIndex": 1}, expected_video="hevc", tone=880),
    Case("hevc-alt-range", "native.mkv", "media3-phone", "range", "copy", "copy",
         options={"AudioStreamIndex": 2}),
    Case("webm-opus-direct", "motion.webm", "chromium-web", "range", "copy", "copy"),
    Case("webm-opus-cap", "motion.webm", "chromium-web", "mp4", "h264", "copy",
         budget=1_500_000, expected_audio="opus"),
    Case("audio-silent", "silent.flv", "firefox-web-aac", "mp4", "copy", "copy",
         expected_audio=None, channels=0),
    Case("aac-reencode", "wrapper.flv", "firefox-web-aac", "mp4", "copy", "aac",
         options={"AllowAudioStreamCopy": False}),
    Case("eac3-mix-stereo", "channels.mkv", "firefox-web-aac", "mp4", "copy", "aac"),
    Case("eac3-mix-surround", "channels.mkv", "aac-51-control", "mp4", "copy", "aac", channels=6),
    Case("scope-resize", "native.mkv", "avc-width-control", "mp4", "h264", "copy",
         size=(320, 136), options={"AudioStreamIndex": 2}, colors=TAGGED),
    Case("scope-no-upscale", "native.mkv", "avc-room-control", "mp4", "h264", "copy",
         size=(640, 272), options={"AudioStreamIndex": 2}, colors=TAGGED),
    Case("avc-sdr-partial", "partial.mkv", "avc-width-control", "mp4", "h264", "copy",
         size=(320, 180), colors=PARTIAL),
    Case("sparse-cold", "sparse.mkv", "firefox-web-aac", "mp4", "h264", "aac",
         size=(640, 272), colors=UNKNOWN),
    Case("hdr-copy-tv", "pq.mkv", "media3-tv", "ts", "copy", "aac", budget=60_000_000,
         expected_video="hevc", size=(3840, 2160), options={"EnableDirectPlay": False}, colors=PQ_COLOR),
    Case("subtitle-srt", "captions.mkv", "srt-vtt-control", "mp4", "copy", "aac",
         options={"AudioStreamIndex": 3, "SubtitleStreamIndex": 0}, tone=880),
    Case("resume-single-flight", "pq.mkv", "firefox-web-aac", "mp4", "h264", "aac",
         size=(1920, 1080), colors=TAGGED),
)

OFFERS = tuple(Case(*args, offer_only=True, **kwargs) for args, kwargs in (
    (("offer-avc-at-cap", "avc.mp4", "chromium-web", "range", "copy", "copy"), {}),
    (("offer-avc-below-cap", "avc.mp4", "chromium-web", "mp4", "h264", "copy"), {}),
    (("offer-hevc-ts-priority", "native.mkv", "media3-phone", "ts", "copy", "aac"),
     {"options": {"AudioStreamIndex": 1}, "expected_video": "hevc"}),
    (("offer-hevc-fmp4-priority", "native.mkv", "media3-fmp4-control", "mp4", "copy", "aac"),
     {"options": {"AudioStreamIndex": 1}, "expected_video": "hevc"}),
    (("offer-hevc-aac-alternate", "native.mkv", "media3-phone", "range", "copy", "copy"),
     {"options": {"AudioStreamIndex": 2}}),
    (("offer-hevc-copy-disabled", "native.mkv", "media3-phone", "ts", "h264", "aac"),
     {"options": {"AllowVideoStreamCopy": False, "AudioStreamIndex": 1}}),
    (("offer-aac-copy-disabled", "wrapper.flv", "firefox-web-aac", "mp4", "copy", "aac"),
     {"options": {"AllowAudioStreamCopy": False}}),
    (("offer-no-transcode", "tracks.mkv", "firefox-web-aac", "reject", "-", "-"),
     {"options": {"EnableTranscoding": False, "AudioStreamIndex": 2}}),
    (("offer-zero-channels", "tracks.mkv", "aac-zero-control", "reject", "-", "-"),
     {"options": {"AudioStreamIndex": 2}}),
    (("offer-video-too-low", "pq.mkv", "firefox-web-aac", "reject", "-", "-"),
     {"budget": 600_000}),
    (("offer-surround-headroom", "channels.mkv", "aac-51-control", "mp4", "copy", "aac"),
     {"channels": 6}),
    (("offer-surround-fallback", "channels.mkv", "aac-51-control", "mp4", "h264", "aac"),
     {"budget": 1_500_000, "options": {"AllowVideoStreamCopy": False}}),
    (("offer-hdr-original", "pq.mkv", "media3-tv", "range", "copy", "copy"),
     {"budget": 60_000_000}),
    (("offer-srt-off", "captions.mkv", "srt-vtt-control", "mp4", "copy", "aac"),
     {"options": {"AudioStreamIndex": 3, "SubtitleStreamIndex": -1}}),
))
CASES = {case.name: case for case in (*QUICK, UHD_BENCH, *EXTENDED, *OFFERS)}
SDR_ASSETS = {
    "avc.mp4": ("h264", "aac"),
    "wrapper.flv": ("h264", "aac"),
    "tracks.mkv": ("h264", "aac", "ac3"),
    "native.mkv": ("hevc", "wavpack", "aac"),
    "motion.webm": ("vp9", "opus"),
    "silent.flv": ("h264",),
    "channels.mkv": ("h264", "eac3"),
    "partial.mkv": ("h264", "aac"),
    "sparse.mkv": ("hevc", "eac3"),
    "captions.mkv": ("h264", "aac", "ac3"),
}
CHANNEL_TONES = (440, 550, 880, 80, 660, 770)
SRT_TEXT = ("1\n00:00:01,000 --> 00:00:03,000\nFirst synthetic cue\n\n"
            "2\n00:00:21,000 --> 00:00:29,000\nCue across a seek\n")


def extended_assets(lab, assets):
    avc = "/qa/assets/avc.mp4"
    if "native.mkv" in assets:
        # HEVC copy is eligible under a cap with known elementary-stream bitrate.
        seed = "/qa/native-seed.mkv"
        lab.render("-i", avc, "-map", "0:v", "-vf", "scale=640:272,setsar=1",
                   "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
                   "-x265-params", "pools=2:frame-threads=2:keyint=48:bframes=0:scenecut=0:open-gop=0:log-level=error",
                   *color_flags(TAGGED), seed)
        rate = video_bitrate(lab, "native-seed.mkv")
        lab.render("-i", seed, "-i", avc, "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000",
                   "-map", "0:v", "-map", "2:a", "-map", "1:a", "-t", "36",
                   "-c", "copy", "-c:a:0", "wavpack", "-ac:a:0", "2", "-metadata:s:v:0", f"BPS={rate}",
                   *color_flags(TAGGED), "/qa/assets/native.mkv")
        (lab.work / "native-seed.mkv").unlink()
    if "motion.webm" in assets:
        lab.render("-i", avc, "-c:v", "libvpx-vp9", "-threads:v", "4", "-deadline", "realtime",
                   "-cpu-used", "5", "-b:v", "2400k", "-minrate", "2400k", "-maxrate", "2400k",
                   "-bufsize", "2400k", "-g", "48", "-c:a", "libopus", "-b:a", "96k",
                   *color_flags(TAGGED), "/qa/assets/motion.webm")
    if "silent.flv" in assets:
        lab.render("-i", avc, "-map", "0:v", "-c:v", "copy", "/qa/assets/silent.flv")
    if "channels.mkv" in assets:
        tones = [f"{0.12 if index == 2 else 0.08}*sin(2*PI*{f}*t)" +
                 (r"*lt(mod(t\,2)\,0.5)" if index == 2 else "")
                 for index, f in enumerate(CHANNEL_TONES)]
        sound = "aevalsrc=exprs=" + "|".join(tones) + ":s=48000:c=5.1(side)"
        # Color and tone markers use the same two-second clock.
        lab.render("-i", avc, "-f", "lavfi", "-i", sound,
                   "-vf", r"drawbox=x=8:y=8:w=16:h=16:color=white:t=fill:enable=lt(mod(t\,2)\,0.5)",
                   "-map", "0:v", "-map", "1:a", "-t", "36", "-c:v", "libx264",
                   "-threads:v", "2", "-preset", "ultrafast", "-g", "48", "-bf", "0",
                   "-c:a", "eac3", "-b:a", "640k", "-avoid_negative_ts", "make_zero", "/qa/assets/channels.mkv")
    if "partial.mkv" in assets:
        lab.render("-i", avc, "-map", "0", "-c", "copy",
                   "-bsf:v", "h264_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=1",
                   *color_flags(PARTIAL), "/qa/assets/partial.mkv")
    if "sparse.mkv" in assets:
        # A real SDR 10-bit picture with no colorimetry and keyframes 16 seconds apart.
        lab.render("-i", avc, "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
                   "-map", "0:v", "-map", "1:a", "-t", "36", "-vf",
                   "scale=640:272,setsar=1,format=yuv420p10le,"
                   "setparams=colorspace=unknown:color_primaries=unknown:color_trc=unknown",
                   "-c:v", "libx265", "-preset", "ultrafast",
                   "-x265-params", "pools=2:frame-threads=2:keyint=384:bframes=0:scenecut=0:open-gop=0:"
                   "range=limited:colorprim=2:transfer=2:colormatrix=2:log-level=error",
                   *color_flags(UNKNOWN), "-c:a", "eac3", "-ac", "6", "-b:a", "384k",
                   "-avoid_negative_ts", "make_zero", "/qa/assets/sparse.mkv")
    if "captions.mkv" in assets:
        lab.render("-i", "/qa/assets/tracks.mkv", "-map", "0", "-c", "copy", "/qa/assets/captions.mkv")
        (lab.work / "assets" / "captions.en.srt").write_text(SRT_TEXT)


def video_bitrate(lab, file):
    data = lab.probe(lab.work / file, "-select_streams", "v:0", "-show_packets",
                     "-show_entries", "format=duration:packet=size")
    return round(8 * sum(int(packet["size"]) for packet in data["packets"]) / float(data["format"]["duration"]))
