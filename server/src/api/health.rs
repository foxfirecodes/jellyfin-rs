use super::{ExtractState, Json, State, StatusCode};
use serde::Serialize;

pub(super) async fn ping() -> &'static str {
    super::PRODUCT_NAME
}

pub(super) async fn health(ExtractState(state): ExtractState<State>) -> (StatusCode, &'static str) {
    match state.0.store.probe() {
        Ok(_) => (StatusCode::OK, "Healthy"),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "Unhealthy"),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Readiness {
    status: &'static str,
    indexing: bool,
}

pub(super) async fn readiness(
    ExtractState(state): ExtractState<State>,
) -> (StatusCode, Json<Readiness>) {
    let server = &state.0;
    let status = if server.catalog.is_stopping() {
        "Stopping"
    } else {
        match server.store.probe() {
            Ok(true) => "Ready",
            Ok(false) => "SetupRequired",
            Err(_) => "Unavailable",
        }
    };
    let code = if status == "Ready" {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(Readiness {
            status,
            indexing: server.catalog.scan_state().running(),
        }),
    )
}
