use super::{
    ApiError, ApiResult, BAD_REQUEST, NOT_FOUND, Scope, State, key,
    service_keys::MaintenanceAccess, syncplay::SyncPlay,
};
use crate::catalog::{ScanOutcome, ScanStart, ScanState, ScanTrigger};
use axum::{
    Json,
    extract::{Path, State as ExtractState, WebSocketUpgrade, ws::Message},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

// The pinned Jellyfin task ID is derived from the upstream task's type name.
const SCAN_TASK_ID: &str = "7738148ffcd07979c7ceb148e06b3aed";
const SCAN_TASK_KEY: &str = "RefreshLibrary";
const SCAN_TASK_NAME: &str = "Scan Media Library";

pub(super) async fn start_library_scan(
    ExtractState(state): ExtractState<State>,
    access: MaintenanceAccess,
) -> ApiResult<StatusCode> {
    access.require_scan_access()?;
    state.0.catalog.queue_scan(ScanStart::Refresh);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn start_scan_task(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    check_task_id(&id)?;
    state.0.catalog.queue_scan(ScanStart::Scheduled);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn stop_scan_task(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    check_task_id(&id)?;
    if !state.0.catalog.cancel_scan() {
        return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn scheduled_tasks(
    ExtractState(state): ExtractState<State>,
    access: MaintenanceAccess,
) -> ApiResult<Json<[Value; 1]>> {
    access.require_scan_access()?;
    Ok(Json([task_dto(&state.0.catalog.scan_state())]))
}

pub(super) async fn scheduled_task(
    ExtractState(state): ExtractState<State>,
    access: MaintenanceAccess,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    access.require_scan_access()?;
    check_task_id(&id)?;
    Ok(Json(task_dto(&state.0.catalog.scan_state())))
}

fn check_task_id(id: &str) -> ApiResult<()> {
    if key(id).as_deref() == Some(SCAN_TASK_ID) {
        Ok(())
    } else {
        Err(NOT_FOUND)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct TriggerUpdate {
    #[serde(flatten)]
    trigger: ScanTrigger,
    max_runtime_ticks: Option<u64>,
    max_runtime_ms: Option<u64>,
}

pub(super) async fn set_scan_triggers(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(triggers): Json<Vec<TriggerUpdate>>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    check_task_id(&id)?;
    if triggers.len() > 16
        || triggers.iter().any(|entry| {
            !entry.trigger.valid()
                || entry.max_runtime_ticks.unwrap_or(0) != 0
                || entry.max_runtime_ms.unwrap_or(0) != 0
        })
    {
        return Err(BAD_REQUEST);
    }
    state
        .0
        .catalog
        .set_scan_triggers(triggers.into_iter().map(|entry| entry.trigger).collect())?;
    Ok(StatusCode::NO_CONTENT)
}

fn task_dto(state: &ScanState) -> Value {
    let mut task = json!({
        "Id": SCAN_TASK_ID,
        "Key": SCAN_TASK_KEY,
        "Name": SCAN_TASK_NAME,
        "Description": "Scans the configured libraries for new, updated, and removed media.",
        "Category": "Library",
        "State": if state.cancelling() { "Cancelling" } else if state.running() { "Running" } else { "Idle" },
        "IsHidden": false,
        "Triggers": state.triggers,
    });
    if let Some(run) = &state.last {
        let mut result = json!({
            "StartTimeUtc": run.start,
            "EndTimeUtc": run.end,
            "Status": run.outcome.label(),
            "Name": SCAN_TASK_NAME,
            "Key": SCAN_TASK_KEY,
            "Id": SCAN_TASK_ID,
        });
        if let ScanOutcome::Failed(details) = &run.outcome {
            result["ErrorMessage"] = json!("Library scan finished with errors.");
            result["LongErrorMessage"] = json!(details.join("\n"));
        }
        task["LastExecutionResult"] = result;
    }
    task
}

#[derive(Deserialize)]
struct SocketRequest {
    #[serde(rename = "MessageType")]
    kind: String,
}

pub(super) async fn socket(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    ws: WebSocketUpgrade,
) -> Response {
    let token = scope.token;
    let session = scope.session;
    let device = scope.client;
    ws.on_upgrade(move |mut socket| async move {
        enum Change {
            Task,
            Library(std::sync::Arc<crate::catalog::LibraryBatch>),
            Watch(std::sync::Arc<super::library::WatchChange>),
            SyncPlay(std::sync::Arc<super::syncplay::Event>),
            Remote(Value),
            KeepAlive,
            Reauthorize,
        }

        let mut updates = state.0.catalog.subscribe_scan();
        let mut library = state.0.catalog.subscribe_library();
        let mut watch = state.0.watch_changes.subscribe();
        let mut revocations = state.0.sessions_revoked.subscribe();
        let mut remote =
            super::remote::Connection::open(&state, &token, &session.token_hash, device);
        let mut syncplay = state
            .0
            .syncplay
            .connect(&session.token_hash, &session.account);
        let mut keep_alive = tokio::time::interval(std::time::Duration::from_secs(10));
        let mut subscribed = false;
        loop {
            let change = tokio::select! {
                _ = state.0.catalog.stopping() => break,
                _ = revocations.changed() => Change::Reauthorize,
                incoming = socket.recv() => match incoming {
                    Some(Ok(Message::Text(text))) => {
                        remote.seen();
                        let Ok(request) = serde_json::from_str::<SocketRequest>(&text) else {
                            continue;
                        };
                        match request.kind.as_str() {
                            "ScheduledTasksInfoStart" if session.account.administrator => {
                                subscribed = true;
                                Change::Task
                            }
                            "ScheduledTasksInfoStop" => {
                                subscribed = false;
                                continue;
                            }
                            "KeepAlive" => Change::KeepAlive,
                            _ => continue,
                        }
                    }
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    _ => continue,
                },
                changed = updates.changed(), if subscribed => {
                    if changed.is_err() {
                        break;
                    }
                    Change::Task
                },
                changed = library.recv() => match changed {
                    Ok(change) => Change::Library(change),
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                },
                changed = watch.recv() => match changed {
                    Ok(change) => Change::Watch(change),
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                },
                changed = syncplay.recv() => match changed {
                    Ok(change) => Change::SyncPlay(change),
                    Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => break,
                },
                command = remote.recv() => Change::Remote(command),
                _ = keep_alive.tick() => Change::KeepAlive,
            };
            let Ok(Some(current_session)) = state.0.store.authorize(&token) else {
                break;
            };
            let message = match change {
                Change::Watch(event) => match event.message(&state.0, &current_session.account) {
                    Ok(Some(message)) => message,
                    _ => continue,
                },
                Change::SyncPlay(event) => {
                    if !event.visible_to(&current_session.token_hash, &current_session.account) {
                        continue;
                    }
                    event.message.clone()
                }
                Change::Library(batch) => {
                    let access = &current_session.account.libraries;
                    let Some(change) = batch.visible_to(access) else {
                        continue;
                    };
                    let catalog = state.0.catalog.snapshot();
                    let collections: Vec<_> =
                        if change.items_added.is_empty() && change.items_removed.is_empty() {
                            Vec::new()
                        } else {
                            catalog
                                .libraries()
                                .filter(|root| access.allows(&root.id))
                                .map(|root| &root.id)
                                .collect()
                        };
                    json!({
                        "MessageId": super::new_id(),
                        "MessageType": "LibraryChanged",
                        "Data": {
                            "FoldersAddedTo": change.folders_added_to,
                            "FoldersRemovedFrom": change.folders_removed_from,
                            "ItemsAdded": change.items_added,
                            "ItemsRemoved": change.items_removed,
                            "ItemsUpdated": change.items_updated,
                            "CollectionFolders": collections,
                            "IsEmpty": false,
                        },
                    })
                }
                Change::Task if current_session.account.administrator => {
                    let task = task_dto(&updates.borrow_and_update());
                    json!({"MessageType": "ScheduledTasksInfo", "Data": [task]})
                }
                Change::Task => break,
                Change::Remote(command) => command,
                Change::Reauthorize => continue,
                Change::KeepAlive => {
                    state
                        .0
                        .syncplay
                        .maintain(&state.0.store, &state.0.catalog.snapshot());
                    json!({"MessageType": "KeepAlive"})
                }
            };
            if socket
                .send(Message::Text(message.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
        SyncPlay::disconnect(state, session.token_hash);
    })
}
