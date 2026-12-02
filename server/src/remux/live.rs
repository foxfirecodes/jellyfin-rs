//! Each live offer feeds one continuing input into a rolling FFmpeg HLS window.

use super::{
    CopiedAudio, CopiedVideo, H264_PROFILE, H264Input, HlsAudio, HlsContainer, HlsVideo, Plan,
    PlaybackSource, Remux, RemuxError, SEGMENT_SECONDS, TS_DISCONTINUITY_SECONDS, media_command,
    wait,
};
use crate::files::Source;
use anyhow::{Context, Result, anyhow};
use axum::body::Bytes;
use std::{
    io::ErrorKind,
    net::SocketAddr,
    path::Path,
    process::Stdio,
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::ChildStdin,
    sync::{Mutex, OnceCell, broadcast, watch},
    time::{Instant, timeout_at},
};
use tokio_util::sync::{CancellationToken, DropGuard};

const POLL: Duration = Duration::from_millis(150);
const STARTUP: Duration = Duration::from_secs(15);
const WINDOW_SEGMENTS: &str = "30";
const TCP_IDLE: Duration = Duration::from_secs(5);
const TCP_RECONNECT_WINDOW: Duration = Duration::from_secs(30);
const TCP_RETRY_DELAY: Duration = Duration::from_millis(250);
const TCP_FLUSH_DELAY: Duration = Duration::from_millis(50);
const TCP_READ_BYTES: usize = 64 * 1024;
const TCP_BUFFER_CHUNKS: usize = 256;

pub(super) struct TcpFeed {
    address: SocketAddr,
    current: Mutex<Option<TcpRun>>,
}

struct TcpRun {
    viewers: Weak<TcpViewers>,
    stopped: watch::Receiver<Option<RemuxError>>,
}

struct TcpViewers {
    packets: broadcast::Sender<Bytes>,
    stopped: watch::Receiver<Option<RemuxError>>,
    _cancel_when_empty: DropGuard,
}

impl TcpFeed {
    pub(super) fn new(address: SocketAddr) -> Self {
        Self {
            address,
            current: Mutex::new(None),
        }
    }

    async fn subscribe(&self) -> (Arc<TcpViewers>, broadcast::Receiver<Bytes>) {
        let mut current = self.current.lock().await;
        if let Some(run) = current.as_mut() {
            if let Some(viewers) = run.viewers.upgrade()
                && run.stopped.borrow().is_none()
            {
                let packets = viewers.packets.subscribe();
                return (viewers, packets);
            }
            // A new offer can arrive while the previous final viewer's socket
            // is closing. Let the old task close it before connecting again.
            let _ = run.stopped.wait_for(Option::is_some).await;
        }
        let (packets, first) = broadcast::channel(TCP_BUFFER_CHUNKS);
        let (complete, stopped) = watch::channel(None);
        let cancel = CancellationToken::new();
        let viewers = Arc::new(TcpViewers {
            packets: packets.clone(),
            stopped: stopped.clone(),
            _cancel_when_empty: cancel.clone().drop_guard(),
        });
        *current = Some(TcpRun {
            viewers: Arc::downgrade(&viewers),
            stopped,
        });
        let address = self.address;
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => RemuxError::Cancelled,
                result = read_tcp(address, packets) => result,
            };
            let _ = complete.send(Some(result));
        });
        (viewers, first)
    }

    pub(super) async fn drained(&self) {
        if let Some(run) = self.current.lock().await.as_mut() {
            let _ = run.stopped.wait_for(Option::is_some).await;
        }
    }
}

pub(super) struct Live {
    input: LiveInput,
    output: OnceCell<Arc<LiveOutput>>,
}

enum LiveInput {
    Recording(Mutex<RecordingSource>),
    Tcp(SocketAddr),
}

struct RecordingSource {
    snapshot: Source,
    finished: bool,
}

pub struct LiveOutput {
    directory: TempDir,
    finished: watch::Receiver<Option<Result<(), RemuxError>>>,
}

impl Live {
    pub(super) fn recording(source: Source) -> Self {
        Self {
            input: LiveInput::Recording(Mutex::new(RecordingSource {
                snapshot: source,
                finished: false,
            })),
            output: OnceCell::new(),
        }
    }

    pub(super) fn tcp(address: SocketAddr) -> Self {
        Self {
            input: LiveInput::Tcp(address),
            output: OnceCell::new(),
        }
    }

    pub(super) async fn verify_source(&self) -> Result<(), RemuxError> {
        if let LiveInput::Recording(state) = &self.input {
            state.lock().await.check().await?;
        }
        Ok(())
    }

    async fn feed(&self, tcp_feed: Option<&TcpFeed>, stdin: ChildStdin) -> Result<(), RemuxError> {
        match &self.input {
            LiveInput::Recording(state) => feed_recording(state, stdin).await,
            LiveInput::Tcp(address) => {
                let feed = tcp_feed
                    .filter(|feed| feed.address == *address)
                    .ok_or(RemuxError::NoSuchSegment)?;
                feed_tcp(feed, stdin).await
            }
        }
    }
}

impl RecordingSource {
    async fn check(&mut self) -> Result<(), RemuxError> {
        let marked = self
            .snapshot
            .recording_marker()
            .await
            .context("read recording marker")
            .map_err(RemuxError::failed)?;
        let observed = self
            .snapshot
            .snapshot()
            .await
            .ok_or(RemuxError::SourceChanged)?;
        if self.finished && observed != self.snapshot || !self.snapshot.accepts_append(&observed) {
            return Err(RemuxError::SourceChanged);
        }
        self.finished |= !marked;
        self.snapshot = observed;
        Ok(())
    }
}

impl LiveOutput {
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    pub async fn playlist(&self, plan: &Plan) -> Result<String, RemuxError> {
        let path = self.directory.path().join("main.m3u8");
        let deadline = tokio::time::Instant::now() + STARTUP;
        let mut finished = self.finished.clone();
        loop {
            plan.verify_source().await?;
            let complete = finished.borrow().clone().transpose()?;
            match tokio::fs::read_to_string(&path).await {
                Ok(body) => {
                    plan.ts_started.store(true, Ordering::Relaxed);
                    return Ok(body);
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(RemuxError::failed(error.into())),
            }
            if complete.is_some() {
                return Err(RemuxError::NoSuchSegment);
            }
            tokio::select! {
                _ = plan.cancel.cancelled() => return Err(RemuxError::Cancelled),
                _ = tokio::time::sleep_until(deadline) => return Err(RemuxError::Busy),
                _ = tokio::time::sleep(POLL) => {},
                _ = finished.changed() => {},
            }
        }
    }

    pub fn check_worker(&self) -> Result<(), RemuxError> {
        self.finished.borrow().clone().transpose().map(|_| ())
    }
}

impl Remux {
    pub async fn live_output(&self, plan: &Arc<Plan>) -> Result<Arc<LiveOutput>, RemuxError> {
        plan.verify_source().await?;
        let PlaybackSource::Live(live) = &plan.source else {
            return Err(RemuxError::NoSuchSegment);
        };
        let output = live
            .output
            .get_or_try_init(|| async {
                let slot = self
                    .slots
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| RemuxError::Busy)?;
                let directory = tempfile::tempdir_in(self.scratch.path())
                    .context("create live scratch")
                    .map_err(RemuxError::failed)?;
                let (send, finished) = watch::channel(None);
                let output = Arc::new(LiveOutput {
                    directory,
                    finished,
                });
                let process_output = Arc::clone(&output);
                let plan = Arc::clone(plan);
                let tcp_feed = self.tcp_feed.clone();
                tokio::spawn(async move {
                    let _slot = slot;
                    let result =
                        package(&plan, process_output.directory(), tcp_feed.as_deref()).await;
                    if result.is_err() {
                        let _ = tokio::fs::remove_dir_all(process_output.directory()).await;
                    }
                    let _ = send.send(Some(result));
                });
                Ok(output)
            })
            .await?;
        output.check_worker()?;
        Ok(output.clone())
    }
}

impl Plan {
    pub fn supports_live(picture: HlsVideo, audio: HlsAudio) -> bool {
        matches!(
            picture,
            HlsVideo::Copy {
                codec: CopiedVideo::H264,
                ..
            } | HlsVideo::H264 {
                sizing: super::H264Sizing {
                    input: H264Input::Sdr8 { .. } | H264Input::Interlaced,
                    ..
                },
                ..
            }
        ) && matches!(
            audio,
            HlsAudio::Silent
                | HlsAudio::Copy {
                    codec: CopiedAudio::Aac { .. },
                    ..
                }
        )
    }
}

async fn package(
    plan: &Plan,
    directory: &Path,
    tcp_feed: Option<&TcpFeed>,
) -> Result<(), RemuxError> {
    if plan.cancel.is_cancelled() {
        return Err(RemuxError::Cancelled);
    }
    let PlaybackSource::Live(live) = &plan.source else {
        return Err(RemuxError::NoSuchSegment);
    };
    let mut command = media_command("ffmpeg");
    command
        .current_dir(directory)
        .stdin(Stdio::piped())
        .args([
            "-nostdin",
            "-protocol_whitelist",
            "file,pipe",
            "-fflags",
            "+genpts",
            "-dts_delta_threshold",
            &TS_DISCONTINUITY_SECONDS.to_string(),
            "-analyzeduration",
            "1000000",
            "-threads:v",
            "2",
            "-f",
            "mpegts",
            "-i",
            "pipe:0",
            "-map",
        ])
        .arg(format!("0:{}", plan.video.index()))
        .args(["-map_metadata", "-1", "-map_chapters", "-1", "-c", "copy"]);
    if let Some(index) = plan.audio.index() {
        command.args(["-map", &format!("0:{index}")]);
    }
    if let HlsVideo::H264 {
        bitrate, sizing, ..
    } = plan.video
    {
        let output = plan.output.get().expect("recording video output selected");
        let mut filters = Vec::new();
        if matches!(sizing.input, H264Input::Interlaced) {
            filters.push("yadif=0:-1:0".to_owned());
        }
        if output.frame_rate < sizing.source_rate {
            filters.push(format!("fps={}", output.frame_rate));
        }
        if output.size != sizing.source {
            filters.push(format!(
                "scale={}:{}",
                output.size.width, output.size.height
            ));
        }
        if !filters.is_empty() {
            command.args(["-filter_threads", "2", "-vf", &filters.join(",")]);
        }
        command.args([
            "-c:v",
            "libx264",
            "-threads:v",
            "2",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            "-profile:v",
            H264_PROFILE,
            "-level:v",
            &output.level.to_string(),
            "-bf",
            "0",
            "-maxrate:v",
            &bitrate.to_string(),
            "-bufsize:v",
            &(2 * bitrate).to_string(),
            "-sc_threshold",
            "0",
            // A viewer can join between pictures. Keep the first decoded picture
            // on the source clock instead of filling the preceding audio lead-in.
            "-fps_mode:v",
            "passthrough",
            "-enc_time_base:v",
            "1:90000",
            "-force_key_frames",
            &format!("expr:gte(t,n_forced*{SEGMENT_SECONDS})"),
        ]);
    }
    if plan.container == HlsContainer::Fmp4 && plan.audio.index().is_some() {
        command.args(["-bsf:a", "aac_adtstoasc"]);
    }
    let ext = plan.container.extension();
    let mut child = command
        .args([
            "-f",
            "hls",
            "-hls_segment_type",
            if plan.container == HlsContainer::Fmp4 {
                "fmp4"
            } else {
                "mpegts"
            },
            "-hls_time",
            &SEGMENT_SECONDS.to_string(),
            "-hls_list_size",
            WINDOW_SEGMENTS,
            "-hls_flags",
            "delete_segments+temp_file+independent_segments",
            "-hls_segment_filename",
            &format!("segment-%d.{ext}"),
            "main.m3u8",
        ])
        .spawn()
        .context("start live FFmpeg")
        .map_err(RemuxError::failed)?;
    let stdin = child.stdin.take().expect("piped recording input");
    let result = tokio::select! {
        biased;
        _ = plan.cancel.cancelled() => Err(RemuxError::Cancelled),
        result = async {
            tokio::try_join!(live.feed(tcp_feed, stdin), async {
                wait(&mut child).await.map_err(RemuxError::failed)
            })?;
            Ok(())
        } => result,
    };
    if result.is_err() {
        let _ = child.kill().await;
    }
    result
}

async fn feed_recording(
    recording: &Mutex<RecordingSource>,
    mut stdin: ChildStdin,
) -> Result<(), RemuxError> {
    let mut file = {
        let mut state = recording.lock().await;
        state.check().await?;
        state
            .snapshot
            .open_recording()
            .await
            .map_err(RemuxError::failed)?
    };
    let mut position = 0;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let (size, finished) = {
            let mut state = recording.lock().await;
            state.check().await?;
            (state.snapshot.size(), state.finished)
        };
        let mut remaining = size - position;
        while remaining > 0 {
            let request = remaining.min(buffer.len() as u64) as usize;
            let read = file
                .read(&mut buffer[..request])
                .await
                .context("read recording bytes")
                .map_err(RemuxError::failed)?;
            if read == 0 {
                return Err(RemuxError::SourceChanged);
            }
            stdin
                .write_all(&buffer[..read])
                .await
                .context("feed recording FFmpeg")
                .map_err(RemuxError::failed)?;
            position += read as u64;
            remaining -= read as u64;
        }
        if finished {
            return Ok(());
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn feed_tcp(feed: &TcpFeed, mut stdin: ChildStdin) -> Result<(), RemuxError> {
    let (viewers, mut packets) = feed.subscribe().await;
    let mut stopped = viewers.stopped.clone();
    loop {
        let bytes = tokio::select! {
            biased;
            result = stopped.wait_for(Option::is_some) => {
                return Err(result.context("upstream TCP worker exited")
                    .map_err(RemuxError::failed)?.as_ref().expect("upstream result").clone());
            }
            packet = packets.recv() => packet.context("live viewer fell behind the TCP feed")
                .map_err(RemuxError::failed)?,
        };
        stdin
            .write_all(&bytes)
            .await
            .context("feed live TCP media to FFmpeg")
            .map_err(RemuxError::failed)?;
    }
}

async fn read_tcp(address: SocketAddr, packets: broadcast::Sender<Bytes>) -> RemuxError {
    let mut deadline = Instant::now() + TCP_RECONNECT_WINDOW;
    let mut buffer = vec![0; TCP_READ_BYTES];
    while Instant::now() < deadline {
        let connect_by = deadline.min(Instant::now() + TCP_IDLE);
        if let Ok(Ok(mut socket)) = timeout_at(connect_by, TcpStream::connect(address)).await {
            let mut buffered = 0;
            let mut read_by = deadline.min(Instant::now() + TCP_IDLE);
            loop {
                let closed = match timeout_at(read_by, socket.read(&mut buffer[buffered..])).await {
                    Ok(Ok(read)) if read > 0 => {
                        let now = Instant::now();
                        deadline = now + TCP_RECONNECT_WINDOW;
                        if buffered == 0 {
                            read_by = now + TCP_FLUSH_DELAY;
                        }
                        buffered += read;
                        if buffered < buffer.len() {
                            continue;
                        }
                        false
                    }
                    Err(_) if buffered > 0 => false,
                    _ => true,
                };
                // Coalesce small TCP reads so a producer burst does not use up
                // the broadcast ring while the first decoder is still starting.
                if buffered > 0 {
                    let _ = packets.send(Bytes::copy_from_slice(&buffer[..buffered]));
                }
                if closed {
                    break;
                }
                buffered = 0;
                read_by = deadline.min(Instant::now() + TCP_IDLE);
            }
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + TCP_RETRY_DELAY)).await;
    }
    RemuxError::failed(anyhow!(
        "live TCP feed sent no data within the reconnect window"
    ))
}
