use super::*;
use crate::{
    api,
    catalog::tmdb::tests::{post_json, read_json, request},
    open_subtitles::OpenSubtitles,
};
use axum::{
    Router,
    body::to_bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::HashMap,
    env,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const UPLOADED: &str = "1\n00:00:00,000 --> 00:00:28,000\nManaged upload cue\n";
const REMOTE: &str = "1\n00:00:00,000 --> 00:00:28,000\nDownloaded cue\n";
const LIBRARY: &str = "1\n00:00:00,000 --> 00:00:28,000\nLibrary sidecar cue\n";

struct Provider {
    origin: String,
    fail: AtomicBool,
    downloads: AtomicUsize,
}

async fn subtitle_provider(
    State(state): State<Arc<Provider>>,
    method: Method,
    path: Uri,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if state.fail.load(Ordering::Relaxed) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if path.path() == "/payload" {
        assert!(!headers.contains_key("api-key") && !headers.contains_key("authorization"));
        return REMOTE.into_response();
    }
    assert_eq!(headers["api-key"], "fixture-api-key");
    let result = match (method, path.path()) {
        (Method::GET, "/api/subtitles") => {
            assert_eq!(query["moviehash"].len(), 16);
            let lang = &query["languages"];
            let (feature_type, season_number, episode_number) = if query["type"] == "movie" {
                assert_eq!(query["query"], "Signal");
                ("Movie", None, None)
            } else {
                assert_eq!(query["query"], "Harbor");
                assert_eq!(query["season_number"], "1");
                assert_eq!(query["episode_number"], "1");
                ("Episode", Some(1), Some(1))
            };
            let rows = if lang == "es" {
                vec![true, false].into_iter().map(|exact| json!({ "attributes": {
                    "feature_details": { "feature_type":feature_type, "season_number":season_number,
                        "episode_number":episode_number },
                    "language": lang, "release": if exact {"Fixture Spanish"} else {"Another release"},
                    "moviehash_match": exact, "foreign_parts_only": true, "hearing_impaired": true,
                    "files": [{"file_id": if exact {71} else {72}, "file_name":"fixture.srt"}]
                }})).collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            json!({"data":rows})
        }
        (Method::POST, "/api/login") => {
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                body,
                json!({"username":"fixture", "password":"fixture-provider-password"})
            );
            json!({"token":"fixture-bearer"})
        }
        (Method::POST, "/api/download") => {
            assert_eq!(headers["authorization"], "Bearer fixture-bearer");
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"file_id":71,"sub_format":"srt"})
            );
            state.downloads.fetch_add(1, Ordering::Relaxed);
            json!({"link":format!("{}/payload", state.origin)})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(result).into_response()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_srt_routes_preserve_indexes_across_reconciliation_and_restore() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    fs::create_dir_all(&target).unwrap();
    let work = tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap();
    let data = work.path().join("data");
    let movies = work.path().join("Movies");
    let shows = work.path().join("Shows");
    let season = shows.join("Harbor/Season 01");
    fs::create_dir_all(&movies).unwrap();
    fs::create_dir_all(&season).unwrap();
    let movie = movies.join("Signal.mp4");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=480x270:r=24",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "30",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-threads",
                "2",
                "-b:v",
                "1500k",
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
            ])
            .arg(&movie)
            .status()
            .unwrap()
            .success()
    );
    fs::copy(&movie, season.join("Harbor S01E01.mp4")).unwrap();
    let sidecar = movies.join("Signal.en.srt");
    fs::write(&sidecar, LIBRARY).unwrap();
    #[cfg(unix)]
    let _read_only_movies = ReadOnly::new(&movies);

    let store = Store::open(&data).unwrap();
    store
        .add_user("operator", "subtitle-fixture-password", true)
        .unwrap();
    store
        .add_user("viewer", "subtitle-fixture-password", false)
        .unwrap();
    store
        .add_user("limited", "subtitle-fixture-password", true)
        .unwrap();
    let (_, admin) = store
        .sign_in("operator", "subtitle-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let (_, viewer) = store
        .sign_in("viewer", "subtitle-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let (limited, limited_token) = store
        .sign_in("limited", "subtitle-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    drop(store);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let provider = Arc::new(Provider {
        origin: origin.clone(),
        fail: AtomicBool::new(false),
        downloads: AtomicUsize::new(0),
    });
    let provider_router = Router::new()
        .fallback(subtitle_provider)
        .with_state(provider.clone());
    let provider_task =
        tokio::spawn(async move { axum::serve(listener, provider_router).await.unwrap() });
    let start = |directory: PathBuf, online: bool| {
        let movies = movies.clone();
        let shows = shows.clone();
        let origin = origin.clone();
        async move {
            let store = Arc::new(Store::open(&directory).unwrap());
            let remote = online.then(|| {
                OpenSubtitles::new(
                    format!("{origin}/api/").parse().unwrap(),
                    "fixture-api-key",
                    "fixture".into(),
                    "fixture-provider-password".into(),
                )
                .unwrap()
            });
            let catalogue =
                Catalog::configured(Some(&movies), Some(&shows), Vec::new(), &store, None, None)
                    .unwrap();
            let remux = Remux::open(&directory, None, false, store.clone(), None)
                .await
                .unwrap()
                .map(Arc::new);
            let web = env::var_os("JELLYFIN_QA_SUBTITLE_WEB").map(PathBuf::from);
            let state = api::State::new(
                store,
                catalogue,
                web,
                "Subtitles fixture".into(),
                remux,
                None,
                Default::default(),
            )
            .with_open_subtitles(remote);
            state.start_catalog();
            state.drain_catalog().await;
            (state.clone(), api::router(state))
        }
    };
    let (state, app) = start(data.clone(), true).await;
    let movies = read_json(&app, "/Items?Recursive=true&IncludeItemTypes=Movie", &admin).await;
    let id = movies["Items"][0]["Id"].as_str().unwrap();
    let path = format!("/Items/{id}");
    let subtitles = format!("/Videos/{id}/Subtitles");
    let search = format!("{path}/RemoteSearch/Subtitles");
    let views = read_json(&app, "/UserViews", &admin).await;
    let shows = views["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["Name"] == "Shows")
        .unwrap();
    assert_eq!(
        post_json(
            &app,
            &format!("/Users/{}/Policy", limited.id),
            &admin,
            json!({
                "IsAdministrator": true, "EnableAllFolders": false, "EnabledFolders": [shows["Id"]],
            })
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let state_before = read_json(&app, &path, &viewer).await;
    let indices = |detail: &Value| {
        detail["MediaStreams"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|stream| stream["JellyfinRustCanRemoveSubtitle"] != true)
            .map(|stream| stream["Index"].clone())
            .collect::<Vec<_>>()
    };
    let initial = indices(&state_before);
    assert_eq!(initial, vec![0, 1, 2]);
    assert_eq!(
        state_before["MediaStreams"][0]["JellyfinRustCanRemoveSubtitle"],
        false
    );
    assert!(state_before["MediaStreams"][0]["Path"].is_null());

    let upload = json!({"Data":STANDARD.encode(UPLOADED), "Language":"fre", "Format":"srt",
        "IsForced":true,"IsHearingImpaired":true});
    assert_eq!(
        post_json(&app, &subtitles, &limited_token, upload.clone())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_json(&app, &subtitles, &viewer, upload.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut invalid = upload.clone();
    invalid["Data"] = json!(STANDARD.encode(b"This is not SRT"));
    assert_eq!(
        post_json(&app, &subtitles, &admin, invalid).await.status(),
        StatusCode::BAD_REQUEST
    );
    let mut unsupported = upload.clone();
    unsupported["Format"] = json!("ass");
    assert_eq!(
        post_json(&app, &subtitles, &admin, unsupported)
            .await
            .status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        post_json(&app, &subtitles, &admin, upload).await.status(),
        StatusCode::NO_CONTENT
    );
    let after = read_json(&app, &path, &viewer).await;
    assert_eq!(indices(&after), initial);
    assert_eq!(
        &after["MediaStreams"].as_array().unwrap()[..initial.len()],
        state_before["MediaStreams"].as_array().unwrap()
    );
    let managed = after["MediaStreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["JellyfinRustCanRemoveSubtitle"] == true)
        .unwrap();
    let uploaded = managed["Index"].as_i64().unwrap();
    assert_eq!(managed["Language"], "fra");
    assert_eq!(managed["IsForced"], true);
    assert_eq!(managed["IsHearingImpaired"], true);
    assert_eq!(managed["Path"], "Managed subtitle 1.srt");
    assert_eq!(
        request(&app, "DELETE", &format!("{subtitles}/0"), &admin)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&app, "DELETE", &format!("{subtitles}/{uploaded}"), &viewer)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let track_url = |index| format!("/Videos/{id}/{id}/Subtitles/{index}/0/Stream.srt");
    let bytes = |index, token: &str| {
        let app = app.clone();
        let route = track_url(index);
        let token = token.to_owned();
        async move {
            let response = request(&app, "GET", &route, &token).await;
            assert_eq!(response.status(), StatusCode::OK);
            to_bytes(response.into_body(), MAX_SUBTITLE_BYTES as usize)
                .await
                .unwrap()
        }
    };
    assert_eq!(bytes(0, &viewer).await.as_ref(), LIBRARY.as_bytes());
    assert_eq!(bytes(uploaded, &viewer).await.as_ref(), UPLOADED.as_bytes());
    assert_eq!(
        request(&app, "GET", &track_url(uploaded), &limited_token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let profile = json!({
        "DirectPlayProfiles":[{"Type":"Video","Container":"mp4","VideoCodec":"h264","AudioCodec":"aac"}],
        "SubtitleProfiles":[{"Format":"vtt","Method":"External"}],
        "TranscodingProfiles":[{"Type":"Video","Protocol":"hls","Container":"mp4","Context":"Streaming","VideoCodec":"h264","AudioCodec":"aac"}]
    });
    for (cap, hls) in [(20_000_000, false), (500_000, true)] {
        for selected in [uploaded, -1] {
            let response = post_json(&app, &format!("{path}/PlaybackInfo"), &viewer, json!({
                "DeviceProfile":profile, "MaxStreamingBitrate":cap, "SubtitleStreamIndex":selected,
                "IsPlayback":true,
            })).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            let source = &body["MediaSources"][0];
            assert_eq!(source["SupportsDirectPlay"], !hls, "{body}");
            assert_eq!(source["DefaultSubtitleStreamIndex"], selected);
            if hls {
                assert!(source["TranscodingUrl"].as_str().unwrap().contains("m3u8"));
            }
            let track = source["MediaStreams"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["Index"] == uploaded)
                .unwrap();
            assert_eq!(track["DeliveryMethod"], "External");
            let route = track["DeliveryUrl"].as_str().unwrap();
            assert!(route.contains(&format!("/Subtitles/{uploaded}/0/")));
            let response = request(&app, "GET", route, &viewer).await;
            assert_eq!(response.status(), StatusCode::OK);
            let data = to_bytes(response.into_body(), 65536).await.unwrap();
            assert!(
                std::str::from_utf8(&data)
                    .unwrap()
                    .contains("Managed upload cue")
            );
        }
    }

    let perfect = format!("{search}/spa?isPerfectMatch=true");
    assert_eq!(
        request(&app, "GET", &perfect, &viewer).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        read_json(&app, &format!("{search}/jpn"), &admin).await,
        json!([])
    );
    let results = read_json(&app, &perfect, &admin).await;
    assert_eq!(results.as_array().unwrap().len(), 1);
    let choice = &results[0];
    assert_eq!(choice["ProviderName"], "Open Subtitles");
    assert_eq!(choice["IsHashMatch"], true);
    assert_eq!(
        read_json(&app, &format!("{search}/spa"), &admin)
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let remote = format!("{search}/{}", choice["Id"].as_str().unwrap());
    let episodes = read_json(
        &app,
        "/Items?Recursive=true&IncludeItemTypes=Episode",
        &admin,
    )
    .await;
    let episode = episodes["Items"][0]["Id"].as_str().unwrap();
    let wrong = format!(
        "/Items/{episode}/RemoteSearch/Subtitles/{}",
        choice["Id"].as_str().unwrap()
    );
    assert_eq!(
        read_json(
            &app,
            &format!("/Items/{episode}/RemoteSearch/Subtitles/spa"),
            &admin
        )
        .await
        .as_array()
        .unwrap()
        .len(),
        2
    );
    assert_eq!(
        request(&app, "POST", &wrong, &admin).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&app, "POST", &remote, &viewer).await.status(),
        StatusCode::FORBIDDEN
    );
    provider.fail.store(true, Ordering::Relaxed);
    assert_eq!(
        request(&app, "GET", &perfect, &admin).await.status(),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        request(&app, "POST", &remote, &admin).await.status(),
        StatusCode::BAD_GATEWAY
    );
    provider.fail.store(false, Ordering::Relaxed);
    assert_eq!(
        request(&app, "POST", &remote, &admin).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(provider.downloads.load(Ordering::Relaxed), 1);
    let downloaded = uploaded + 1;
    assert_eq!(bytes(downloaded, &viewer).await.as_ref(), REMOTE.as_bytes());
    assert_eq!(indices(&read_json(&app, &path, &viewer).await), initial);

    client_replay(&app, work.path(), id, downloaded).await;

    state.catalog_for_test().queue_scan(ScanStart::Scheduled);
    state.drain_catalog().await;
    assert_eq!(bytes(downloaded, &viewer).await.as_ref(), REMOTE.as_bytes());
    let backup = post_json(&app, "/Backup/Create", &admin, json!({})).await;
    assert_eq!(backup.status(), StatusCode::OK);
    let backup: Value =
        serde_json::from_slice(&to_bytes(backup.into_body(), 16384).await.unwrap()).unwrap();
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        let recovered = work.path().join("recovered");
        crate::backup::restore(Path::new(backup["Path"].as_str().unwrap()), &recovered).unwrap();
        let (restored, app) = start(recovered.clone(), false).await;
        let recovered_store = Store::open(&recovered).unwrap();
        let (_, new_token) = recovered_store
            .sign_in("viewer", "subtitle-fixture-password", &Default::default())
            .unwrap()
            .unwrap();
        let detail = read_json(&app, &path, &new_token).await;
        let track = detail["MediaStreams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|track| track["Index"] == downloaded)
            .unwrap();
        assert_eq!(track["Language"], "spa");
        assert_eq!(track["IsForced"], true);
        assert_eq!(track["IsHearingImpaired"], true);
        let response = request(&app, "GET", &track_url(downloaded), &new_token).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), 65536)
                .await
                .unwrap()
                .as_ref(),
            REMOTE.as_bytes()
        );
        restored.stop_catalog();
        restored.drain_catalog().await;
    }
    state.stop_catalog();
    state.drain_catalog().await;
    let (state, app) = start(data.clone(), true).await;
    let after = read_json(&app, &path, &viewer).await;
    assert_eq!(indices(&after), initial);
    for (index, expected) in [(uploaded, UPLOADED), (downloaded, REMOTE)] {
        let response = request(&app, "GET", &track_url(index), &viewer).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), 65536)
                .await
                .unwrap()
                .as_ref(),
            expected.as_bytes()
        );
        assert_eq!(
            request(&app, "DELETE", &format!("{subtitles}/{index}"), &admin)
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            request(&app, "GET", &track_url(index), &viewer)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(indices(&read_json(&app, &path, &viewer).await), initial);
    assert_eq!(fs::read_to_string(sidecar).unwrap(), LIBRARY);
    assert_eq!(
        fs::read_dir(data.join(MANAGED_SUBTITLE_DIR))
            .unwrap()
            .count(),
        0
    );
    state.stop_catalog();
    state.drain_catalog().await;
    provider_task.abort();
    assert!(provider_task.await.unwrap_err().is_cancelled());
}

async fn client_replay(app: &Router, scratch: &Path, item: &str, track: i64) {
    if env::var_os("JELLYFIN_QA_SUBTITLE_WEB").is_none()
        && env::var_os("JELLYFIN_QA_SUBTITLE_DESKTOP").is_none()
    {
        return;
    }
    let address = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", address.local_addr().unwrap());
    let app = app.clone();
    let serving = tokio::spawn(async move {
        axum::serve(
            address,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let qa = Path::new(env!("CARGO_MANIFEST_DIR")).join("../qa/server/managed_subtitles.py");
    let runner = env::var_os("JELLYFIN_QA_SUBTITLE_PYTHON").unwrap_or_else(|| "python3".into());
    let child = tokio::process::Command::new(runner)
        .arg(qa)
        .args([&origin, item, &track.to_string()])
        .arg(scratch)
        .kill_on_drop(true)
        .status();
    assert!(
        tokio::time::timeout(Duration::from_secs(135), child)
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    serving.abort();
}

#[cfg(unix)]
struct ReadOnly(PathBuf);

#[cfg(unix)]
impl ReadOnly {
    fn new(path: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
        Self(path.to_owned())
    }
}

#[cfg(unix)]
impl Drop for ReadOnly {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;

        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}
