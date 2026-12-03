# Distributed video transcoding

*Proposal with a two-host feasibility benchmark.*

Let a Jellyfin Rust server send bounded video transcode jobs to a GPU worker on the LAN. The worker reads the compressed source, produces the requested HLS fragment and returns it to the server. Start with opt-in offload for seekable UHD HEVC Main10 HDR10 VOD that needs H.264 SDR and AAC in fragmented MP4. Direct Play, remux, audio-only conversion and other profiles follow the existing [media-server playback behavior](media-server.md#hls-playback).

## Worker pools and routing

An operator configures each node’s endpoint, maximum number of active jobs and the set of transcode plans it accepts. A node must also report working support for the required decode, scale, tone mapping and encode stages. Match on the negotiated plan, including source dimensions and the actual HDR-to-SDR conversion. A UHD HDR title can still Direct Play or need only an audio conversion.

For example, an Intel VA-API server can handle ordinary jobs locally while an RTX node admits up to four active jobs whose inputs are UHD and whose outputs require HDR-to-SDR conversion. Prefer local execution when both nodes can meet the fragment deadline and local startup is faster. Prefer the RTX when the local pool is busy or the local plan needs CPU tone mapping and the RTX can do it on the GPU. Four is an example operator limit. Sustainable concurrency depends on the job mix and the source link.

Bind each rendition to a backend before publishing its timeline and initialization bytes. Acquire a node slot for each distinct active fragment job, including initialization work and lookahead. Duplicate requests for the same fragment join the existing job. Lookahead keeps capacity available for foreground requests. A rendition retains its backend between requests while its idle periods consume zero job slots. Enforce the active-job limit at the worker so overlapping requests and retries respect it. The existing fragment execution boundary in [`Remux::start_fragment`](../server/src/remux.rs) is the integration point for local and remote jobs.

## Playback contract

Jellyfin Rust owns authentication, source-version checks, PlaybackInfo, the HLS timeline and all viewer-facing delivery. The worker receives an authorized, bounded job with the source version, selected tracks, time window and output parameters. It selects its FFmpeg pipeline from that job. The server grants the worker a seekable HTTP range source scoped to the job’s file and lifetime. This gives FFmpeg access to the container index and the preceding keyframe for deep seeks without staging a whole movie. The worker returns the initialization and media bytes needed by the server to deliver the requested fragment.

Preserve presentation cuts, timestamps, track selection, cadence, bitrate constraints and color signaling. Serve a result only while the offer is authorized and its source version is current. Ignore late results from cancelled or superseded work. Propagate Stop, permission revocation and last-waiter cancellation to the worker. Bound job lifetime independently on the worker so a dropped connection can still reap FFmpeg and remove partial output. Release capacity after completion, failure or cancellation.

Before the rendition is published, an unavailable node can fall back to an eligible local or remote backend. After publication, retry a failed fragment on the selected backend within a bounded request lifetime. Replacing that backend requires a fresh offer and initialization segment so the client receives encoder parameters that match the media. Keep the existing local path as the default when remote pools are unconfigured.

## Feasibility benchmark

The December 2026 scratch test served synthetic media from an i5-8500 and returned the output to that same host. The remote worker was a GeForce RTX 2070 on a direct Tailscale peer link over Ethernet, with about 1 ms observed peer latency. The Intel path used the deployed Jellyfin Rust image’s VA-API pipeline. The RTX used NVDEC, CUDA scaling, Vulkan/libplacebo tone mapping and NVENC. Both produced 1080p H.264 and AAC. The HDR fixture was 4K24, 56 Mbps HEVC Main10 HDR10 in Matroska. An SDR control used 1080p24 AVC at about 14 Mbps.

| Workload | Intel local | RTX round trip |
| --- | ---: | ---: |
| HDR opening, 2 seconds | 0.88 s | 1.39 s |
| HDR seek to 23.5 seconds, 2 seconds of output | 1.08 s | 1.51 s |
| HDR fragment, 6 seconds | 2.03 s | 1.96 s |
| HDR continuous job, 24 seconds | 7.08 s | 4.30 s |
| SDR fragment, 6 seconds | 0.74 s | 0.81 s |

Times are medians of three standalone single-job trials to receive complete output. The fragments used open-ended HTTP ranges and the continuous job used bounded ranges. Outputs were decoded to check frame counts, codecs and SDR signaling. Browser startup and concurrent playback remain to be measured. As a control, Intel hardware decode and encode with **CPU** tone mapping took 1.59 s for the opening job and 3.80 s for the six-second fragment.

Open-ended range responses wrote about 29 MB of source for the opening job and 40 MB for the seek, with about 2.3 MB of encoded output. Two seconds at the average source bitrate account for about 14 MB. Requests also visited the start, an interior offset and the end of the file, and socket buffering could accept data ahead of FFmpeg’s consumption. Capping requests at 2 MiB reduced those source writes to about 26 and 37 MB, with a slightly slower seek. Measure bursts and read-ahead when choosing pool capacity. [FFmpeg HTTP protocol options](https://ffmpeg.org/ffmpeg-protocols.html#http)

## Acceptance before enabling remote pools

- Replay HDR startup, a deep seek, resume and continuous playback through the normal authorized HLS endpoints. Decode the returned init and fragments with the [transcoding coverage matrix](transcode-matrix.md) checks for timing, keyframes, color and A/V continuity. Include a Stock Web playback check.
- Exercise a full pool, a nonmatching job and an unavailable node. Check that duplicate requests share a job, the node respects its cap, and stale lookahead gives way to foreground work. Confirm that a changed source, revoked offer, worker loss, Stop and request cancellation leave the expected media, slots and scratch state.
- Compare local and remote time to first playable media, seek time, sustained delivery and bytes transferred with one job and with the configured pool full. Record the selected decode, tone-map and encode stages so native and CPU-assisted timings can guide routing separately.
