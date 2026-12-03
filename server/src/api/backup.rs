use super::{ApiError, ApiResult, BAD_REQUEST, COMPAT_VERSION, NOT_FOUND, Scope, State};
use crate::backup::{self, BackupOptions, ManagedBackup};
use axum::{
    Json,
    body::Body,
    extract::State as ExtractState,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use tokio_util::io::ReaderStream;

pub(super) async fn create(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    options: Option<Json<BackupOptions>>,
) -> ApiResult<Json<ManagedBackup>> {
    scope.require_admin()?;
    if !options
        .map_or_else(BackupOptions::default, |Json(options)| options)
        .supported()
    {
        return Err(BAD_REQUEST);
    }
    let permit = state
        .0
        .backup_worker
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::CONFLICT))?;
    let backup = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        backup::create(
            &state.0.catalog,
            state.0.store.data_directory(),
            COMPAT_VERSION,
        )
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(Json(backup))
}

pub(super) async fn list(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Json<Vec<ManagedBackup>>> {
    scope.require_admin()?;
    let backups = tokio::task::spawn_blocking(move || backup::list(state.0.store.data_directory()))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(Json(backups))
}

async fn open(state: State, scope: Scope) -> ApiResult<(PathBuf, File)> {
    scope.require_admin()?;
    let path = scope.query.get("path").ok_or(BAD_REQUEST)?.to_owned();
    tokio::task::spawn_blocking(move || {
        backup::open(state.0.store.data_directory(), Path::new(&path))
    })
    .await
    .map_err(anyhow::Error::from)??
    .ok_or(NOT_FOUND)
}

pub(super) async fn manifest(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Response> {
    let (path, file) = open(state, scope).await?;
    let manifest = tokio::task::spawn_blocking(move || backup::inspect(&path, &file))
        .await
        .map_err(anyhow::Error::from)?;
    Ok(match manifest {
        Ok(manifest) => Json(manifest).into_response(),
        Err(_) => StatusCode::NO_CONTENT.into_response(),
    })
}

pub(super) async fn download(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<Response> {
    let (path, file) = open(state, scope).await?;
    let (path, file, size) = tokio::task::spawn_blocking(move || {
        backup::inspect(&path, &file).map_err(|_| NOT_FOUND)?;
        let size = file.metadata().map_err(anyhow::Error::from)?.len();
        Ok::<_, ApiError>((path, file, size))
    })
    .await
    .map_err(anyhow::Error::from)??;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("validated backup name");
    Ok((
        [
            (header::CONTENT_TYPE, "application/gzip".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        Body::from_stream(ReaderStream::new(tokio::fs::File::from_std(file))),
    )
        .into_response())
}
