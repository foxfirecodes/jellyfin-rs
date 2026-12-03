use super::{
    ApiError, ApiResult, ExtractState, NOT_FOUND, Path, Scope, State, StatusCode, access_token,
};
use crate::{
    catalog::{Artwork, Item, Kind, Video},
    files::Source,
};
use axum::{
    body::Bytes,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use jellyfin_protocol::TICKS_PER_MS;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{OnceCell, Semaphore},
    time,
};
use tokio_util::sync::CancellationToken;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const COLUMNS: u32 = 3;
const ROWS: u32 = 2;
const SAMPLES_PER_TILE: u32 = COLUMNS * ROWS;
const INTERVAL: u32 = 10_000;
const MAX_TILE_BYTES: usize = 512 * 1024;
const BUSY: ApiError = ApiError(StatusCode::SERVICE_UNAVAILABLE);
const STALE: ApiError = ApiError(StatusCode::CONFLICT);

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Layout {
    width: u32,
    height: u32,
    tile_width: u32,
    tile_height: u32,
    thumbnail_count: u32,
    interval: u32,
    bandwidth: u32,
    #[serde(rename = "JellyfinRustVersion")]
    version: String,
}

struct Preview<'a> {
    source: &'a Source,
    track: i32,
    duration: i64,
    layout: Layout,
}

impl<'a> Preview<'a> {
    fn for_video(item: &Item, video: &'a Video) -> Option<Self> {
        if !matches!(item.kind, Kind::Movie(_) | Kind::Episode(..))
            || video.growing()
            || video.discontinuous()
        {
            return None;
        }
        let source = video.source.file()?;
        let track = video
            .tracks
            .iter()
            .find(|track| track.codec_type == "video")?
            .index;
        let duration = video.duration_ticks()? / TICKS_PER_MS;
        // Bound the advertised manifest and only accept media with a known timeline.
        if !(1..=12 * 60 * 60 * 1000).contains(&duration) {
            return None;
        }
        let thumbnail_count = (duration as u32).div_ceil(INTERVAL);
        Some(Self {
            source,
            track,
            duration,
            layout: Layout {
                width: WIDTH,
                height: HEIGHT,
                tile_width: COLUMNS,
                tile_height: ROWS,
                thumbnail_count,
                interval: INTERVAL,
                bandwidth: (MAX_TILE_BYTES as u32 * 8) / (INTERVAL / 1000),
                version: Artwork::source_tag(&item.id, source),
            },
        })
    }

    fn tile_count(&self) -> u32 {
        self.layout.thumbnail_count.div_ceil(SAMPLES_PER_TILE)
    }

    fn samples(&self, tile: u32) -> u32 {
        (self.layout.thumbnail_count - tile * SAMPLES_PER_TILE).min(SAMPLES_PER_TILE)
    }

    async fn current(&self) -> bool {
        self.source.is_current().await && !self.source.recording_marker().await.unwrap_or(true)
    }
}

pub(super) fn layout(scope: &Scope, item: &Item) -> Value {
    Value::Object(
        scope
            .catalog
            .movie_versions(item)
            .filter_map(|version| {
                if !scope.visible(version) {
                    return None;
                }
                let video = version.video()?;
                let preview = Preview::for_video(version, &video)?;
                Some((
                    version.id.clone(),
                    json!({(WIDTH.to_string()): preview.layout}),
                ))
            })
            .collect::<Map<_, _>>(),
    )
}

type TileKey = (Source, u32);
type Pending = OnceCell<ApiResult<Bytes>>;

#[derive(Default)]
struct Cache {
    ready: VecDeque<(TileKey, Bytes)>,
    pending: HashMap<TileKey, Weak<Pending>>,
}

pub(super) struct Trickplay {
    cache: Mutex<Cache>,
    worker: Semaphore,
    stopped: CancellationToken,
}

impl Default for Trickplay {
    fn default() -> Self {
        Self {
            cache: Mutex::new(Cache::default()),
            worker: Semaphore::new(1),
            stopped: CancellationToken::new(),
        }
    }
}

impl Trickplay {
    pub(super) fn stop(&self) {
        self.stopped.cancel();
    }

    async fn image(&self, preview: &Preview<'_>, index: u32) -> ApiResult<Bytes> {
        let key = (preview.source.clone(), index);
        let pending = {
            let mut cache = self.cache.lock().expect("trickplay cache");
            cache.ready.retain(|((source, _), _)| {
                source.path != preview.source.path || source == preview.source
            });
            if let Some(index) = cache.ready.iter().position(|(cached, _)| cached == &key) {
                let row = cache.ready.remove(index).expect("cached tile exists");
                let bytes = row.1.clone();
                cache.ready.push_front(row);
                return Ok(bytes);
            }
            cache.pending.retain(|_, entry| entry.strong_count() > 0);
            if let Some(entry) = cache.pending.get(&key).and_then(Weak::upgrade) {
                entry
            } else {
                // One running generation and at most two additional distinct requested tiles.
                if cache.pending.len() >= 3 {
                    return Err(BUSY);
                }
                let entry = Arc::new(Pending::new());
                cache.pending.insert(key.clone(), Arc::downgrade(&entry));
                entry
            }
        };
        let load = pending.get_or_init(|| async {
            let result = self.generate(preview, index).await;
            if let Ok(bytes) = &result {
                let mut cache = self.cache.lock().expect("trickplay cache");
                cache.ready.push_front((key, bytes.clone()));
                cache.ready.truncate(24);
            }
            result
        });
        tokio::select! {
            result = load => result.as_ref().cloned().map_err(|error| ApiError(error.0)),
            _ = self.stopped.cancelled() => Err(BUSY),
        }
    }

    async fn generate(&self, preview: &Preview<'_>, index: u32) -> ApiResult<Bytes> {
        let _permit = self.worker.acquire().await.map_err(|_| BUSY)?;
        if !preview.current().await {
            return Err(STALE);
        }
        let bytes = render(preview, index).await?;
        if !preview.current().await {
            return Err(STALE);
        }
        Ok(bytes)
    }
}

async fn render(preview: &Preview<'_>, index: u32) -> ApiResult<Bytes> {
    let input_file = preview.source.open_file().map_err(|_| STALE)?;
    #[cfg(target_os = "linux")]
    let input = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            input_file.as_raw_fd()
        ))
    };
    #[cfg(not(target_os = "linux"))]
    let input: PathBuf = preview.source.path.clone();
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-filter_complex_threads",
            "1",
        ]);
    let samples = preview.samples(index);
    let mut filters = String::new();
    let mut cells = String::new();
    let mut positions = Vec::new();
    for cell in 0..samples {
        let timestamp = i64::from((index * SAMPLES_PER_TILE + cell) * INTERVAL)
            .min((preview.duration - 350).max(0));
        let seek = format!("{}.{:03}", timestamp / 1000, timestamp % 1000);
        ffmpeg
            .args(["-ss", &seek, "-threads", "1", "-i"])
            .arg(&input);
        filters.push_str(&format!(
            "[{cell}:{}]scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease,setsar=1,pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=yuvj420p[c{cell}];",
            preview.track,
        ));
        cells.push_str(&format!("[c{cell}]"));
        positions.push(format!(
            "{}_{}",
            cell % COLUMNS * WIDTH,
            cell / COLUMNS * HEIGHT
        ));
    }
    if samples > 1 {
        filters.push_str(&format!(
            "{cells}xstack=inputs={samples}:layout={}:fill=black[tiles];",
            positions.join("|")
        ));
        cells = "[tiles]".to_owned();
    }
    filters.push_str(&format!(
        "{cells}pad={}:{}[out]",
        WIDTH * COLUMNS,
        HEIGHT * ROWS
    ));
    ffmpeg.args([
        "-filter_complex",
        &filters,
        "-map",
        "[out]",
        "-frames:v",
        "1",
        "-threads",
        "1",
        "-c:v",
        "mjpeg",
        "-q:v",
        "4",
        "-f",
        "image2pipe",
        "-",
    ]);
    let render = time::timeout(Duration::from_secs(12), ffmpeg.output());
    tokio::pin!(render);
    let mut checks = time::interval(Duration::from_millis(350));
    let output = loop {
        tokio::select! {
            result = &mut render => break result.map_err(|_| BUSY)?.map_err(anyhow::Error::from)?,
            _ = checks.tick() => {
                if !preview.current().await {
                    return Err(STALE);
                }
            }
        }
    };
    drop(input_file);
    if !output.status.success()
        || !output.stdout.starts_with(&[0xff, 0xd8])
        || output.stdout.len() > MAX_TILE_BYTES
    {
        return Err(NOT_FOUND);
    }
    Ok(Bytes::from(output.stdout))
}

fn variant<'a>(scope: &'a Scope, id: &str, width: u32) -> ApiResult<(&'a Item, Arc<Video>)> {
    if width != WIDTH {
        return Err(NOT_FOUND);
    }
    let item = scope.media_variant(scope.item(id)?, scope.query.get("mediasourceid"))?;
    let video = item.video().ok_or(NOT_FOUND)?;
    Ok((item, video))
}

async fn verify(scope: &Scope, item: &Item, preview: &Preview<'_>) -> ApiResult<()> {
    if !scope.catalog.verify_root(item).await
        || !preview.current().await
        || scope
            .query
            .get("version")
            .is_some_and(|tag| tag != preview.layout.version)
    {
        return Err(STALE);
    }
    Ok(())
}

pub(super) async fn tile(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, width, file)): Path<(String, u32, String)>,
) -> ApiResult<Response> {
    let (item, video) = variant(&scope, &id, width)?;
    let preview = Preview::for_video(item, &video).ok_or(NOT_FOUND)?;
    let index = file
        .strip_suffix(".jpg")
        .and_then(|part| part.parse::<u32>().ok())
        .filter(|&index| index < preview.tile_count())
        .ok_or(NOT_FOUND)?;
    verify(&scope, item, &preview).await?;
    let bytes = state.0.trickplay.image(&preview, index).await?;
    verify(&scope, item, &preview).await?;
    let current = state
        .0
        .store
        .session_by_hash(&scope.session.token_hash)?
        .ok_or(NOT_FOUND)?;
    let catalog = state.0.catalog.snapshot();
    if !catalog.item(&item.id).is_ok_and(|item| {
        current
            .account
            .libraries
            .allows(&catalog.library_of(item).id)
    }) {
        return Err(NOT_FOUND);
    }
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CONTENT_DISPOSITION, "attachment"),
        ],
        bytes,
    )
        .into_response())
}

pub(super) async fn manifest(
    scope: Scope,
    headers: HeaderMap,
    Path((id, width)): Path<(String, u32)>,
) -> ApiResult<Response> {
    let (item, video) = variant(&scope, &id, width)?;
    let preview = Preview::for_video(item, &video).ok_or(NOT_FOUND)?;
    verify(&scope, item, &preview).await?;
    let token = access_token(&headers, &scope.query)?;
    let tiles = preview.tile_count();
    let seconds = INTERVAL / 1000;
    let target = seconds * preview.samples(0);
    let mut body = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-VERSION:7\n#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-IMAGES-ONLY\n"
    );
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("MediaSourceId", &item.id)
        .append_pair("Version", &preview.layout.version)
        .append_pair("ApiKey", token)
        .finish();
    for index in 0..tiles {
        let length = seconds * preview.samples(index);
        body.push_str(&format!(
            "#EXTINF:{length},\n#EXT-X-TILES:RESOLUTION={WIDTH}x{HEIGHT},LAYOUT={COLUMNS}x{ROWS},DURATION={seconds}\n{index}.jpg?{query}\n"
        ));
    }
    body.push_str("#EXT-X-ENDLIST\n");
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
        ],
        body,
    )
        .into_response())
}
