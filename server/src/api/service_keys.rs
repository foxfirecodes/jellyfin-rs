use super::{
    ApiResult, BAD_REQUEST, ExtractState, FORBIDDEN, Json, Options, Path, Scope, State, StatusCode,
    UNAUTHORIZED, access_token, library::page,
};
use axum::{extract::FromRequestParts, http::request::Parts};
use serde_json::{Value, json};
use std::path::Path as FilePath;

pub(super) async fn list(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    let keys = crate::service_keys::list(admin_data_directory(&state, &scope)?)?;
    let count = keys.len();
    Ok(page(keys.into_iter().map(|key| json!(key)), count, 0))
}

pub(super) async fn create(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    let directory = admin_data_directory(&state, &scope)?;
    let app = scope
        .query
        .get("app")
        .map(str::trim)
        .filter(|app| {
            !app.is_empty()
                && app.encode_utf16().count() <= 64
                && !app.chars().any(char::is_control)
        })
        .ok_or(BAD_REQUEST)?;
    crate::service_keys::create(directory, app)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn revoke(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(token): Path<String>,
) -> ApiResult<StatusCode> {
    let directory = admin_data_directory(&state, &scope)?;
    if token.len() > 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(BAD_REQUEST);
    }
    crate::service_keys::revoke(directory, &token)?;
    Ok(StatusCode::NO_CONTENT)
}

fn admin_data_directory<'a>(state: &'a State, scope: &Scope) -> ApiResult<&'a FilePath> {
    scope.require_admin()?;
    if !cfg!(unix) {
        return Err(super::ApiError(StatusCode::NOT_IMPLEMENTED));
    }
    Ok(state.0.store.data_directory())
}

// Only the system identity, task reads, and explicit library scan handlers use this extractor.
pub(super) struct MaintenanceAccess {
    can_scan: bool,
}

impl MaintenanceAccess {
    pub(super) fn require_scan_access(&self) -> ApiResult<()> {
        if self.can_scan {
            Ok(())
        } else {
            Err(FORBIDDEN)
        }
    }
}

impl FromRequestParts<State> for MaintenanceAccess {
    type Rejection = super::ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &State) -> ApiResult<Self> {
        match Scope::from_request_parts(parts, state).await {
            Ok(scope) => {
                return Ok(Self {
                    can_scan: scope.session.account.administrator,
                });
            }
            Err(error) if error.0 != StatusCode::UNAUTHORIZED => return Err(error),
            Err(_) => {}
        }
        let header_only = Options::default();
        let token = access_token(&parts.headers, &header_only)?;
        if Options::parse(parts.uri.query()).get("userid").is_some()
            || !crate::service_keys::matches(state.0.store.data_directory(), token)?
        {
            return Err(UNAUTHORIZED);
        }
        Ok(Self { can_scan: true })
    }
}
