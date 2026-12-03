use super::*;
use crate::catalog::ScanStart;
use base64::{Engine, engine::general_purpose::STANDARD};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_movie_and_show_survive_local_precedence_scans_and_restart() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    fs::create_dir_all(&target).unwrap();
    let work = tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap();
    let data = work.path().join("data");
    let movies = work.path().join("Movies");
    let movie_folder = movies.join("Wrong Feature");
    let shows = work.path().join("Shows");
    let series_folder = shows.join("Wrong Series");
    let season = series_folder.join("Season 01");
    fs::create_dir_all(&movie_folder).unwrap();
    fs::create_dir_all(&season).unwrap();
    let video = movie_folder.join("Wrong Feature.mp4");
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
            .arg(&video)
            .status()
            .unwrap()
            .success()
    );
    fs::copy(&video, season.join("Wrong Series S01E01.mp4")).unwrap();
    let indexed_art = png([8, 70, 134]);
    let second_art = png([9, 120, 74]);
    fs::write(movie_folder.join("backdrop.png"), &indexed_art).unwrap();
    fs::write(movie_folder.join("backdrop2.png"), &second_art).unwrap();
    fs::write(series_folder.join("backdrop.png"), &indexed_art).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let provider_app = Router::new()
        .fallback(provider)
        .with_state(Arc::new(Fixture::default()));
    let provider_task =
        tokio::spawn(async move { axum::serve(listener, provider_app).await.unwrap() });
    let store = Store::open(&data).unwrap();
    store
        .add_user("operator", "metadata-fixture-password", true)
        .unwrap();
    store
        .add_user("viewer", "metadata-fixture-password", false)
        .unwrap();
    let (_, admin) = store
        .sign_in("operator", "metadata-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let (viewer_account, viewer) = store
        .sign_in("viewer", "metadata-fixture-password", &Default::default())
        .unwrap()
        .unwrap();
    let start = || {
        let store = Arc::new(Store::open(&data).unwrap());
        let tmdb = Tmdb::new(
            &data,
            "synthetic-test-read-token",
            format!("{origin}/3/").parse().unwrap(),
            format!("{origin}/images/").parse().unwrap(),
        )
        .unwrap();
        let catalog = Catalog::configured(
            Some(&movies),
            Some(&shows),
            Vec::new(),
            &store,
            None,
            Some(&tmdb),
        )
        .unwrap();
        let web = env::var_os("JELLYFIN_QA_METADATA_WEB").map(PathBuf::from);
        let state = api::State::new(
            store,
            catalog,
            web,
            "Repair fixture".into(),
            None,
            Some(tmdb),
            Default::default(),
        );
        let owner = state.catalog_for_test();
        owner.start_background_tasks(Duration::from_millis(250));
        owner.queue_scan(ScanStart::Startup);
        (state.clone(), api::router(state))
    };
    let (state, app) = start();
    state.drain_catalog().await;
    let mut items = Vec::new();
    for (kind, old_id, old_name, new_id, new_name, year, plot, nfo) in [
        (
            "Movie",
            112,
            "The Man Who Knew Too Much",
            16001,
            "Lantern at Noon",
            1956,
            "Selected provider plot",
            movie_folder.join("movie.nfo"),
        ),
        (
            "Series",
            16000,
            "Wrong Harbor",
            16002,
            "Restored Harbor",
            2021,
            "Selected show plot",
            series_folder.join("tvshow.nfo"),
        ),
    ] {
        let rows = read_json(
            &app,
            &format!("/Items?Recursive=true&IncludeItemTypes={kind}"),
            &admin,
        )
        .await;
        let id = rows["Items"][0]["Id"].as_str().unwrap().to_owned();
        let entry = format!("/Items/{id}");
        let search = format!("/Items/RemoteSearch/{kind}");
        let apply = format!("/Items/RemoteSearch/Apply/{id}?ReplaceAllImages=true");
        let status = |choice: u32| json!({"ProviderIds":{"Tmdb":choice.to_string()}});
        assert_eq!(
            post_json(&app, &apply, &admin, status(old_id))
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(read_json(&app, &entry, &admin).await["Name"], old_name);
        assert_eq!(
            post_json(&app, &apply, &viewer, status(new_id))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_json(&app, &entry, &viewer, json!({"Name":"Not allowed"}))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            read_json(&app, &format!("{entry}/ExternalIdInfos"), &admin).await[0]["Key"],
            "Tmdb"
        );
        assert!(
            read_json(&app, &format!("{entry}/MetadataEditor"), &admin).await["Cultures"]
                .is_array()
        );
        for (name, count) in [("No Such Catalog Match", 0), (new_name, 1)] {
            let response = post_json(
                &app,
                &search,
                &admin,
                json!({"ItemId":id, "SearchInfo":{"Name":name,"Year":year}}),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let choices: Vec<Value> =
                serde_json::from_slice(&to_bytes(response.into_body(), 16384).await.unwrap())
                    .unwrap();
            assert_eq!(choices.len(), count);
            if let Some(choice) = choices.first() {
                assert_eq!(choice["Name"], new_name);
                assert_eq!(choice["ProductionYear"], year);
                assert_eq!(choice["SearchProviderName"], "TheMovieDb");
                assert!(choice["ImageUrl"].as_str().unwrap().starts_with(&origin));
                assert_eq!(choice["ProviderIds"]["Tmdb"], new_id.to_string());
            }
        }
        if kind == "Movie" {
            assert_eq!(
                post_json(&app, &apply, &admin, status(16500))
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(read_json(&app, &entry, &admin).await["Name"], old_name);
        }
        if env::var_os("JELLYFIN_QA_METADATA_DESKTOP").is_some()
            || env::var_os("JELLYFIN_QA_METADATA_WEB").is_some()
        {
            repair_in_clients(
                &app,
                work.path(),
                &id,
                kind,
                ["identify", old_name, new_name, &year.to_string()],
            )
            .await;
        } else {
            assert_eq!(
                post_json(&app, &apply, &admin, status(new_id))
                    .await
                    .status(),
                StatusCode::NO_CONTENT
            );
        }
        let selected = read_json(&app, &entry, &admin).await;
        assert_eq!(selected["Id"], id);
        assert_eq!(selected["ProviderIds"]["Tmdb"], new_id.to_string());
        assert_eq!(selected["Name"], new_name);
        assert_eq!(selected["Overview"], plot);
        store.set_favorite(&viewer_account.id, &id, true).unwrap();

        let nfo_type = if kind == "Movie" { "movie" } else { "tvshow" };
        fs::write(
            nfo,
            format!("<{nfo_type}><title>Local {kind}</title><plot>NFO plot</plot></{nfo_type}>"),
        )
        .unwrap();
        refreshed(&app, &json!(id), &admin, "NFO plot").await;
        let local = read_json(&app, &entry, &admin).await;
        assert_eq!(local["Name"], format!("Local {kind}"));
        assert_eq!(local["ProviderIds"]["Tmdb"], new_id.to_string());

        if env::var_os("JELLYFIN_QA_METADATA_WEB").is_some()
            || env::var_os("JELLYFIN_QA_METADATA_DESKTOP").is_some()
        {
            repair_in_clients(
                &app,
                work.path(),
                &id,
                kind,
                [
                    "edit",
                    &format!("Local {kind}"),
                    &format!("Manual {kind}"),
                    "",
                ],
            )
            .await;
        }
        // A stock Web echo of the full form can include a year string and blank fields.
        assert_eq!(post_json(&app, &entry, &admin, json!({
            "Id":id, "Name":format!("Manual {kind}"), "ProductionYear":year.to_string(),
            "OriginalLanguage":"", "LockedFields":[], "LockData":false, "ProviderIds":local["ProviderIds"],
        })).await.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            read_json(&app, &entry, &admin).await["Overview"],
            "NFO plot"
        );
        assert_eq!(
            post_json(&app, &entry, &admin, json!({"Overview":"Manual plot"}))
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            read_json(&app, &entry, &admin).await["Overview"],
            "Manual plot"
        );
        assert_eq!(
            post_json(&app, &entry, &admin, json!({"Overview":null}))
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            post_json(
                &app,
                &entry,
                &admin,
                json!({"Name":"Not applied", "ProductionYear":1900})
            )
            .await
            .status(),
            StatusCode::NOT_IMPLEMENTED
        );

        let images = format!("{entry}/Images");
        let backdrop = format!("{images}/Backdrop/0");
        assert_eq!(image_bytes(&app, &backdrop, &viewer).await, indexed_art);
        let uploaded = png([220, 170, 20]);
        assert_eq!(
            upload(&app, &backdrop, &viewer, &uploaded).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            upload(&app, &format!("{images}/Backdrop/1"), &admin, &uploaded).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            upload(&app, &format!("{images}/Logo"), &admin, &uploaded).await,
            StatusCode::NOT_IMPLEMENTED
        );
        assert_eq!(
            upload(&app, &backdrop, &admin, &uploaded).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(image_bytes(&app, &backdrop, &viewer).await, uploaded);
        assert_eq!(
            read_json(&app, &entry, &admin).await["BackdropImageTags"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(
            read_json(&app, &images, &admin)
                .await
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["ImageType"] == "Backdrop" && row["IsUploadedOverride"] == true)
        );
        items.push((kind, entry, id, new_id, uploaded));
    }

    state.catalog_for_test().queue_scan(ScanStart::Scheduled);
    state.drain_catalog().await;
    state.stop_catalog();
    state.drain_catalog().await;
    drop(app);
    drop(state);
    let (state, app) = start();
    state.drain_catalog().await;
    for (kind, entry, id, new_id, uploaded) in items {
        let saved = read_json(&app, &entry, &viewer).await;
        assert_eq!(saved["Id"], id);
        assert_eq!(saved["Name"], format!("Manual {kind}"));
        assert_eq!(saved["Overview"], "");
        assert_eq!(saved["ProviderIds"]["Tmdb"], new_id.to_string());
        assert_eq!(saved["UserData"]["IsFavorite"], true);
        let backdrop = format!("{entry}/Images/Backdrop/0");
        assert_eq!(image_bytes(&app, &backdrop, &viewer).await, uploaded);
        assert_eq!(
            request(&app, "DELETE", &backdrop, &viewer).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(&app, "DELETE", &backdrop, &admin).await.status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(image_bytes(&app, &backdrop, &viewer).await, indexed_art);
        if kind == "Movie" {
            assert_eq!(
                image_bytes(&app, &format!("{entry}/Images/Backdrop/1"), &viewer).await,
                second_art
            );
        }
        assert_eq!(
            request(&app, "DELETE", &backdrop, &admin).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    state.stop_catalog();
    state.drain_catalog().await;
    provider_task.abort();
    assert!(provider_task.await.unwrap_err().is_cancelled());
}

async fn upload(app: &Router, uri: &str, token: &str, image: &[u8]) -> StatusCode {
    app.clone()
        .oneshot(
            Request::post(uri)
                .header("x-emby-token", token)
                .header("content-type", "image/png")
                .body(Body::from(STANDARD.encode(image)))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn image_bytes(app: &Router, uri: &str, token: &str) -> Vec<u8> {
    let response = request(app, "GET", uri, token).await;
    assert_eq!(response.status(), StatusCode::OK);
    to_bytes(response.into_body(), 16384)
        .await
        .unwrap()
        .to_vec()
}

async fn repair_in_clients(app: &Router, work: &Path, id: &str, kind: &str, args: [&str; 4]) {
    use std::net::SocketAddr;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = app.clone();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let artifacts = work.join(format!("{kind}-{}", args[0]));
    fs::create_dir(&artifacts).unwrap();
    let runner = env::var_os("JELLYFIN_QA_METADATA_PYTHON").unwrap_or_else(|| "python3".into());
    let child = tokio::process::Command::new(runner)
        .arg(root.join("qa/server/metadata_repair.py"))
        .args([&origin, id])
        .args(args)
        .arg(&artifacts)
        .kill_on_drop(true)
        .status();
    assert!(
        tokio::time::timeout(Duration::from_secs(90), child)
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    task.abort();
}
