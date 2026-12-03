use super::{
    ApiError, ApiResult, BAD_REQUEST, ExtractState, FORBIDDEN, HeaderMap, Json, Method, NOT_FOUND,
    Options, State, StatusCode, Store, UNAUTHORIZED,
};
use crate::catalog::ScanStart;
use crate::store::new_access_token;
use anyhow::{Context, Result, ensure};
use axum::{
    extract::FromRequestParts,
    http::{HeaderValue, header, request::Parts},
    response::{Html, IntoResponse, Response},
};
use ring::{hmac, rand::SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const TOKEN_FILE: &str = "setup-capability";
const COOKIE: &str = "jellyfin_rust_setup";
const VALID_FOR: Duration = Duration::from_secs(1800);
const CONFLICT: ApiError = ApiError(StatusCode::CONFLICT);

pub(crate) struct Setup {
    roots: Vec<PathBuf>,
    token_file: PathBuf,
    key: hmac::Key,
    phase: Mutex<Phase>,
}

enum Phase {
    Available(Proof),
    Claimed { proof: Proof, draft: Draft },
    Closed,
}

struct Proof {
    tag: hmac::Tag,
    expires: Instant,
}

struct Draft {
    config: Configuration,
    admin: Option<(String, String)>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Configuration {
    server_name: String,
    #[serde(rename = "UICulture")]
    ui_culture: String,
    preferred_metadata_language: String,
    metadata_country_code: String,
}

impl Configuration {
    fn new(server_name: String) -> Self {
        Self {
            server_name,
            ui_culture: "en-US".into(),
            preferred_metadata_language: "en".into(),
            metadata_country_code: "US".into(),
        }
    }
}

impl Setup {
    pub(crate) fn configure(
        store: &Store,
        data: &Path,
        enabled: bool,
        roots: impl IntoIterator<Item = PathBuf>,
        web: Option<&Path>,
        transcode: &Path,
    ) -> Result<Option<Self>> {
        let token_file = data.join(TOKEN_FILE);
        if !enabled || store.has_accounts()? {
            remove_token_file(&token_file)?;
            return Ok(None);
        }
        let web = web.context("--setup requires --web")?;
        let mut roots = roots
            .into_iter()
            .map(|root| -> Result<_> {
                ensure!(
                    root.is_absolute(),
                    "setup media roots must be absolute paths"
                );
                let root = root.canonicalize().context("open setup media root")?;
                ensure!(root.is_dir(), "setup media roots must be directories");
                ensure!(
                    [data, web, transcode]
                        .into_iter()
                        .all(|private| !private.starts_with(&root) && !root.starts_with(private)),
                    "setup media roots must be separate from data, Web and transcode directories"
                );
                Ok(root)
            })
            .collect::<Result<Vec<_>>>()?;
        roots.sort();
        roots.dedup();
        ensure!(
            !roots.is_empty(),
            "--setup requires --setup-media-root or a --movies/--shows root"
        );
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("generate setup key"))?;
        let capability = new_access_token()?;
        let mut temporary = NamedTempFile::new_in(data)?;
        writeln!(temporary, "{capability}")?;
        temporary.as_file().sync_all()?;
        temporary.persist(&token_file)?;
        eprintln!(
            "INFO Browser setup is enabled. Read {} and open /setup with the capability in the URL fragment.",
            token_file.display()
        );
        Ok(Some(Self {
            roots,
            token_file,
            phase: Mutex::new(Phase::Available(Proof::new(&key, &capability))),
            key,
        }))
    }

    fn available(&self, store: &Store) -> ApiResult<bool> {
        let phase = self.phase.lock().expect("setup phase");
        Ok(
            matches!(&*phase, Phase::Available(proof) if Instant::now() < proof.expires)
                && !store.has_accounts()?,
        )
    }

    fn draft<'a>(
        &self,
        phase: &'a mut Phase,
        store: &Store,
        capability: &str,
        after_user: bool,
    ) -> ApiResult<&'a mut Draft> {
        let Phase::Claimed { proof, draft } = phase else {
            return Err(NOT_FOUND);
        };
        if !proof.matches(&self.key, capability) {
            return Err(UNAUTHORIZED);
        }
        match draft.admin.as_ref() {
            Some((id, _)) => {
                if !store
                    .account(id)?
                    .is_some_and(|user| user.administrator && !user.disabled)
                {
                    return Err(FORBIDDEN);
                }
            }
            None if after_user || store.has_accounts()? => return Err(FORBIDDEN),
            None => {}
        }
        Ok(draft)
    }

    fn with_draft<T>(
        &self,
        store: &Store,
        capability: &str,
        after_user: bool,
        operation: impl FnOnce(&mut Draft) -> ApiResult<T>,
    ) -> ApiResult<T> {
        operation(self.draft(
            &mut self.phase.lock().expect("setup phase"),
            store,
            capability,
            after_user,
        )?)
    }

    pub(super) fn directory(&self, path: &Path) -> ApiResult<PathBuf> {
        if !self.roots.iter().any(|root| path.starts_with(root))
            || path
                .components()
                .any(|component| component == std::path::Component::ParentDir)
        {
            return Err(NOT_FOUND);
        }
        let path = path.canonicalize().map_err(|_| NOT_FOUND)?;
        if !self.roots.iter().any(|root| path.starts_with(root)) {
            return Err(NOT_FOUND);
        }
        path.is_dir().then_some(path).ok_or(NOT_FOUND)
    }

    pub(super) fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    fn remove_token_file(&self) {
        if let Err(error) = remove_token_file(&self.token_file) {
            eprintln!("WARN Could not remove the retired setup capability file: {error}");
        }
    }
}

fn remove_token_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("remove setup capability file"),
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.remove_token_file();
    }
}

impl Proof {
    fn new(key: &hmac::Key, secret: &str) -> Self {
        Self {
            tag: hmac::sign(key, secret.as_bytes()),
            expires: Instant::now() + VALID_FOR,
        }
    }

    fn matches(&self, key: &hmac::Key, secret: &str) -> bool {
        secret.len() == 64
            && Instant::now() < self.expires
            && hmac::verify(key, secret.as_bytes(), self.tag.as_ref()).is_ok()
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok())
        .flat_map(|line| line.split(';').map(str::trim))
        .find_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            (name == COOKIE).then_some(value)
        })
}

fn same_origin(headers: &HeaderMap) -> Option<bool> {
    let url = url::Url::parse(headers.get(header::ORIGIN)?.to_str().ok()?).ok()?;
    let scheme = url.scheme();
    if !matches!(scheme, "http" | "https")
        || url.as_str() != format!("{}/", url.origin().ascii_serialization())
    {
        return None;
    }
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let target = url::Url::parse(&format!("{scheme}://{host}/")).ok()?;
    (target.path() == "/"
        && target.query().is_none()
        && target.fragment().is_none()
        && target.username().is_empty()
        && target.password().is_none()
        && url.origin() == target.origin())
    .then_some(scheme == "https")
}

fn cookie_header(secret: &str, max_age: u64, secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE}={secret}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}"
    ))
    .expect("hex setup cookie and fixed attributes")
}

pub(super) fn no_store() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers
}

pub(super) async fn no_store_response(mut response: Response) -> Response {
    response.headers_mut().extend(no_store());
    response
}

pub(super) fn browser_setup_pending(state: &State, headers: &HeaderMap) -> bool {
    state
        .0
        .setup
        .as_ref()
        .zip(cookie(headers))
        .is_some_and(|(setup, secret)| {
            setup
                .with_draft(&state.0.store, secret, false, |_| Ok(()))
                .is_ok()
        })
}

pub(super) async fn entry(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    if !setup.available(&state.0.store)? && !browser_setup_pending(&state, &headers) {
        return Err(NOT_FOUND);
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
    ));
    Ok((headers, Html(include_str!("setup.html"))).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Claim {
    capability: String,
}

pub(super) async fn claim(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
    Json(body): Json<Claim>,
) -> ApiResult<Response> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    let secure = same_origin(&headers).ok_or(FORBIDDEN)?;
    let mut phase = setup.phase.lock().expect("setup phase");
    let Phase::Available(proof) = &*phase else {
        return Err(NOT_FOUND);
    };
    if !proof.matches(&setup.key, &body.capability) || state.0.store.has_accounts()? {
        return Err(UNAUTHORIZED);
    }
    let secret = new_access_token()?;
    *phase = Phase::Claimed {
        proof: Proof::new(&setup.key, &secret),
        draft: Draft {
            config: Configuration::new(state.0.name.clone()),
            admin: None,
        },
    };
    setup.remove_token_file();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        cookie_header(&secret, VALID_FOR.as_secs(), secure),
    );
    Ok((StatusCode::NO_CONTENT, headers).into_response())
}

pub(super) struct SetupRequest {
    secret: String,
    pub query: Options,
    secure: bool,
}

impl FromRequestParts<State> for SetupRequest {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &State) -> ApiResult<Self> {
        let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
        let secret = cookie(&parts.headers).ok_or(UNAUTHORIZED)?;
        let secure = if parts.method == Method::GET || parts.method == Method::HEAD {
            false
        } else {
            same_origin(&parts.headers).ok_or(FORBIDDEN)?
        };
        setup.with_draft(&state.0.store, secret, false, |_| Ok(()))?;
        Ok(Self {
            secret: secret.to_owned(),
            query: Options::parse(parts.uri.query()),
            secure,
        })
    }
}

impl SetupRequest {
    pub(super) fn with_library<T>(
        &self,
        state: &State,
        operation: impl FnOnce(&Setup) -> ApiResult<T>,
    ) -> ApiResult<T> {
        let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
        setup.with_draft(&state.0.store, &self.secret, true, |_| operation(setup))
    }
}

pub(super) async fn configuration(
    ExtractState(state): ExtractState<State>,
    request: SetupRequest,
) -> ApiResult<impl IntoResponse> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    setup.with_draft(&state.0.store, &request.secret, false, |draft| {
        Ok((no_store(), Json(draft.config.clone())))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct ConfigurationUpdate {
    server_name: Option<String>,
    #[serde(rename = "UICulture")]
    ui_culture: Option<String>,
    preferred_metadata_language: Option<String>,
    metadata_country_code: Option<String>,
}

pub(super) async fn configure(
    ExtractState(state): ExtractState<State>,
    request: SetupRequest,
    Json(update): Json<ConfigurationUpdate>,
) -> ApiResult<StatusCode> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    let fields = [
        update.server_name.as_deref(),
        update.ui_culture.as_deref(),
        update.preferred_metadata_language.as_deref(),
        update.metadata_country_code.as_deref(),
    ];
    if fields
        .into_iter()
        .flatten()
        .any(|value| value.len() > 128 || value.chars().any(char::is_control))
    {
        return Err(BAD_REQUEST);
    }
    setup.with_draft(&state.0.store, &request.secret, false, |draft| {
        if let Some(value) = update.server_name {
            draft.config.server_name = value;
        }
        if let Some(value) = update.ui_culture {
            draft.config.ui_culture = value;
        }
        if let Some(value) = update.preferred_metadata_language {
            draft.config.preferred_metadata_language = value;
        }
        if let Some(value) = update.metadata_country_code {
            draft.config.metadata_country_code = value;
        }
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn user(
    ExtractState(state): ExtractState<State>,
    request: SetupRequest,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    setup.with_draft(&state.0.store, &request.secret, false, |draft| {
        let name = draft
            .admin
            .as_ref()
            .map_or("admin", |(_, name)| name.as_str());
        Ok((no_store(), Json(json!({"Name":name}))))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Credentials {
    name: String,
    password: String,
}

pub(super) async fn create_user(
    ExtractState(state): ExtractState<State>,
    request: SetupRequest,
    Json(credentials): Json<Credentials>,
) -> ApiResult<StatusCode> {
    let permit = state
        .0
        .password_checks
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
        setup.with_draft(&state.0.store, &request.secret, false, |draft| {
            if draft.admin.is_some() {
                return Err(CONFLICT);
            }
            let account = state
                .0
                .store
                .create_first_admin(credentials.name.trim(), &credentials.password)?
                .ok_or(CONFLICT)?;
            draft.admin = Some((account.id, account.name));
            Ok(StatusCode::NO_CONTENT)
        })
    })
    .await
    .map_err(anyhow::Error::from)?
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct RemoteAccess {
    // The stock wizard requires this step. Network policy stays operator-owned.
    #[serde(rename = "EnableRemoteAccess")]
    _enable_remote_access: bool,
}

pub(super) async fn remote_access(
    ExtractState(state): ExtractState<State>,
    request: SetupRequest,
    Json(_): Json<RemoteAccess>,
) -> ApiResult<StatusCode> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    setup.with_draft(&state.0.store, &request.secret, true, |_| {
        Ok(StatusCode::NO_CONTENT)
    })
}

pub(super) async fn complete(
    ExtractState(state): ExtractState<State>,
    request: SetupRequest,
) -> ApiResult<Response> {
    let setup = state.0.setup.as_ref().ok_or(NOT_FOUND)?;
    let mut phase = setup.phase.lock().expect("setup phase");
    setup.draft(&mut phase, &state.0.store, &request.secret, true)?;
    *phase = Phase::Closed;
    state.0.catalog.queue_scan(ScanStart::LibraryAdded);
    setup.remove_token_file();
    let mut headers = no_store();
    headers.insert(header::SET_COOKIE, cookie_header("", 0, request.secure));
    Ok((StatusCode::NO_CONTENT, headers).into_response())
}

fn localization_access(
    state: &State,
    headers: &HeaderMap,
    query: axum::extract::RawQuery,
) -> ApiResult<()> {
    if super::authorize(&state.0.store, headers, &Options::parse(query.0.as_deref())).is_ok()
        || browser_setup_pending(state, headers)
    {
        Ok(())
    } else {
        Err(UNAUTHORIZED)
    }
}

pub(super) async fn cultures(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
    query: axum::extract::RawQuery,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    localization_access(&state, &headers, query)?;
    Ok((no_store(), Json(json!(crate::catalog::cultures()))))
}

pub(super) async fn countries(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
    query: axum::extract::RawQuery,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    localization_access(&state, &headers, query)?;
    let values = if browser_setup_pending(&state, &headers) {
        json!([{"Name":"United States", "DisplayName":"United States", "TwoLetterISORegionName":"US"}])
    } else {
        json!([])
    };
    Ok((no_store(), Json(values)))
}

pub(super) async fn localization_options(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
    query: axum::extract::RawQuery,
) -> ApiResult<(HeaderMap, Json<Value>)> {
    localization_access(&state, &headers, query)?;
    Ok((
        no_store(),
        Json(json!([{"Name":"English (United States)", "Value":"en-US"}])),
    ))
}
