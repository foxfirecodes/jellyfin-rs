use super::*;
use crate::{
    api,
    catalog::{
        Catalog, Library, LibrarySpec, Tmdb,
        episode_name::absolute_number,
        tmdb::tests::{
            age_checked_items, detail, png, post_json, read_json, request, run_one_timer,
        },
    },
    store::{LibraryAccess, Store, UserPolicyUpdate},
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex as SyncMutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::net::TcpListener;

#[test]
fn release_cleanup_and_aliases_keep_remakes_and_cours_distinct() {
    assert_eq!(
        series_name("[Tide] Sora no Tokei (2024) [1080p WEB-DL]"),
        ("Sora no Tokei".into(), Some(2024))
    );
    assert_eq!(
        series_name("Sora no Tokei: Second Cour [2160p]"),
        ("Sora no Tokei: Second Cour".into(), None)
    );
    assert_eq!(
        absolute_number(
            "[Tide] Sora no Tokei - 012v2 [1080p] [517217ab]",
            "[Tide] Sora no Tokei (2024) [1080p]"
        ),
        Some(12)
    );
    assert_eq!(
        absolute_number("Other Show - 012 [1080p]", "Sora no Tokei"),
        None
    );
    assert_eq!(
        absolute_number("Sora no Tokei - 1080p", "Sora no Tokei"),
        None
    );
    assert_eq!(
        absolute_number("Sora no Tokei - 03-04", "Sora no Tokei"),
        None
    );
    let titles = || {
        [2018, 2024]
            .into_iter()
            .map(|year| Title {
                id: u32::from(year),
                name: "Clock of the Sky".into(),
                aliases: vec!["Sora no Tokei".into(), "空の時計".into()],
                year: Some(year),
                air_date: None,
                overview: None,
                poster: None,
                backdrop: None,
                rating: None,
            })
            .collect::<Vec<_>>()
    };
    for alias in ["Clock of the Sky", "Sora no Tokei", "空の時計"] {
        assert_eq!(match_title(titles(), alias, Some(2024)).unwrap().id, 2024);
    }
    assert_eq!(
        match_title(titles(), "Sora no Tokei", None).unwrap().id,
        2018
    );
    let mut canonical = titles();
    canonical[1].name = "Sora no Tokei".into();
    assert_eq!(
        match_title(canonical, "Sora no Tokei", None).unwrap().id,
        2024
    );
    assert!(match_title(titles(), "Sora no Tokei: Second Cour", Some(2024)).is_none());
    assert!(match_title(titles(), "Sora no Tokei", Some(2023)).is_none());
}

struct Fixture {
    origin: String,
    paths: SyncMutex<Vec<String>>,
    unavailable: AtomicBool,
}

async fn mock(State(fixture): State<Arc<Fixture>>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let with_query = parts.uri.to_string();
    let auth = parts
        .headers
        .get("authorization")
        .and_then(|value| value.to_str().ok());
    fixture.paths.lock().unwrap().push(with_query.clone());
    let image = |name: &str| format!("{}/image/{name}.png", fixture.origin);
    if path.starts_with("/image/") || path.starts_with("/banners/") {
        assert!(auth.is_none(), "provider credentials sent to image CDN");
        let pixels = if path.ends_with("anime.png") {
            [22, 90, 220]
        } else {
            [180, 50, 30]
        };
        return ([("content-type", "image/png")], png(pixels)).into_response();
    }
    if path.starts_with("/tvdb/")
        && path != "/tvdb/login"
        && auth != Some("Bearer fixture-v4-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if fixture.unavailable.load(Ordering::Relaxed) && path.starts_with("/tvdb/") {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")]).into_response();
    }
    let v4 = |data| json!({"status": "success", "data": data, "links":{"next":null}});
    let tv_title = |id, name| {
        json!({
            "id": id, "name": name, "overview": "TVDB series overview", "year": "2021",
            "firstAired": "2021-10-09", "image": image("tv"),
            "translations": {"overviewTranslations": [{"language":"eng","overview":"English TVDB overview"}]}
        })
    };
    let anime = |id, year, english| {
        json!({
            "id": id, "format": "TV", "title":{"english":english,"romaji":"Sora no Tokei","native":"空の時計"},
            "synonyms": ["Sky Clock"], "seasonYear":year, "startDate":{"year":year,"month":7,"day":14},
            "description": "AniList <br>series overview", "coverImage":{"large":image("anime")},
            "bannerImage":image("banner"), "averageScore": 79,
        })
    };
    let value = match path {
        "/tvdb/login" => {
            let body: Value = serde_json::from_slice(&to_bytes(body, 4096).await.unwrap()).unwrap();
            assert_eq!(body["apikey"], "fixture-project-key");
            assert!(body.get("pin").is_none() || body["pin"] == "fixture-subscriber-pin");
            v4(json!({"token":"fixture-v4-token"}))
        }
        "/tvdb/search" if with_query.contains("Lighthouse+Patrol") => v4(json!([
            {"tvdb_id":"61","name":"Harbor Watch","aliases":["Lighthouse Patrol"],"year":"2021","overview":"TVDB series overview","image_url":image("tv")},
            {"tvdb_id":"62","name":"Lighthouse Patrol","year":"1998"}
        ])),
        "/tvdb/search" => v4(json!([])),
        "/tvdb/series/61/extended" => v4(tv_title(61, "Harbor Watch")),
        "/tvdb/series/63/extended" => v4(tv_title(63, "Harbor Watch Identified")),
        "/tvdb/series/61/episodes/official/eng" => {
            assert!(with_query.contains("season=1") && with_query.contains("page=0"));
            v4(json!({"series":{"id":61},"episodes":[
                {"id":71,"seriesId":61,"seasonNumber":1,"number":1,"name":"The Breakwater","overview":"A real episode synopsis","image":"/banners/still.png","aired":"2021-10-09"},
                {"id":72,"seriesId":61,"seasonNumber":1,"number":2,"name":"External episode title","overview":"External text"},
                {"id":999,"seriesId":999,"seasonNumber":1,"number":1,"name":"Wrong series"}
            ]}))
        }
        "/tvdb/series/63/episodes/official/eng" => v4(json!({"series":{"id":63},"episodes":[
            {"id":73,"seriesId":63,"seasonNumber":1,"number":1,"name":"The Second Breakwater","overview":"Identified episode synopsis","image":image("still")}
        ]})),
        "/tvdb/series/91/episodes/official/eng" => {
            assert!(with_query.contains("season=2") && with_query.contains("page=0"));
            v4(json!({"series":{"id":91},"episodes":[
                {"id":101,"seriesId":91,"seasonNumber":2,"number":23,"name":"Remote title 23","overview":"Remote plot 23"},
                {"id":102,"seriesId":91,"seasonNumber":2,"number":24,"name":"The Twenty-Fourth Hour","overview":"TVDB synopsis from aired episode twenty-four","image":"/banners/anime.png"},
                {"id":103,"seriesId":91,"seasonNumber":1,"number":12,"name":"Wrong airing coordinate"}
            ]}))
        }
        "/tvdb/series/92/episodes/official/eng" => {
            assert!(with_query.contains("season=2"));
            v4(json!({"series":{"id":92},"episodes":[
                {"id":104,"seriesId":92,"seasonNumber":2,"number":36,"name":"The New Cour","overview":"Updated TVDB episode synopsis"}
            ]}))
        }
        "/tvdb/series/93/episodes/official/eng" => {
            assert!(with_query.contains("season=3"));
            v4(json!({"series":{"id":93},"episodes":[
                {"id":105,"seriesId":93,"seasonNumber":3,"number":8,"name":"Across the Estuary","overview":"A later season episode","image":image("still")}
            ]}))
        }
        "/anilist/" => {
            assert!(auth.is_none());
            let body: Value = serde_json::from_slice(&to_bytes(body, 4096).await.unwrap()).unwrap();
            match body["variables"]["id"].as_u64() {
                Some(202) => json!({"data":{"Media":anime(202, 2024, "Clock of the Sky")}}),
                Some(203) => {
                    json!({"data":{"Media":anime(203, 2024, "Clock of the Sky Identified")}})
                }
                Some(_) => json!({"data":{"Media":null}}),
                None if body["variables"]["name"] == "Sora no Tokei" => {
                    json!({"data":{"Page":{"media":[anime(201, 2018, "Clock of the Sky"),anime(202, 2024, "Clock of the Sky")]}}})
                }
                None if body["variables"]["name"] == "Quiet Orbit" => {
                    json!({"data":{"Page":{"media":[]}}})
                }
                None if body["variables"]["name"] == "Sky Survey" => {
                    let mut record = anime(204, 2023, "Sky Survey");
                    record["title"]["romaji"] = Value::Null;
                    json!({"data":{"Page":{"media":[record]}}})
                }
                None => panic!("unexpected anime search from an unconfigured library"),
            }
        }
        "/3/search/tv" if with_query.contains("Fallback+Crew") => json!({"results":[
            {"id":82,"name":"Fallback Crew","overview":"TMDB fallback synopsis","first_air_date":"2024-02-10"}
        ]}),
        "/3/tv/82/season/1" => json!({"id":83,"episodes":[]}),
        path if path.starts_with("/3/") => json!({"results":[]}),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(value).into_response()
}

fn clip(path: &Path, seed: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::copy(seed, path).unwrap();
}

fn series_catalog(store: &Store, shows: &Path, tmdb: &Tmdb) -> Catalog {
    Catalog::configured(
        None,
        Some(shows),
        store.libraries().unwrap(),
        store,
        None,
        Some(tmdb),
    )
    .unwrap()
}

async fn rows(app: &Router, key: &str, token: &str) -> Vec<Value> {
    read_json(app, key, token).await["Items"]
        .as_array()
        .unwrap()
        .clone()
}

async fn refreshed(state: &api::State) {
    tokio::time::timeout(Duration::from_secs(25), async {
        state
            .catalog_for_test()
            .item_refreshes
            .subscribe()
            .wait_for(|jobs| jobs.pending.is_empty() && !jobs.active_library)
            .await
            .unwrap();
    })
    .await
    .expect("metadata refresh did not finish");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn configured_series_providers_scan_identify_and_restart() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let temp = tempfile::tempdir_in(root.join("target")).unwrap();
    let work = temp.path().canonicalize().unwrap();
    let data = work.join("data");
    let shows = work.join("Shows");
    let anime = work.join("Anime");
    let unconfigured = work.join("Unconfigured");
    let seed = work.join("sample.mp4");
    let episode1 = shows.join("Lighthouse Patrol (2021)/Season 01/Lighthouse Patrol S01.E01.mp4");
    let episode2 = shows.join("Lighthouse Patrol (2021)/Season 01/Lighthouse Patrol S01E02.mp4");
    let absolute = anime.join("[Tide] Sora no Tokei (2024) [1080p WEB-DL]/[Tide] Sora no Tokei - 012v2 (1920x1080 HEVC) [517217ab].mp4");
    let override_episode = absolute.with_file_name("[Tide] Sora no Tokei - 011 [1080p].mp4");
    let unmapped_episode = absolute.with_file_name("[Tide] Sora no Tokei - 013 [1080p].mp4");
    let later = anime.join("Sky Survey/Season 03/Sky Survey S03E08E09.mp4");
    let special = anime.join("Sky Survey/Specials/[Crew] Sky Survey - A Return.mp4");
    let private = unconfigured.join("Local Control/S01E01.mp4");
    assert!(
        std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=12",
                "-t",
                "12",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&seed)
            .status()
            .unwrap()
            .success()
    );
    for path in [
        &episode1,
        &episode2,
        &absolute,
        &override_episode,
        &unmapped_episode,
        &later,
        &special,
        &private,
        &shows.join("Fallback Crew (2024)/S01E01.mp4"),
    ] {
        clip(path, &seed);
        let mut permissions = path.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions).unwrap();
    }
    fs::write(
        episode2.with_extension("nfo"),
        "<episodedetails><title>Local Watch</title><plot>Local text wins</plot></episodedetails>",
    )
    .unwrap();
    let local_art = episode2.with_file_name("Lighthouse Patrol S01E02-thumb.png");
    fs::write(&local_art, png([15, 170, 60])).unwrap();
    fs::write(override_episode.with_extension("nfo"), "<episodedetails><title>Chapter Eleven</title><plot>Local anime chapter</plot></episodedetails>").unwrap();
    let store = Arc::new(Store::open(&data).unwrap());
    store
        .add_user("operator", "test-fixture-password", true)
        .unwrap();
    store
        .add_user("viewer", "test-fixture-password", false)
        .unwrap();
    for (name, path) in [("Anime", anime.clone()), ("Unconfigured", unconfigured)] {
        store
            .add_library(
                &LibrarySpec {
                    name: name.to_owned(),
                    kind: Library::Shows,
                    path,
                },
                None,
            )
            .unwrap();
    }
    let (operator, admin) = store
        .sign_in("operator", "test-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let (viewer, viewer_token) = store
        .sign_in("viewer", "test-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let fixture = Arc::new(Fixture {
        origin: origin.clone(),
        paths: SyncMutex::default(),
        unavailable: AtomicBool::new(false),
    });
    let provider = Router::new().fallback(mock).with_state(fixture.clone());
    let provider_task = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let configured = || {
        let mut settings = SeriesMetadata {
            episode_mappings: Some(anime_episodes::AnimeEpisodes::parse(
                "202\t1\t12\t91\t2\t13\n203\t1\t12\t92\t2\t25\n204\t1\t12\t93\t1\t1",
            )),
            ..SeriesMetadata::default()
        };
        let injected = |path, auth| {
            let mut remote =
                Remote::new(&data, format!("{origin}/{path}/").parse().unwrap(), auth).unwrap();
            remote.images = Some(origin.parse().unwrap());
            remote
        };
        settings.tvdb = Some(injected(
            "tvdb",
            Some(Credentials {
                key: "fixture-project-key".into(),
                pin: None,
                token: Mutex::default(),
            }),
        ));
        settings.anilist = Some(injected("anilist", None));
        settings
    };
    let tmdb = || {
        Tmdb::new(
            &data,
            "fixture-tmdb-token",
            format!("{origin}/3/").parse().unwrap(),
            format!("{origin}/image/").parse().unwrap(),
        )
        .unwrap()
    };
    let web = env::var_os("JELLYFIN_QA_SERIES_WEB").map(PathBuf::from);
    let start = || {
        let store = Arc::new(Store::open(&data).unwrap());
        let tmdb = tmdb();
        let catalog = series_catalog(&store, &shows, &tmdb);
        api::State::new(
            store.clone(),
            catalog,
            web.clone(),
            "Series provider fixture".into(),
            None,
            Some(tmdb),
            configured(),
        )
    };
    let state = start();
    let app = api::router(state.clone());
    let views = rows(&app, "/UserViews", &admin).await;
    let library_id = |name| {
        views.iter().find(|item| item["Name"] == name).unwrap()["Id"]
            .as_str()
            .unwrap()
    };
    let anime_view = library_id("Anime");
    let shows_view = library_id("Shows");
    let movies = work.join("Offline Movies");
    clip(&movies.join("Offline Signal.mp4"), &seed);
    assert_eq!(
        post_json(&app, "/Library/VirtualFolders?name=Offline%20Movies&collectionType=movies", &admin, json!({
            "LibraryOptions":{"PathInfos":[{"Path":movies}],"TypeOptions":[{"Type":"Movie","MetadataFetchers":[]}]}
        })).await.status(),
        StatusCode::NO_CONTENT,
    );
    let options_route = "/Libraries/AvailableOptions?LibraryContentType=tvshows";
    assert_eq!(
        request(&app, "GET", options_route, &viewer_token)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let options = read_json(&app, options_route, &admin).await;
    let episodes = options["TypeOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["Type"] == "Episode")
        .unwrap();
    assert_eq!(
        episodes["MetadataFetchers"],
        json!([
            {"Name":"TheMovieDb","DefaultEnabled":true},
            {"Name":"TheTVDB","DefaultEnabled":false},
        ])
    );
    let save = |id: &str, options: Value| {
        let app = app.clone();
        let admin = admin.clone();
        let body = json!({"Id":id,"LibraryOptions":{"TypeOptions":options}});
        async move {
            post_json(&app, "/Library/VirtualFolders/LibraryOptions", &admin, body)
                .await
                .status()
        }
    };
    // Index absolute filenames during the cache-only pass. The episode provider is enabled separately.
    assert_eq!(
        save(
            anime_view,
            json!([{
                "Type":"Series", "MetadataFetchers":["AniList","TheMovieDb"],
                "MetadataFetcherOrder":["TheMovieDb","AniList","TheTVDB"]
            }])
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        save(
            shows_view,
            json!([
                {"Type":"Series","MetadataFetchers":["TheTVDB","TheMovieDb"]},
                {"Type":"Episode","MetadataFetchers":["TheTVDB","TheMovieDb"]}
            ])
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        save(
            anime_view,
            json!([{"Type":"Episode","MetadataFetchers":["AniList"]}])
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    state.start_catalog();
    state.drain_catalog().await;
    assert!(
        fixture.paths.lock().unwrap().is_empty(),
        "startup sent library data"
    );
    store
        .set_user_policy(
            &store.authorize(&admin).unwrap().unwrap(),
            &viewer.id,
            &UserPolicyUpdate {
                libraries: Some(LibraryAccess::Only([anime_view.to_owned()].into())),
                ..Default::default()
            },
        )
        .unwrap();
    let before = rows(
        &app,
        "/Items?Recursive=true&IncludeItemTypes=Series",
        &admin,
    )
    .await;
    let existing_id = |prefix: &str| {
        before
            .iter()
            .find(|item| item["Name"].as_str().unwrap().starts_with(prefix))
            .unwrap()["Id"]
            .clone()
    };
    let tv_id = existing_id("Lighthouse Patrol");
    let anime_id = existing_id("[Tide] Sora");
    let survey = existing_id("Sky Survey");
    let episodes = |id: String| format!("/Shows/{id}/Episodes?Season=1");
    let tv_episodes = episodes(tv_id.as_str().unwrap().to_owned());
    let anime_episodes = episodes(anime_id.as_str().unwrap().to_owned());
    let tv_before = rows(&app, &tv_episodes, &admin).await;
    let anime_before = rows(&app, &anime_episodes, &admin).await;
    assert_eq!(
        anime_before
            .iter()
            .map(|item| item["IndexNumber"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [11, 12, 13]
    );
    let absolute_id = &anime_before[1]["Id"];
    let survey_episodes = format!("/Shows/{}/Episodes", survey.as_str().unwrap());
    let survey_before = rows(&app, &survey_episodes, &viewer_token).await;
    let later_id = &survey_before
        .iter()
        .find(|item| item["ParentIndexNumber"] == 3)
        .unwrap()["Id"];
    let special_id = &survey_before
        .iter()
        .find(|item| item["ParentIndexNumber"] == 0)
        .unwrap()["Id"];
    let ep_id = &tv_before[0]["Id"];
    store
        .set_favorite(&operator.id, ep_id.as_str().unwrap(), true)
        .unwrap();
    store
        .set_favorite(&viewer.id, absolute_id.as_str().unwrap(), true)
        .unwrap();

    let mut browser = None;
    if web.is_some() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let browser_origin = format!("http://{}", listener.local_addr().unwrap());
        let router = app.clone();
        let serve = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let evidence =
            env::var_os("JELLYFIN_QA_SERIES_EVIDENCE").expect("set series evidence location");
        let mut task = tokio::process::Command::new("uv")
            .args([
                "run",
                "--offline",
                "--script",
                "qa/server/series_metadata.py",
            ])
            .arg(browser_origin)
            .arg(&work)
            .arg(evidence)
            .arg(tv_id.as_str().unwrap())
            .arg(anime_id.as_str().unwrap())
            .arg(absolute_id.as_str().unwrap())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .current_dir(root)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(50), async {
            while !work.join("scan-submitted").exists() {
                assert_eq!(
                    task.try_wait().unwrap(),
                    None,
                    "stock Web replay exited before starting the scan"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("stock Web started provider scan");
        browser = Some((serve, task));
    } else {
        assert_eq!(
            save(
                anime_view,
                json!([
                    {"Type":"Series","MetadataFetchers":["AniList","TheMovieDb"]},
                    {"Type":"Episode","MetadataFetchers":["TheMovieDb","TheTVDB"]}
                ])
            )
            .await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            request(&app, "POST", "/Library/Refresh", &admin)
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    tokio::time::timeout(Duration::from_secs(40), state.drain_catalog())
        .await
        .unwrap();
    let tv = detail(&app, &tv_id, &admin).await;
    let cartoon = detail(&app, &anime_id, &viewer_token).await;
    assert_eq!(tv["Name"], "Harbor Watch");
    assert_eq!(tv["ProviderIds"]["Tvdb"], "61");
    assert_eq!(tv["ExternalUrls"][0]["Url"], "https://thetvdb.com/");
    assert_eq!(cartoon["Name"], "Clock of the Sky");
    assert_eq!(cartoon["ProviderIds"]["AniList"], "202");
    assert!(
        cartoon["Overview"]
            .as_str()
            .unwrap()
            .contains("series overview")
    );
    for item in [&tv_id, &anime_id] {
        assert_eq!(
            request(
                &app,
                "GET",
                &format!("/Items/{}/Images/Primary", item.as_str().unwrap()),
                &admin
            )
            .await
            .status(),
            StatusCode::OK
        );
    }
    assert_eq!(
        request(
            &app,
            "GET",
            &format!("/Items/{}", tv_id.as_str().unwrap()),
            &viewer_token
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let first = detail(&app, ep_id, &admin).await;
    assert_eq!(first["ProviderIds"]["Tvdb"], "71");
    assert_eq!(first["Name"], "The Breakwater");
    assert!(first["ImageTags"]["Primary"].is_string());
    assert_eq!(first["UserData"]["IsFavorite"], true);
    assert_eq!(
        detail(&app, &tv_before[1]["Id"], &admin).await["Overview"],
        "Local text wins"
    );
    let absolute_ep = detail(&app, absolute_id, &viewer_token).await;
    assert_eq!(absolute_ep["Name"], "The Twenty-Fourth Hour");
    assert_eq!(
        absolute_ep["Overview"],
        "TVDB synopsis from aired episode twenty-four"
    );
    assert_eq!(absolute_ep["ProviderIds"], json!({"Tvdb":"102"}));
    assert_eq!(absolute_ep["IndexNumber"], 12);
    assert_eq!(absolute_ep["ParentIndexNumber"], 1);
    assert!(absolute_ep["ImageTags"]["Primary"].is_string());
    assert_eq!(absolute_ep["UserData"]["IsFavorite"], true);
    let later_episode = detail(&app, later_id, &viewer_token).await;
    assert_eq!(later_episode["ProviderIds"], json!({"Tvdb":"105"}));
    assert_eq!(later_episode["Overview"], "A later season episode");
    assert_eq!(later_episode["ParentIndexNumber"], 3);
    assert_eq!(later_episode["IndexNumber"], 8);
    assert_eq!(later_episode["IndexNumberEnd"], 9);
    let unnumbered_special = detail(&app, special_id, &viewer_token).await;
    assert_eq!(unnumbered_special["ParentIndexNumber"], 0);
    assert!(unnumbered_special.get("IndexNumber").is_none());
    assert_eq!(unnumbered_special["ProviderIds"], json!({}));
    let local = detail(&app, &anime_before[0]["Id"], &viewer_token).await;
    assert_eq!(local["Name"], "Chapter Eleven");
    assert_eq!(local["Overview"], "Local anime chapter");
    assert_eq!(local["ProviderIds"], json!({"Tvdb":"101"}));
    assert_eq!(
        detail(&app, &anime_before[2]["Id"], &viewer_token).await["ProviderIds"],
        json!({})
    );
    let found = rows(
        &app,
        "/Items?Recursive=true&IncludeItemTypes=Series",
        &admin,
    )
    .await;
    assert!(found.iter().any(|item| item["ProviderIds"]["Tmdb"] == "82"));
    let movies = rows(&app, "/Items?Recursive=true&IncludeItemTypes=Movie", &admin).await;
    assert_eq!(movies[0]["Name"], "Offline Signal");
    assert_eq!(
        detail(&app, &movies[0]["Id"], &admin).await["ProviderIds"],
        json!({})
    );
    {
        let calls = fixture.paths.lock().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|path| path.contains("/episodes/official/eng"))
                .count(),
            3
        );
        assert!(calls.iter().any(
            |path| path.starts_with("/tvdb/series/91/episodes/official/eng?")
                && path.contains("season=2")
        ));
        assert!(
            !calls
                .iter()
                .any(|path| path.starts_with("/tvdb/search") && path.contains("Sora+no+Tokei"))
        );
        assert_eq!(
            calls
                .iter()
                .filter(|path| path.starts_with("/tvdb/login"))
                .count(),
            1
        );
        assert!(
            !calls
                .iter()
                .any(|path| path.contains("/tvdb/search") && path.contains("Local+Control"))
        );
        assert!(!calls.iter().any(|path| path.starts_with("/3/search/movie")));
    }
    let refresh = |id: &Value| {
        format!(
            "/Items/{}/Refresh?MetadataRefreshMode=FullRefresh&ImageRefreshMode=FullRefresh",
            id.as_str().unwrap()
        )
    };
    let request_count = fixture.paths.lock().unwrap().len();
    assert_eq!(
        request(&app, "POST", &refresh(&anime_id), &admin)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    refreshed(&state).await;
    assert_eq!(
        fixture.paths.lock().unwrap().len(),
        request_count,
        "healthy Missing must not ask provider"
    );

    age_checked_items(
        &state,
        &[
            "Harbor Watch",
            "The Breakwater",
            "Clock of the Sky",
            "The Twenty-Fourth Hour",
        ],
    );
    for provider in [Provider::Tvdb, Provider::AniList] {
        state
            .catalog_for_test()
            .series_metadata
            .remote(provider)
            .unwrap()
            .responses
            .lock()
            .await
            .clear();
    }
    run_one_timer(&app, &state, &admin).await;
    assert_eq!(
        fixture.paths.lock().unwrap().len(),
        request_count,
        "aged, healthy series made network calls"
    );
    clip(&anime.join("Quiet Orbit/S01E01.mp4"), &seed);
    run_one_timer(&app, &state, &admin).await;
    let after_miss = {
        let paths = fixture.paths.lock().unwrap();
        let new = &paths[request_count..];
        assert!(new.iter().any(|path| path == "/anilist/"), "{new:?}");
        assert!(
            new.iter().any(|path| path.contains("Quiet+Orbit")),
            "{new:?}"
        );
        assert!(
            new.iter().all(|path| !path.starts_with("/tvdb/")),
            "{new:?}"
        );
        assert_eq!(new.len(), 2, "{new:?}");
        paths.len()
    };
    run_one_timer(&app, &state, &admin).await;
    assert_eq!(
        fixture.paths.lock().unwrap().len(),
        after_miss,
        "AniList miss was immediately retried"
    );

    if let Some((serve, mut child)) = browser {
        fs::write(work.join("scan-finished"), "").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(100), child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        serve.abort();
    } else {
        for (item, provider, id, expected) in [
            (&tv_id, "Tvdb", "63", "Harbor Watch Identified"),
            (&anime_id, "AniList", "203", "Clock of the Sky Identified"),
        ] {
            let choice = json!({"ProviderIds":{provider:id}});
            let preview = post_json(
                &app,
                "/Items/RemoteSearch/Series",
                &admin,
                json!({"ItemId":item,"SearchInfo":choice}),
            )
            .await;
            assert_eq!(preview.status(), StatusCode::OK);
            let preview: Value =
                serde_json::from_slice(&to_bytes(preview.into_body(), 64 * 1024).await.unwrap())
                    .unwrap();
            assert_eq!(preview[0]["Name"], expected);
            let apply = format!("/Items/RemoteSearch/Apply/{}", item.as_str().unwrap());
            assert_eq!(
                post_json(&app, &apply, &viewer_token, choice.clone())
                    .await
                    .status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                post_json(&app, &apply, &admin, choice).await.status(),
                StatusCode::NO_CONTENT
            );
        }
    }
    assert_eq!(
        detail(&app, &tv_id, &admin).await["ProviderIds"]["Tvdb"],
        "63"
    );
    assert_eq!(
        detail(&app, &anime_id, &admin).await["ProviderIds"]["AniList"],
        "203"
    );
    assert!(detail(&app, absolute_id, &viewer_token).await["ProviderIds"]["Tvdb"].is_null());
    assert_eq!(
        request(&app, "POST", &refresh(absolute_id), &admin)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    refreshed(&state).await;
    let rebound = detail(&app, absolute_id, &viewer_token).await;
    assert_eq!(rebound["Name"], "The New Cour");
    assert_eq!(rebound["ProviderIds"]["Tvdb"], "104");
    assert_eq!(rebound["UserData"]["IsFavorite"], true);
    assert!(detail(&app, ep_id, &admin).await["ProviderIds"]["Tvdb"].is_null());
    assert_eq!(
        request(&app, "POST", &refresh(ep_id), &admin)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    refreshed(&state).await;
    assert_eq!(
        detail(&app, ep_id, &admin).await["ProviderIds"]["Tvdb"],
        "73"
    );

    fixture.unavailable.store(true, Ordering::Relaxed);
    let before_failure = fixture.paths.lock().unwrap().len();
    let replace = refresh(&tv_id) + "&ReplaceAllMetadata=true";
    for _ in 0..2 {
        assert_eq!(
            request(&app, "POST", &replace, &admin).await.status(),
            StatusCode::NO_CONTENT
        );
        refreshed(&state).await;
    }
    assert_eq!(
        fixture.paths.lock().unwrap().len(),
        before_failure + 1,
        "retry during backoff made another provider call"
    );
    assert_eq!(
        detail(&app, &tv_id, &admin).await["ProviderIds"]["Tvdb"],
        "63"
    );
    assert_eq!(
        detail(&app, ep_id, &admin).await["UserData"]["IsFavorite"],
        true
    );
    let calls = fixture.paths.lock().unwrap().len();
    state.stop_catalog();
    state.drain_catalog().await;
    let restarted = start();
    restarted.start_catalog();
    restarted.drain_catalog().await;
    assert_eq!(fixture.paths.lock().unwrap().len(), calls);
    let fresh = api::router(restarted.clone());
    let folders = read_json(&fresh, "/Library/VirtualFolders", &admin).await;
    let anime_options = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|folder| folder["ItemId"] == anime_view)
        .unwrap()["LibraryOptions"]["TypeOptions"]
        .as_array()
        .unwrap();
    assert_eq!(
        anime_options
            .iter()
            .find(|option| option["Type"] == "Series")
            .unwrap()["MetadataFetcherOrder"][0],
        "AniList"
    );
    assert_eq!(
        anime_options
            .iter()
            .find(|option| option["Type"] == "Episode")
            .unwrap()["MetadataFetchers"],
        json!(["TheMovieDb", "TheTVDB"])
    );
    assert_eq!(
        detail(&fresh, &tv_id, &admin).await["ProviderIds"]["Tvdb"],
        "63"
    );
    assert_eq!(
        detail(&fresh, &anime_id, &viewer_token).await["ProviderIds"]["AniList"],
        "203"
    );
    assert_eq!(
        detail(&fresh, absolute_id, &viewer_token).await["ProviderIds"]["Tvdb"],
        "104"
    );
    assert_eq!(
        detail(&fresh, ep_id, &admin).await["ProviderIds"]["Tvdb"],
        "73"
    );
    assert_eq!(
        detail(&fresh, ep_id, &admin).await["UserData"]["IsFavorite"],
        true
    );
    clip(&shows.join("Second Harbor/S01E01.mp4"), &seed);
    run_one_timer(&fresh, &restarted, &admin).await;
    {
        let paths = fixture.paths.lock().unwrap();
        assert!(
            !paths[calls..]
                .iter()
                .any(|path| path.starts_with("/tvdb/") || path == "/anilist/"),
            "restored TVDB cooldown or AniList miss did not survive restart"
        );
        assert!(
            paths[calls..]
                .iter()
                .any(|path| path.contains("Second+Harbor")),
            "the test did not scan the new series"
        );
    }
    println!(
        "Series provider timer counts: aged healthy 0, new miss through two series providers {}, immediate retry 0, new TVDB/AniList calls after restart 0",
        after_miss - request_count
    );
    let calls = fixture.paths.lock().unwrap().len();
    let options = json!({"Id":anime_view,"LibraryOptions":{"TypeOptions":[
        {"Type":"Episode","MetadataFetchers":[]}
    ]}});
    assert_eq!(
        post_json(
            &fresh,
            "/Library/VirtualFolders/LibraryOptions",
            &viewer_token,
            options.clone()
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_json(
            &fresh,
            "/Library/VirtualFolders/LibraryOptions",
            &admin,
            options
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&fresh, "POST", &refresh(absolute_id), &admin)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    refreshed(&restarted).await;
    let detached = detail(&fresh, absolute_id, &viewer_token).await;
    assert_eq!(detached["ProviderIds"], json!({}));
    assert_eq!(detached["UserData"]["IsFavorite"], true);
    assert_eq!(
        detail(&fresh, &anime_id, &viewer_token).await["ProviderIds"]["AniList"],
        "203"
    );
    assert_eq!(
        fixture.paths.lock().unwrap().len(),
        calls,
        "provider opt-out sent a request"
    );
    restarted.stop_catalog();
    restarted.drain_catalog().await;
    let checks = [&episode1, &episode2, &absolute, &private];
    let seed_bytes = fs::read(&seed).unwrap();
    for file in checks {
        assert_eq!(fs::read(file).unwrap(), seed_bytes);
        assert!(file.metadata().unwrap().permissions().readonly());
    }
    assert_eq!(fs::read(local_art).unwrap(), png([15, 170, 60]));
    provider_task.abort();
}
