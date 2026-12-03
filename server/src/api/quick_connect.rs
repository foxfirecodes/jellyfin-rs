use super::{
    ApiError, ApiResult, BAD_REQUEST, ExtractState, HeaderMap, Json, NOT_FOUND, Options, RawQuery,
    Response, Scope, State, StatusCode, UNAUTHORIZED, accounts, header,
    media_browser_authorization, media_browser_parameter,
};
use axum::response::IntoResponse;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING: usize = 128;

#[derive(Default)]
pub(super) struct QuickConnect(Mutex<HashMap<Uuid, Pending>>);

struct Pending {
    code: String,
    device: String,
    name: String,
    client: String,
    version: String,
    created: Timestamp,
    expiry: Instant,
    approved: Option<Vec<u8>>,
}

impl QuickConnect {
    fn pending(&self) -> MutexGuard<'_, HashMap<Uuid, Pending>> {
        let mut pending = self.0.lock().expect("Quick Connect requests");
        let now = Instant::now();
        pending.retain(|_, request| request.expiry > now);
        pending
    }
}

impl Pending {
    fn dto(&self, secret: Uuid) -> Value {
        json!({
            "Code": self.code, "Secret": secret.simple().to_string(),
            "Authenticated": self.approved.is_some(), "DeviceId": self.device,
            "DeviceName": self.name, "AppName": self.client, "AppVersion": self.version,
            "DateAdded": self.created,
        })
    }
}

fn private(value: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response()
}

fn field<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    media_browser_authorization(headers)
        .and_then(|value| media_browser_parameter(value, name))
        .filter(|value| !value.is_empty() && value.len() <= 256)
}

pub(super) async fn initiate(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let device = field(&headers, "deviceid").ok_or(BAD_REQUEST)?;
    let mut pending = state.0.quick_connect.pending();
    if pending.len() >= MAX_PENDING {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS));
    }
    let code = loop {
        let value = Uuid::new_v4().as_u128() >> 96;
        let code = format!("{:06}", value % 1_000_000);
        if !pending.values().any(|request| request.code == code) {
            break code;
        }
    };
    let secret = Uuid::new_v4();
    let request = Pending {
        code,
        device: device.to_owned(),
        name: field(&headers, "device").unwrap_or_default().to_owned(),
        client: field(&headers, "client").unwrap_or_default().to_owned(),
        version: field(&headers, "version").unwrap_or_default().to_owned(),
        created: Timestamp::now(),
        expiry: Instant::now() + LIFETIME,
        approved: None,
    };
    let response = private(request.dto(secret));
    pending.insert(secret, request);
    Ok(response)
}

pub(super) async fn status(
    ExtractState(state): ExtractState<State>,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let query = Options::parse(query.as_deref());
    let secret = query
        .get("secret")
        .and_then(|secret| secret.parse::<Uuid>().ok())
        .ok_or(NOT_FOUND)?;
    let pending = state.0.quick_connect.pending();
    Ok(private(pending.get(&secret).ok_or(NOT_FOUND)?.dto(secret)))
}

pub(super) async fn authorize(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<bool>> {
    let code = scope.query.get("code").ok_or(BAD_REQUEST)?;
    let mut pending = state.0.quick_connect.pending();
    let Some(request) = pending.values_mut().find(|request| request.code == code) else {
        return Ok(Json(false));
    };
    let approver = &scope.session.token_hash;
    if let Some(previous) = &request.approved {
        return Ok(Json(previous == approver));
    }
    request.approved = Some(approver.clone());
    Ok(Json(true))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Redeem {
    secret: Uuid,
}

pub(super) async fn authenticate(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
    Json(body): Json<Redeem>,
) -> ApiResult<Response> {
    let mut pending = state.0.quick_connect.pending();
    let request = pending.get(&body.secret).ok_or(NOT_FOUND)?;
    if field(&headers, "deviceid") != Some(request.device.as_str()) {
        return Err(UNAUTHORIZED);
    }
    let approver = request.approved.as_ref().ok_or(UNAUTHORIZED)?;
    let result = state.0.store.quick_connect_sign_in(approver)?;
    pending.remove(&body.secret);
    let (account, token) = result.ok_or(UNAUTHORIZED)?;
    Ok(private(accounts::authentication_result(
        &state.0, &account, &token,
    )))
}
