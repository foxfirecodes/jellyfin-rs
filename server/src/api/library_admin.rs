use super::{ApiError, ApiResult, BAD_REQUEST, FORBIDDEN, NOT_FOUND, Scope, State};
use crate::catalog::{Library, LibraryError, LibrarySpec, ScanStart};
use axum::{Json, extract::State as ExtractState, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

impl From<LibraryError> for ApiError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::Busy | LibraryError::Duplicate => Self(StatusCode::CONFLICT),
            LibraryError::InvalidPath => BAD_REQUEST,
            LibraryError::Missing => NOT_FOUND,
            LibraryError::StartupRoot => FORBIDDEN,
            LibraryError::Store(error) => error.into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct AddFolder {
    library_options: Option<FolderOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderOptions {
    #[serde(default)]
    path_infos: Vec<FolderPath>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderPath {
    path: PathBuf,
}

fn folder_name(scope: &Scope) -> ApiResult<&str> {
    let name = scope.query.get("name").ok_or(BAD_REQUEST)?;
    if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
        return Err(BAD_REQUEST);
    }
    Ok(name)
}

pub(super) async fn add(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    body: Option<Json<AddFolder>>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let name = folder_name(&scope)?.to_owned();
    let kind = match scope.query.get("collectiontype") {
        Some(value) if value.eq_ignore_ascii_case("movies") => Library::Movies,
        Some(value) if value.eq_ignore_ascii_case("tvshows") => Library::Shows,
        _ => return Err(BAD_REQUEST),
    };
    let path = if scope.query.get("paths").is_some() {
        let mut paths = scope.query.list("paths");
        let path = paths.next().ok_or(BAD_REQUEST)?;
        if paths.next().is_some() {
            return Err(BAD_REQUEST);
        }
        PathBuf::from(path)
    } else {
        let Json(body) = body.ok_or(BAD_REQUEST)?;
        let options = body.library_options.ok_or(BAD_REQUEST)?;
        let [entry] = options.path_infos.as_slice() else {
            return Err(BAD_REQUEST);
        };
        entry.path.clone()
    };
    let path = directory(&path)?;
    state
        .0
        .catalog
        .add_library(LibrarySpec { name, kind, path })?;
    if scope.query.flag("refreshlibrary") == Some(true) {
        state.0.catalog.queue_scan(ScanStart::LibraryAdded);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    {
        let _offers = state.0.playback_access.lock().expect("playback access");
        state.0.catalog.remove_library(folder_name(&scope)?)?;
    }
    if scope.query.flag("refreshlibrary") == Some(true) {
        state.0.catalog.queue_scan(ScanStart::Refresh);
    }
    state
        .0
        .syncplay
        .maintain(&state.0.store, &state.0.catalog.snapshot());
    Ok(StatusCode::NO_CONTENT)
}

fn directory(path: &Path) -> ApiResult<PathBuf> {
    if !path.is_absolute() {
        return Err(BAD_REQUEST);
    }
    let path = path.canonicalize().map_err(|_| NOT_FOUND)?;
    path.is_dir().then_some(path).ok_or(NOT_FOUND)
}

pub(super) async fn default_directory_browser(scope: Scope) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(Json(json!({})))
}

pub(super) async fn drives(scope: Scope) -> ApiResult<Json<Vec<Value>>> {
    scope.require_admin()?;
    #[cfg(unix)]
    let drives = vec![json!({"Name": "/", "Path": "/", "Type": "Directory"})];
    #[cfg(not(unix))]
    let drives = Vec::new();
    Ok(Json(drives))
}

pub(super) async fn directories(scope: Scope) -> ApiResult<Json<Vec<Value>>> {
    scope.require_admin()?;
    let path = directory(Path::new(scope.query.get("path").ok_or(BAD_REQUEST)?))?;
    let entries = std::fs::read_dir(path).map_err(|_| FORBIDDEN)?;
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(Json(
        paths
            .iter()
            .map(|path| {
                json!({
                    "Name": path.file_name().unwrap_or_default().to_string_lossy(),
                    "Path": path.to_string_lossy(), "Type": "Directory",
                })
            })
            .collect(),
    ))
}

pub(super) async fn parent_path(scope: Scope) -> ApiResult<Json<Option<String>>> {
    scope.require_admin()?;
    let path = Path::new(scope.query.get("path").ok_or(BAD_REQUEST)?);
    Ok(Json(
        path.parent()
            .map(|parent| parent.to_string_lossy().into_owned()),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ValidatePath {
    path: PathBuf,
}

pub(super) async fn validate_path(
    scope: Scope,
    Json(body): Json<ValidatePath>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    directory(&body.path)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn available_options(scope: Scope) -> ApiResult<Json<Value>> {
    scope.require_admin()?;
    Ok(Json(json!({
        "MetadataReaders": [], "MetadataSavers": [], "SubtitleFetchers": [], "LyricFetchers": [],
        "MediaSegmentProviders": [], "TypeOptions": []
    })))
}
