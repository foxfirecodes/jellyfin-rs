# Transcoding coverage and benchmarks

This matrix tracks replay coverage for the Rust server. Pairings are selected by media decision and failure mode. **Starter** rows run through real loopback HTTP against the packaged server and its FFmpeg. **Replay** rows have a separate check linked in the table. **Planned** rows describe a test to add. **Reject** rows describe expected rejection and identify an executable check where one exists.

## Run the starter

Use Python 3.11 or newer, Docker and an already built Linux image. The default is the local `ghcr.io/foxfirecodes/jellyfin-rs:latest`. `mise run docker:build` prepares a checkout image. Report its build time separately from fixture setup and playback.

```sh
mise run transcode:matrix -- --list
mise run transcode:matrix -- --mode quick
mise run transcode:matrix -- --case hdr-8
mise run transcode:matrix -- --mode device --backend intel-vaapi
mise run transcode:matrix -- --mode device --backend amd-vaapi --require-backend
mise run transcode:matrix -- --mode bench --case hdr-40 --repeats 2
mise run transcode:matrix -- --mode bench --case hdr-40 --backend intel-vaapi --require-backend
```

The driver uses two compressed seed families. Small AVC/AAC produces the MP4, FLV and multitrack variants. A textured 4K24 HEVC Main10 PQ image with a sparse GOP produces the HDR10/E-AC-3 case. The shipped probe checks each selected fixture before catalogue ingestion. The synthetic AAC and converted AC-3/E-AC-3 signals identify the selected track. The driver starts the real server, signs in, negotiates PlaybackInfo, retrieves ranges or HLS media and decodes it. For copy paths it compares source and output coded slices and audio packet hashes after removing framing differences.

The bench deliberately requests ahead of real time, starting at the same media position each repeat. Its throughput is delivered media seconds per wall second for the consecutive request window. Startup includes negotiation, playlist and initialization. The report keeps setup, startup, consecutive fragments, forward/backward seeks and decoding assertions distinct. It records each TTFB and body time, produced media duration, job timestamps and modes, full-fragment transition, FFmpeg wall/CPU/RSS where available, and peak sampled scratch. Compare like-for-like fixtures, images, device, CPU limit, output and window. This is a loopback request and encoder benchmark. Real player buffering and public delivery have separate replays.

Defaults are four container CPUs, 3 GiB container memory with no extra swap, a 384 MiB disk scratch guard, and inclusive deadlines of four minutes for quick, fifteen for device and ten for bench. A workspace lock admits one suite at a time. The disk guard samples logical bytes in one private run under `target/transcode-matrix`. A per-file limit and bounded HTTP reads limit production between samples. Each family has one disposable run container and is removed before the next family. Signal cleanup removes the owned container and scratch. A later run can recover a crash leftover only when it can take its ownership lock and verify the container's matching label. JSON goes to stdout. Save receipts under private persistent storage.

`pass` requires real bytes and matching output. A correctness failure exits 1, a missing required backend or local image exits 2, and an exceeded budget exits 3. An optional unavailable GPU reports `unavailable` without a pass. A present device that fails the requested HLS graph fails the run. Use `--require-native-tonemap` to require native PQ mapping on a configured VA-API backend. `--space-mib 1` exercises preflight budget rejection and `--time-limit 1` exercises in-run cancellation.

## Client profiles

The versioned [profile excerpts](../qa/server/transcode_profiles.json) carry the fields used by these HTTP video routes. They omit identities, headers, URLs, subtitle profiles and audio-only offers. Stock Web is 12.4 throughout. `chromium-web` is the SDR Chromium capture from the AV1-output replay. `firefox-web-aac` projects Firefox 160's measured SDR HLS offer onto the AAC route. `media3-phone` and `media3-phone-ts` are Media3 1.11.1 Android 37 emulator captures from the current and original TS-only APKs. `media3-tv` is the HDR-capable Google TV Streamer capture. The width and Opus profiles are injected controls. An HTTP replay of these profiles verifies server behavior under those constraints. The existing client replays establish actual player behavior.

In the table, **A/V** gives video first and audio second. HLS fMP4 includes initialization. The default encode backend is software unless a device is named. AAC means AAC-LC and AVC means H.264 High where the server encodes it.

## Direct, copy and selected audio

| ID | Source | Profile or cap | Required pipeline | Transport and A/V | Check | Status |
| --- | --- | --- | --- | --- | --- | --- |
| avc-range | 640×360 AVC/AAC MP4 | chromium-web, 8 Mbps | byte-range server | MP4 ranges, original/original | Two offsets match source, no encoder | Starter |
| avc-copy-fmp4 | AVC/AAC in FLV | firefox-web-aac, 8 Mbps | MP4 muxer | HLS fMP4, copy/copy | Slice and AAC hashes, independent starts and join | Starter |
| avc-copy-ts | Same FLV | media3-phone-ts, Direct Play explicitly disabled | MPEG-TS muxer | HLS TS, copy/copy | Independent TS decode, normalize ADTS before AAC hash comparison | Starter |
| avc-audio-select | AVC, AAC default and alternate AC-3 5.1 in MKV | firefox-web-aac, explicit alternate index, 8 Mbps | AC-3 decoder, AAC encoder | HLS fMP4, copy/stereo AAC | Selected tone, coded video unchanged, continuity | Starter |
| audio-dts | AVC/DTS core and alternate AAC | stock Web, DTS selected then AAC | DTS decoder, AAC encoder | HLS fMP4, copy/stereo AAC / original for eligible AAC selection | Audible track marker, cut clock, cancellation | [Replay](../qa/server/audio_conversion.py) |
| audio-dtshd | AVC/DTS-HD MA 5.1 and stereo AAC control | Firefox with DTS disabled | DTS-HD MA decode, AAC encoder | HLS fMP4, copy/stereo AAC | Verify MA extension decoding and which input actually contributed | Planned |
| audio-eac3 | AVC/E-AC-3 5.1 channel signals | SDR Chromium stereo profile / constrained six-channel control | E-AC-3 decoder, AAC-LC | HLS fMP4, copy/AAC stereo or 5.1 | Center, surround, LFE and peak level / control for native E-AC-3 | [Replay](../qa/server/eac3_downmix.py) |
| audio-truehd | AVC/TrueHD 7.1 in 1 ms MKV | SDR Chromium stereo profile | TrueHD decoder, AAC encoder | HLS fMP4, copy/stereo AAC | Selected-channel contribution and remaining eight-sample offset at join | [Replay and clock evidence](media-server.md#truehd-71-downmix-replay) |
| audio-silent | Supported picture with no audio | Injected H.264/fMP4 profile | AVC encoder or copy, video-only mux | fMP4, copy or AVC/no audio | No invented audio track, timeline durations and seeks | Planned |
| audio-surround | H.264/5.1 WavPack in MKV | Native six-channel profile / stereo control | WavPack decode and AAC layout support | HLS, copy/6ch AAC or stereo | Stereo versus supported AAC surround budget and channel labels | [Six-channel evidence](media-server.md#hls-playback) |
| webm-opus | VP9 Profile 0/Opus WebM | Stock Chromium Auto and 1.5 Mbps | VP9 decode when encoding, Opus fMP4 mux | Original at Auto / HLS fMP4 AVC/copy at low rate | Coded Opus, pre-skip and adjacent fragment clock | [Replay](../qa/server/av1_transcode.py) |
| hevc-audio-ts | HEVC Main SDR, incompatible WavPack, compatible AAC alternate | media3-phone and media3-phone-ts / cap and copy controls | HEVC TS/fMP4 mux, AAC encoder | HLS TS or fMP4, copy/AAC / eligible alternate original | Exact selected audio and HEVC slice equality | [Replay](../qa/server/hls_ts.py) |
| hdr-copy-tv | UHD HEVC Main10 PQ, WavPack and AAC alternative | media3-tv, source fits cap | HEVC Main10 remux, AAC encode | HLS TS, copy/AAC / compatible alternate original | Static HDR metadata, coded slices and device output evidence | [Replay](media-server.md#native-android-4k-hdr10-replay) |

## Video, color and encoder decisions

| ID | Source | Profile or cap | Required pipeline | Transport and A/V | Check | Status |
| --- | --- | --- | --- | --- | --- | --- |
| avc-resize | 640×360 AVC/AAC MP4 | avc-width-control, width 320 | AVC decode and encode | HLS fMP4, 320×180 AVC/copy | Original AAC hashes and resized keyframe/clock | Starter |
| avc-profile-size | Non-16:9 AVC and smaller control | Stock Web quality, injected width-only, height-only and URL caps | AVC scale and encode | fMP4 AVC/copy when effective cap binds / original otherwise | Aspect, even dimensions, no upscaling / pinned ignores the tested height-only profile condition | [Replay](../qa/server/scaling.py) |
| mpeg4-video | MPEG-4 Part 2/AAC | SDR stock Web H.264 profile | MPEG-4 decode, AVC encode | HLS AVC/copy | Picture decode, selected AAC hashes, seeks | [Replay](../qa/server/video_transcode.py) |
| hevc-sdr-both | HEVC SDR/AC-3 1080p | Stock Chromium SDR, ordinary cap | HEVC/AC-3 decode, AVC/AAC encode | HLS AVC/AAC | Two independent encoded streams and flash/tone sync | [Replay](../qa/server/dual_transcode.py) |
| main10-sdr-exact | UHD HEVC Main10 BT.709 | Stock Chromium 8 Mbps plus width/level/cadence controls | Main10 decode and scale | HLS 1080p 8-bit AVC/copy | All range/color tags, pixel patches and copied audio | [Replay](../qa/server/main10.py) |
| main10-sdr-missing | Main10 SDR with no color signaling / coded BT.709 control | media3-phone and SDR Firefox | Catalogue probe and AVC/AAC | HLS AVC/AAC | Unknown stays unknown / recover only coded fields and compare decoded control | [Replay](../qa/server/coded_color.py) and [cold startup](../qa/server/hdr10_startup.py) |
| avc-sdr-partial | AVC MKV with BT.709 matrix and missing transfer/primaries / fully tagged MP4 control | Injected resize, with VA-API configured | Software path for partial tags | HLS AVC/copy | Shipped probe confirms each field, no hardware tag loss, decoded patches | Planned |
| hdr-8 | Sparse-GOP UHD Main10 PQ/E-AC-3 | firefox-web-aac, 8 Mbps | PQ tone mapper, AVC/AAC | HLS fMP4, 1080p SDR AVC/stereo AAC | 7.024 Mbps video ceiling, 7.28 Mbps session stats, 8 Mbps playlist, BT.709 decode and bounded seek with no packet scan | Starter |
| hdr-40 | Same HDR source | firefox-web-aac, 40 Mbps | PQ mapper and UHD AVC encoder | HLS fMP4, UHD SDR AVC/stereo AAC | Startup short-to-regular transition, actual worker and delivery rates | Starter, opt-in bench/device |
| hdr-pixels | UHD PQ known mastering/light metadata and patches | Stock Chromium SDR at ordinary 8 Mbps | BT.2390 or tested native mapper | HLS SDR AVC/copy | Decoded patch levels, range and sound timing | [Replay](../qa/server/hdr10.py) |
| hdr-pq-hlg | UHD HEVC HLG and PQ control | Stock Web SDR | HLG-compatible CPU mapper, device stages when available | HLS SDR AVC/copy | Correct transfer separation and patches, HDR Direct Play control | [Replay](../qa/server/hdr10.py) |
| hdr-preserve-encode | UHD Main10 PQ source video exceeds budget | HDR-capable TV profile and runtime HEVC encode support | libx265 or Main10 VA-API, static SEI support | HLS HDR HEVC/AAC or copy as negotiated | Actual encode under cap, mastering/CLL, reported HDR layer and timing | [Replay](media-server.md#hls-playback) and [UHD controls](../qa/server/uhd_avc.py) |
| dovi81 | Profile 8.1 RPU with matched HDR10 base | Stock Web SDR quality | RPU-aware or measured PQ base path | HLS SDR AVC/copy | Compare same base with/without RPU and static patches | [Replay](../qa/server/hdr10.py) |
| dovi5 | Genuine Profile 5 with RPU and IPT base | Stock Web SDR / HDR-capable Direct Play profile | RPU-aware mapper / rejection when absent | HLS SDR AVC/AAC or eligible original | Compare RPU-aware color with the HDR10 interpretation control | [Replay](../qa/server/dovi5.py) |
| av1-to-avc | 8-bit AV1/AAC MKV | Chromium Auto and 1.5 Mbps | AV1 decode and AVC encode | Original or HLS AVC/copy | Motion marker/color and AAC equality | [Replay](../qa/server/av1_transcode.py) |
| av1-pq | 10-bit AV1 PQ/AAC | Chromium Auto and SDR quality cap | AV1 decode and PQ mapper | Original or HLS SDR AVC/copy | Compare decoded chart to HEVC PQ control | [Replay](../qa/server/av1_hdr10.py) |
| vp9-pq | VP9 Profile 2 PQ/Opus WebM | Chromium Auto and SDR quality cap | VP9 profile-2 decode and PQ mapper | Original or HLS SDR AVC/Opus copy | Saturation patches, Opus pre-skip and joins | [Replay](../qa/server/vp9_hdr10.py) |
| av1-output | Constrained AV1 or SDR HEVC source | chromium-web AV1-first HLS, opt-in on/off | AV1 decode when applicable and tested AV1 VA-API encoder | HLS fMP4 AV1/AAC where opted in / normal H.264 fallback | Actual codecs and stages, bitrate and normal Direct Play | [Replay](media-server.md#opt-in-av1-hls-output) |

## Timelines, subtitles and failures

| ID | Source or state | Profile or request | Required or missing capability | Transport and A/V outcome | Check | Status |
| --- | --- | --- | --- | --- | --- | --- |
| cadence-high | 1080p59.94 and 4K50/59.94 Main10 SDR | Stock quality and separately injected 25/30 fps caps | Decode, scale, optional CPU FPS filter | HLS AVC/copy | Decoded markers retain order and expected frame cadence/drop ratio across cuts | [1080p](../qa/server/high_framerate.py), [4K](../qa/server/uhd_cadence.py) |
| cadence-vfr | AVC with changing frame intervals, B-frames and audio pulse | Injected width/fps limits and copy control | Preserve PTS or resample in FFmpeg | HLS copy/copy or AVC/copy | Independent starts and accumulated clock error after irregular joins | Planned |
| ts-field-mpeg2 | MPEG-2 1080i TS, nonzero origin and field markers | Stock Web SDR | MPEG-2 decode and deinterlace | HLS progressive AVC/copy | Actual field order, no combing, 29.97 cadence and relative audio clock | [Replay](../qa/server/deinterlace.py) |
| ts-field-avc | Interlaced AVC TS/AC-3 5.1 | Stock Web Auto and ordinary quality conversion | AVC decode, deinterlace, AAC conversion | HLS AVC copy or progressive AVC/AAC | Motion and field order, join and short AC-3 dip | [Replay](../qa/server/broadcast_avc.py) |
| ts-reset | Completed TS with clock reset and same program | Standard H.264 HLS | Packet index with clock spans | HLS copy/AAC or compatible copy | Real seeks on both sides and persisted index reuse | [Replay](../qa/server/growing_ts.py) |
| sparse-cold | 18-second Main10 SDR GOP with configured acceleration | Firefox AAC HLS, ordinary cap | Fixed timeline, zero packet scans | HLS AVC/AAC | Master and main statuses, init reuse, initial/seek clocks / device presence cannot force old scan | [Replay](../qa/server/hdr10_startup.py) with `--untagged --long-gop --vaapi-device` |
| hls-retry | Interrupted, failed or overlapping fragment/index request | Authorized independent sessions, duplicate GET, Stop and retry | Single-flight worker and owned scratch | Normal HLS after retry | Count duplicate jobs, scoped cancel, retry restores media and cleanup | [Replay](../qa/server/remux.py) |
| hls-lookahead | UHD HDR resumed near end of short fragment | 40 Mbps hardware replay and seek before pending work completes | Native tone map and one spare slot | HLS UHD AVC/AAC | Verify ahead job started, old one cancelled after seek, first short-to-long boundary and real progress | Bench measures transition / [player correlation](../qa/server/radeon_sustain.py) / held lookahead cancellation planned here |
| index-version | Same path replacement, two sessions and restart | Valid user and unchanged then changed file version | Persistent packet index and source identity | HLS copy/AAC or copy/copy | Probe count, changed timings, retry after failed scan, no stale results | [Replay](../qa/server/index_cache.py) |
| offer-auth | Another user/device, expired/stopped session and restricted root | Cross-account HLS and original ranges | Auth and catalogue checks | Deny disallowed requests | No leaked bytes or new worker / test HEAD separately from GET | [Library access](../qa/server/library_access.py), [offer/cancel](../qa/server/remux.py) |
| growing-ts | Appended on-disk TS finalized during replay | Stock Web HLS | Rolling worker and finalized catalogue index | Live HLS then VOD, copy/copy or AVC/copy | Play appended media and seek finalized clock | [Replay](../qa/server/growing_ts.py) |
| live-feed | Shared TCP MPEG-TS and interrupted producer | Staggered authenticated viewers and reconnect | Live feed owner and rolling workers | HLS per viewer, copy/copy or supported AVC encode | Producer connection count, viewers, reconnect and last-viewer cleanup | [Replay](../qa/server/live_tcp.py) |
| subtitle-srt | External SRT plus AVC/AAC or WAVPack audio | HLS-capable Chromium, SRT selected then Off | External text delivery, audio encoder when needed | Original or HLS copy/AAC plus track | Cue after seek, Off clears overlay without video encode | [Replay](../qa/server/movie_srt.py) and [HLS evidence](media-server.md#external-srt-flags-and-initial-selection) |
| subtitle-pgs | Embedded forced bitmap track, cue spans seek | Stock Web forced or manually selected / Off | PGS decoder/overlay | HLS AVC/copy / compatible original or cheap HLS when Off | Confirm bitmap pixels and clearing, resource cleanup | [Replay](../qa/server/pgs.py) |
| subtitle-ass | Embedded styled ASS and attached font | Stock Web Auto and All Complex Formats, then Off | libass for burn-in or extracted font for external | Original plus ASS / HLS AVC/copy for burn-in | Compare rendered font/style placement through seek and clear | [Replay](../qa/server/styled_ass.py) |
| reject-ts-opus | AVC/AAC FLV | opus-ts-control with Opus as only audio choice | Unsupported TS audio output | NoCompatibleStream, no worker | Expected wire result and zero encode jobs | Reject, starter |
| reject-disabled | HDR HEVC/E-AC-3 | firefox-web-aac, transcoding disabled | Encode required and forbidden | NoCompatibleStream, no worker | Distinguish refusal from HTTP/worker failure | Reject, starter |
| reject-incompatible | High cadence or out-of-budget picture / no supported output codec/level | Injected invalid audio channels or video level / 0.5 Mbps constraint | Capability or minimum budget missing | NoCompatibleStream under the tested profiles | Rejected before work / keep accepted in-range control | Reject, [replay](../qa/server/video_transcode.py) and [level replay](../qa/server/high_framerate.py) |
| reject-height | Progressive AVC with an odd explicit effective height | HTTP MaxHeight below source | Encoder alignment unsupported in the tested request | Offer followed by failure under pinned-compatible request shape | Compare profile condition with explicit parameter and measure actual behavior | Reject, [replay](../qa/server/scaling.py) |
| reject-mapper | PQ or Profile 5 source, required SDR transcode | SDR Web-derived profile | No `tonemapx` or required `apply_dovi` | NoCompatibleStream / compatible original still works | Offer, no worker and original range | Reject, [PQ replay](../qa/server/hdr10.py) and [Profile 5 replay](../qa/server/dovi5.py) |

## Backend and client execution

| Lane | Fixture/profile | Stage requirement | Expected output and evidence | Status |
| --- | --- | --- | --- | --- |
| Software | Starter cases, packaged Jellyfin FFmpeg | Required software decoder, filter and encoder | Actual HLS/byte decode and FFmpeg mappings, cold setup and warm request timing | Starter |
| Intel VA-API | hdr-8 or hdr-40, SDR HLS | Intel render node, HEVC Main10 decode, device scale, native or CPU mapping as observed, device AVC encode | 8-bit BT.709 AVC/AAC / assert output and stage markers. Require native mapping explicitly when relevant | Starter device-gated |
| AMD VA-API | Same HDR cases, SDR HLS | AMD render node, HEVC Main10 decode, device scale and AVC encode / CPU mapper allowed | Same output with measured hybrid or native stages / real player continuity separately | Starter device-gated and [Radeon player replay](../qa/server/radeon_sustain.py) |
| Intel QSV | Same source on an older Intel iGPU and later media engine | Distinct oneVPL/QSV server graph | Record actual device generation, required native stages and output quality/performance | Planned |
| NVIDIA | Same HDR case plus SDR AVC/HEVC | NVDEC, applicable device scale/map and NVENC | Real opposed CPU/hardware output with checked timing and color | Planned |
| Other backends | Same benchmark and one format-specific case | Actual supported Apple VideoToolbox, Rockchip or other backend | Stage-qualified decode/scale/map/encode and decoded output | Planned |
| Native Media3 | Tenfold and UHD HDR fixtures / phone and TV profiles | APK decoder, actual HLS delivery or original HDR | Media3 timestamps and decoder formats / TV output report where measured | [Android replays](media-server.md#native-android-media3-transcode-replay) |
| Stock Web / public delivery | 1080p and 4K control with matched settings | Real Chromium or Firefox, isolated browser and optional scoped proxy | Actual picture/audio and buffer, headers vs body and network failures / report public, local and encoder times separately | [Existing Web replays](media-server.md#verification) / scripted non-loopback benchmark planned |
