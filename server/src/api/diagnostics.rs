use super::{ApiResult, Json, Scope, State, playback_sessions};
use axum::{
    extract::State as ExtractState,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(super) async fn report(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Response> {
    scope.require_admin()?;
    let sessions = playback_sessions::administrative_rows(&state, &scope).await?;
    let playback = state.0.remux.as_ref().map_or_else(
        || json!({"Mode":"FFmpeg unavailable"}),
        |remux| remux.playback_capabilities(),
    );
    let attention = state.0.catalog.attention(&scope.session.account.libraries);
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({"Playback":playback, "Sessions":sessions, "Attention":attention})),
    )
        .into_response())
}

pub(super) async fn page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'"),
        ],
        include_str!("diagnostics.html"),
    ).into_response()
}

pub(super) async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("diagnostics.js"),
    )
}

pub(super) async fn styles() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("diagnostics.css"),
    )
}
