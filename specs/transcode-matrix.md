# Transcoding coverage and benchmarks

This matrix tracks replay coverage for the Rust server. Pairings are selected by media decision and failure mode. **Starter** rows run through real loopback HTTP against the packaged server and its FFmpeg. **Extended** rows run through the same server with additional fixtures. **Offer only** rows check PlaybackInfo over HTTP and assert that negotiation did not start a worker or packet scan. **Replay** rows have a separate check linked in the table. **Planned** rows describe a test to add. **Reject** rows describe expected rejection and identify an executable check where one exists.

## Run the matrix

Use Python 3.11 or newer, Docker and an already built Linux image. The default is the local `ghcr.io/foxfirecodes/jellyfin-rs:latest`. Run `mise run docker:build` to test the current checkout or use `--image` to select an existing local image. Report its build time separately from fixture setup and playback.

```sh
mise run transcode:matrix -- --list
mise run transcode:matrix -- --mode quick
mise run transcode:matrix -- --mode offers
mise run transcode:matrix -- --mode extended
mise run transcode:matrix -- --mode extended --case eac3-mix-surround
mise run transcode:matrix -- --case hdr-8
mise run transcode:matrix -- --mode device --backend intel-vaapi
mise run transcode:matrix -- --mode device --backend amd-vaapi --require-backend
mise run transcode:matrix -- --mode device --backend amd-vaapi --require-backend --case sparse-cold
mise run transcode:matrix -- --mode bench --case hdr-40 --repeats 2
mise run transcode:matrix -- --mode bench --case hdr-40 --backend intel-vaapi --require-backend
```

The driver prepares and reclaims two fixture groups separately. The small SDR group reuses an AVC/AAC seed for MP4, FLV, Matroska and WebM inputs, with short additional encodes for the HEVC, VP9 and channel-signal variants. In the HDR group a single textured 4K24 HEVC Main10 PQ GOP is looped into a seekable HDR10/E-AC-3 fixture. The shipped probe checks each selected fixture before catalogue ingestion. The synthetic AAC and converted AC-3/E-AC-3 signals identify the selected track. The driver starts the real server, signs in, negotiates PlaybackInfo, retrieves ranges or HLS media and decodes it. For copy paths it compares source and output coded slices and audio packet hashes after removing framing differences.

The bench deliberately requests ahead of real time, starting at the same media position each repeat. Its throughput is delivered media seconds per wall second for the consecutive request window. Startup includes negotiation, playlist and initialization. The report keeps setup, startup, consecutive fragments, forward/backward seeks and decoding assertions distinct. It records each TTFB and body time, produced media duration, job timestamps and modes, full-fragment transition, FFmpeg wall/CPU/RSS where available, and peak sampled scratch. Compare like-for-like fixtures, images, device, CPU limit, output and window. This is a loopback request and encoder benchmark. Real player buffering and public delivery have separate replays.

Defaults are four container CPUs, 3 GiB container memory with no extra swap and a 384 MiB disk scratch guard. Inclusive deadlines are four minutes for quick, three for offers, six for extended, fifteen for device and ten for bench. Extended includes the offer and decoded rows and accepts up to a ten-minute override. Use `--case` to run one ID. Extended and offers default to software. Device checks can select `hdr-8`, `hdr-40`, `sparse-cold` or `avc-sdr-partial`. A workspace lock admits one suite at a time. The disk guard samples logical bytes in one private run under `target/transcode-matrix`. A per-file limit and bounded HTTP reads limit production between samples. Each family has one disposable run container and is removed before the next family. Signal cleanup removes the owned container and scratch. A later run can recover a crash leftover only when it can take its ownership lock and verify the container's matching label. JSON goes to stdout. Save receipts under private persistent storage.

A delivered row passes after source-byte checks or media decode and validation. Offer and refusal rows carry their own evidence label in JSON. A correctness failure exits 1, a missing required backend or local image exits 2, and an exceeded budget exits 3. An optional unavailable GPU reports `unavailable` without a pass. A present device that fails the requested HLS graph fails the run. Use `--require-native-tonemap` to require native PQ mapping on a configured VA-API backend. `--space-mib 1` exercises preflight budget rejection and `--time-limit 1` exercises in-run cancellation.

## Client profiles

The versioned [profile excerpts](../qa/server/transcode_profiles.json) carry the fields used by these HTTP video routes. Captured excerpts omit identities, headers, URLs, subtitle profiles and audio-only offers. Stock Web is 12.4 throughout. `chromium-web` is the SDR Chromium capture from the AV1-output replay. `firefox-web-aac` projects Firefox 160's measured SDR HLS offer onto the AAC route. `media3-phone` and `media3-phone-ts` are Media3 1.11.1 Android 37 emulator captures from the current and original TS-only APKs. `media3-tv` is the HDR-capable Google TV Streamer capture. The width, audio-channel, VTT and fMP4-priority profiles are injected controls. An HTTP replay of these profiles verifies server behavior under those constraints. The existing client replays establish actual player behavior.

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
| audio-silent | AVC-only FLV | firefox-web-aac | Video-only fMP4 mux | HLS fMP4, copy/silent | Source slice equality, no audio stream, join and seek | Extended |
| aac-reencode | AVC and compatible AAC in FLV | firefox-web-aac, audio copy disabled | AAC encoder | HLS fMP4, copy/AAC | Selected tone, video slices and actual AAC encoder invocation | Extended |
| eac3-mix-stereo / eac3-mix-surround | AVC flash plus six independent E-AC-3 5.1(side) signals | firefox-web-aac / injected aac-51-control | E-AC-3 decoder, FFmpeg downmix or AAC channel layout conversion | HLS fMP4, copy/stereo or 5.1 AAC | Per-channel tone placement including center and LFE, flash sync, copied video, packet joins | Extended |
| audio-surround | H.264/5.1 WavPack in MKV | Native six-channel profile / stereo control | WavPack decode and AAC layout support | HLS, copy/6ch AAC or stereo | Stereo versus supported AAC surround budget and channel labels | [Six-channel evidence](media-server.md#hls-playback) |
| webm-opus-direct / webm-opus-cap | VP9 Profile 0/Opus WebM | chromium-web, 8 / 1.5 Mbps | VP9 decode when encoding, Opus fMP4 mux | Original / HLS fMP4 AVC/copy | Original ranges or decoded AVC and exact Opus packet hashes, seek and join clock | Extended / [player replay](../qa/server/av1_transcode.py) |
| hevc-audio-ts / hevc-alt-range | HEVC Main SDR and selected WavPack or AAC alternate in MKV | media3-phone, 8 Mbps | HEVC TS mux, WavPack decoder and AAC encoder | HLS TS, copy/AAC or original ranges | Selected tone and HEVC slice equality, original bytes for compatible alternate | Extended / [TS and fMP4 replay](../qa/server/hls_ts.py) |
| hdr-copy-tv | UHD HEVC Main10 PQ and E-AC-3 in MKV | media3-tv, 60 Mbps, Direct Play disabled in HTTP | HEVC Main10 TS remux, AAC encode | HLS TS, copy/AAC | Static HDR metadata, coded slices, decoded 10-bit picture and seeks | Extended / [TV replay with WavPack](media-server.md#native-android-4k-hdr10-replay) |

## Video, color and encoder decisions

| ID | Source | Profile or cap | Required pipeline | Transport and A/V | Check | Status |
| --- | --- | --- | --- | --- | --- | --- |
| avc-resize | 640×360 AVC/AAC MP4 | avc-width-control, width 320 | AVC decode and encode | HLS fMP4, 320×180 AVC/copy | Original AAC hashes and resized keyframe/clock | Starter |
| scope-resize / scope-no-upscale | 640×272 HEVC/AAC selected alternate | Injected AVC profiles, 320 / 1920 width limits | AVC encode and aspect-preserving scale | HLS fMP4, 320×136 or original 640×272 AVC/copy | Decoded dimensions, BT.709 and alternate AAC hashes | Extended |
| avc-profile-size | Non-16:9 AVC and smaller control | Stock Web quality, injected width-only, height-only and URL caps | AVC scale and encode | fMP4 AVC/copy when effective cap binds / original otherwise | Aspect, even dimensions, no upscaling / pinned ignores the tested height-only profile condition | [Replay](../qa/server/scaling.py) |
| web-adaptive-avc | 1080p24 AVC/AAC MP4 above the Web quality cap, or HEVC/AAC MP4 in SyncPlay | Stock Chromium Web at 8 Mbps with delayed high encode, or Auto in a two-viewer group with shaped delivery | AVC scale/encode, AAC copy, fMP4 VOD worker | Two HLS renditions, lower encode on request | Healthy seek stays at 1080p, impairment renders 480p, matching timestamps and audio packets, same offer and Stop cleanup, aligned group positions | [Replay](../qa/server/adaptive_quality.py) |
| mpeg4-video | MPEG-4 Part 2/AAC | SDR stock Web H.264 profile | MPEG-4 decode, AVC encode | HLS AVC/copy | Picture decode, selected AAC hashes, seeks | [Replay](../qa/server/video_transcode.py) |
| hevc-sdr-both | HEVC SDR/AC-3 1080p | Stock Chromium SDR, ordinary cap | HEVC/AC-3 decode, AVC/AAC encode | HLS AVC/AAC | Two independent encoded streams and flash/tone sync | [Replay](../qa/server/dual_transcode.py) |
| main10-sdr-exact | UHD HEVC Main10 BT.709 | Stock Chromium 8 Mbps plus width/level/cadence controls | Main10 decode and scale | HLS 1080p 8-bit AVC/copy | All range/color tags, pixel patches and copied audio | [Replay](../qa/server/main10.py) |
| main10-sdr-missing | Main10 SDR with no color signaling / coded BT.709 control | media3-phone and SDR Firefox | Catalogue probe and AVC/AAC | HLS AVC/AAC | Unknown stays unknown / recover only coded fields and compare decoded control | [Replay](../qa/server/coded_color.py) and [cold startup](../qa/server/hdr10_startup.py) |
| avc-sdr-partial | AVC MKV with BT.709 matrix and missing transfer/primaries / fully tagged MP4 control | Injected resize, with VA-API configured | Software path for partial tags | HLS AVC/copy | Shipped probe confirms each field, decoded luma samples, retains the matrix and omitted fields | Extended |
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
| sparse-cold | 16-second HEVC Main10 SDR GOP without colorimetry | firefox-web-aac, 8 Mbps, software or VA-API | Fixed timeline, HEVC decode, AVC/AAC encode | HLS fMP4, AVC/AAC | No packet scan, repeat reuse, bounded seek windows and decode with colorimetry still unspecified | Extended / [Firefox replay](../qa/server/hdr10_startup.py) |
| resume-single-flight | Sparse PQ/E-AC-3 with resume at 17 s | firefox-web-aac, 8 Mbps | Fixed timeline, bounded worker and cancellation | HLS fMP4, SDR AVC/AAC | Held concurrent GETs share one job and bytes; held subsequent job cancelled by Stop; fresh session decodes | Extended |
| hls-retry | Interrupted, failed or overlapping fragment/index request | Authorized independent sessions, duplicate GET, Stop and retry | Single-flight worker and owned scratch | Normal HLS after retry | Count duplicate jobs, scoped cancel, retry restores media and cleanup | [Replay](../qa/server/remux.py) |
| hls-lookahead | UHD HDR resumed near end of short fragment | 40 Mbps hardware replay and seek before pending work completes | Native tone map and one spare slot | HLS UHD AVC/AAC | Verify ahead job started, old one cancelled after seek, first short-to-long boundary and real progress | Bench measures transition / [player correlation](../qa/server/radeon_sustain.py) / held lookahead cancellation planned here |
| index-version | Same path replacement, two sessions and restart | Valid user and unchanged then changed file version | Persistent packet index and source identity | HLS copy/AAC or copy/copy | Probe count, changed timings, retry after failed scan, no stale results | [Replay](../qa/server/index_cache.py) |
| offer-auth | Another user/device, expired/stopped session and restricted root | Cross-account HLS and original ranges | Auth and catalogue checks | Deny disallowed requests | No leaked bytes or new worker / test HEAD separately from GET | [Library access](../qa/server/library_access.py), [offer/cancel](../qa/server/remux.py) |
| growing-ts | Appended on-disk TS finalized during replay | Stock Web HLS | Rolling worker and finalized catalogue index | Live HLS then VOD, copy/copy or AVC/copy | Play appended media and seek finalized clock | [Replay](../qa/server/growing_ts.py) |
| live-feed | Shared TCP MPEG-TS and interrupted producer | Staggered authenticated viewers and reconnect | Live feed owner and rolling workers | HLS per viewer, copy/copy or supported AVC encode | Producer connection count, viewers, reconnect and last-viewer cleanup | [Replay](../qa/server/live_tcp.py) |
| subtitle-srt | External SRT plus AVC and selected AC-3 | Injected VTT profile, explicit SRT selection | VTT delivery and AAC encode | HLS fMP4 copy/AAC plus external VTT | Both cue texts/times, media decoded at the long cue, coded video unchanged | Extended / [real caption rendering](../qa/server/movie_srt.py) and [HLS evidence](media-server.md#external-srt-flags-and-initial-selection) |
| subtitle-pgs | Embedded forced bitmap track, cue spans seek | Stock Web forced or manually selected / Off | PGS decoder/overlay | HLS AVC/copy / compatible original or cheap HLS when Off | Confirm bitmap pixels and clearing, resource cleanup | [Replay](../qa/server/pgs.py) |
| subtitle-ass | Embedded styled ASS and attached font | Stock Web Auto and All Complex Formats, then Off | libass for burn-in or extracted font for external | Original plus ASS / HLS AVC/copy for burn-in | Compare rendered font/style placement through seek and clear | [Replay](../qa/server/styled_ass.py) |
| reject-ts-opus | AVC/AAC FLV | opus-ts-control with Opus as only audio choice | Unsupported TS audio output | NoCompatibleStream, no worker | Expected wire result and zero encode jobs | Reject, starter |
| reject-disabled | HDR HEVC/E-AC-3 | firefox-web-aac, transcoding disabled | Encode required and forbidden | NoCompatibleStream, no worker | Distinguish refusal from HTTP/worker failure | Reject, starter |
| reject-incompatible | High cadence or out-of-budget picture / no supported output codec/level | Injected invalid audio channels or video level / 0.5 Mbps constraint | Capability or minimum budget missing | NoCompatibleStream under the tested profiles | Rejected before work / keep accepted in-range control | Reject, [replay](../qa/server/video_transcode.py) and [level replay](../qa/server/high_framerate.py) |
| reject-height | Progressive AVC with an odd explicit effective height | HTTP MaxHeight below source | Encoder alignment unsupported in the tested request | Offer followed by failure under pinned-compatible request shape | Compare profile condition with explicit parameter and measure actual behavior | Reject, [replay](../qa/server/scaling.py) |
| reject-mapper | PQ or Profile 5 source, required SDR transcode | SDR Web-derived profile | No `tonemapx` or required `apply_dovi` | NoCompatibleStream / compatible original still works | Offer, no worker and original range | Reject, [PQ replay](../qa/server/hdr10.py) and [Profile 5 replay](../qa/server/dovi5.py) |

## Offer-only HTTP cases

The expected transports and copy decisions below are defined per case. Stream bitrate boundaries use the packaged probe's reported source values.

| IDs | Inputs and test controls | Expected decision |
| --- | --- | --- |
| offer-avc-at-cap / offer-avc-below-cap | AVC/AAC MP4 and Chromium profile, exact measured format bitrate / 1 bit/s below | Original at equality / fMP4 AVC encode and AAC copy below |
| offer-hevc-ts-priority / offer-hevc-fmp4-priority | HEVC MKV with selected WavPack and native phone capabilities; reverse only HLS profile order for fMP4 | First eligible TS or fMP4, HEVC copy and AAC encode |
| offer-hevc-aac-alternate / offer-hevc-copy-disabled | Same MKV; compatible AAC selected / WavPack selected and video copy disabled | Original with AAC / TS AVC and AAC encode |
| offer-aac-copy-disabled | AVC/AAC FLV and AAC-capable Firefox HLS, audio copy disabled | fMP4 video copy and AAC encode |
| offer-surround-headroom / offer-surround-fallback | Six-channel E-AC-3 and six-channel AAC profile, 8 / 1.5 Mbps | fMP4 copy/5.1 AAC at 8 Mbps, AVC encode/stereo AAC under tight cap |
| offer-no-transcode / offer-zero-channels | Selected AC-3 with no compatible original; transcode forbidden / AAC profile limits output to zero channels | NoCompatibleStream, no worker |
| offer-video-too-low | UHD PQ source, Firefox AVC/AAC and 600 kbps cap | NoCompatibleStream, no worker |
| offer-hdr-original | UHD PQ/E-AC-3 MKV and HDR-capable media3-tv profile, 60 Mbps | Original HDR video and E-AC-3 |
| offer-srt-off | AVC/AC-3 with external SRT present and explicit Off | fMP4 video copy and AAC encode, no selected subtitle |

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
