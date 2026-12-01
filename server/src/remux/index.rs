use super::{
    Flight, RemuxError, TS_DISCONTINUITY_SECONDS, WORKER_TIMEOUT, media_command, stop,
    verify_source, wait, worker_result,
};
use crate::{
    files::Source,
    store::{Store, stable_id},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex, Weak},
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;

const CACHE_ENTRIES: usize = 16;
const CACHE_KEYFRAMES_PER_SOURCE: usize = 65_536;
const CACHE_STREAMS_PER_SOURCE: usize = 64;
const MAX_CLOCK_SPANS: usize = 64;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct PacketIndex {
    pub(super) start: f64,
    pub(super) duration: Option<f64>,
    pub(super) streams: HashMap<i32, StreamTiming>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) spans: Vec<TransportSpan>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct TransportSpan {
    pub(super) offset: u64,
    pub(super) duration: f64,
}

#[derive(Deserialize, Serialize)]
pub(super) struct StreamTiming {
    pub(super) end: f64,
    pub(super) keyframes: Vec<Keyframe>,
}

impl Default for StreamTiming {
    fn default() -> Self {
        Self {
            end: f64::NEG_INFINITY,
            keyframes: Vec::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Keyframe {
    pub(super) pts: f64,
    pub(super) dts: Option<f64>,
}

impl PacketIndex {
    fn retainable(&self, source: &Source) -> bool {
        // The Unix identity also catches atomic replacement with preserved size and mtime.
        cfg!(unix)
            && self.streams.len() <= CACHE_STREAMS_PER_SOURCE
            && self.spans.len() <= MAX_CLOCK_SPANS
            && self.spans.first().is_none_or(|span| span.offset == 0)
            && self
                .spans
                .windows(2)
                .all(|pair| pair[0].offset < pair[1].offset)
            && self
                .spans
                .iter()
                .all(|span| span.offset < source.size() && span.duration > 0.0)
            && self
                .streams
                .values()
                .map(|stream| stream.keyframes.capacity())
                .sum::<usize>()
                <= CACHE_KEYFRAMES_PER_SOURCE
    }
}

pub(super) struct IndexCache {
    entries: Arc<Mutex<HashMap<Source, Entry>>>,
    shutdown: CancellationToken,
    store: Arc<Store>,
    probe_version: Option<String>,
}

enum Entry {
    Scanning(Weak<Flight<PacketIndex>>),
    Ready {
        index: Arc<PacketIndex>,
        last_access: Instant,
    },
}

impl IndexCache {
    pub(super) fn new(store: Arc<Store>) -> Self {
        let probe_version = if cfg!(unix) {
            std::process::Command::new("ffprobe")
                .arg("-version")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| {
                    String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .next()
                        .filter(|line| line.starts_with("ffprobe version "))
                        .map(str::to_owned)
                })
        } else {
            None
        };
        Self {
            entries: Arc::default(),
            shutdown: CancellationToken::new(),
            store,
            probe_version,
        }
    }

    pub(super) fn stop(&self) {
        self.shutdown.cancel();
    }

    pub(super) async fn get(
        &self,
        source: &Source,
        slots: &Arc<Semaphore>,
        requester: &CancellationToken,
    ) -> Result<Arc<PacketIndex>, RemuxError> {
        if requester.is_cancelled() || self.shutdown.is_cancelled() {
            return Err(RemuxError::Cancelled);
        }
        let flight = {
            let mut entries = self.entries.lock().expect("packet index cache");
            if let Some(Entry::Ready { index, last_access }) = entries.get_mut(source) {
                *last_access = Instant::now();
                return Ok(Arc::clone(index));
            }
            let pending = match entries.get(source) {
                Some(Entry::Scanning(flight)) => flight.upgrade(),
                _ => None,
            };
            if let Some(flight) = pending {
                flight
            } else {
                let slot = slots
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| RemuxError::Busy)?;
                let cancel = self.shutdown.child_token();
                let (flight, send) = Flight::new(&cancel);
                let identity = Arc::downgrade(&flight);
                entries.insert(source.clone(), Entry::Scanning(identity.clone()));
                let entries = self.entries.clone();
                let source = source.clone();
                let persisted = self.probe_version.as_ref().map(|version| {
                    // The source identity includes its canonical path and full Unix
                    // file version, including nanosecond ctime. The namespace versions
                    // the stored representation and the packet timestamp interpretation.
                    let namespace = if is_transport_stream(&source.path) {
                        "hls-ts-packet-index-v2"
                    } else {
                        "hls-packet-index-v1"
                    };
                    let key = stable_id(namespace, format!("{version}\0{source:?}").as_bytes());
                    (Arc::clone(&self.store), key)
                });
                tokio::spawn(async move {
                    let _slot = slot;
                    let result = load_or_scan(&source, &cancel, persisted).await;
                    {
                        let mut entries = entries.lock().expect("packet index cache");
                        if matches!(entries.get(&source), Some(Entry::Scanning(current)) if current.ptr_eq(&identity))
                        {
                            if let Ok(index) = &result
                                && index.retainable(&source)
                                && !cancel.is_cancelled()
                            {
                                entries.insert(
                                    source,
                                    Entry::Ready {
                                        index: index.clone(),
                                        last_access: Instant::now(),
                                    },
                                );
                                evict_oldest(&mut entries);
                            } else {
                                entries.remove(&source);
                            }
                        }
                    }
                    let _ = send.send(Some(result));
                });
                flight
            }
        };
        flight.wait(requester).await
    }
}

async fn load_or_scan(
    source: &Source,
    cancel: &CancellationToken,
    persisted: Option<(Arc<Store>, String)>,
) -> Result<Arc<PacketIndex>, RemuxError> {
    verify_source(source).await?;
    let file = source.clone();
    if let Some((store, key)) = persisted.clone()
        && let Ok(Some(index)) = tokio::task::spawn_blocking(move || {
            let payload = store.packet_index(&key).ok()??;
            let index: PacketIndex = serde_json::from_slice(&payload).ok()?;
            index.retainable(&file).then_some(index)
        })
        .await
    {
        verify_source(source).await?;
        return worker_result(cancel, Ok(Arc::new(index)));
    }

    let index = scan(source, cancel).await;
    verify_source(source).await?;
    let index = Arc::new(worker_result(cancel, index)?);
    if let Some((store, key)) = persisted
        && index.retainable(source)
    {
        let snapshot = Arc::clone(&index);
        // Cache I/O is optional. Playback still uses a successful scan when
        // persistence fails.
        let _ = tokio::task::spawn_blocking(move || {
            store.save_packet_index(&key, &serde_json::to_vec(&*snapshot)?)
        })
        .await;
    }
    worker_result(cancel, Ok(index))
}

fn evict_oldest(entries: &mut HashMap<Source, Entry>) {
    let ready = entries.iter().filter_map(|(source, entry)| match entry {
        Entry::Ready { last_access, .. } => Some((source, last_access)),
        Entry::Scanning(_) => None,
    });
    if ready.clone().count() > CACHE_ENTRIES
        && let Some((source, _)) = ready.min_by_key(|(_, last_access)| *last_access)
    {
        let source = source.clone();
        entries.remove(&source);
    }
}

fn is_transport_stream(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
}

async fn scan(source: &Source, cancel: &CancellationToken) -> Result<PacketIndex> {
    ensure!(!cancel.is_cancelled(), "packet scan cancelled");
    let mut child = media_command("ffprobe")
        .stdout(Stdio::piped())
        .args([
            "-show_packets",
            "-show_format",
            "-show_entries",
            "packet=codec_type,stream_index,pts_time,dts_time,duration_time,pos,flags:format=start_time,duration",
            "-of",
            "compact=p=1:nk=1",
        ])
        .arg(&source.path)
        .spawn()
        .context("start FFprobe packet scan")?;
    let stdout = child.stdout.take().context("read FFprobe packets")?;
    let read_index = async {
        let mut index = PacketIndex::default();
        let transport_stream = is_transport_stream(&source.path);
        let mut transport_tracks = HashMap::<i32, TransportTrack>::new();
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await? {
            let mut fields = line.split('|');
            match fields.next() {
                Some("packet") => {
                    let video = match fields.next() {
                        Some("video") => true,
                        Some("audio") => false,
                        _ => continue,
                    };
                    let Some(stream) = fields.next().and_then(|value| value.parse::<i32>().ok())
                    else {
                        continue;
                    };
                    let Some(pts) = timestamp(fields.next()) else {
                        continue;
                    };
                    let dts = timestamp(fields.next());
                    let duration = timestamp(fields.next()).unwrap_or(0.0);
                    let position = fields.next().and_then(|value| value.parse::<u64>().ok());
                    let key = video && fields.next().is_some_and(|flags| flags.starts_with('K'));
                    if transport_stream {
                        transport_tracks
                            .entry(stream)
                            .or_default()
                            .packet(pts, dts, duration, position, video, key)?;
                    } else {
                        index
                            .streams
                            .entry(stream)
                            .or_default()
                            .packet(pts, dts, duration, key);
                    }
                }
                Some("format") => {
                    index.start = timestamp(fields.next()).unwrap_or(0.0);
                    index.duration = timestamp(fields.next());
                }
                _ => {}
            }
        }
        wait(&mut child).await?;
        if transport_stream {
            index.join_transport_spans(transport_tracks, source.size())?;
        }
        Ok(index)
    };

    tokio::select! {
        biased;
        _ = cancel.cancelled() => stop(&mut child, "packet scan cancelled").await,
        _ = tokio::time::sleep(WORKER_TIMEOUT) => stop(&mut child, "packet scan timed out").await,
        result = read_index => {
            if result.is_err() {
                let _ = child.kill().await;
            }
            result
        }
    }
}

impl StreamTiming {
    fn packet(&mut self, pts: f64, dts: Option<f64>, duration: f64, key: bool) {
        self.end = self.end.max(pts + duration);
        if key {
            self.keyframes.push(Keyframe { pts, dts });
        }
    }
}

#[derive(Default)]
struct TransportTrack {
    next_dts: Option<f64>,
    spans: Vec<TrackSpan>,
}

struct TrackSpan {
    pts: f64,
    first_byte: Option<u64>,
    last_byte: Option<u64>,
    timing: StreamTiming,
}

impl TransportTrack {
    fn packet(
        &mut self,
        pts: f64,
        dts: Option<f64>,
        duration: f64,
        pos: Option<u64>,
        video: bool,
        key: bool,
    ) -> Result<()> {
        let reset = dts
            .zip(self.next_dts)
            .is_some_and(|(dts, expected)| (dts - expected).abs() > TS_DISCONTINUITY_SECONDS);
        self.next_dts = dts.map(|dts| dts + duration);
        if reset || self.spans.is_empty() {
            ensure!(
                self.spans.len() < MAX_CLOCK_SPANS,
                "too many MPEG-TS clock changes"
            );
            ensure!(
                !reset || (!video || key) && pos.is_some(),
                "MPEG-TS clock change must start on a timed packet and a video keyframe"
            );
            self.spans.push(TrackSpan {
                pts,
                first_byte: pos,
                last_byte: pos,
                timing: StreamTiming::default(),
            });
        }
        let span = self.spans.last_mut().expect("transport span");
        span.pts = span.pts.min(pts);
        span.last_byte = span.last_byte.max(pos);
        span.timing.packet(pts, dts, duration, key);
        Ok(())
    }
}

impl PacketIndex {
    fn join_transport_spans(
        &mut self,
        mut tracks: HashMap<i32, TransportTrack>,
        size: u64,
    ) -> Result<()> {
        let count = tracks
            .values()
            .map(|track| track.spans.len())
            .max()
            .unwrap_or(0);
        if count <= 1 {
            self.streams = tracks
                .into_iter()
                .filter_map(|(id, mut track)| Some((id, track.spans.pop()?.timing)))
                .collect();
            return Ok(());
        }
        ensure!(
            tracks.values().all(|track| track.spans.len() == count),
            "MPEG-TS clock changes must apply to all A/V streams"
        );
        let mut previous_last = 0;
        let mut start = 0.0;
        for number in 0..count {
            let spans = tracks.values().map(|track| &track.spans[number]);
            let (offset, last, first_pts, end) = spans.fold(
                (size, 0, f64::INFINITY, f64::NEG_INFINITY),
                |(offset, last, first_pts, end), span| {
                    (
                        offset.min(span.first_byte.unwrap_or(size)),
                        last.max(span.last_byte.unwrap_or(0)),
                        first_pts.min(span.pts),
                        end.max(span.timing.end),
                    )
                },
            );
            let offset = if number == 0 { 0 } else { offset };
            let duration = end - first_pts;
            ensure!(
                last < size && (number == 0 || offset > previous_last) && offset <= last,
                "MPEG-TS clock spans overlap on disk or have no immediately seekable boundary"
            );
            ensure!(
                duration > 0.0 && duration.is_finite(),
                "invalid MPEG-TS clock span duration"
            );
            self.spans.push(TransportSpan { offset, duration });
            let shift = start - first_pts;
            for (id, track) in &mut tracks {
                let from = &mut track.spans[number].timing;
                let to = self.streams.entry(*id).or_default();
                to.end = from.end + shift;
                to.keyframes
                    .extend(from.keyframes.drain(..).map(|key| Keyframe {
                        pts: key.pts + shift,
                        dts: key.dts.map(|dts| dts + shift),
                    }));
            }
            start += duration;
            previous_last = last;
        }
        self.start = 0.0;
        self.duration = Some(start);
        Ok(())
    }
}

fn timestamp(value: Option<&str>) -> Option<f64> {
    value?.parse::<f64>().ok().filter(|value| value.is_finite())
}
