use super::{
    ApiError, ApiResult, BAD_REQUEST, FORBIDDEN, NOT_FOUND, Options, Scope, Setup, State,
    UNAUTHORIZED,
    setup::{SetupRequest, no_store},
};
use crate::catalog::{
    Kind, Library, LibraryError, LibraryMetadata, LibraryOptions, LibrarySpec, MetadataKind,
    Provider, ProviderSelection, ScanStart,
};
use axum::{
    Json,
    extract::{FromRequestParts, State as ExtractState},
    http::{HeaderMap, StatusCode, request::Parts},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) enum LibraryAccess {
    Admin(Scope),
    Setup(SetupRequest),
}

impl FromRequestParts<State> for LibraryAccess {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &State) -> ApiResult<Self> {
        match Scope::from_request_parts(parts, state).await {
            Ok(scope) => {
                scope.require_admin()?;
                Ok(Self::Admin(scope))
            }
            Err(ApiError(StatusCode::UNAUTHORIZED)) if state.0.setup.is_some() => {
                SetupRequest::from_request_parts(parts, state)
                    .await
                    .map(Self::Setup)
                    .map_err(|error| {
                        if error.0 == StatusCode::NOT_FOUND {
                            UNAUTHORIZED
                        } else {
                            error
                        }
                    })
            }
            Err(error) => Err(error),
        }
    }
}

impl LibraryAccess {
    pub(super) fn run<T>(
        &self,
        state: &State,
        work: impl FnOnce(&Options, Option<&Setup>) -> ApiResult<T>,
    ) -> ApiResult<T> {
        match self {
            Self::Admin(scope) => work(&scope.query, None),
            Self::Setup(request) => {
                request.with_library(state, |setup| work(&request.query, Some(setup)))
            }
        }
    }
}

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

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderOptions {
    path_infos: Option<Vec<FolderPath>>,
    enable_realtime_monitor: Option<bool>,
    #[serde(default)]
    type_options: Vec<TypeOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TypeOptions {
    #[serde(rename = "Type")]
    item_type: String,
    metadata_fetchers: Option<Vec<String>>,
    #[serde(default)]
    metadata_fetcher_order: Vec<String>,
}

fn metadata_options(library: Library, kinds: Vec<TypeOptions>) -> ApiResult<LibraryMetadata> {
    let mut settings = LibraryMetadata::default();
    for option in kinds {
        let Some(kind) = MetadataKind::for_library(library)
            .iter()
            .copied()
            .find(|kind| kind.name().eq_ignore_ascii_case(&option.item_type))
        else {
            continue;
        };
        let Some(enabled) = option.metadata_fetchers else {
            continue;
        };
        let read = |names: Vec<String>| -> ApiResult<Vec<Provider>> {
            let mut providers = Vec::new();
            for name in names {
                let provider = kind
                    .providers()
                    .iter()
                    .copied()
                    .find(|provider| provider.name().eq_ignore_ascii_case(&name))
                    .ok_or(BAD_REQUEST)?;
                if !providers.contains(&provider) {
                    providers.push(provider);
                }
            }
            Ok(providers)
        };
        let enabled = read(enabled)?;
        let mut order = read(option.metadata_fetcher_order)?;
        for provider in enabled.iter().chain(kind.providers()) {
            if !order.contains(provider) {
                order.push(*provider);
            }
        }
        if settings
            .0
            .insert(kind, ProviderSelection { order, enabled })
            .is_some()
        {
            return Err(BAD_REQUEST);
        }
    }
    Ok(settings)
}

pub(super) fn saved_metadata_options(
    library: Library,
    settings: &LibraryMetadata,
    state: &State,
) -> Vec<Value> {
    MetadataKind::for_library(library).iter().map(|&kind| {
        let order = settings.0.get(&kind).map_or(kind.providers(), |value| value.order.as_slice());
        let displayed: Vec<_> = order.iter().copied().filter(|&provider| state.0.catalog.provider_available(provider)).collect();
        json!({
            "Type": kind,
            "MetadataFetchers": displayed.iter().copied().filter(|&provider| settings.enabled(kind, provider)).map(Provider::name).collect::<Vec<_>>(),
            "MetadataFetcherOrder": displayed.into_iter().map(Provider::name).collect::<Vec<_>>(),
        })
    }).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderPath {
    path: PathBuf,
}

fn folder_name(query: &Options) -> ApiResult<&str> {
    let name = query.get("name").ok_or(BAD_REQUEST)?;
    if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
        return Err(BAD_REQUEST);
    }
    Ok(name)
}

pub(super) async fn add(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
    body: Option<Json<AddFolder>>,
) -> ApiResult<StatusCode> {
    access.run(&state, |query, setup| {
        let name = folder_name(query)?.to_owned();
        let kind = match query.get("collectiontype") {
            Some(value) if value.eq_ignore_ascii_case("movies") => Library::Movies,
            Some(value) if value.eq_ignore_ascii_case("tvshows") => Library::Shows,
            _ => return Err(BAD_REQUEST),
        };
        let options = body
            .and_then(|Json(body)| body.library_options)
            .unwrap_or_default();
        let path = if query.get("paths").is_some() {
            let mut paths = query.list("paths");
            let path = paths.next().ok_or(BAD_REQUEST)?;
            if paths.next().is_some() {
                return Err(BAD_REQUEST);
            }
            PathBuf::from(path)
        } else {
            let Some([entry]) = options.path_infos.as_deref() else {
                return Err(BAD_REQUEST);
            };
            entry.path.clone()
        };
        let path = scoped_directory(setup, &path)?;
        state.0.catalog.add_library(
            LibrarySpec { name, kind, path },
            &LibraryOptions {
                metadata: metadata_options(kind, options.type_options)?,
                enable_realtime_monitor: options.enable_realtime_monitor,
            },
        )?;
        if setup.is_none() && query.flag("refreshlibrary") == Some(true) {
            state.0.catalog.queue_scan(ScanStart::LibraryAdded);
        }
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn remove(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    {
        let _offers = state.0.playback_access.lock().expect("playback access");
        state.0.catalog.remove_library(folder_name(&scope.query)?)?;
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

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct MediaPath {
    name: String,
    path: Option<PathBuf>,
    path_info: Option<FolderPath>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct SetLibraryOptions {
    id: String,
    library_options: FolderOptions,
}

fn normalize_root(state: &State, path: &Path) -> ApiResult<PathBuf> {
    let result = directory(path)?;
    if state
        .0
        .web
        .as_ref()
        .is_some_and(|web| result.starts_with(web) || web.starts_with(&result))
    {
        return Err(BAD_REQUEST);
    }
    Ok(result)
}

pub(super) async fn add_path(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(body): Json<MediaPath>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let view = scope
        .catalog
        .libraries()
        .find(|view| view.display_name().eq_ignore_ascii_case(&body.name))
        .ok_or(NOT_FOUND)?;
    let new_path = body
        .path_info
        .map(|info| info.path)
        .or(body.path)
        .ok_or(BAD_REQUEST)?;
    let new_path = normalize_root(&state, &new_path)?;
    set_options(
        &state,
        &scope,
        &view.id,
        &LibraryOptions::default(),
        move |paths| {
            paths.push(new_path);
            Ok(())
        },
    )
}

pub(super) async fn remove_path(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let name = folder_name(&scope.query)?;
    let view = scope
        .catalog
        .libraries()
        .find(|view| view.display_name().eq_ignore_ascii_case(name))
        .ok_or(NOT_FOUND)?;
    let remove = PathBuf::from(scope.query.get("path").ok_or(BAD_REQUEST)?);
    set_options(
        &state,
        &scope,
        &view.id,
        &LibraryOptions::default(),
        move |paths| {
            let existing = paths
                .iter()
                .position(|path| path == &remove)
                .ok_or(LibraryError::Missing)?;
            paths.remove(existing);
            Ok(())
        },
    )
}

pub(super) async fn library_options(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(body): Json<SetLibraryOptions>,
) -> ApiResult<StatusCode> {
    scope.require_admin()?;
    let view = scope.item(&body.id)?;
    let Kind::Library(library, _) = view.kind else {
        return Err(NOT_FOUND);
    };
    let FolderOptions {
        path_infos,
        type_options,
        enable_realtime_monitor,
    } = body.library_options;
    let options = LibraryOptions {
        metadata: metadata_options(library, type_options)?,
        enable_realtime_monitor,
    };
    let paths = path_infos
        .map(|paths| {
            paths
                .into_iter()
                .map(|info| {
                    if view.locations().iter().any(|root| root.path == info.path) {
                        Ok(info.path)
                    } else {
                        normalize_root(&state, &info.path)
                    }
                })
                .collect::<ApiResult<Vec<_>>>()
        })
        .transpose()?;
    set_options(&state, &scope, &view.id, &options, move |roots| {
        if let Some(paths) = paths {
            *roots = paths;
        }
        Ok(())
    })
}

fn set_options(
    state: &State,
    scope: &Scope,
    id: &str,
    options: &LibraryOptions,
    edit: impl FnOnce(&mut Vec<PathBuf>) -> Result<(), LibraryError>,
) -> ApiResult<StatusCode> {
    let paths_changed = {
        let _offers = state.0.playback_access.lock().expect("playback access");
        state.0.catalog.change_library_options(id, edit, options)?
    };
    if !paths_changed {
        return Ok(StatusCode::NO_CONTENT);
    }
    if scope.query.flag("refreshlibrary").unwrap_or(true) {
        state.0.catalog.queue_scan(ScanStart::LibraryAdded);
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

fn scoped_directory(setup: Option<&Setup>, path: &Path) -> ApiResult<PathBuf> {
    match setup {
        Some(setup) => setup.directory(path),
        None => directory(path),
    }
}

pub(super) async fn default_directory_browser(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    access.run(&state, |_, setup| {
        let value = match setup.map(Setup::roots) {
            Some([root]) => json!({"Path":root}),
            _ => json!({}),
        };
        Ok((no_store(), Json(value)))
    })
}

pub(super) async fn drives(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
) -> ApiResult<(HeaderMap, Json<Vec<Value>>)> {
    access.run(&state, |_, setup| {
        let drives = if let Some(setup) = setup {
            setup
                .roots()
                .iter()
                .map(|path| {
                    let name = path.file_name().unwrap_or(path.as_os_str());
                    json!({"Name":name, "Path":path, "Type":"Directory"})
                })
                .collect()
        } else {
            #[cfg(unix)]
            let drives = vec![json!({"Name":"/", "Path":"/", "Type":"Directory"})];
            #[cfg(not(unix))]
            let drives = Vec::new();
            drives
        };
        Ok((no_store(), Json(drives)))
    })
}

pub(super) async fn directories(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
) -> ApiResult<(HeaderMap, Json<Vec<Value>>)> {
    access.run(&state, |query, setup| {
        let path = scoped_directory(setup, Path::new(query.get("path").ok_or(BAD_REQUEST)?))?;
        let entries = std::fs::read_dir(path).map_err(|_| FORBIDDEN)?;
        let mut paths = Vec::new();
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                paths.push(entry.path());
            }
        }
        paths.sort();
        Ok((
            no_store(),
            Json(
                paths
                    .iter()
                    .map(|path| {
                        json!({
                            "Name": path.file_name().unwrap_or_default().to_string_lossy(),
                            "Path": path.to_string_lossy(), "Type": "Directory",
                        })
                    })
                    .collect(),
            ),
        ))
    })
}

pub(super) async fn parent_path(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
) -> ApiResult<(HeaderMap, Json<Option<String>>)> {
    access.run(&state, |query, setup| {
        let path = Path::new(query.get("path").ok_or(BAD_REQUEST)?);
        let checked;
        let path = if let Some(setup) = setup {
            checked = setup.directory(path)?;
            &checked
        } else {
            path
        };
        let parent = path.parent().filter(|parent| {
            setup.is_none_or(|setup| setup.roots().iter().any(|root| parent.starts_with(root)))
        });
        Ok((
            no_store(),
            Json(parent.map(|parent| parent.to_string_lossy().into_owned())),
        ))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ValidatePath {
    path: PathBuf,
}

pub(super) async fn validate_path(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
    Json(body): Json<ValidatePath>,
) -> ApiResult<StatusCode> {
    access.run(&state, |_, setup| {
        scoped_directory(setup, &body.path)?;
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn available_options(
    ExtractState(state): ExtractState<State>,
    access: LibraryAccess,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    access.run(&state, |query, _| {
        let kinds = match query.get("librarycontenttype") {
            Some(value) if value.eq_ignore_ascii_case("movies") => {
                MetadataKind::for_library(Library::Movies)
            }
            Some(value) if value.eq_ignore_ascii_case("tvshows") => {
                MetadataKind::for_library(Library::Shows)
            }
            _ => &[],
        };
        let options: Vec<_> = kinds
            .iter()
            .map(|kind| {
                let providers: Vec<_> = kind
                    .providers()
                    .iter()
                    .copied()
                    .filter(|&provider| state.0.catalog.provider_available(provider))
                    .map(|provider| {
                        json!({"Name":provider.name(), "DefaultEnabled":provider == Provider::Tmdb})
                    })
                    .collect();
                json!({
                    "Type": kind,
                    "MetadataFetchers": providers,
                    "ImageFetchers": [],
                    "SimilarItemProviders": [],
                    "SupportedImageTypes": [],
                })
            })
            .collect();
        Ok((no_store(), Json(json!({
            "MetadataReaders": [], "MetadataSavers": [], "SubtitleFetchers": [], "LyricFetchers": [],
            "MediaSegmentProviders": [], "TypeOptions": options
        }))))
    })
}
