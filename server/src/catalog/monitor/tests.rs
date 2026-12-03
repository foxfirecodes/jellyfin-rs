use super::super::{
    Catalog, Library, LibrarySpec, METADATA_WORKERS, ScanStart,
    tmdb::tests::{post_json, read_json, request},
};
use crate::{api, store::Store};
use axum::{Router, http::StatusCode};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

const SETTLE: Duration = Duration::from_millis(350);
const ITEMS: &str = "/Items?Recursive=true&IncludeItemTypes=Movie";
const FOLDERS: &str = "/Library/VirtualFolders";
const OPTIONS: &str = "/Library/VirtualFolders/LibraryOptions";

fn clip(path: &Path, seconds: &str) {
    assert!(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=s=64x64:r=10",
                "-t",
                seconds,
                "-c:v",
                "libx264",
                "-threads",
                "1"
            ])
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
}

async fn folders(app: &Router, token: &str, name: &str) -> Value {
    read_json(app, FOLDERS, token)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|folder| folder["Name"] == name)
        .unwrap()
        .clone()
}

async fn movie(app: &Router, token: &str, title: &str) -> Option<Value> {
    read_json(app, ITEMS, token).await["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["Name"] == title)
        .cloned()
}

async fn wait_for_movie(
    app: &Router,
    token: &str,
    title: &str,
    ticks: Option<u64>,
) -> Option<Value> {
    timeout(Duration::from_secs(10), async {
        loop {
            let item = movie(app, token, title).await;
            let published = match (&item, ticks) {
                (None, None) => true,
                (Some(item), Some(ticks)) => item["RunTimeTicks"] == ticks,
                _ => false,
            };
            if published {
                return item;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("watch or scan did not publish {title:?} with runtime {ticks:?}"))
}

async fn save(app: &Router, token: &str, id: &Value, options: Value) {
    assert_eq!(
        post_json(
            app,
            OPTIONS,
            token,
            json!({"Id":id,"LibraryOptions":options})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
}

async fn idle(state: &api::State) {
    timeout(Duration::from_secs(10), state.drain_catalog())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn monitor_reconciles_changed_libraries_and_keeps_scan_task_independent() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    fs::create_dir_all(&target).unwrap();
    let scratch = tempfile::tempdir_in(target).unwrap();
    let work = scratch.path().canonicalize().unwrap();
    let movies = work.join("movies");
    let legacy = work.join("legacy");
    let managed = work.join("managed");
    let extra = work.join("extra");
    for directory in [&movies, &legacy, &managed, &extra] {
        fs::create_dir(directory).unwrap();
    }
    let first = work.join("one.mp4");
    let second = work.join("two.mp4");
    clip(&first, "1");
    clip(&second, "2");

    let data = work.join("data");
    let store = Store::open(&data).unwrap();
    store.add_user("operator", "fixture-only", true).unwrap();
    store.add_user("viewer", "fixture-only", false).unwrap();
    let (_, admin) = store
        .sign_in("operator", "fixture-only", &Default::default())
        .unwrap()
        .unwrap();
    let (viewer, viewer_token) = store
        .sign_in("viewer", "fixture-only", &Default::default())
        .unwrap()
        .unwrap();
    store
        .add_library(
            &LibrarySpec {
                name: "Legacy".into(),
                kind: Library::Movies,
                path: legacy.clone(),
            },
            None,
        )
        .unwrap();
    drop(store);

    let start = || {
        let store = Arc::new(Store::open(&data).unwrap());
        let catalogue = Catalog::configured(
            Some(&movies),
            None,
            store.libraries().unwrap(),
            &store,
            None,
            None,
        )
        .unwrap();
        let state = api::State::new(
            store,
            catalogue,
            None,
            "Watcher fixture".into(),
            None,
            None,
            Default::default(),
        );
        let owner = state.catalog_for_test();
        owner.start_background_tasks(SETTLE);
        owner.queue_scan(ScanStart::Startup);
        (state.clone(), api::router(state))
    };
    let (state, app) = start();
    idle(&state).await;
    let owner = state.catalog_for_test();
    assert_eq!(
        read_json(&app, "/System/Info", &viewer_token).await["SupportsLibraryMonitor"],
        true
    );
    assert_eq!(
        folders(&app, &admin, "Movies").await["LibraryOptions"]["EnableRealtimeMonitor"],
        true
    );
    let legacy = folders(&app, &admin, "Legacy").await;
    assert_eq!(legacy["LibraryOptions"]["EnableRealtimeMonitor"], false);
    assert_eq!(
        post_json(
            &app,
            &format!("/Users/{}/Policy", viewer.id),
            &admin,
            json!({"EnableAllFolders":false, "EnabledFolders":[legacy["ItemId"]]})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    fs::copy(&first, work.join("legacy/Fallback.mp4")).unwrap();

    assert_eq!(
        post_json(
            &app,
            "/Library/VirtualFolders?name=Managed&collectionType=movies&refreshLibrary=false",
            &admin,
            json!({"LibraryOptions":{"PathInfos":[{"Path":managed}]}})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let folder = folders(&app, &admin, "Managed").await;
    let id = &folder["ItemId"];
    assert_eq!(folder["LibraryOptions"]["EnableRealtimeMonitor"], false);
    assert_eq!(
        post_json(
            &app,
            OPTIONS,
            &viewer_token,
            json!({"Id":id,"LibraryOptions":{"EnableRealtimeMonitor":true}})
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    save(&app, &admin, id, json!({"EnableRealtimeMonitor":true})).await;
    save(&app, &admin, id, json!({})).await;
    assert_eq!(
        folders(&app, &admin, "Managed").await["LibraryOptions"]["EnableRealtimeMonitor"],
        true
    );
    let path_edit = format!("{OPTIONS}?refreshLibrary=false");
    assert_eq!(
        post_json(
            &app,
            &path_edit,
            &admin,
            json!({"Id":id,"LibraryOptions":{"PathInfos":[{"Path":managed},{"Path":extra}]}})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    // Keep writing a playable file past the first deadline. The nested directory
    // and the changes within it should be collected by one quiet window.
    let nested = extra.join("nested");
    fs::create_dir(&nested).unwrap();
    let media = nested.join("Signal.mp4");
    fs::copy(&first, &media).unwrap();
    let mut writing = fs::OpenOptions::new().append(true).open(&media).unwrap();
    for _ in 0..6 {
        sleep(Duration::from_millis(75)).await;
        writing.write_all(b"\0").unwrap();
        assert!(movie(&app, &admin, "Signal").await.is_none());
    }
    drop(writing);
    let item = wait_for_movie(&app, &admin, "Signal", Some(10_000_000))
        .await
        .unwrap();
    let playback = format!("/Items/{}/PlaybackInfo", item["Id"].as_str().unwrap());
    assert_eq!(
        request(&app, "GET", &playback, &viewer_token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(movie(&app, &admin, "Fallback").await.is_none());

    let segments = format!("/MediaSegments/{}", item["Id"].as_str().unwrap());
    let sidecar = nested.join("Signal.mp4.segments.json");
    fs::write(
        &sidecar,
        r#"[{"Type":"Intro","StartTicks":0,"EndTicks":5000000}]"#,
    )
    .unwrap();
    let wait_for_segments = |count| {
        let segments = &segments;
        let app = &app;
        let admin = &admin;
        timeout(Duration::from_secs(10), async move {
            while read_json(app, segments, admin).await["TotalRecordCount"] != count {
                sleep(Duration::from_millis(20)).await;
            }
        })
    };
    wait_for_segments(1).await.unwrap();
    fs::remove_file(sidecar).unwrap();
    wait_for_segments(0).await.unwrap();

    let staged = nested.join("staged");
    fs::copy(&second, &staged).unwrap();
    fs::rename(&staged, &media).unwrap();
    let replaced = wait_for_movie(&app, &admin, "Signal", Some(20_000_000))
        .await
        .unwrap();
    assert_eq!(replaced["Id"], item["Id"]);
    let renamed = nested.join("Renamed.mp4");
    fs::rename(&media, &renamed).unwrap();
    wait_for_movie(&app, &admin, "Renamed", Some(20_000_000)).await;
    wait_for_movie(&app, &admin, "Signal", None).await;
    fs::remove_file(&renamed).unwrap();
    wait_for_movie(&app, &admin, "Renamed", None).await;
    drop(
        owner
            .refreshes
            .acquire_many(METADATA_WORKERS)
            .await
            .unwrap(),
    );

    // Removing a location discards changes from it even while the debounce is pending.
    fs::copy(&first, extra.join("Stale.mp4")).unwrap();
    assert_eq!(
        post_json(
            &app,
            &path_edit,
            &admin,
            json!({"Id":id,"LibraryOptions":{"PathInfos":[{"Path":managed}]}})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    fs::copy(&first, extra.join("Detached.mp4")).unwrap();
    assert!(
        !owner
            .monitor
            .changes
            .roots
            .lock()
            .unwrap()
            .contains_key(&extra)
    );
    assert!(movie(&app, &admin, "Stale").await.is_none());

    let task = read_json(&app, "/ScheduledTasks", &admin).await[0].clone();
    assert_eq!(task["State"], "Idle");
    assert!(task["LastExecutionResult"].is_null());
    let id_task = task["Id"].as_str().unwrap();
    let trigger = format!("/ScheduledTasks/{id_task}/Triggers");
    let manual = format!("/ScheduledTasks/Running/{id_task}");
    let gate = owner
        .refreshes
        .acquire_many(METADATA_WORKERS)
        .await
        .unwrap();
    fs::copy(&first, movies.join("Queued.mp4")).unwrap();
    assert_eq!(
        request(&app, "POST", &manual, &admin).await.status(),
        StatusCode::NO_CONTENT
    );
    sleep(SETTLE * 2).await;
    assert!(movie(&app, &admin, "Queued").await.is_none());
    assert_eq!(
        request(&app, "DELETE", &manual, &admin).await.status(),
        StatusCode::NO_CONTENT
    );
    idle(&state).await;
    drop(gate);
    wait_for_movie(&app, &admin, "Queued", Some(10_000_000)).await;
    assert!(movie(&app, &admin, "Fallback").await.is_none());
    assert_eq!(
        read_json(&app, "/ScheduledTasks", &admin).await[0]["LastExecutionResult"]["Status"],
        "Cancelled"
    );

    let gate = owner
        .refreshes
        .acquire_many(METADATA_WORKERS)
        .await
        .unwrap();
    assert_eq!(
        post_json(
            &app,
            &trigger,
            &admin,
            json!([{"Type":"IntervalTrigger","IntervalTicks":10_000_000}])
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    timeout(
        Duration::from_secs(10),
        owner.subscribe_scan().wait_for(|scan| scan.running()),
    )
    .await
    .unwrap()
    .unwrap();
    fs::copy(&first, movies.join("Timer Overlap.mp4")).unwrap();
    sleep(SETTLE * 2).await;
    assert!(movie(&app, &admin, "Timer Overlap").await.is_none());
    drop(gate);
    wait_for_movie(&app, &admin, "Fallback", Some(10_000_000)).await;
    wait_for_movie(&app, &admin, "Timer Overlap", Some(10_000_000)).await;
    idle(&state).await;
    assert_eq!(
        post_json(&app, &trigger, &admin, json!([])).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        read_json(&app, "/ScheduledTasks", &admin).await[0]["LastExecutionResult"]["Status"],
        "Completed"
    );
    drop(
        owner
            .refreshes
            .acquire_many(METADATA_WORKERS)
            .await
            .unwrap(),
    );

    save(&app, &admin, id, json!({"EnableRealtimeMonitor":false})).await;
    save(
        &app,
        &admin,
        &legacy["ItemId"],
        json!({"EnableRealtimeMonitor":true}),
    )
    .await;
    fs::copy(&first, managed.join("Disabled.mp4")).unwrap();
    sleep(SETTLE * 2).await;
    assert!(movie(&app, &admin, "Disabled").await.is_none());
    let gate = owner
        .refreshes
        .acquire_many(METADATA_WORKERS)
        .await
        .unwrap();
    fs::copy(&first, movies.join("During Shutdown.mp4")).unwrap();
    sleep(SETTLE * 2).await;
    state.stop_catalog();
    idle(&state).await;
    assert!(owner.monitor.watcher.lock().unwrap().is_none());
    assert!(movie(&app, &admin, "During Shutdown").await.is_none());
    drop(gate);
    drop(app);
    drop(state);

    let (state, app) = start();
    idle(&state).await;
    assert_eq!(
        folders(&app, &admin, "Managed").await["LibraryOptions"]["EnableRealtimeMonitor"],
        false
    );
    assert!(movie(&app, &admin, "Disabled").await.is_some());
    fs::copy(&first, managed.join("Still Disabled.mp4")).unwrap();
    fs::copy(&first, work.join("legacy/Now Watched.mp4")).unwrap();
    wait_for_movie(&app, &admin, "Now Watched", Some(10_000_000)).await;
    assert!(movie(&app, &admin, "Still Disabled").await.is_none());
    state.stop_catalog();
    idle(&state).await;
}
