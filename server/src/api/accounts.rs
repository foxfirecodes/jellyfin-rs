use super::{
    Account, ApiError, ApiResult, BAD_REQUEST, BTreeSet, ExtractState, HeaderMap, Json, NOT_FOUND,
    Path, Scope, Server, State, StatusCode, UNAUTHORIZED, client_device, key, stable_id,
};
use crate::store::{
    LibraryAccess, PlaybackPreferences, SyncPlayAccess, TranscodePolicy, UserPolicyUpdate,
};
use serde::Deserialize;
use serde_json::{Value, json};

const AUTH_PROVIDER: &str = "Jellyfin.Server.Implementations.Users.DefaultAuthenticationProvider";
const RESET_PROVIDER: &str = "Jellyfin.Server.Implementations.Users.DefaultPasswordResetProvider";

pub(super) async fn public_users() -> Json<Value> {
    Json(json!([]))
}

fn user_dto(server: &Server, user: &Account) -> Value {
    let enabled_folders = match &user.libraries {
        LibraryAccess::All => None,
        LibraryAccess::Only(folders) => Some(folders),
    };
    json!({
        "Id": user.id, "Name": user.name, "ServerId": server.store.server_id,
        "HasPassword": user.has_password, "HasConfiguredPassword": user.has_password, "HasConfiguredEasyPassword": false,
        "EnableAutoLogin": false,
        "Policy": {
            "IsAdministrator": user.administrator, "IsHidden": true, "IsDisabled": user.disabled, "EnableMediaPlayback": true,
            "AuthenticationProviderId": AUTH_PROVIDER, "PasswordResetProviderId": RESET_PROVIDER,
            "EnableRemoteAccess": true, "EnableUserPreferenceAccess": true,
            "EnableAllFolders": enabled_folders.is_none(),
            "EnabledFolders": enabled_folders.cloned().unwrap_or_default(),
            "EnableAllDevices": true, "EnabledDevices": [],
            "EnableAllChannels": true, "EnabledChannels": [],
            "EnableLiveTvAccess": false, "EnableAudioPlaybackTranscoding": user.transcode.audio(),
            "EnableVideoPlaybackTranscoding": user.transcode.video(),
            "EnablePlaybackRemuxing": user.transcode.remux(),
            "EnableContentDownloading": user.download, "EnableContentDeletion": false, "SyncPlayAccess": user.sync_play,
            "EnableCollectionManagement": user.collection_management
        },
        "Configuration": {
            "PlayDefaultAudioTrack": user.playback.play_default_audio_track,
            "AudioLanguagePreference": user.playback.audio_language_preference,
            "SubtitleLanguagePreference": user.playback.subtitle_language_preference.as_deref().unwrap_or_default(),
            "SubtitleMode": user.playback.subtitle_mode,
            "EnableNextEpisodeAutoPlay": user.playback.enable_next_episode_auto_play.unwrap_or(false),
            "RememberSubtitleSelections": user.playback.remember_subtitle_selections,
            "OrderedViews": [], "GroupedFolders": [], "LatestItemsExcludes": [], "MyMediaExcludes": [],
            "HidePlayedInLatest": true
        }
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Credentials {
    username: String,
    pw: String,
}

pub(super) async fn sign_in(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
    Json(body): Json<Credentials>,
) -> ApiResult<Json<Value>> {
    let store = state.0.store.clone();
    let device = client_device(&headers);
    let (account, token) = password_job(&state, move || {
        store.sign_in(&body.username, &body.pw, &device)
    })
    .await?
    .ok_or(UNAUTHORIZED)?;
    Ok(Json(authentication_result(&state.0, &account, &token)))
}

pub(super) fn authentication_result(server: &Server, account: &Account, token: &str) -> Value {
    json!({
        "User": user_dto(server, account),
        "AccessToken": token, "ServerId": server.store.server_id,
        "SessionInfo": {
            "Id": stable_id(&server.store.server_id, token.as_bytes()), "UserId": account.id,
            "UserName": account.name, "ServerId": server.store.server_id
        }
    })
}

async fn password_job<T: Send + 'static>(
    state: &State,
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> ApiResult<T> {
    let permit = state
        .0
        .password_checks
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE))?;
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(anyhow::Error::from)??)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct NewUser {
    name: String,
    password: Option<String>,
}

pub(super) async fn create(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(body): Json<NewUser>,
) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    let store = state.0.store.clone();
    let account = password_job(&state, move || {
        store.create_user(
            &body.name,
            body.password.as_deref().unwrap_or_default(),
            false,
            Some(&scope.session),
        )
    })
    .await?;
    Ok(Json(user_dto(&state.0, &account)))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct UserUpdate {
    name: String,
    configuration: Option<PlaybackPreferences>,
}

pub(super) async fn update(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    path: Option<Path<String>>,
    Json(body): Json<UserUpdate>,
) -> ApiResult<StatusCode> {
    let id = target_user(&scope, path)?;
    state
        .0
        .store
        .update_user(&scope.session, &id, &body.name, body.configuration.as_ref())?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct PasswordUpdate {
    #[serde(alias = "currentPw")]
    current_pw: Option<String>,
    #[serde(alias = "newPw")]
    new_pw: Option<String>,
    #[serde(default, alias = "resetPassword")]
    reset_password: bool,
}

pub(super) async fn password(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    path: Option<Path<String>>,
    Json(body): Json<PasswordUpdate>,
) -> ApiResult<StatusCode> {
    let id = target_user(&scope, path)?;
    let worker = state.clone();
    // Finish cleanup even if the HTTP request disconnects while the hash is computed.
    password_job(&state, move || {
        let replacement = if body.reset_password {
            ""
        } else {
            body.new_pw.as_deref().unwrap_or_default()
        };
        let revoked = worker.0.store.set_password(
            &scope.session,
            &id,
            body.current_pw.as_deref().unwrap_or_default(),
            replacement,
            body.reset_password,
        )?;
        if !revoked.is_empty() {
            let _offers = worker.0.playback_access.lock().expect("playback access");
            end_sessions(&worker.0, revoked);
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let id = key(&id).ok_or(NOT_FOUND)?;
    let _offers = state.0.playback_access.lock().expect("playback access");
    end_sessions(&state.0, state.0.store.delete_user(&scope.session, &id)?);
    Ok(StatusCode::NO_CONTENT)
}

fn end_sessions(server: &Server, revoked: Vec<Vec<u8>>) {
    if !revoked.is_empty() {
        server.sessions_revoked.send_replace(());
    }
    for token in revoked {
        server.playback_sessions.remove(&token);
        server.receivers.remove(&token);
        server.syncplay.logout(&token);
        if let Some(remux) = &server.remux {
            remux.stop(&token, None, None);
        }
    }
}

pub(super) async fn devices(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    let user = scope
        .query
        .get("userid")
        .map(|value| key(value).ok_or(BAD_REQUEST))
        .transpose()?;
    let devices = state.0.store.devices(user.as_deref())?;
    let items: Vec<_> = devices.into_iter().map(|device| {
        let name = if device.client.name.is_empty() { "Unnamed device" } else { &device.client.name };
        json!({
            "Id": device.key, "Name": name, "AppName": device.client.app, "AppVersion": device.client.version,
            "LastUserId": device.user_id, "LastUserName": device.user_name,
            "DateLastActivity": device.activity_ms.and_then(|value| jiff::Timestamp::from_millisecond(value).ok()),
        })
    }).collect();
    Ok(Json(
        json!({"Items": items, "TotalRecordCount": items.len(), "StartIndex": 0}),
    ))
}

pub(super) async fn revoke_devices(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let devices = scope
        .query
        .list("id")
        .map(|id| key(id).ok_or(BAD_REQUEST))
        .collect::<ApiResult<BTreeSet<_>>>()?;
    if devices.is_empty() {
        return Err(BAD_REQUEST);
    }
    let _offers = state.0.playback_access.lock().expect("playback access");
    let revoked = state
        .0
        .store
        .revoke_devices(&scope.session, &devices.into_iter().collect::<Vec<_>>())?
        .ok_or(BAD_REQUEST)?;
    end_sessions(&state.0, revoked);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn auth_providers(scope: Scope) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(Json(json!([{ "Id": AUTH_PROVIDER, "Name": "Default" }])))
}

pub(super) async fn password_reset_providers(scope: Scope) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(Json(
        json!([{ "Id": RESET_PROVIDER, "Name": "Default Password Reset Provider" }]),
    ))
}

pub(super) async fn network_config(scope: Scope) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(Json(json!({ "EnableRemoteAccess": true })))
}

pub(super) async fn me(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> (HeaderMap, Json<Value>) {
    (
        scope.artwork_cookie(),
        Json(user_dto(&state.0, &scope.session.account)),
    )
}

pub(super) async fn user(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    if key(&id).as_deref() == Some(&scope.session.account.id) {
        return Ok((
            scope.artwork_cookie(),
            Json(user_dto(&state.0, &scope.session.account)),
        ));
    }
    scope.require_admin()?;
    let account = state
        .0
        .store
        .account(&key(&id).ok_or(NOT_FOUND)?)?
        .ok_or(NOT_FOUND)?;
    Ok((HeaderMap::new(), Json(user_dto(&state.0, &account))))
}

pub(super) async fn users(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Vec<Value>>> {
    scope.require_admin()?;
    Ok(Json(
        state
            .0
            .store
            .accounts()?
            .iter()
            .filter(|user| {
                scope
                    .query
                    .flag("isdisabled")
                    .is_none_or(|disabled| user.disabled == disabled)
            })
            .filter(|_| scope.query.flag("ishidden") != Some(false))
            .map(|user| user_dto(&state.0, user))
            .collect(),
    ))
}

pub(super) async fn save_playback_preferences(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    path: Option<Path<String>>,
    Json(preferences): Json<PlaybackPreferences>,
) -> ApiResult<StatusCode> {
    let id = target_user(&scope, path)?;
    if !state.0.store.set_playback_preferences(&id, &preferences)? {
        return Err(NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}

fn target_user(scope: &Scope, path: Option<Path<String>>) -> ApiResult<String> {
    let account = &scope.session.account;
    let id = path
        .as_ref()
        .map(|Path(id)| id.as_str())
        .or_else(|| scope.query.get("userid"));
    let id = match id {
        Some(id) => key(id).ok_or(NOT_FOUND)?,
        None => account.id.clone(),
    };
    if id != account.id {
        scope.require_admin()?;
    }
    Ok(id)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Policy {
    enable_all_folders: Option<bool>,
    enable_collection_management: Option<bool>,
    enable_content_downloading: Option<bool>,
    sync_play_access: Option<SyncPlayAccess>,
    is_administrator: Option<bool>,
    is_disabled: Option<bool>,
    #[serde(default)]
    enabled_folders: Vec<String>,
    #[serde(flatten)]
    transcode: TranscodePolicy,
}

pub(super) async fn save_policy(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(policy): Json<Policy>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let id = key(&id).ok_or(NOT_FOUND)?;
    let access = if policy.enable_all_folders == Some(false) {
        let folders = policy
            .enabled_folders
            .iter()
            .map(|folder| {
                let id = key(folder).ok_or(BAD_REQUEST)?;
                scope
                    .catalog
                    .libraries()
                    .any(|root| root.id == id)
                    .then_some(id)
                    .ok_or(BAD_REQUEST)
            })
            .collect::<ApiResult<BTreeSet<_>>>()?;
        Some(LibraryAccess::Only(folders))
    } else {
        policy.enable_all_folders.map(|_| LibraryAccess::All)
    };
    let _offers = state.0.playback_access.lock().expect("playback access");
    let change = UserPolicyUpdate {
        libraries: access,
        sync_play: policy.sync_play_access,
        administrator: policy.is_administrator,
        disabled: policy.is_disabled,
        transcode: policy.transcode,
        collection_management: policy.enable_collection_management,
        download: policy.enable_content_downloading,
    };
    let revoked = state
        .0
        .store
        .set_user_policy(&scope.session, &id, &change)?;
    end_sessions(&state.0, revoked);
    if let (Some(remux), Some(account)) = (&state.0.remux, state.0.store.account(&id)?) {
        remux.stop_disallowed(&account);
    }
    state
        .0
        .syncplay
        .maintain(&state.0.store, &state.0.catalog.snapshot());
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn logout(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    state.0.store.logout(&scope.session)?;
    end_sessions(&state.0, vec![scope.session.token_hash]);
    Ok(StatusCode::NO_CONTENT)
}
