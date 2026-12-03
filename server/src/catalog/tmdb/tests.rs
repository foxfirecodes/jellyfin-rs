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
    collections::{BTreeMap, HashMap},
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicUsize},
};
use tokio::net::TcpListener;
use tower::ServiceExt;

mod repair;

#[derive(Default)]
struct Fixture {
    revision: AtomicUsize,
    overloaded: AtomicBool,
    malformed_season_art: AtomicBool,
    calls: Mutex<Vec<String>>,
    movie_results: HashMap<(&'static str, u16), Vec<Value>>,
}

const RELEASE: &str =
    "KPop Demon Hunters (2025) (1080p BluRay x265 10bit EAC3 Atmos 7.1 Celdra) [QxR]";

pub(in crate::catalog) fn png(color: [u8; 3]) -> Vec<u8> {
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
        if path.ends_with("/season.png") && fixture.malformed_season_art.load(Ordering::Relaxed) {
            return ([("content-type", "image/png")], b"broken artwork").into_response();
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
    if path == "/3/search/movie"
        && let Some(title) = query.get("query")
        && let Some(year) = query
            .get("primary_release_year")
            .and_then(|year| year.parse().ok())
        && let Some(results) = fixture.movie_results.get(&(title.as_str(), year))
    {
        return axum::Json(json!({"results": results})).into_response();
    }
    let revision = fixture.revision.load(Ordering::Relaxed);
    let body = match (path, query.get("query").map(String::as_str)) {
        ("/3/search/movie", Some("KPop Demon Hunters"))
            if query.get("primary_release_year").map(String::as_str) == Some("2025") =>
        {
            json!({"results": [
                {"id": 103, "title": "KPop Demon Hunters", "release_date": "2024-01-01"},
                {"id": 803796, "title": "KPop Demon Hunters", "release_date": "2025-06-20",
                 "overview": format!("KPop provider fixture revision {revision}"), "poster_path": "/kpop.png",
                 "backdrop_path": "/kpop-backdrop.png"},
                {"id": 104, "title": "KPop Demon Hunters Sing Along", "release_date": "2025-08-01"}
            ]})
        }
        ("/3/search/movie", Some("The Man Who Knew Too Much"))
            if query.get("primary_release_year").map(String::as_str) == Some("1956") =>
        {
            json!({"results": [
                {"id": 111, "title": "The Man Who Knew Too Much", "release_date": "1934-01-01"},
                {"id": 112, "title": "The Man Who Knew Too Much", "release_date": "1956-01-01"}
            ]})
        }
        ("/3/search/movie", Some("Moonstone")) if query["primary_release_year"] == "2024" => {
            json!({
                "results": [
                    {"id": 12, "title": "Moonstone", "release_date": "2005-01-01"},
                    {"id": 10, "title": "Moonstone Remastered", "original_title": "Moonstone",
                     "release_date": "2024-05-15", "overview": format!("Movie provider revision {revision}"),
                     "poster_path": "/movie.jpg", "backdrop_path": "/movie-backdrop.png"}
                ]
            })
        }
        ("/3/search/movie", Some("Beacon")) => json!({"results": [
            {"id": 20, "title": "Beacon", "overview": "Remote text", "poster_path": "/local-must-win.png", "backdrop_path": "/beacon.png"}
        ]}),
        ("/3/search/movie", Some("Twin")) => json!({"results": [
            {"id": 30, "title": "Twin", "release_date": "1992-01-01"},
            {"id": 31, "title": "Twin", "release_date": "2024-01-01"}
        ]}),
        ("/3/search/movie", Some("Retry")) => json!({"results": [
            {"id": 32, "title": "Retry", "overview": "Recovered"}
        ]}),
        ("/3/movie/20", None) => json!({"id":20, "title":"Beacon", "overview":"Remote text",
            "poster_path":"/local-must-win.png", "backdrop_path":"/beacon.png"}),
        ("/3/movie/112", None) => json!({"id":112, "title":"The Man Who Knew Too Much",
            "release_date":"1956-01-01", "overview":"Repaired missing plot", "poster_path":"/man.png"}),
        ("/3/movie/16001", None) => json!({"id":16001, "title":"Lantern at Noon",
            "release_date":"1956-09-03", "overview":"Selected provider plot", "poster_path":"/lantern-noon.png"}),
        ("/3/search/movie", Some("Lantern at Noon")) => json!({"results":[
            {"id":16001, "title":"Lantern at Noon", "release_date":"1956-09-03",
             "overview":"Selected provider plot", "poster_path":"/lantern-noon.png"}
        ]}),
        ("/3/tv/16000", None) => json!({"id":16000, "name":"Wrong Harbor",
            "first_air_date":"2020-01-02", "overview":"Wrong show plot"}),
        ("/3/tv/16002", None) => json!({"id":16002, "name":"Restored Harbor",
            "first_air_date":"2021-01-02", "overview":"Selected show plot", "poster_path":"/restored.png"}),
        ("/3/tv/16002/season/1", None) => json!({"id":16003, "episodes":[
            {"id":16004, "episode_number":1, "name":"Harbor pilot", "overview":"First episode"}
        ]}),
        ("/3/search/tv", Some("Restored Harbor")) => json!({"results":[
            {"id":16002, "name":"Restored Harbor", "first_air_date":"2021-01-02",
             "overview":"Selected show plot", "poster_path":"/restored.png"}
        ]}),
        ("/3/movie/16500", None) => return StatusCode::NOT_FOUND.into_response(),
        ("/3/search/movie", Some("Timer Harbor")) => json!({"results":[
            {"id":450, "title":"Timer Harbor",
             "overview":if revision > 1 {"Explicitly replaced synopsis"} else {"Healthy synopsis"},
             "poster_path":"/timer-harbor.png"}
        ]}),
        ("/3/movie/450", None) => json!({"id":450, "title":"Timer Harbor",
            "overview":"Explicitly replaced synopsis", "poster_path":"/timer-harbor.png"}),
        ("/3/search/movie", Some("Timer Missing")) => json!({"results":[
            {"id":451, "title":"Timer Missing", "poster_path":"/timer-missing.png"}
        ]}),
        ("/3/movie/451", None) => json!({"id":451, "title":"Timer Missing",
            "overview":"Filled synopsis", "poster_path":"/timer-missing.png"}),
        ("/3/search/movie", Some("Timer Retry")) if revision > 0 => json!({"results":[
            {"id":452, "title":"Timer Retry", "overview":"Later match", "poster_path":"/timer-retry.png"}
        ]}),
        ("/3/search/movie", Some("Timer New")) => json!({"results":[
            {"id":453, "title":"Timer New", "overview":"New synopsis", "poster_path":"/timer-new.png"}
        ]}),
        ("/3/search/tv", Some("Lantern")) if query["first_air_date_year"] == "2024" => json!({
            "results": [
                {"id": 39, "name": "Lantern", "first_air_date": "2024-01-01", "origin_country": ["GB"]},
                {"id": 41, "name": "Lantern", "first_air_date": "2024-02-01", "origin_country": ["US"]},
                {"id": 40, "name": "Lantern", "first_air_date": "2024-01-01", "origin_country": ["US"],
                 "overview": "Series summary", "poster_path": "/series.png"}
            ]
        }),
        ("/3/tv/40", None) => json!({"id":40, "number_of_seasons":1,
            "seasons":[{"season_number":1,"episode_count":2}]}),
        ("/3/tv/41", None) => json!({"id":41, "number_of_seasons":1,
            "seasons":[{"season_number":1,"episode_count":1}]}),
        ("/3/search/tv", Some("Regional Harbor")) if query["first_air_date_year"] == "2017" => {
            if query.get("page").is_some_and(|page| page == "2") {
                json!({"total_pages":2,"results":[{"id":47,"name":"Harbor Patrol",
                    "first_air_date":"2017-05-11","overview":"Alternate group synopsis"}]})
            } else {
                json!({"total_pages":2,"results":[{"id":46,"name":"Harbor Restaurant",
                    "first_air_date":"2017-01-04"}]})
            }
        }
        ("/3/tv/46/alternative_titles", None) => json!({"id":46,"results":[]}),
        ("/3/tv/47/alternative_titles", None) => json!({"id":47,"results":[
            {"title":"Regional Harbor","iso_3166_1":"US"}
        ]}),
        ("/3/tv/47/season/1", None) => json!({"id":48,"episodes":[
            {"id":49,"episode_number":1,"name":"First Harbor","overview":"The first plot"},
            {"id":50,"episode_number":2,"name":"Second Harbor","overview":"The second plot"}
        ]}),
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

pub(in crate::catalog) async fn request(
    app: &Router,
    method: &str,
    uri: &str,
    token: &str,
) -> Response {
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

pub(in crate::catalog) async fn read_json(app: &Router, uri: &str, token: &str) -> Value {
    let response = request(app, "GET", uri, token).await;
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    serde_json::from_slice(&to_bytes(response.into_body(), 256 * 1024).await.unwrap()).unwrap()
}

pub(in crate::catalog) async fn post_json(
    app: &Router,
    uri: &str,
    token: &str,
    data: Value,
) -> Response {
    app.clone()
        .oneshot(
            Request::post(uri)
                .header("x-emby-token", token)
                .header("content-type", "application/json")
                .body(Body::from(data.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

pub(in crate::catalog) async fn detail(app: &Router, id: &Value, token: &str) -> Value {
    read_json(app, &format!("/Items/{}", id.as_str().unwrap()), token).await
}

async fn refreshed(app: &Router, id: &Value, token: &str, value: &str) {
    tokio::time::timeout(Duration::from_secs(15), async {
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
    let episodes = anime.join("Lantern (US) (2024)/Season 01");
    let other_show = anime.join("Unrecognized Directory/Season 01");
    fs::create_dir_all(&beacon).unwrap();
    fs::create_dir_all(&episodes).unwrap();
    fs::create_dir_all(&other_show).unwrap();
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
        other_show.join("Regional.Harbor.2017.S01E01.mp4"),
        other_show.join("Regional Harbor (2017) S01E02.mp4"),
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

    let fixture = Arc::new(Fixture {
        malformed_season_art: AtomicBool::new(true),
        ..Fixture::default()
    });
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
            Default::default(),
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
        .add_library(
            &LibrarySpec {
                name: "Anime".into(),
                kind: Library::Shows,
                path: anime.clone(),
            },
            None,
        )
        .unwrap();
    let (operator, admin) = store
        .sign_in("operator", "test-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let (account, viewer) = store
        .sign_in("anime-viewer", "test-fixture-password", &Default::default())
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
    assert_eq!(row(&shows, "Lantern")["ProviderIds"]["Tmdb"], "40");
    assert_eq!(row(&shows, "Harbor Patrol")["ProviderIds"]["Tmdb"], "47");
    assert_eq!(row(&shows, "Second Harbor")["Overview"], "The second plot");
    assert_eq!(row(&shows, "Book One")["ProviderIds"]["Tmdb"], "55");
    assert!(row(&shows, "Book One")["ImageTags"]["Primary"].is_null());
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
    assert!(calls.iter().any(|call| call == "/3/tv/41"));
    assert!(calls.iter().all(|call| call != "/3/tv/39"));
    assert!(
        calls
            .iter()
            .any(|call| call.contains("Regional+Harbor") && call.contains("page=2"))
    );
    fixture.malformed_season_art.store(false, Ordering::Relaxed);
    scan(app.clone(), state.clone(), admin.clone()).await;
    let retried = fixture.calls.lock().unwrap().clone();
    assert_eq!(
        &retried[calls.len()..],
        ["/images/w500/season.png"],
        "reuse existing results and retry the broken artwork"
    );
    let calls = retried;

    let movies_id = row(&views, "Movies")["Id"].as_str().unwrap().to_owned();
    let refresh_library = |mode: &str, replace: bool| {
        let uri = format!(
            "/Items/{movies_id}/Refresh?metadataRefreshMode={mode}&imageRefreshMode={mode}&ReplaceAllMetadata={replace}"
        );
        let catalog = state.catalog_for_test();
        let mut jobs = catalog.item_refreshes.subscribe();
        let app = &app;
        let admin = &admin;
        async move {
            assert_eq!(
                request(app, "POST", &uri, admin).await.status(),
                StatusCode::NO_CONTENT
            );
            tokio::time::timeout(
                Duration::from_secs(15),
                jobs.wait_for(|jobs| !jobs.active_library && jobs.pending.is_empty()),
            )
            .await
            .unwrap()
            .unwrap();
        }
    };
    refresh_library("Default", false).await;
    assert_eq!(*fixture.calls.lock().unwrap(), calls);
    fixture.revision.store(2, Ordering::Relaxed);
    refresh_library("FullRefresh", false).await;
    assert_eq!(
        detail(&app, &movie_id, &admin).await["Overview"],
        "Movie provider revision 0"
    );
    let after_missing = fixture.calls.lock().unwrap().clone();
    assert!(
        after_missing[calls.len()..]
            .iter()
            .all(|call| !call.contains("Moonstone"))
    );
    refresh_library("FullRefresh", true).await;
    assert_eq!(
        detail(&app, &movie_id, &admin).await["Overview"],
        "Movie provider revision 2"
    );
    assert_eq!(
        detail(&app, episode_id, &viewer).await["Overview"],
        "Episode provider revision 0"
    );
    assert_eq!(
        detail(&app, &local["Id"], &admin).await["Overview"],
        "Local plot"
    );
    assert!(
        fixture.calls.lock().unwrap()[after_missing.len()..]
            .iter()
            .all(|call| call.contains("/search/movie"))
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

#[test]
fn provider_order_keeps_the_first_equally_ranked_movie() {
    let response = serde_json::from_value(json!({"results":[
        {"id":819990, "title":"Unrelated Current", "release_date":"2022-01-01"},
        {"id":819991, "title":"Copper Current", "release_date":"2021-12-01"},
        {"id":819992, "title":"Copper Current", "release_date":"2022-01-01"}
    ]}))
    .unwrap();
    assert_eq!(
        provider_order_match(response, "Copper Current", 2022)
            .unwrap()
            .id,
        819991
    );
}

#[tokio::test]
async fn recovers_only_movies_supported_by_complete_results_and_independent_evidence() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    let work = tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let service = Router::new().fallback(
        |uri: axum::http::Uri, Query(query): Query<HashMap<String, String>>| async move {
            let movie = |id, title, date| json!({"id": id, "title":title, "release_date":date});
            axum::Json(match uri.path() {
                "/3/search/movie" if query.get("page").map(String::as_str) == Some("2") => {
                    let candidate = if query["query"] == "Clear Crossing" {
                        movie(810003, "Different Crossing", "2021-08-08")
                    } else {
                        movie(810003, "Crowded Crossing", "2021-08-08")
                    };
                    json!({"total_pages":2,"total_results":3,"results":[candidate]})
                }
                "/3/search/movie" => {
                    assert!(!query.contains_key("primary_release_year"));
                    let title = &query["query"];
                    let results = [movie(810004, title, "2020-12-18")];
                    json!({"total_pages":1,"total_results":1,"results":results})
                }
                "/3/movie/810001" => json!({"id":810001,"runtime":100}),
                "/3/movie/810002" => json!({"id":810002,"runtime":10}),
                "/3/movie/810003" => json!({"id":810003,"runtime":101}),
                "/3/movie/810004" if query.contains_key("append_to_response") => json!({
                    "id":810004,"runtime":86, "release_dates":{"results":[{"release_dates":[
                        {"type":3,"release_date":"2021-02-23T00:00:00.000Z"}
                    ]}]}
                }),
                _ => panic!("unexpected fixture route"),
            })
        },
    );
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let provider = Tmdb::new(
        work.path(),
        "synthetic-runtime-test",
        format!("{origin}/3/").parse().unwrap(),
        format!("{origin}/images/").parse().unwrap(),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let pass = provider.pass(Lookup::Due, &cancel);
    for (title, minutes, expected) in [
        ("Clear Crossing", 100, Ok(810001)),
        ("Clear Crossing", 10, Ok(810002)),
        ("Crowded Crossing", 100, Err("ambiguous")),
    ] {
        let response = serde_json::from_value(json!({
            "total_pages":2, "total_results":3, "results":[
                {"id":810002,"title":title,"release_date":"2021-01-11"},
                {"id":810001,"title":title,"release_date":"2021-04-24"}
            ]
        }))
        .unwrap();
        assert_eq!(
            pass.match_movie(
                response,
                &[("query", title), ("primary_release_year", "2021")],
                title,
                2021,
                minutes * 60 * TICKS_PER_SECOND
            )
            .await
            .unwrap()
            .map(|movie| movie.id),
            expected
        );
    }
    let none =
        serde_json::from_value(json!({"results":[],"total_results":0,"total_pages":0})).unwrap();
    assert_eq!(
        pass.match_movie(
            none,
            &[
                ("query", "Winter Lightway"),
                ("primary_release_year", "2021")
            ],
            "Winter Lightway",
            2021,
            88 * 60 * TICKS_PER_SECOND
        )
        .await
        .unwrap()
        .map(|movie| movie.id),
        Ok(810004)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn movie_release_evidence_survives_lookup_and_restart() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    let work = tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap();
    let data = work.path().join("data");
    let movies = work.path().join("Movies");
    fs::create_dir(&movies).unwrap();
    let candidate = |id, title: &str, year| {
        json!({
            "id": id, "title": title, "release_date": format!("{year}-06-15"),
            "overview": format!("Fixture overview {id}"), "poster_path": format!("/audit-{id}.png")
        })
    };
    let fixture = Arc::new(Fixture {
        movie_results: [
            (
                ("Harbor Signal After the Gale II", 2018),
                vec![
                    candidate(910001, "Harbor Signal: After the Gale II", 2020),
                    candidate(910002, "Harbor Signal – After the Gale II", 2018),
                    candidate(910003, "Harbor Signal: After the Gale II Retold", 2018),
                ],
            ),
            (
                ("Dusk Station Part 2", 2020),
                vec![
                    candidate(910004, "Dusk Station Part II", 2020),
                    candidate(910005, "Dusk Station: Part 2", 2020),
                ],
            ),
            (
                ("Glass Horizon", 1996),
                vec![
                    candidate(910006, "Glass Horizon", 2016),
                    candidate(910007, "Glass Horizon", 1996),
                ],
            ),
            (
                ("Amber Current", 2023),
                vec![
                    candidate(910008, "Amber Current", 2023),
                    candidate(910009, "Amber Current", 2023),
                ],
            ),
            (
                ("Amber Current North Watch", 2023),
                vec![
                    candidate(910010, "Amber Current: North Watch", 2004),
                    candidate(910011, "Amber Current: North Watch", 2023),
                ],
            ),
            (
                ("The Iris Channel", 2022),
                vec![candidate(910012, "The Iris Channel", 2022)],
            ),
            (
                ("Split Reef", 2019),
                vec![
                    candidate(910013, "Split Reef", 2019),
                    candidate(910014, "Split Reef", 2019),
                ],
            ),
            (
                ("Quiet Circuit", 2021),
                vec![candidate(910015, "Unrelated Orbit", 2021)],
            ),
            (
                ("Café Cendre", 2017),
                vec![
                    candidate(910016, "Cafe Cendre", 2017),
                    candidate(910017, "Café Cendre", 2017),
                ],
            ),
        ]
        .into(),
        ..Fixture::default()
    });
    let movies_to_check = [
        (
            "Harbor.Signal - After_the Gale II (2018) [2160p WEB-DL DDP5.1 x265].mp4",
            2018,
            Some(910002),
        ),
        (
            "Dusk.Station.Part.2.2020.1080p.BluRay.x265.mp4",
            2020,
            Some(910005),
        ),
        (
            "Glass Horizon (1996)/Glass Horizon [1080p WEBRip].mp4",
            1996,
            Some(910007),
        ),
        (
            "Amber Current (2023)/Amber Current - North Watch [1080p HEVC AAC].mp4",
            2023,
            Some(910011),
        ),
        (
            "Iris Channel (2014)/The Iris Channel (2022) [1080p x265].mp4",
            2022,
            Some(910012),
        ),
        ("Split Reef (2019) [1080p BluRay].mp4", 2019, None),
        ("Quiet Circuit (2021) [720p WEB-DL].mp4", 2021, None),
        ("Cafe\u{301}.Cendre (2017) 1080p.mp4", 2017, Some(910017)),
        ("Kept Signal (2003).mp4", 2003, Some(910018)),
    ];
    let clip = work.path().join("sample.mp4");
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
                "1"
            ])
            .arg(&clip)
            .status()
            .unwrap()
            .success()
    );
    for (relative, ..) in movies_to_check {
        let path = movies.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(&clip, &path).unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let provider_app = Router::new().fallback(provider).with_state(fixture.clone());
    tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let make_provider = || {
        Tmdb::new(
            &data,
            "synthetic-test-read-token",
            format!("{origin}/3/").parse().unwrap(),
            format!("{origin}/images/").parse().unwrap(),
        )
        .unwrap()
    };
    let store = Arc::new(Store::open(&data).unwrap());
    store
        .add_user("auditor", "synthetic-audit-password", true)
        .unwrap();
    let (account, token) = store
        .sign_in("auditor", "synthetic-audit-password", &Default::default())
        .unwrap()
        .unwrap();
    let provider = make_provider();
    let v2 = |title, year| {
        stable_id(
            "tmdb-title-v2",
            format!("movie\0{title}\0Some({year})").as_bytes(),
        )
    };
    fs::write(
        provider
            .cache
            .join(format!("{}.json", v2("dusk station part 2", 2020))),
        "null",
    )
    .unwrap();
    fs::write(
        provider
            .cache
            .join(format!("{}.json", v2("kept signal", 2003))),
        serde_json::to_vec(&candidate(910018, "Kept Signal", 2003)).unwrap(),
    )
    .unwrap();
    let start = |provider: Tmdb| {
        let catalog = Catalog::configured(
            Some(&movies),
            None,
            Vec::new(),
            &store,
            None,
            Some(&provider),
        )
        .unwrap();
        api::State::new(
            store.clone(),
            catalog,
            None,
            "Movie matching fixture".into(),
            None,
            Some(provider),
            Default::default(),
        )
    };
    let state = start(provider);
    let app = api::router(state.clone());
    state.start_catalog();
    state.drain_catalog().await;
    assert!(fixture.calls.lock().unwrap().is_empty());
    assert_eq!(
        request(&app, "POST", "/Library/Refresh", &token)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    state.drain_catalog().await;
    let movie_queries = || {
        fixture
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|call| {
                let url = Url::parse(&format!("{origin}{call}")).unwrap();
                if url.path() != "/3/search/movie" {
                    return None;
                }
                let fields: HashMap<_, _> = url.query_pairs().collect();
                if fields.contains_key("year") {
                    return None;
                }
                Some((
                    fields["query"].to_string(),
                    fields.get("primary_release_year").map(ToString::to_string),
                ))
            })
            .collect::<Vec<_>>()
    };
    let queries = movie_queries();
    let fallback_queries = fixture
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter_map(|call| {
            let url = Url::parse(&format!("{origin}{call}")).unwrap();
            let fields: HashMap<_, _> = url.query_pairs().collect();
            fields
                .contains_key("year")
                .then(|| fields["query"].to_string())
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fallback_queries,
        ["Quiet Circuit".to_owned(), "Split Reef".to_owned()].into()
    );
    let actual: std::collections::BTreeSet<_> = queries.iter().cloned().collect();
    let expected = fixture
        .movie_results
        .keys()
        .copied()
        .chain([("Iris Channel", 2022)])
        .map(|(title, year)| (title.to_owned(), Some(year.to_string())))
        .collect();
    assert_eq!(
        actual, expected,
        "the actual provider query and year for each attempt"
    );
    assert_eq!(
        actual.len(),
        queries.len(),
        "only distinct evidence triggers a lookup"
    );
    let amber: Vec<_> = queries
        .iter()
        .filter(|(title, _)| title.starts_with("Amber Current"))
        .collect();
    assert_eq!(
        amber
            .iter()
            .map(|(title, _)| title.as_str())
            .collect::<Vec<_>>(),
        ["Amber Current", "Amber Current North Watch"]
    );

    let views = read_json(&app, "/UserViews", &token).await;
    let library = views["Items"][0]["Id"].as_str().unwrap().to_owned();
    let first_id = stable_id(&library, movies_to_check[0].0.as_bytes());
    store.set_favorite(&account.id, &first_id, true).unwrap();
    let issues = read_json(&app, "/ServerDiagnostics", &token).await;
    let issues = issues["Attention"].as_array().unwrap();
    assert!(
        issues
            .iter()
            .any(|row| row["Reason"] == "TMDB found no eligible match")
    );
    assert!(
        issues
            .iter()
            .any(|row| row["Reason"] == "TMDB returned ambiguous matches")
    );
    assert!(
        issues
            .iter()
            .filter(|row| row["Reason"].as_str().unwrap_or("").starts_with("TMDB"))
            .all(|row| row["IdentifyId"].is_string())
    );
    let verify = |app: Router| {
        let token = &token;
        let library = &library;
        let first_id = &first_id;
        async move {
            for (relative, year, expected_id) in movies_to_check {
                let id = stable_id(library, relative.as_bytes());
                let row = detail(&app, &json!(id), token).await;
                assert_eq!(row["ProductionYear"], year, "{relative}");
                assert_eq!(
                    row["ProviderIds"]["Tmdb"],
                    json!(expected_id.map(|id| id.to_string())),
                    "{relative}"
                );
                if let Some(provider_id) = expected_id {
                    assert_eq!(
                        row["Overview"],
                        format!("Fixture overview {provider_id}"),
                        "{relative}"
                    );
                    assert!(row["ImageTags"]["Primary"].is_string(), "{relative}");
                } else {
                    assert!(
                        row["Overview"].is_null() && row["ImageTags"]["Primary"].is_null(),
                        "{relative}"
                    );
                    assert_eq!(row["Name"], relative.split_once(" (").unwrap().0);
                }
                if &id == first_id {
                    assert_eq!(row["UserData"]["IsFavorite"], true);
                    let response =
                        request(&app, "GET", &format!("/Items/{id}/Images/Primary"), token).await;
                    assert_eq!(response.status(), StatusCode::OK);
                    assert_eq!(
                        &to_bytes(response.into_body(), IMAGE_BYTES).await.unwrap()[..],
                        png([180, 30, 60])
                    );
                }
            }
        }
    };
    verify(app).await;
    state.stop_catalog();
    state.drain_catalog().await;
    let reopened = start(make_provider());
    verify(api::router(reopened.clone())).await;
    reopened.start_catalog();
    reopened.drain_catalog().await;
    verify(api::router(reopened.clone())).await;
    assert_eq!(movie_queries(), queries, "warm cache-only restart");
    let amber_id = stable_id(&library, movies_to_check[3].0.as_bytes());
    let app = api::router(reopened.clone());
    assert_eq!(
        request(
            &app,
            "POST",
            &format!(
                "/Items/{amber_id}/Refresh?MetadataRefreshMode=FullRefresh&ReplaceAllMetadata=true"
            ),
            &token
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let mut jobs = reopened.catalog_for_test().item_refreshes.subscribe();
    tokio::time::timeout(
        Duration::from_secs(15),
        jobs.wait_for(|jobs| jobs.pending.is_empty()),
    )
    .await
    .unwrap()
    .unwrap();
    let rechecked = movie_queries();
    assert_eq!(
        &rechecked[queries.len()..],
        [
            ("Amber Current".to_owned(), Some("2023".to_owned())),
            (
                "Amber Current North Watch".to_owned(),
                Some("2023".to_owned())
            )
        ],
        "explicit refresh uses the same evidence after restart"
    );
    verify(app).await;
    assert!(movies.join(movies_to_check[0].0).is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stock_refresh_modes_queue_during_startup_and_look_up_clean_movie_names() {
    use crate::catalog::METADATA_WORKERS;
    use std::net::SocketAddr;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let work = tempfile::tempdir_in(root.join("target").canonicalize().unwrap()).unwrap();
    let data = work.path().join("data");
    let movies = work.path().join("Movies");
    let folder = movies.join("The.Man.Who.Knew.Too.Much.1956.1080p.BluRay");
    fs::create_dir_all(&folder).unwrap();
    let source = movies.join(format!("{RELEASE}.mp4"));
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
                "1"
            ])
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    fs::copy(&source, folder.join("Feature.mp4")).unwrap();
    let store = Arc::new(Store::open(&data).unwrap());
    store
        .add_user("operator", "test-fixture-password", true)
        .unwrap();
    let (account, admin) = store
        .sign_in("operator", "test-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let catalog = |provider| {
        Catalog::configured(Some(&movies), None, Vec::new(), &store, None, provider).unwrap()
    };
    let seed = api::State::new(
        store.clone(),
        catalog(None),
        None,
        "Metadata fixture".into(),
        None,
        None,
        Default::default(),
    );
    seed.start_catalog();
    seed.drain_catalog().await;
    let app = api::router(seed.clone());
    let before = read_json(&app, "/Items?Recursive=true&IncludeItemTypes=Movie", &admin).await;
    let id = before["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["Name"]
                .as_str()
                .unwrap()
                .starts_with("KPop Demon Hunters")
        })
        .unwrap()["Id"]
        .clone();
    let item = id.as_str().unwrap();
    let other = before["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["Id"] != id)
        .unwrap()["Id"]
        .as_str()
        .unwrap();
    store.set_favorite(&account.id, item, true).unwrap();
    seed.stop_catalog();
    drop(app);
    drop(seed);

    let fixture = Arc::new(Fixture::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let provider_app = Router::new().fallback(provider).with_state(fixture.clone());
    let provider_task =
        tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let provider = Tmdb::new(
        &data,
        "synthetic-test-read-token",
        format!("{origin}/3/").parse().unwrap(),
        format!("{origin}/images/").parse().unwrap(),
    )
    .unwrap();
    let legacy = stable_id("movie", b"kpop demon hunters\0Some(2025)");
    fs::write(provider.cache.join(format!("{legacy}.json")), b"null").unwrap();
    let initial_catalog = catalog(Some(&provider));
    let web_dir = env::var_os("JELLYFIN_QA_TMDB_WEB").map(PathBuf::from);
    let state = api::State::new(
        store,
        initial_catalog,
        web_dir.clone(),
        "Metadata fixture".into(),
        None,
        Some(provider),
        Default::default(),
    );
    let app = api::router(state.clone());
    let held = state
        .catalog_for_test()
        .refreshes
        .acquire_many(METADATA_WORKERS)
        .await
        .unwrap();
    state.start_catalog();
    let scheduled = read_json(&app, "/ScheduledTasks", &admin).await;
    let scan_task = scheduled
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["Key"] == "RefreshLibrary")
        .unwrap();
    assert_eq!(scan_task["State"], "Running");
    let start = format!(
        "/ScheduledTasks/Running/{}",
        scan_task["Id"].as_str().unwrap()
    );
    let refresh = format!(
        "/Items/{item}/Refresh?MetadataRefreshMode=FullRefresh&ImageRefreshMode=FullRefresh&ReplaceAllMetadata=false&ReplaceAllImages=false"
    );

    let mut web_task = if web_dir.is_some() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let router = app.clone();
        tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let evidence =
            env::var_os("JELLYFIN_QA_TMDB_EVIDENCE").expect("set the browser evidence directory");
        let task = tokio::process::Command::new("uv")
            .args(["run", "--offline", "--script", "qa/server/tmdb_refresh.py"])
            .arg(origin)
            .arg(item)
            .arg(other)
            .arg(work.path())
            .arg(evidence)
            .current_dir(root)
            .spawn()
            .unwrap();
        Some(task)
    } else {
        None
    };
    if let Some(child) = &mut web_task {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !work.path().join("item-queued").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "stock Web driver exited"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("stock Web queued the item refresh");
    } else {
        // The stock dashboard disables its button while Running. Exercise
        // the same scheduled endpoint directly at this busy checkpoint.
        for _ in 0..2 {
            assert_eq!(
                request(&app, "POST", &start, &admin).await.status(),
                StatusCode::NO_CONTENT
            );
        }
    }
    let other_refresh = format!(
        "/Items/{other}/Refresh?MetadataRefreshMode=FullRefresh&ImageRefreshMode=FullRefresh"
    );
    for _ in 0..2 {
        assert_eq!(
            request(&app, "POST", &other_refresh, &admin).await.status(),
            StatusCode::NO_CONTENT
        );
    }
    assert!(fixture.calls.lock().unwrap().is_empty());
    drop(held);
    tokio::time::timeout(Duration::from_secs(15), state.drain_catalog())
        .await
        .unwrap();
    if web_task.is_some() {
        fs::write(work.path().join("startup-finished"), "").unwrap();
        refreshed(&app, &id, &admin, "KPop provider fixture revision 0").await;
    }
    let found = detail(&app, &id, &admin).await;
    assert_eq!(found["Name"], "KPop Demon Hunters");
    assert_eq!(found["ProductionYear"], 2025);
    assert_eq!(found["ProviderIds"]["Tmdb"], "803796");
    assert_eq!(found["Overview"], "KPop provider fixture revision 0");
    assert_eq!(found["UserData"]["IsFavorite"], true);
    assert_eq!(
        detail(&app, &json!(other), &admin).await["ProviderIds"]["Tmdb"],
        "112"
    );
    assert!(source.is_file());
    {
        let calls = fixture.calls.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.contains("query=KPop+Demon+Hunters&"))
                .count(),
            1
        );
        assert!(
            calls
                .iter()
                .any(|call| call.contains("query=The+Man+Who+Knew+Too+Much&"))
        );
    }
    fixture.revision.store(1, Ordering::Relaxed);
    let wait_pending = || async {
        tokio::time::timeout(
            Duration::from_secs(15),
            state
                .catalog_for_test()
                .item_refreshes
                .subscribe()
                .wait_for(|jobs| jobs.pending.is_empty()),
        )
        .await
        .unwrap()
        .unwrap();
    };
    let calls_before_missing = fixture.calls.lock().unwrap().len();
    fs::write(work.path().join("scan-finished"), "").unwrap();
    let mut browser = web_task;
    if let Some(child) = &mut browser {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !work.path().join("healthy-requested").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "stock Web driver exited"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        wait_pending().await;
        assert_eq!(fixture.calls.lock().unwrap().len(), calls_before_missing);
        assert_eq!(
            detail(&app, &id, &admin).await["Overview"],
            "KPop provider fixture revision 0"
        );
        fs::write(work.path().join("missing-finished"), "").unwrap();
        refreshed(&app, &id, &admin, "KPop provider fixture revision 1").await;
        fs::write(work.path().join("refresh-finished"), "").unwrap();
    } else {
        assert_eq!(
            request(&app, "POST", &refresh, &admin).await.status(),
            StatusCode::NO_CONTENT
        );
        wait_pending().await;
        assert_eq!(fixture.calls.lock().unwrap().len(), calls_before_missing);
        assert_eq!(
            request(
                &app,
                "POST",
                &format!("{refresh}&ReplaceAllMetadata=true"),
                &admin
            )
            .await
            .status(),
            StatusCode::NO_CONTENT
        );
    }
    refreshed(&app, &id, &admin, "KPop provider fixture revision 1").await;
    assert_eq!(
        request(&app, "POST", &other_refresh, &admin).await.status(),
        StatusCode::NO_CONTENT
    );
    refreshed(&app, &json!(other), &admin, "Repaired missing plot").await;
    assert_eq!(
        detail(&app, &json!(other), &admin).await["ProviderIds"]["Tmdb"],
        "112"
    );
    assert_eq!(
        fixture
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.contains("query=KPop+Demon+Hunters&"))
            .count(),
        2
    );
    let other_id = json!(other);
    let before = detail(&app, &other_id, &admin).await;
    assert_eq!(
        request(&app, "POST", &format!("/UserFavoriteItems/{other}"), &admin)
            .await
            .status(),
        StatusCode::OK
    );
    let apply_uri = format!("/Items/RemoteSearch/Apply/{other}?ReplaceAllImages=true");
    let candidate = json!({"ProviderIds":{"Tmdb":"16001"}});
    if let Some(child) = &mut browser {
        fs::write(work.path().join("identify-ready"), "").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(45), child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    } else {
        let search = post_json(
            &app,
            "/Items/RemoteSearch/Movie",
            &admin,
            json!({"ItemId": other, "SearchInfo": {"ProviderIds": {"Tmdb": "16001"}}}),
        )
        .await;
        assert_eq!(search.status(), StatusCode::OK);
        let preview: Value =
            serde_json::from_slice(&to_bytes(search.into_body(), METADATA_BYTES).await.unwrap())
                .unwrap();
        assert_eq!(preview[0]["Name"], "Lantern at Noon");
        assert_eq!(preview[0]["ProviderIds"], candidate["ProviderIds"]);
        assert!(
            preview[0]["ImageUrl"]
                .as_str()
                .unwrap()
                .ends_with("/lantern-noon.png")
        );
        assert_eq!(
            post_json(&app, &apply_uri, &admin, candidate)
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    let check = |current: Value| {
        assert_eq!(current["Id"], other_id);
        assert_eq!(current["ProviderIds"]["Tmdb"], "16001");
        assert_eq!(current["Overview"], "Selected provider plot");
        assert_eq!(current["UserData"]["IsFavorite"], true);
        assert_eq!(current["MediaStreams"], before["MediaStreams"]);
        assert!(current["ImageTags"]["Primary"].is_string());
    };
    check(detail(&app, &other_id, &admin).await);
    assert_eq!(
        request(&app, "POST", &start, &admin).await.status(),
        StatusCode::NO_CONTENT
    );
    state.drain_catalog().await;
    check(detail(&app, &other_id, &admin).await);
    state.stop_catalog();
    state.drain_catalog().await;
    let provider = Tmdb::new(
        &data,
        "synthetic-test-read-token",
        format!("{origin}/3/").parse().unwrap(),
        format!("{origin}/images/").parse().unwrap(),
    )
    .unwrap();
    let store = Arc::new(Store::open(&data).unwrap());
    let reopened_catalog = Catalog::configured(
        Some(&movies),
        None,
        Vec::new(),
        &store,
        None,
        Some(&provider),
    )
    .unwrap();
    let restarted = api::State::new(
        store,
        reopened_catalog,
        None,
        "Restarted".into(),
        None,
        Some(provider),
        Default::default(),
    );
    let restarted_app = api::router(restarted.clone());
    check(detail(&restarted_app, &other_id, &admin).await);
    restarted.start_catalog();
    restarted.drain_catalog().await;
    check(detail(&restarted_app, &other_id, &admin).await);
    restarted.stop_catalog();
    provider_task.abort();
}

#[test]
fn movie_result_ranking_uses_pinned_title_comparison_with_conservative_ties() {
    use serde_json::from_value;
    let match_movie =
        |response, title, year| best_match(response, title, year, TitleForm::MovieMatch);
    let searches = |results| from_value(json!({"results": results})).unwrap();
    // Jellyfin v12.4 TmdbUtilsTests covers punctuation, unrelated prefixes and remakes.
    assert_eq!(
        match_movie(
            searches(json!([
                {"id": 1, "title": "WALL Street", "release_date": "2008-06-01"},
                {"id": 2, "title": "WALL·E", "release_date": "2008-06-01"}
            ])),
            "WALL-E",
            Some(2008)
        )
        .map(|result| result.id),
        Ok(2)
    );
    assert_eq!(
        match_movie(
            searches(json!([
                {"id": 1, "title": "Mulan", "release_date": "1998-01-01"},
                {"id": 2, "title": "Mulan", "release_date": "2019-12-31"},
                {"id": 3, "title": "Mulan", "release_date": "2020-01-01"}
            ])),
            "Mulan",
            Some(2020)
        )
        .map(|result| result.id),
        Ok(3)
    );
    assert_eq!(
        match_movie(
            searches(json!([
                {"id": 1, "title": "WALL Street", "release_date": "2008-06-01"},
            ])),
            "WALL",
            Some(2008)
        )
        .err(),
        Some("no-match")
    );
    assert_eq!(
        match_movie(
            searches(json!([
                {"id": 1, "title": "Mulan", "release_date": "1998-01-01"},
                {"id": 2, "title": "Mulan", "release_date": "2020-01-01"}
            ])),
            "Mulan",
            None
        )
        .err(),
        Some("ambiguous")
    );
    assert_eq!(
        match_movie(
            searches(json!([
                {"id": 1, "title": "Movie: The Return", "release_date": "2014-01-01"}
            ])),
            "Movie (The Return)",
            Some(2014)
        )
        .map(|result| result.id),
        Ok(1)
    );
}

pub(in crate::catalog) async fn run_one_timer(app: &Router, state: &api::State, admin: &str) {
    let task = read_json(app, "/ScheduledTasks", admin).await[0]["Id"]
        .as_str()
        .unwrap()
        .to_owned();
    let triggers = format!("/ScheduledTasks/{task}/Triggers");
    let catalog = state.catalog_for_test();
    let previous = catalog.scan_state().last.map(|result| result.start);
    let mut scan = catalog.subscribe_scan();
    assert_eq!(
        post_json(
            app,
            &triggers,
            admin,
            json!([
                {"Type":"IntervalTrigger","IntervalTicks":10000000}
            ])
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    tokio::time::timeout(
        Duration::from_secs(15),
        scan.wait_for(|current| {
            !current.running()
                && current
                    .last
                    .as_ref()
                    .is_some_and(|last| Some(last.start) != previous)
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        post_json(app, &triggers, admin, json!([])).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        catalog.scan_state().last.unwrap().outcome.label(),
        "Completed"
    );
}

pub(in crate::catalog) fn age_checked_items(state: &api::State, names: &[&str]) {
    let catalog = state.catalog_for_test();
    let mut current = catalog.current.write().unwrap();
    for item in Arc::make_mut(&mut current).items.values_mut() {
        if names.contains(&item.display_name()) {
            Arc::make_mut(item).online.checked_at = Some(jiff::Timestamp::UNIX_EPOCH);
        }
    }
}

fn age_cache(provider: &Tmdb) {
    for entry in fs::read_dir(&provider.cache).unwrap().flatten() {
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            fs::File::options()
                .write(true)
                .open(entry.path())
                .unwrap()
                .set_times(
                    fs::FileTimes::new().set_modified(
                        std::time::SystemTime::now() - Duration::from_secs(30 * 86_400),
                    ),
                )
                .unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn timer_skips_healthy_expired_metadata_and_limits_retries_across_restart() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../target")
        .canonicalize()
        .unwrap();
    let work = tempfile::tempdir_in(target).unwrap();
    let data = work.path().join("data");
    let movies = work.path().join("Movies");
    fs::create_dir(&movies).unwrap();
    let render = |destination: &Path, runtime: &str| {
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=160x90:r=12",
                    "-t",
                    runtime,
                    "-c:v",
                    "libx264",
                    "-threads",
                    "1",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(destination)
                .status()
                .unwrap()
                .success()
        );
    };
    let first = movies.join("Timer Harbor.mp4");
    let second = work.path().join("new-media.mp4");
    render(&first, "6");
    render(&second, "9");
    let store = Arc::new(Store::open(&data).unwrap());
    store
        .add_user("operator", "test-fixture-password", true)
        .unwrap();
    let (operator, admin) = store
        .sign_in("operator", "test-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let fixture = Arc::new(Fixture::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = Router::new().fallback(provider).with_state(fixture.clone());
    let remote = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let tmdb = || {
        Tmdb::new(
            &data,
            "synthetic-test-read-token",
            format!("{origin}/3/").parse().unwrap(),
            format!("{origin}/images/").parse().unwrap(),
        )
        .unwrap()
    };
    let launch = || {
        let tmdb = tmdb();
        let catalog =
            Catalog::configured(Some(&movies), None, vec![], &store, None, Some(&tmdb)).unwrap();
        let state = api::State::new(
            store.clone(),
            catalog,
            None,
            "Timer fixture".into(),
            None,
            Some(tmdb),
            Default::default(),
        );
        state.start_catalog();
        (state.clone(), api::router(state))
    };
    let (state, app) = launch();
    state.drain_catalog().await;
    assert_eq!(
        read_json(&app, "/ScheduledTasks", &admin).await[0]["Triggers"],
        json!([])
    );
    let task = read_json(&app, "/ScheduledTasks", &admin).await[0]["Id"]
        .as_str()
        .unwrap()
        .to_owned();
    let start = format!("/ScheduledTasks/Running/{task}");
    let click_start = async |app: &Router, state: &api::State| {
        assert_eq!(
            request(app, "POST", &start, &admin).await.status(),
            StatusCode::NO_CONTENT
        );
        state.drain_catalog().await;
    };
    let calls = || std::mem::take(&mut *fixture.calls.lock().unwrap());
    assert!(calls().is_empty(), "startup requested online metadata");
    click_start(&app, &state).await;
    assert_eq!(calls().len(), 2, "initial search and primary poster");
    let list = "/Items?Recursive=true&IncludeItemTypes=Movie";
    let movies_by_name = async |app: &Router| -> BTreeMap<String, Value> {
        read_json(app, list, &admin).await["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (item["Name"].as_str().unwrap().to_owned(), item.clone()))
            .collect()
    };
    let original = movies_by_name(&app).await.remove("Timer Harbor").unwrap();
    let id = &original["Id"];
    store
        .set_favorite(&operator.id, id.as_str().unwrap(), true)
        .unwrap();

    age_cache(&tmdb());
    age_checked_items(&state, &["Timer Harbor"]);
    run_one_timer(&app, &state, &admin).await;
    let healthy = calls();
    assert!(healthy.is_empty(), "{healthy:?}");
    // Manual Start uses the previous timer's lookup policy, so this comparison
    // exercises what the same expired cache would have requested before.
    click_start(&app, &state).await;
    let previous_policy = calls();
    assert_eq!(previous_policy.len(), 1);
    assert!(previous_policy[0].contains("Timer+Harbor"));

    fs::copy(&second, movies.join("Timer Missing.mp4")).unwrap();
    click_start(&app, &state).await;
    assert_eq!(calls().len(), 2, "seeded incomplete match and its poster");
    age_checked_items(&state, &["Timer Missing"]);
    fs::copy(&second, &first).unwrap();
    for title in ["Timer New", "Timer Retry"] {
        fs::copy(&second, movies.join(format!("{title}.mp4"))).unwrap();
    }
    run_one_timer(&app, &state, &admin).await;
    let mixed = calls();
    assert_eq!(mixed.len(), 4, "{mixed:?}");
    assert!(mixed.iter().any(|path| path.starts_with("/3/movie/451")));
    assert!(!mixed.iter().any(|path| path.contains("Timer+Harbor")));
    let rows = movies_by_name(&app).await;
    assert_eq!(rows["Timer Harbor"]["Id"], *id);
    assert_eq!(rows["Timer Harbor"]["UserData"]["IsFavorite"], true);
    assert!(rows["Timer Harbor"]["RunTimeTicks"].as_i64() > original["RunTimeTicks"].as_i64());
    assert_eq!(
        detail(&app, &rows["Timer Missing"]["Id"], &admin).await["Overview"],
        "Filled synopsis"
    );
    assert_eq!(rows["Timer New"]["ProviderIds"]["Tmdb"], "453");
    run_one_timer(&app, &state, &admin).await;
    assert!(
        calls().is_empty(),
        "a healthy/missing-only follow-up contacted TMDB"
    );

    age_cache(&tmdb());
    age_checked_items(&state, &["Timer Retry"]);
    fixture.revision.store(1, Ordering::Relaxed);
    run_one_timer(&app, &state, &admin).await;
    let recovered = calls();
    assert_eq!(recovered.len(), 2, "{recovered:?}");
    assert_eq!(
        movies_by_name(&app).await["Timer Retry"]["ProviderIds"]["Tmdb"],
        "452"
    );
    let removed = movies_by_name(&app).await["Timer Retry"]["Id"].clone();
    fs::remove_file(movies.join("Timer Retry.mp4")).unwrap();

    for title in ["Timer Outage", "Timer Still Pending"] {
        fs::copy(&second, movies.join(format!("{title}.mp4"))).unwrap();
    }
    fixture.overloaded.store(true, Ordering::Relaxed);
    run_one_timer(&app, &state, &admin).await;
    let outage = calls();
    assert_eq!(outage.len(), 1, "{outage:?}");
    assert!(
        movies_by_name(&app)
            .await
            .contains_key("Timer Still Pending")
    );
    assert_eq!(
        request(
            &app,
            "GET",
            &format!("/Items/{}", removed.as_str().unwrap()),
            &admin
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "local removal remains visible during a provider outage"
    );
    state.stop_catalog();
    state.drain_catalog().await;
    let (restarted, fresh) = launch();
    restarted.drain_catalog().await;
    run_one_timer(&fresh, &restarted, &admin).await;
    let after_restart = calls();
    assert!(after_restart.is_empty(), "{after_restart:?}");
    fixture.overloaded.store(false, Ordering::Relaxed);
    fixture.revision.store(2, Ordering::Relaxed);
    let replace = format!(
        "/Items/{}/Refresh?MetadataRefreshMode=FullRefresh&ReplaceAllMetadata=true",
        id.as_str().unwrap()
    );
    assert_eq!(
        request(&fresh, "POST", &replace, &admin).await.status(),
        StatusCode::NO_CONTENT
    );
    refreshed(&fresh, id, &admin, "Explicitly replaced synopsis").await;
    let explicit = calls();
    assert_eq!(explicit.len(), 1, "{explicit:?}");
    println!(
        "TMDB counts: previous timer policy {}, healthy timer {}, mixed {}, expired miss {}, 429 {}, after restart {}, explicit Replace {}",
        previous_policy.len(),
        healthy.len(),
        mixed.len(),
        recovered.len(),
        outage.len(),
        after_restart.len(),
        explicit.len()
    );
    restarted.stop_catalog();
    restarted.drain_catalog().await;
    remote.abort();
}
