use super::*;
use crate::{
    api,
    catalog::{Catalog, Library, LibrarySpec},
    store::{LibraryAccess, Store, UserPolicyUpdate},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Query, State},
    http::{HeaderMap, Request},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicUsize},
};
use tokio::net::TcpListener;
use tower::ServiceExt;

#[derive(Default)]
struct Fixture {
    revision: AtomicUsize,
    overloaded: AtomicBool,
    calls: Mutex<Vec<String>>,
}

fn png(color: [u8; 3]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 12, image::Rgb(color)))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

async fn provider(
    State(fixture): State<Arc<Fixture>>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let path = uri.path();
    fixture.calls.lock().unwrap().push(uri.to_string());
    if path.starts_with("/images/") {
        if headers.contains_key(reqwest::header::AUTHORIZATION) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        return ([("content-type", "image/png")], png([180, 30, 60])).into_response();
    }
    if headers
        .get(reqwest::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some("Bearer synthetic-test-read-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if fixture.overloaded.load(Ordering::Relaxed) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let revision = fixture.revision.load(Ordering::Relaxed);
    let body = match (path, query.get("query").map(String::as_str)) {
        ("/3/search/movie", Some("Moonstone")) if query["primary_release_year"] == "2024" => {
            json!({
                "results": [
                    {"id": 12, "title": "Moonstone", "release_date": "2005-01-01"},
                    {"id": 10, "title": "Moonstone Remastered", "original_title": "Moonstone",
                     "release_date": "2024-05-15", "overview": format!("Movie provider revision {revision}"),
                     "poster_path": "/movie.png", "backdrop_path": "/movie-backdrop.png"}
                ]
            })
        }
        ("/3/search/movie", Some("Beacon")) => json!({"results": [
            {"id": 20, "title": "Beacon", "overview": "Remote text", "poster_path": "/local-must-win.png"}
        ]}),
        ("/3/search/movie", Some("Twin")) => json!({"results": [
            {"id": 30, "title": "Twin", "release_date": "1992-01-01"},
            {"id": 31, "title": "Twin", "release_date": "2024-01-01"}
        ]}),
        ("/3/search/movie", Some("Retry")) => json!({"results": [
            {"id": 32, "title": "Retry", "overview": "Recovered"}
        ]}),
        ("/3/search/tv", Some("Lantern")) if query["first_air_date_year"] == "2024" => json!({
            "results": [{"id": 40, "name": "Lantern", "first_air_date": "2024-01-01",
                "overview": "Series summary", "poster_path": "/series.png"}]
        }),
        ("/3/tv/40/season/1", None) => json!({
            "id": 55, "name": "Book One", "overview": "Season summary", "poster_path": "/season.png",
            "episodes": [
                {"id": 67, "episode_number": 1, "name": "The Bell",
                 "overview": format!("Episode provider revision {revision}"), "still_path": "/episode.png"},
                {"id": 68, "episode_number": 2, "name": "Remote episode",
                 "overview": "Remote second summary", "still_path": "/local-must-win.png"}
            ]
        }),
        _ => json!({"results": []}),
    };
    axum::Json(body).into_response()
}

async fn request(app: &Router, method: &str, uri: &str, token: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("x-emby-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn read_json(app: &Router, uri: &str, token: &str) -> Value {
    let response = request(app, "GET", uri, token).await;
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    serde_json::from_slice(&to_bytes(response.into_body(), 256 * 1024).await.unwrap()).unwrap()
}

async fn detail(app: &Router, id: &Value, token: &str) -> Value {
    read_json(app, &format!("/Items/{}", id.as_str().unwrap()), token).await
}

async fn refreshed(app: &Router, id: &Value, token: &str, value: &str) {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if detail(app, id, token).await["Overview"] == value {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scan_and_item_refresh_publish_scoped_metadata_and_reuse_it_after_restart() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    fs::create_dir_all(&target).unwrap();
    let work = tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap();
    let data = work.path().join("data");
    let movies = work.path().join("Movies");
    let beacon = movies.join("Beacon");
    let anime = work.path().join("Anime");
    let episodes = anime.join("Lantern (2024)/Season 01");
    fs::create_dir_all(&beacon).unwrap();
    fs::create_dir_all(&episodes).unwrap();
    let movie = movies.join("Moonstone (2024).mp4");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=black:s=64x48:r=8",
                "-t",
                "1",
                "-c:v",
                "libx264",
                "-threads",
                "1",
            ])
            .arg(&movie)
            .status()
            .unwrap()
            .success()
    );
    let clips = [
        beacon.join("Beacon.mp4"),
        movies.join("Twin.mp4"),
        episodes.join("Lantern S01E01.mp4"),
        episodes.join("Lantern S01E02.mp4"),
    ];
    for path in &clips {
        fs::copy(&movie, path).unwrap();
    }
    fs::write(
        beacon.join("movie.nfo"),
        "<movie><title>Local Beacon</title><plot>Local plot</plot></movie>",
    )
    .unwrap();
    fs::write(beacon.join("poster.png"), png([20, 200, 30])).unwrap();
    fs::write(clips[3].with_extension("nfo"),
        "<episodedetails><title>Local episode</title><plot>Local episode plot</plot></episodedetails>").unwrap();
    fs::write(
        episodes.join("Lantern S01E02-thumb.png"),
        png([25, 140, 10]),
    )
    .unwrap();

    let fixture = Arc::new(Fixture::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let provider_app = Router::new().fallback(provider).with_state(fixture.clone());
    let provider_task =
        tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let tmdb = || {
        Tmdb::new(
            &data,
            "synthetic-test-read-token",
            format!("{origin}/3/").parse().unwrap(),
            format!("{origin}/images/").parse().unwrap(),
        )
        .unwrap()
    };
    let start = || async {
        let store = Arc::new(Store::open(&data).unwrap());
        let provider = tmdb();
        let catalog = Catalog::configured(
            Some(&movies),
            None,
            store.libraries().unwrap(),
            &store,
            None,
            Some(&provider),
        )
        .unwrap();
        let state = api::State::new(
            store.clone(),
            catalog,
            None,
            "TMDb fixture".into(),
            None,
            Some(provider),
        );
        state.start_catalog();
        state.drain_catalog().await;
        (store, state.clone(), api::router(state))
    };
    let store = Store::open(&data).unwrap();
    store
        .add_user("operator", "test-fixture-password", true)
        .unwrap();
    store
        .add_user("anime-viewer", "test-fixture-password", false)
        .unwrap();
    store
        .add_library(&LibrarySpec {
            name: "Anime".into(),
            kind: Library::Shows,
            path: anime.clone(),
        })
        .unwrap();
    let (operator, admin) = store
        .sign_in("operator", "test-fixture-password")
        .unwrap()
        .unwrap();
    let (account, viewer) = store
        .sign_in("anime-viewer", "test-fixture-password")
        .unwrap()
        .unwrap();
    let local_poster = beacon.join("poster.png");
    let mut permissions = fs::metadata(&local_poster).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&local_poster, permissions).unwrap();
    let (_, state, app) = start().await;
    assert!(
        fixture.calls.lock().unwrap().is_empty(),
        "startup is cache-only"
    );
    let views = read_json(&app, "/UserViews", &admin).await;
    let anime_id = views["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["Name"] == "Anime")
        .unwrap()["Id"]
        .as_str()
        .unwrap();
    store
        .set_user_policy(
            &store.authorize(&admin).unwrap().unwrap(),
            &account.id,
            &UserPolicyUpdate {
                libraries: Some(LibraryAccess::Only([anime_id.to_owned()].into())),
                ..Default::default()
            },
        )
        .unwrap();
    let read_rows = |types| format!("/Items?Recursive=true&IncludeItemTypes={types}");
    let row = |rows: &Value, name: &str| -> Value {
        rows["Items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["Name"] == name)
            .unwrap_or_else(|| panic!("missing {name} in {rows}"))
            .clone()
    };
    let before = read_json(&app, &read_rows("Movie"), &admin).await;
    let movie_id = row(&before, "Moonstone")["Id"].clone();
    let playback = format!("/Items/{}/PlaybackInfo", movie_id.as_str().unwrap());
    let source_before = read_json(&app, &playback, &admin).await["MediaSources"].clone();
    store
        .set_favorite(&operator.id, movie_id.as_str().unwrap(), true)
        .unwrap();
    let scan = |app: Router, state: api::State, admin: String| async move {
        assert_eq!(
            request(&app, "POST", "/Library/Refresh", &admin)
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        tokio::time::timeout(Duration::from_secs(15), state.drain_catalog())
            .await
            .unwrap();
    };
    scan(app.clone(), state.clone(), admin.clone()).await;
    let movies_rows = read_json(&app, &read_rows("Movie"), &admin).await;
    let movie_row = row(&movies_rows, "Moonstone Remastered");
    assert_eq!(movie_row["Id"], movie_id);
    assert_eq!(movie_row["ProviderIds"]["Tmdb"], "10");
    assert_eq!(movie_row["Overview"], "Movie provider revision 0");
    assert_eq!(movie_row["UserData"]["IsFavorite"], true);
    assert_eq!(
        read_json(&app, &playback, &admin).await["MediaSources"],
        source_before
    );
    assert_eq!(movie_row["BackdropImageTags"].as_array().unwrap().len(), 1);
    let local = row(&movies_rows, "Local Beacon");
    assert_eq!(local["Overview"], "Local plot");
    assert!(row(&movies_rows, "Twin")["ProviderIds"]["Tmdb"].is_null());
    let shows = read_json(&app, &read_rows("Series,Season,Episode"), &viewer).await;
    assert_eq!(row(&shows, "Lantern")["Overview"], "Series summary");
    assert_eq!(row(&shows, "Book One")["ProviderIds"]["Tmdb"], "55");
    let episode = row(&shows, "The Bell");
    let episode_id = &episode["Id"];
    assert_eq!(episode["SeasonName"], "Book One");
    assert_eq!(episode["Overview"], "Episode provider revision 0");
    assert_eq!(
        row(&shows, "Local episode")["Overview"],
        "Local episode plot"
    );
    let artwork =
        |item: &Value, name| format!("/Items/{}/Images/{name}", item["Id"].as_str().unwrap());
    let movie_art = artwork(&movie_row, "Primary");
    let backdrop = artwork(&movie_row, "Backdrop/0");
    for uri in [&movie_art, &backdrop] {
        assert_eq!(
            request(&app, "GET", uri, &viewer).await.status(),
            StatusCode::NOT_FOUND
        );
        let image = request(&app, "GET", uri, &admin).await;
        assert_eq!(image.status(), StatusCode::OK);
        assert_eq!(image.headers()["content-type"], "image/png");
        assert_eq!(
            &to_bytes(image.into_body(), IMAGE_BYTES).await.unwrap()[..],
            png([180, 30, 60])
        );
    }
    let small = request(&app, "GET", &format!("{movie_art}?maxWidth=4"), &admin).await;
    assert_eq!(small.status(), StatusCode::OK);
    let encoded = to_bytes(small.into_body(), IMAGE_BYTES).await.unwrap();
    let decoded = image::load_from_memory(&encoded).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (4, 6));
    for (item, token, color) in [
        (&local, &admin, [20, 200, 30]),
        (&episode, &viewer, [180, 30, 60]),
    ] {
        let image = request(&app, "GET", &artwork(item, "Primary"), token).await;
        assert_eq!(image.status(), StatusCode::OK);
        assert_eq!(
            &to_bytes(image.into_body(), IMAGE_BYTES).await.unwrap()[..],
            png(color)
        );
    }
    let calls = fixture.calls.lock().unwrap().clone();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.starts_with("/3/tv/40/season/1"))
            .count(),
        1
    );
    assert!(calls.iter().all(|call| !call.contains("local-must-win")));
    scan(app.clone(), state.clone(), admin.clone()).await;
    assert_eq!(
        *fixture.calls.lock().unwrap(),
        calls,
        "fresh positive and negative cache"
    );

    fixture.revision.store(1, Ordering::Relaxed);
    for (id, overview) in [
        (&movie_id, "Movie provider revision 1"),
        (episode_id, "Episode provider revision 1"),
    ] {
        let uri = format!(
            "/Items/{}/Refresh?metadataRefreshMode=Default&imageRefreshMode=Default",
            id.as_str().unwrap()
        );
        assert_eq!(
            request(&app, "POST", &uri, &viewer).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(&app, "POST", &uri, &admin).await.status(),
            StatusCode::NO_CONTENT
        );
        refreshed(&app, id, &admin, overview).await;
    }
    let previous = fixture.calls.lock().unwrap().len();
    fixture.overloaded.store(true, Ordering::Relaxed);
    fs::copy(&movie, movies.join("Retry.mp4")).unwrap();
    fs::copy(&movie, movies.join("Would Also Look Up.mp4")).unwrap();
    scan(app.clone(), state.clone(), admin.clone()).await;
    assert_eq!(
        fixture.calls.lock().unwrap().len(),
        previous + 1,
        "one request on provider failure"
    );
    assert_eq!(
        detail(&app, &movie_id, &admin).await["Overview"],
        "Movie provider revision 1"
    );
    assert!(
        row(&read_json(&app, &read_rows("Movie"), &admin).await, "Retry")["Overview"].is_null()
    );
    fixture.overloaded.store(false, Ordering::Relaxed);
    scan(app.clone(), state.clone(), admin.clone()).await;
    assert_eq!(
        row(&read_json(&app, &read_rows("Movie"), &admin).await, "Retry")["Overview"],
        "Recovered"
    );
    state.stop_catalog();
    drop(app);
    drop(state);
    let previous = fixture.calls.lock().unwrap().len();
    let (_, state, app) = start().await;
    assert_eq!(fixture.calls.lock().unwrap().len(), previous);
    assert_eq!(
        detail(&app, &movie_id, &admin).await["Overview"],
        "Movie provider revision 1"
    );
    assert_eq!(
        detail(&app, episode_id, &viewer).await["Overview"],
        "Episode provider revision 1"
    );
    assert!(store.watch(&operator.id).unwrap()[movie_id.as_str().unwrap()].favorite);
    assert_eq!(
        read_json(&app, &playback, &admin).await["MediaSources"],
        source_before
    );
    assert_eq!(
        request(&app, "GET", &movie_art, &admin).await.status(),
        StatusCode::OK
    );
    state.stop_catalog();
    provider_task.abort();
    let _ = provider_task.await;
}

#[test]
fn provider_artwork_paths_stay_on_the_image_cdn() {
    for path in [
        "/../bad.png",
        "//host.jpg",
        "/%2f.png",
        "https://host/a.png",
        "/file.svg",
    ] {
        assert_eq!(image_path(path), None);
    }
    assert_eq!(image_path("/A_bc-4.jpg"), Some(("A_bc-4.jpg", "jpg")));
}
