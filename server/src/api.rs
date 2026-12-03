mod accounts;
mod artwork;
mod backup;
mod diagnostics;
mod extras;
mod health;
mod hls;
mod identify;
mod library;
mod library_admin;
mod lists;
mod media_segments;
mod playback_sessions;
mod quick_connect;
mod remote;
mod service_keys;
mod setup;
mod subtitle_management;
mod syncplay;
mod tasks;
mod trickplay;

pub(crate) use self::setup::Setup;

use self::library::{
    ancestors, empty_admin_page, empty_item_page, empty_page, episodes, filters, item, items,
    language_filters, latest, media_folders, next_up, refresh_item, resume, seasons, set_favorite,
    set_favorite_legacy, set_played, set_played_legacy, theme_media, user_intros, user_item, views,
    virtual_folders,
};
use crate::{
    catalog::{
        Artwork, Catalog, CatalogState, EmbeddedSubtitle, FrameSize, H264Input, Item, Kind,
        MONITOR_SETTLE, Main10Color, SubtitleFormat, Track, Video,
    },
    files,
    remux::{
        AAC_SAMPLE_RATE, AV1_LEVEL, AV1_MAX_BITRATE, AacMix, Av1Input, CopiedAudio, CopiedVideo,
        H264_PROFILE, H264Sizing, HlsAudio, HlsContainer, HlsVideo, OfferOwner, Plan, Remux,
        SizeLimits, TextAsset, aac_bitrate, bitrate_width, h264_level, low_bitrate_boost,
    },
    store::{Account, PlaybackEvent, Session, Store, UserError, new_id, stable_id},
};
use axum::{
    Json, Router,
    extract::{
        ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, RawQuery, State as ExtractState,
    },
    http::{HeaderMap, Method, Request, StatusCode, Uri, header, request::Parts},
    response::{IntoResponse, Redirect, Response},
    routing::{delete, get, post},
};
use jellyfin_protocol::{PlayMethod, PlaybackReport};
use serde::{Deserialize, Deserializer, de};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::Semaphore;
use tower::ServiceBuilder;
use tower_http::cors::{Any, CorsLayer};
use uuid::Uuid;

const COMPAT_VERSION: &str = "12.4.0";

#[derive(Clone)]
pub struct State(Arc<Server>);

struct Server {
    open_subtitles: Option<crate::open_subtitles::OpenSubtitles>,
    store: Arc<Store>,
    catalog: Arc<CatalogState>,
    web: Option<PathBuf>,
    setup: Option<Setup>,
    trickplay: trickplay::Trickplay,
    name: String,
    password_checks: Arc<Semaphore>,
    artwork_workers: Arc<Semaphore>,
    backup_worker: Arc<Semaphore>,
    remux: Option<Arc<Remux>>,
    playback_access: Mutex<()>,
    syncplay: syncplay::SyncPlay,
    quick_connect: quick_connect::QuickConnect,
    watch_changes: tokio::sync::broadcast::Sender<Arc<library::WatchChange>>,
    sessions_revoked: tokio::sync::watch::Sender<()>,
    playback_sessions: playback_sessions::PlaybackSessions,
    receivers: remote::Receivers,
}

impl State {
    pub fn new(
        store: Arc<Store>,
        catalog: Catalog,
        web: Option<PathBuf>,
        name: String,
        remux: Option<Arc<Remux>>,
        tmdb: Option<crate::catalog::Tmdb>,
        series_metadata: crate::catalog::SeriesMetadata,
    ) -> Self {
        let catalog = Arc::new(CatalogState::new(
            catalog,
            store.clone(),
            remux.clone(),
            tmdb,
            series_metadata,
        ));
        Self(Arc::new(Server {
            open_subtitles: None,
            store,
            catalog,
            web,
            setup: None,
            trickplay: trickplay::Trickplay::default(),
            name,
            password_checks: Arc::new(Semaphore::new(4)),
            artwork_workers: Arc::new(Semaphore::new(2)),
            backup_worker: Arc::new(Semaphore::new(1)),
            remux,
            playback_access: Mutex::new(()),
            syncplay: syncplay::SyncPlay::default(),
            quick_connect: quick_connect::QuickConnect::default(),
            watch_changes: tokio::sync::broadcast::channel(128).0,
            sessions_revoked: tokio::sync::watch::channel(()).0,
            playback_sessions: playback_sessions::PlaybackSessions::default(),
            receivers: remote::Receivers::default(),
        }))
    }

    pub(crate) fn with_open_subtitles(
        mut self,
        provider: Option<crate::open_subtitles::OpenSubtitles>,
    ) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("configure an unshared server")
            .open_subtitles = provider;
        self
    }

    pub(crate) fn with_setup(mut self, setup: Option<Setup>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("configure an unshared server")
            .setup = setup;
        self
    }

    pub fn stop_catalog(&self) {
        self.0.trickplay.stop();
        self.0.catalog.stop();
    }

    pub fn start_catalog(&self) {
        self.0.catalog.start_background_tasks(MONITOR_SETTLE);
        if self.0.catalog.snapshot().libraries().next().is_some() {
            self.0
                .catalog
                .queue_scan(crate::catalog::ScanStart::Startup);
        } else {
            eprintln!("INFO Initial library scan skipped libraries=0");
        }
    }

    pub async fn drain_catalog(&self) {
        self.0.catalog.drained().await;
    }

    #[cfg(test)]
    pub(crate) fn catalog_for_test(&self) -> &Arc<crate::catalog::CatalogState> {
        &self.0.catalog
    }
}

pub fn router(state: State) -> Router {
    let api = Router::new()
        .route("/system/info/public", get(public_info))
        .route("/system/info", get(system_info))
        .route("/system/endpoint", get(endpoint))
        .route(
            "/system/configuration/encoding",
            get(|_: Scope| async { Json(json!({ "EnableFallbackFont": false })) }),
        )
        .route("/users/public", get(accounts::public_users))
        .route("/users/authenticatebyname", post(accounts::sign_in))
        .route("/users/me", get(accounts::me))
        .route("/users/new", post(accounts::create))
        .route("/users", get(accounts::users).post(accounts::update))
        .route(
            "/users/{user}",
            get(accounts::user)
                .post(accounts::update)
                .delete(accounts::remove),
        )
        .route("/users/password", post(accounts::password))
        .route("/users/{user}/password", post(accounts::password))
        .route(
            "/users/configuration",
            post(accounts::save_playback_preferences),
        )
        .route(
            "/users/{user}/configuration",
            post(accounts::save_playback_preferences),
        )
        .route("/users/{user}/policy", post(accounts::save_policy))
        .route("/auth/providers", get(accounts::auth_providers))
        .route(
            "/auth/keys",
            get(service_keys::list)
                .post(service_keys::create)
                .layer(axum::middleware::map_response(setup::no_store_response)),
        )
        .route(
            "/auth/keys/{key}",
            delete(service_keys::revoke)
                .layer(axum::middleware::map_response(setup::no_store_response)),
        )
        .route(
            "/auth/passwordresetproviders",
            get(accounts::password_reset_providers),
        )
        .route(
            "/system/configuration/network",
            get(accounts::network_config),
        )
        .route("/localization/cultures", get(setup::cultures))
        .route("/localization/countries", get(setup::countries))
        .route("/localization/options", get(setup::localization_options))
        .route("/users/{user}/items", get(library::user_items))
        .route("/users/{user}/items/{id}", get(user_item))
        .route("/users/{user}/items/{id}/intros", get(user_intros))
        .route("/userviews", get(views))
        .route("/items", get(items))
        .route("/items/latest", get(latest))
        .route("/items/filters", get(filters))
        .route("/items/filters2", get(language_filters))
        .route(
            "/items/{id}",
            get(item)
                .post(library::edit_metadata)
                .delete(lists::delete_list),
        )
        .route("/items/{id}/download", get(download))
        .route(
            "/userfavoriteitems/{id}",
            post(set_favorite).delete(set_favorite),
        )
        .route("/userplayeditems/{id}", post(set_played).delete(set_played))
        .route(
            "/users/{user}/favoriteitems/{id}",
            post(set_favorite_legacy).delete(set_favorite_legacy),
        )
        .route(
            "/users/{user}/playeditems/{id}",
            post(set_played_legacy).delete(set_played_legacy),
        )
        .route("/items/{id}/refresh", post(refresh_item))
        .route("/items/{id}/externalidinfos", get(identify::external_ids))
        .route("/items/remotesearch/{kind}", post(identify::search))
        .route("/items/remotesearch/apply/{id}", post(identify::apply))
        .route("/library/refresh", post(tasks::start_library_scan))
        .route(
            "/library/virtualfolders",
            get(virtual_folders)
                .post(library_admin::add)
                .delete(library_admin::remove),
        )
        .route(
            "/library/virtualfolders/paths",
            post(library_admin::add_path).delete(library_admin::remove_path),
        )
        .route(
            "/library/virtualfolders/libraryoptions",
            post(library_admin::library_options),
        )
        .route(
            "/libraries/availableoptions",
            get(library_admin::available_options),
        )
        .route("/environment/drives", get(library_admin::drives))
        .route(
            "/environment/defaultdirectorybrowser",
            get(library_admin::default_directory_browser),
        )
        .route(
            "/environment/directorycontents",
            get(library_admin::directories),
        )
        .route("/environment/parentpath", get(library_admin::parent_path))
        .route(
            "/environment/validatepath",
            post(library_admin::validate_path),
        )
        .route("/library/mediafolders", get(media_folders))
        .route("/channels", get(empty_admin_page))
        .route(
            "/devices",
            get(accounts::devices).delete(accounts::revoke_devices),
        )
        .route("/scheduledtasks", get(tasks::scheduled_tasks))
        .route("/scheduledtasks/{id}", get(tasks::scheduled_task))
        .route(
            "/scheduledtasks/{id}/triggers",
            post(tasks::set_scan_triggers),
        )
        .route(
            "/scheduledtasks/running/{id}",
            post(tasks::start_scan_task).delete(tasks::stop_scan_task),
        )
        .route("/items/{id}/images", get(artwork::image_infos))
        .route(
            "/items/{id}/remoteimages/providers",
            get(artwork::remote_providers),
        )
        .route(
            "/items/{id}/images/{kind}",
            get(image)
                .post(artwork::upload)
                .delete(artwork::delete_uploaded),
        )
        .route(
            "/items/{id}/images/{kind}/{index}",
            get(indexed_image)
                .post(artwork::upload_indexed)
                .delete(artwork::delete_uploaded_indexed),
        )
        .route("/items/{id}/ancestors", get(ancestors))
        .route("/items/{id}/collections", get(lists::collections_of))
        .route("/items/{id}/similar", get(library::similar))
        .route("/mediasegments/{id}", get(media_segments::get))
        .route("/movies/{id}/similar", get(library::similar))
        .route("/shows/{id}/similar", get(library::similar))
        .route("/items/{id}/localtrailers", get(extras::local_trailers))
        .route("/items/{id}/specialfeatures", get(extras::special_features))
        .route(
            "/users/{user}/items/{id}/localtrailers",
            get(extras::user_local_trailers),
        )
        .route(
            "/users/{user}/items/{id}/specialfeatures",
            get(extras::user_special_features),
        )
        .route("/items/{id}/intros", get(empty_item_page))
        .route("/items/{id}/thememedia", get(theme_media))
        .route("/useritems/resume", get(resume))
        .route("/shows/nextup", get(next_up))
        .route("/shows/{id}/seasons", get(seasons))
        .route("/shows/{id}/episodes", get(episodes))
        .route("/studios", get(empty_page))
        .route("/artists", get(empty_page))
        .route("/persons", get(library::persons))
        .route("/genres", get(library::genres))
        .route("/getutctime", get(syncplay::utc_time))
        .route("/syncplay/list", get(syncplay::list))
        .route(
            "/syncplay/{action}",
            get(syncplay::get_group).post(syncplay::action),
        )
        .route(
            "/displaypreferences/{id}",
            get(preference).post(save_preference),
        )
        .route(
            "/items/{id}/playbackinfo",
            get(playback_info_get).post(playback_info_post),
        )
        .route("/videos/{id}/master.m3u8", get(hls::master))
        .route("/videos/{id}/main.m3u8", get(hls::main))
        .route("/videos/{id}/hls1/main/{file}", get(hls::media))
        .route(
            "/videos/{id}/trickplay/{width}/tiles.m3u8",
            get(trickplay::manifest),
        )
        .route(
            "/videos/{id}/trickplay/{width}/{file}",
            get(trickplay::tile),
        )
        .route("/videos/activeencodings", delete(hls::stop_encoding))
        .route("/videos/{id}/{file}", get(video))
        .route(
            "/videos/{id}/{source}/subtitles/{index}/{file}",
            get(subtitle),
        )
        .route(
            "/videos/{id}/{source}/subtitles/{index}/0/{file}",
            get(subtitle),
        )
        .route(
            "/videos/{id}/{source}/attachments/{index}",
            get(font_attachment),
        )
        .route("/playback/bitratetest", get(bitrate_test))
        .route("/sessions/playing", post(started))
        .route("/sessions", get(playback_sessions::sessions))
        .route("/serverdiagnostics", get(diagnostics::report))
        .route("/sessions/playing/progress", post(progress))
        .route("/sessions/playing/stopped", post(stopped))
        .route("/sessions/capabilities", post(remote::capabilities))
        .route(
            "/sessions/capabilities/full",
            post(remote::full_capabilities),
        )
        .route("/sessions/{id}/playing", post(remote::play))
        .route("/sessions/{id}/playing/{command}", post(remote::transport))
        .route("/sessions/logout", post(accounts::logout))
        .route("/socket", get(tasks::socket))
        .route("/branding/configuration", get(branding))
        .route(
            "/branding/css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css")], "") }),
        )
        .route("/quickconnect/enabled", get(|| async { Json(true) }))
        .route("/quickconnect/initiate", post(quick_connect::initiate))
        .route("/quickconnect/connect", get(quick_connect::status))
        .route("/quickconnect/authorize", post(quick_connect::authorize))
        .route(
            "/users/authenticatewithquickconnect",
            post(quick_connect::authenticate),
        )
        .route("/backup", get(backup::list))
        .route("/backup/create", post(backup::create))
        .route("/backup/manifest", get(backup::manifest))
        .route("/backup/download", get(backup::download))
        .route("/items/{id}/metadataeditor", get(library::metadata_editor))
        .route(
            "/videos/{id}/subtitles",
            post(subtitle_management::upload)
                .layer(DefaultBodyLimit::max(subtitle_management::MAX_UPLOAD_JSON)),
        )
        .route(
            "/videos/{id}/subtitles/{index}",
            delete(subtitle_management::remove),
        )
        .route(
            "/items/{id}/remotesearch/subtitles/{value}",
            get(subtitle_management::search).post(subtitle_management::download),
        )
        .route("/search/hints", get(library::search_hints))
        .route("/playlists", post(lists::create_playlist))
        .route(
            "/playlists/{id}",
            get(lists::get_playlist).post(lists::update_playlist),
        )
        .route(
            "/playlists/{id}/items",
            get(lists::playlist_items)
                .post(lists::playlist_members)
                .delete(lists::playlist_members),
        )
        .route(
            "/playlists/{id}/items/{entry}/move/{index}",
            post(lists::move_entry),
        )
        .route("/playlists/{id}/users", get(lists::playlist_users))
        .route(
            "/playlists/{id}/users/{user}",
            get(lists::playlist_user)
                .post(lists::set_playlist_user)
                .delete(lists::remove_playlist_user),
        )
        .route("/playlists/{id}/share", post(lists::invite))
        .route("/collections", post(lists::create_collection))
        .route(
            "/collections/{id}/items",
            post(lists::collection_members).delete(lists::collection_members),
        )
        .route("/system/ping", get(health::ping).post(health::ping))
        .route("/health", get(health::health))
        .route(
            "/setup",
            get(setup::entry)
                .post(setup::claim)
                .layer(axum::middleware::map_response(setup::no_store_response)),
        )
        .route(
            "/startup/configuration",
            get(setup::configuration).post(setup::configure),
        )
        .route("/startup/user", get(setup::user).post(setup::create_user))
        .route("/startup/firstuser", get(setup::user))
        .route("/startup/remoteaccess", post(setup::remote_access))
        .route("/startup/complete", post(setup::complete))
        .route("/health/ready", get(health::readiness))
        .with_state(state.clone());
    Router::new()
        .route("/", get(web_redirect))
        .route("/web", get(web_redirect))
        .route("/web/", get(web_index))
        .route("/web/server-diagnostics.html", get(diagnostics::page))
        .route("/web/server-diagnostics.js", get(diagnostics::script))
        .route("/web/server-diagnostics.css", get(diagnostics::styles))
        .route("/web/{*path}", get(web_asset))
        .fallback_service(
            ServiceBuilder::new()
                .map_request(lowercase_api_path)
                .service(api),
        )
        .layer(DefaultBodyLimit::max(512 * 1024))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_headers(Any)
                .allow_methods([
                    Method::HEAD,
                    Method::GET,
                    Method::POST,
                    Method::DELETE,
                    Method::OPTIONS,
                ]),
        )
        .with_state(state)
}

// Jellyfin's API routes are case-insensitive. Stock Web assets retain their original paths.
fn lowercase_api_path(mut request: Request<axum::body::Body>) -> Request<axum::body::Body> {
    let uri = request.uri();
    if uri.path().bytes().any(|byte| byte.is_ascii_uppercase()) {
        let mut path = uri.path().to_ascii_lowercase();
        if let Some(query) = uri.query() {
            path.push('?');
            path.push_str(query);
        }
        let mut parts = uri.clone().into_parts();
        parts.path_and_query = Some(
            path.parse()
                .expect("ASCII case folding preserves a URI path"),
        );
        *request.uri_mut() = Uri::from_parts(parts).expect("original URI with a case-folded path");
    }
    request
}

struct ApiError(StatusCode);
type ApiResult<T> = Result<T, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.0.into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        if let Some(error) = error.downcast_ref::<UserError>() {
            return match error {
                UserError::Invalid => BAD_REQUEST,
                UserError::Missing => NOT_FOUND,
                UserError::Forbidden => FORBIDDEN,
                UserError::Unauthorized => UNAUTHORIZED,
            };
        }
        eprintln!("{error:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

const FORBIDDEN: ApiError = ApiError(StatusCode::FORBIDDEN);
const NOT_FOUND: ApiError = ApiError(StatusCode::NOT_FOUND);
const BAD_REQUEST: ApiError = ApiError(StatusCode::BAD_REQUEST);
const UNAUTHORIZED: ApiError = ApiError(StatusCode::UNAUTHORIZED);

#[derive(Default)]
struct Options(HashMap<String, Vec<String>>);

impl Options {
    fn parse(query: Option<&str>) -> Self {
        let mut options = Self::default();
        for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            options
                .0
                .entry(key.to_ascii_lowercase())
                .or_default()
                .push(value.into_owned());
        }
        options
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .and_then(|values| values.last())
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }

    fn list(&self, key: &str) -> impl Iterator<Item = &str> {
        self.0
            .get(key)
            .into_iter()
            .flatten()
            .filter(|value| !value.is_empty())
            .flat_map(|value| value.split(','))
            .map(str::trim)
    }

    fn flag(&self, key: &str) -> Option<bool> {
        self.get(key)
            .and_then(|value| match value.to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            })
    }

    fn number(&self, key: &str) -> Option<usize> {
        self.get(key).and_then(|value| value.parse().ok())
    }
}

struct Scope {
    catalog: Arc<Catalog>,
    session: Session,
    query: Options,
    token: String,
    device_id: Option<String>,
    client: crate::store::ClientDevice,
    web_request: bool,
}

impl FromRequestParts<State> for Scope {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &State) -> ApiResult<Self> {
        let query = Options::parse(parts.uri.query());
        let token = access_token(&parts.headers, &query)?.to_owned();
        let session = state.0.store.authorize(&token)?.ok_or(UNAUTHORIZED)?;
        // These account mutations authorize the selected target in their handlers.
        let selects_account = (parts.method == Method::GET && parts.uri.path() == "/devices")
            || (parts.method == Method::POST
                && matches!(
                    parts.uri.path(),
                    "/users" | "/users/password" | "/users/configuration"
                ));
        if !selects_account && let Some(user) = query.get("userid") {
            check_user(user, &session.account)?;
        }
        let client = client_device(&parts.headers);
        Ok(Self {
            catalog: state.0.catalog.snapshot(),
            session,
            query,
            token,
            device_id: (!client.id.is_empty()).then(|| client.id.clone()),
            client,
            web_request: state.0.web.is_some()
                && parts
                    .headers
                    .get("sec-fetch-site")
                    .is_some_and(|site| site == "same-origin"),
        })
    }
}

impl Scope {
    fn require_admin(&self) -> ApiResult<()> {
        if self.session.account.administrator {
            Ok(())
        } else {
            Err(FORBIDDEN)
        }
    }

    fn visible(&self, item: &Item) -> bool {
        if matches!(item.kind, Kind::Extra(..)) && self.catalog.parent(item).is_none() {
            return false;
        }
        self.session
            .account
            .libraries
            .allows(&self.catalog.library_of(item).id)
    }

    fn item(&self, id: &str) -> ApiResult<&Item> {
        let item = self.catalog.item(id)?;
        if !self.visible(item) {
            return Err(NOT_FOUND);
        }
        Ok(item)
    }

    fn media_variant<'a>(&'a self, item: &'a Item, source: Option<&str>) -> ApiResult<&'a Item> {
        let Some(source) = source.filter(|source| !source.is_empty()) else {
            return Ok(item);
        };
        let selected = self.item(source)?;
        if selected.watch_id() != item.watch_id() {
            return Err(NOT_FOUND);
        }
        Ok(selected)
    }

    fn visible_items(&self) -> impl Iterator<Item = &Item> {
        self.catalog.items.values().map(Arc::as_ref).filter(|item| {
            !matches!(item.kind, Kind::Extra(..)) && self.visible(item) && !item.alternate_version()
        })
    }

    fn artwork_cookie(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if self.web_request {
            // Images use the session digest as an artwork-only credential. It cannot
            // authenticate an API request, which hashes the original bearer token.
            let digest: String = self
                .session
                .token_hash
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let cookie = format!("jf_art={digest}; Path=/; HttpOnly; SameSite=Strict");
            headers.insert(
                header::SET_COOKIE,
                cookie.parse().expect("hex session digest cookie"),
            );
        }
        headers
    }
}

fn authorize(store: &Store, headers: &HeaderMap, query: &Options) -> ApiResult<Session> {
    store
        .authorize(access_token(headers, query)?)?
        .ok_or(UNAUTHORIZED)
}

fn access_token<'a>(headers: &'a HeaderMap, query: &'a Options) -> ApiResult<&'a str> {
    media_browser_authorization(headers)
        .and_then(|value| media_browser_parameter(value, "token"))
        .or_else(|| {
            headers
                .get("x-emby-token")
                .and_then(|value| value.to_str().ok())
        })
        .or_else(|| query.get("api_key").or_else(|| query.get("apikey")))
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or(UNAUTHORIZED)
}

fn media_browser_authorization(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .or_else(|| headers.get("x-emby-authorization"))
        .and_then(|value| value.to_str().ok())
}

fn client_device(headers: &HeaderMap) -> crate::store::ClientDevice {
    let field = |name| {
        media_browser_authorization(headers)
            .and_then(|value| media_browser_parameter(value, name))
            .filter(|value| value.len() <= 256)
            .unwrap_or_default()
            .to_owned()
    };
    crate::store::ClientDevice {
        id: field("deviceid"),
        name: field("device"),
        app: field("client"),
        version: field("version"),
    }
}

fn media_browser_parameter<'a>(value: &'a str, parameter: &str) -> Option<&'a str> {
    let (scheme, parameters) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("MediaBrowser") && !scheme.eq_ignore_ascii_case("Emby") {
        return None;
    }
    // Do not read a parameter from inside a quoted value for another field.
    let mut quoted = false;
    let mut escaped = false;
    for field in parameters.split_inclusive(',') {
        if !quoted
            && let Some((key, value)) = field.trim_end_matches(',').trim().split_once('=')
            && key.trim().eq_ignore_ascii_case(parameter)
        {
            let value = value.trim();
            return Some(
                value
                    .strip_prefix('"')
                    .and_then(|value| value.strip_suffix('"'))
                    .unwrap_or(value),
            );
        }
        for character in field.chars() {
            if escaped {
                escaped = false;
            } else if quoted && character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = !quoted;
            }
        }
    }
    None
}

fn key(value: &str) -> Option<String> {
    Uuid::parse_str(value)
        .ok()
        .map(|id| id.simple().to_string())
}

fn check_user(id: &str, account: &Account) -> ApiResult<()> {
    if key(id).as_deref() == Some(&account.id) {
        Ok(())
    } else {
        Err(FORBIDDEN)
    }
}

const PRODUCT_NAME: &str = "Jellyfin Server";

fn public_dto(server: &Server) -> Value {
    json!({
        "Id": server.store.server_id, "ServerName": server.name, "Version": COMPAT_VERSION,
        "ProductName": PRODUCT_NAME, "OperatingSystem": std::env::consts::OS,
        "StartupWizardCompleted": true,
    })
}

async fn public_info(
    ExtractState(state): ExtractState<State>,
    headers: HeaderMap,
) -> (HeaderMap, Json<Value>) {
    let mut info = public_dto(&state.0);
    if setup::browser_setup_pending(&state, &headers) {
        info["StartupWizardCompleted"] = json!(false);
    }
    let mut response_headers = setup::no_store();
    response_headers.insert(header::VARY, "Cookie".parse().expect("valid header"));
    (response_headers, Json(info))
}

async fn system_info(
    ExtractState(state): ExtractState<State>,
    _: service_keys::MaintenanceAccess,
) -> Json<Value> {
    let mut info = public_dto(&state.0);
    info["SupportsLibraryMonitor"] = json!(true);
    // Stock Playback settings enumerate this array before enabling the form.
    info["CastReceiverApplications"] = json!([]);
    Json(info)
}

async fn endpoint(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    _: Scope,
    headers: HeaderMap,
) -> Json<Value> {
    let (local, in_network) = endpoint_network(peer.ip(), &headers);
    Json(json!({ "IsLocal": local, "IsInNetwork": in_network }))
}

fn endpoint_network(peer: IpAddr, headers: &HeaderMap) -> (bool, bool) {
    // A reverse proxy's private peer address does not establish the viewer's network.
    // Forwarding headers can only opt out of the LAN bitrate estimate.
    if headers.contains_key("x-forwarded-for") || headers.contains_key("forwarded") {
        return (false, false);
    }
    let local = peer.is_loopback();
    let in_network = local
        || match peer {
            IpAddr::V4(ip) => ip.is_private(),
            IpAddr::V6(ip) => ip.is_unique_local(),
        };
    (local, in_network)
}

#[cfg(test)]
mod endpoint_tests {
    use super::{HeaderMap, endpoint_network};

    #[test]
    fn forwarded_viewers_do_not_inherit_the_proxy_lan_estimate() {
        let lan = "192.168.1.10".parse().unwrap();
        let loopback = "127.0.0.1".parse().unwrap();
        let public = "203.0.113.10".parse().unwrap();
        let mut headers = HeaderMap::new();
        assert_eq!(endpoint_network(lan, &headers), (false, true));
        assert_eq!(endpoint_network(loopback, &headers), (true, true));
        assert_eq!(endpoint_network(public, &headers), (false, false));
        headers.insert("x-forwarded-for", "192.168.1.15".parse().unwrap());
        assert_eq!(endpoint_network(lan, &headers), (false, false));
        headers.clear();
        headers.insert("forwarded", "for=192.168.1.15".parse().unwrap());
        assert_eq!(endpoint_network(loopback, &headers), (false, false));
    }
}

async fn bitrate_test(scope: Scope) -> impl IntoResponse {
    let size = scope
        .query
        .number("size")
        .unwrap_or(1_000_000)
        .clamp(32, 4_000_000);
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store, no-transform"),
        ],
        vec![0_u8; size],
    )
}

async fn branding() -> Json<Value> {
    Json(json!({ "LoginDisclaimer": "", "CustomCss": "", "SplashscreenEnabled": false }))
}

fn default_preference(id: &str, client: &str) -> Value {
    json!({
        "Id": id, "Client": client, "SortBy": "SortName", "SortOrder": "Ascending", "ShowBackdrop": true,
        "PrimaryImageHeight": 250, "PrimaryImageWidth": 250, "ScrollDirection": "Horizontal",
        "CustomPrefs": { "homesection0": "smalllibrarytiles", "homesection1": "resume",
                         "homesection2": "nextup", "homesection3": "latestmedia",
                         "homesection4": "none", "homesection5": "none", "homesection6": "none",
                         "homesection7": "none", "homesection8": "none", "homesection9": "none" }
    })
}

async fn preference(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let client = scope.query.get("client").unwrap_or("emby");
    let default = || default_preference(&id, client);
    let mut preferences = state
        .0
        .store
        .preference(&scope.session.account.id, &id, client)?
        .unwrap_or_else(default);
    if id == "usersettings" {
        if !preferences["CustomPrefs"].is_object() {
            preferences["CustomPrefs"] = json!({});
        }
        let episode_images = preferences["CustomPrefs"]
            .as_object_mut()
            .expect("custom display preferences")
            .entry("useEpisodeImagesInNextUpAndResume")
            .or_insert(Value::Null);
        if !matches!(episode_images.as_str(), Some("true" | "false")) {
            *episode_images = json!(episode_images.as_bool().unwrap_or(true).to_string());
        }
    }
    Ok(Json(preferences))
}

async fn save_preference(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    Json(mut data): Json<Value>,
) -> ApiResult<StatusCode> {
    if id.len() > 128 {
        return Err(BAD_REQUEST);
    }
    let client = scope.query.get("client").unwrap_or("emby");
    if client.len() > 128 {
        return Err(BAD_REQUEST);
    }
    let values = data.as_object_mut().ok_or(BAD_REQUEST)?;
    values.insert("Id".into(), json!(id));
    values.insert("Client".into(), json!(client));
    state
        .0
        .store
        .save_preference(&scope.session.account.id, &id, client, &data)?;
    Ok(StatusCode::NO_CONTENT)
}

fn video_item<'a>(scope: &'a Scope, id: &str) -> ApiResult<(&'a Item, Arc<Video>)> {
    let item = scope.item(id)?;
    Ok((item, item.video().ok_or(NOT_FOUND)?))
}

async fn web_redirect() -> Redirect {
    Redirect::temporary("/web/")
}

async fn web_index(
    ExtractState(state): ExtractState<State>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(root) = &state.0.web else {
        return StatusCode::NOT_FOUND.into_response();
    };
    files::serve(root, root.join("index.html"), method, headers).await
}

async fn web_asset(
    ExtractState(state): ExtractState<State>,
    Path(path): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(root) = &state.0.web else {
        return StatusCode::NOT_FOUND.into_response();
    };
    files::serve(root, root.join(path), method, headers).await
}

async fn image(
    state: ExtractState<State>,
    Path((id, kind)): Path<(String, String)>,
    query: RawQuery,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    art(state.0, id, kind, 0, query, method, headers).await
}

async fn indexed_image(
    state: ExtractState<State>,
    Path((id, kind, index)): Path<(String, String, i32)>,
    query: RawQuery,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let index = usize::try_from(index).map_err(|_| NOT_FOUND)?;
    art(state.0, id, kind, index, query, method, headers).await
}

async fn art(
    state: State,
    id: String,
    kind: String,
    index: usize,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let server = &state.0;
    let query = Options::parse(query.as_deref());
    let session = if [
        header::AUTHORIZATION.as_str(),
        "x-emby-authorization",
        "x-emby-token",
    ]
    .iter()
    .any(|name| headers.contains_key(*name))
        || query
            .get("api_key")
            .or_else(|| query.get("apikey"))
            .is_some()
    {
        authorize(&server.store, &headers, &query).map_err(|_| NOT_FOUND)?
    } else {
        let digest = artwork_digest(&headers).ok_or(NOT_FOUND)?;
        server.store.session_by_hash(&digest)?.ok_or(NOT_FOUND)?
    };
    let catalog = server.catalog.snapshot();
    let item = catalog.item(&id)?;
    let library = &catalog.library_of(item).id;
    if !session.account.libraries.allows(library) {
        return Err(NOT_FOUND);
    }
    if !catalog.verify_root(item).await {
        return Err(NOT_FOUND);
    }
    let artwork = match kind.as_str() {
        "primary" if index == 0 => item.primary(),
        "backdrop" => item.backdrops().get(index),
        "thumb" if index == 0 => item.thumb.as_ref(),
        _ => None,
    }
    .ok_or(NOT_FOUND)?;
    let root = artwork.storage_root(catalog.root(item));
    if matches!(kind.as_str(), "primary" | "backdrop") && matches!(item.kind, Kind::Movie(_)) {
        let resize = artwork::Resize::from_query(&query, &headers, kind == "primary")?;
        let resize = if let Some(resize) = resize {
            // Stock Web requests a grid of posters together. Keep the waiting
            // requests outside the decoding budget and recheck current access.
            let permit = server
                .artwork_workers
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ApiError(StatusCode::SERVICE_UNAVAILABLE))?;
            let current = server.store.session_by_hash(&session.token_hash)?;
            if !current.is_some_and(|session| session.account.libraries.allows(library)) {
                return Err(NOT_FOUND);
            }
            Some((resize, permit))
        } else {
            None
        };
        let source = files::Source::open(&artwork.path).map_err(|_| NOT_FOUND)?;
        if !source.path.starts_with(root) {
            return Err(NOT_FOUND);
        }
        let tag = Artwork::source_tag(&item.id, &source);
        return artwork::serve(source, tag, method, headers, resize).await;
    }
    let mut response = files::serve(root, artwork.path.clone(), method, headers).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

fn artwork_digest(headers: &HeaderMap) -> Option<[u8; 32]> {
    let value = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .find_map(|entry| entry.trim().strip_prefix("jf_art="))?;
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(digest)
}

async fn video(
    scope: Scope,
    Path((id, file)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let item = scope.media_variant(scope.item(&id)?, scope.query.get("mediasourceid"))?;
    let video = finished_file(&scope, item).await?;
    let source = video.source.file().ok_or(NOT_FOUND)?;
    if scope.query.flag("static") != Some(true)
        || !(file.eq_ignore_ascii_case("stream")
            || file.split_once('.').is_some_and(|(name, ext)| {
                name.eq_ignore_ascii_case("stream") && ext.eq_ignore_ascii_case(&video.container)
            }))
    {
        return Err(NOT_FOUND);
    }
    Ok(source.serve(method, headers).await)
}

fn downloadable(item: &Item) -> bool {
    !matches!(item.kind, Kind::Extra(..))
        && item.video().is_some_and(|video| {
            video.source.file().is_some() && !video.discontinuous() && !video.growing()
        })
}

async fn finished_file(scope: &Scope, item: &Item) -> ApiResult<Arc<Video>> {
    let video = item.video().ok_or(NOT_FOUND)?;
    if !scope.catalog.verify_root(item).await {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    let source = video.source.file().ok_or(NOT_FOUND)?;
    if video.discontinuous()
        || video.growing()
        || (cfg!(unix)
            && video.container == "ts"
            && source
                .recording_marker()
                .await
                .map_err(anyhow::Error::from)?)
    {
        return Err(NOT_FOUND);
    }
    Ok(video)
}

async fn download(
    scope: Scope,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let item = scope.item(&id)?;
    if !scope.session.account.download {
        return Err(FORBIDDEN);
    }
    if !downloadable(item) {
        return Err(NOT_FOUND);
    }
    let video = finished_file(&scope, item).await?;
    let source = video.source.file().ok_or(NOT_FOUND)?;
    let mut response = source.serve(method, headers).await;
    if response.status().is_success() {
        let filename = source
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("video");
        let encoded: String = url::form_urlencoded::byte_serialize(filename.as_bytes()).collect();
        let disposition = format!(
            "attachment; filename*=UTF-8''{}",
            encoded.replace('+', "%20").replace('*', "%2A")
        );
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_str(&disposition).map_err(|_| BAD_REQUEST)?,
        );
    }
    Ok(response)
}

async fn subtitle(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, source, index, file)): Path<(String, String, i32, String)>,
) -> ApiResult<Response> {
    let (item, video) = video_item(&scope, &id)?;
    if !scope.catalog.verify_root(item).await {
        return Err(NOT_FOUND);
    }
    if key(&source).as_deref() != Some(&item.id) {
        return Err(NOT_FOUND);
    }
    if scope
        .query
        .get("startpositionticks")
        .is_some_and(|start| start != "0")
        || scope.query.get("endpositionticks").is_some()
        || scope.query.flag("addvtttimemap") == Some(true)
    {
        return Err(BAD_REQUEST);
    }
    let input = video.source.file().ok_or(NOT_FOUND)?;
    if !input.is_current().await {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    if file.eq_ignore_ascii_case("Stream.ass")
        && let Some((track, _)) = item.embedded_subtitles(&video).find(|(track, codec)| {
            *codec == EmbeddedSubtitle::Ass && item.wire_stream_index(track.index) == index
        })
    {
        let remux = state.0.remux.as_ref().ok_or(NOT_FOUND)?;
        let bytes = remux.text_asset(input, TextAsset::Ass(track.index)).await?;
        return Ok(subtitle_response("text/x-ssa", bytes));
    }
    let track = item.external_subtitle(index).ok_or(NOT_FOUND)?.clone();
    let format = file
        .to_ascii_lowercase()
        .strip_prefix("stream.")
        .and_then(SubtitleFormat::from_extension)
        .ok_or(NOT_FOUND)?;
    let bytes = tokio::task::spawn_blocking(move || track.read(format))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY))?
        .ok_or(NOT_FOUND)?;
    Ok(subtitle_response(format.content_type(), bytes))
}

fn subtitle_response(mime: &str, bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        bytes,
    )
        .into_response()
}

async fn font_attachment(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((id, source, index)): Path<(String, String, i32)>,
) -> ApiResult<Response> {
    let (item, video) = video_item(&scope, &id)?;
    if !scope.catalog.verify_root(item).await {
        return Err(NOT_FOUND);
    }
    if key(&source).as_deref() != Some(&item.id) {
        return Err(NOT_FOUND);
    }
    let font = video
        .fonts
        .iter()
        .find(|font| item.wire_stream_index(font.index) == index)
        .ok_or(NOT_FOUND)?;
    let remux = state.0.remux.as_ref().ok_or(NOT_FOUND)?;
    let bytes = remux
        .text_asset(
            video.source.file().ok_or(NOT_FOUND)?,
            TextAsset::Font {
                index: font.index,
                size: font.size,
            },
        )
        .await?;
    Ok(subtitle_response(&font.mime, bytes))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlaybackRequest {
    user_id: Option<String>,
    media_source_id: Option<String>,
    enable_direct_play: Option<bool>,
    enable_direct_stream: Option<bool>,
    enable_transcoding: Option<bool>,
    allow_video_stream_copy: Option<bool>,
    allow_audio_stream_copy: Option<bool>,
    #[serde(default, deserialize_with = "optional_number")]
    start_time_ticks: Option<i64>,
    #[serde(default, deserialize_with = "optional_number")]
    subtitle_stream_index: Option<i32>,
    #[serde(default, deserialize_with = "optional_number")]
    audio_stream_index: Option<i32>,
    #[serde(default, deserialize_with = "optional_number")]
    max_streaming_bitrate: Option<u64>,
    device_profile: Option<DeviceProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DeviceProfile {
    #[serde(default, deserialize_with = "optional_number")]
    max_streaming_bitrate: Option<u64>,
    #[serde(default)]
    direct_play_profiles: Vec<DirectPlayProfile>,
    #[serde(default)]
    transcoding_profiles: Vec<HlsProfile>,
    #[serde(default)]
    codec_profiles: Vec<CodecProfile>,
    #[serde(default)]
    subtitle_profiles: Vec<SubtitleProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SubtitleProfile {
    format: String,
    method: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DirectPlayProfile {
    #[serde(rename = "Type")]
    kind: String,
    container: Option<String>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HlsProfile {
    #[serde(rename = "Type")]
    kind: String,
    protocol: Option<String>,
    context: Option<String>,
    container: Option<String>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
    #[serde(default, deserialize_with = "optional_number")]
    max_audio_channels: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CodecProfile {
    #[serde(rename = "Type")]
    kind: String,
    codec: Option<String>,
    #[serde(default)]
    conditions: Vec<Condition>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Condition {
    condition: String,
    property: String,
    value: Option<String>,
    #[serde(default)]
    is_required: bool,
}

impl Condition {
    fn matches(&self, actual: Option<String>) -> bool {
        let Some((actual, expected)) = actual.zip(self.value.as_deref()) else {
            return !self.is_required;
        };
        match self.condition.as_str() {
            "Equals" => actual.eq_ignore_ascii_case(expected),
            "NotEquals" => !actual.eq_ignore_ascii_case(expected),
            "EqualsAny" => expected
                .split('|')
                .any(|value| actual.eq_ignore_ascii_case(value)),
            "LessThanEqual" | "GreaterThanEqual" => actual
                .parse::<f64>()
                .ok()
                .zip(expected.parse::<f64>().ok())
                .is_some_and(|(actual, expected)| {
                    if self.condition == "LessThanEqual" {
                        actual <= expected
                    } else {
                        actual >= expected
                    }
                }),
            _ => !self.is_required,
        }
    }
}

impl DeviceProfile {
    fn accepts_external_ass(&self) -> bool {
        self.subtitle_profiles.iter().any(|entry| {
            entry.method.eq_ignore_ascii_case("External")
                && entry.format.eq_ignore_ascii_case("ass")
        })
    }

    fn external_subtitle_format(&self) -> Option<SubtitleFormat> {
        self.subtitle_profiles
            .iter()
            .filter(|entry| entry.method.eq_ignore_ascii_case("External"))
            .find_map(|entry| SubtitleFormat::from_extension(&entry.format.to_ascii_lowercase()))
    }

    fn codec_conditions<'a>(
        &'a self,
        kind: &'a str,
        codec: &'a str,
    ) -> impl Iterator<Item = &'a Condition> {
        self.codec_profiles
            .iter()
            .filter(move |entry| {
                entry.kind.eq_ignore_ascii_case(kind)
                    && profile_contains(entry.codec.as_deref(), codec)
            })
            .flat_map(|entry| &entry.conditions)
    }

    fn permits_codec(
        &self,
        kind: &str,
        codec: &str,
        capability: impl Fn(&str) -> Option<String>,
    ) -> bool {
        self.codec_conditions(kind, codec)
            .all(|condition| condition.matches(capability(&condition.property)))
    }

    fn permits_resolution(&self, codec: &str, track: &Track) -> bool {
        self.codec_conditions("Video", codec)
            .filter(|condition| matches!(condition.property.as_str(), "Width" | "Height"))
            .all(|condition| condition.matches(track.capability(&condition.property)))
    }

    fn permits_video_property(&self, codec: &str, track: &Track, property: &str) -> bool {
        self.codec_conditions("Video", codec)
            .filter(|condition| condition.property == property)
            .all(|condition| condition.matches(track.capability(property)))
    }

    fn advertises_hdr10_hevc(&self) -> bool {
        self.codec_conditions("Video", "hevc").any(|condition| {
            condition.property == "VideoRangeType"
                && matches!(condition.condition.as_str(), "Equals" | "EqualsAny")
                && condition.matches(Some("HDR10".into()))
        })
    }

    fn h264_maximum(&self, property: &str) -> Option<f64> {
        self.video_maximum("h264", property)
    }

    fn video_maximum(&self, codec: &str, property: &str) -> Option<f64> {
        self.codec_conditions("Video", codec)
            .filter(|condition| {
                condition.condition == "LessThanEqual" && condition.property == property
            })
            .filter_map(|condition| {
                let value = condition.value.as_deref()?.parse::<f64>().ok()?;
                value.is_finite().then_some(value)
            })
            .min_by(f64::total_cmp)
    }

    fn hevc_hdr10_encode(
        &self,
        picture: &Track,
        audio: Option<&Track>,
        output_audio: HlsAudio,
        max_bitrate: u64,
    ) -> Option<HlsVideo> {
        if !picture.is_hevc_hdr10() || !self.advertises_hdr10_hevc() {
            return None;
        }
        let (_, source) = picture.h264_input()?;
        let frame_rate = picture.frame_rate()?;
        let nominal_audio = output_audio.nominal_bitrate(audio);
        let cap = |property| self.video_maximum("hevc", property);
        let video_cap = cap("VideoBitrate").map_or(u64::MAX, |value| value as u64);
        let requested_video = max_bitrate.saturating_sub(nominal_audio).min(video_cap);
        // Container and selected audio overhead alone must not select HDR video encoding.
        if picture.bitrate()? <= requested_video {
            return None;
        }
        let max_level = cap("VideoLevel").map_or(150, |value| value as u32);
        let (width, height) = match max_level {
            150.. => (3840, 2160),
            120.. => (1920, 1080),
            93.. => (1280, 720),
            _ => return None,
        };
        let limits = SizeLimits {
            width: cap("Width").map(|value| value as u32),
            height: cap("Height").map(|value| value as u32),
        };
        let bounded = limits.tighten(SizeLimits {
            width: Some(
                bitrate_width(requested_video, frame_rate)
                    .unwrap_or(width)
                    .min(width),
            ),
            height: Some(height),
        });
        let size = bounded.fit(source)?;
        if size.width < 16 || size.height < 16 {
            return None;
        }
        let (level, level_peak) = match (size.width, size.height) {
            (..=1280, ..=720) => (93, 10_000_000),
            (..=1920, ..=1080) => (120, 12_000_000),
            _ => (150, 25_000_000),
        };
        let audio_peak = output_audio.peak_bitrate(audio)?;
        let bitrate = (max_bitrate.saturating_mul(95) / 100)
            .saturating_sub(audio_peak)
            .min(video_cap)
            .min(level_peak);
        if bitrate < 128_000
            || !self.permits_codec("Video", "hevc", |property| match property {
                "VideoProfile" => Some("Main 10".into()),
                "VideoLevel" => Some(level.to_string()),
                "VideoBitrate" => Some(bitrate.to_string()),
                "Width" => Some(size.width.to_string()),
                "Height" => Some(size.height.to_string()),
                property => picture.capability(property),
            })
        {
            return None;
        }
        Some(HlsVideo::HevcHdr10 {
            index: picture.index,
            source,
            size,
            frame_rate,
            level,
            bitrate,
            bandwidth: ((bitrate + audio_peak) * 100).div_ceil(95),
        })
    }

    fn av1_encode(
        &self,
        picture: &Track,
        (input, source): (Av1Input, FrameSize),
        audio: Option<&Track>,
        output_audio: HlsAudio,
        budget: u64,
    ) -> Option<HlsVideo> {
        let frame_rate = picture.frame_rate().filter(|rate| *rate <= 30.0)?;
        let nominal_audio = output_audio.nominal_bitrate(audio);
        let cap = |property| self.video_maximum("av1", property);
        let video_cap = cap("VideoBitrate")
            .map_or(AV1_MAX_BITRATE, |value| (value as u64).min(AV1_MAX_BITRATE));
        let requested_video = budget.saturating_sub(nominal_audio).min(video_cap);
        let source_bitrate = picture.bitrate();
        let bitrate_needs_reduction = source_bitrate.is_none_or(|rate| requested_video < rate);
        if input == Av1Input::Av1 && !bitrate_needs_reduction {
            return None;
        }
        let size = SizeLimits {
            width: bitrate_needs_reduction
                .then(|| bitrate_width(requested_video, frame_rate))
                .flatten(),
            height: None,
        }
        .tighten(SizeLimits {
            width: cap("Width").map(|value| value as u32),
            height: cap("Height").map(|value| value as u32),
        })
        .fit(source)?;
        let audio_peak = output_audio.peak_bitrate(audio)?;
        // Pinned allows extra headroom for low-rate sources during codec conversion.
        let source_cap = match (input, source_bitrate) {
            (Av1Input::Hevc, Some(rate)) => {
                let base = match rate {
                    ..=2_000_000 => (rate as f64 * 2.5).round_ties_even() as u64,
                    2_000_001..=3_000_000 => 2 * rate,
                    _ => rate,
                }
                .min(requested_video);
                (base as f64 * low_bitrate_boost(base)).round_ties_even() as u64
            }
            _ => AV1_MAX_BITRATE,
        };
        let bitrate = (budget.saturating_mul(95) / 100)
            .saturating_sub(audio_peak)
            .min(source_cap)
            .min(video_cap);
        if bitrate < 128_000
            || size.width < 16
            || size.height < 16
            || !self.permits_codec("Video", "av1", |property| match property {
                "VideoLevel" => Some(AV1_LEVEL.to_string()),
                "VideoBitrate" => Some(bitrate.to_string()),
                "Width" => Some(size.width.to_string()),
                "Height" => Some(size.height.to_string()),
                property => picture.capability(property),
            })
        {
            return None;
        }
        Some(HlsVideo::Av1 {
            index: picture.index,
            input,
            size,
            frame_rate,
            bitrate,
            bandwidth: ((bitrate + audio_peak) * 100).div_ceil(95),
        })
    }

    fn hls_format(
        &self,
        audio: Option<&Track>,
        source_container: &str,
        allow_audio_copy: bool,
        video_codec: &str,
        allow_unspecified_video: bool,
        max_bitrate: Option<u64>,
    ) -> Option<(HlsContainer, HlsAudio)> {
        let mut offers = self
            .transcoding_profiles
            .iter()
            .filter(|entry| {
                entry.kind.eq_ignore_ascii_case("Video")
                    && entry
                        .protocol
                        .as_deref()
                        .is_some_and(|value| value.eq_ignore_ascii_case("hls"))
                    && entry
                        .context
                        .as_deref()
                        .is_none_or(|value| value.eq_ignore_ascii_case("Streaming"))
                    && (allow_unspecified_video
                        || entry
                            .video_codec
                            .as_deref()
                            .is_some_and(|codecs| !codecs.trim().is_empty()))
                    && profile_contains(entry.video_codec.as_deref(), video_codec)
                    && (video_codec != "av1"
                        || entry
                            .video_codec
                            .as_deref()
                            .and_then(|codecs| codecs.split(',').next())
                            .is_some_and(|codec| codec.trim().eq_ignore_ascii_case("av1")))
            })
            .flat_map(|entry| {
                entry
                    .container
                    .as_deref()
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(move |name| {
                        HlsContainer::from_profile(name.trim()).map(|container| (container, entry))
                    })
            })
            .filter(|(container, _)| video_codec != "av1" || *container == HlsContainer::Fmp4);
        let Some(track) = audio else {
            return offers
                .next()
                .map(|(container, _)| (container, HlsAudio::Silent));
        };
        let codec = track.codec_name.as_deref()?;
        let channels = track.channels();
        if allow_audio_copy
            && track.hls_copy_compatible()
            && self.permits_codec("VideoAudio", codec, |property| track.capability(property))
            && let Some((container, _)) = offers.clone().find(|(container, entry)| {
                (*container == HlsContainer::Fmp4 || codec == "aac")
                    && profile_contains(entry.audio_codec.as_deref(), codec)
                    && entry
                        .max_audio_channels
                        .is_none_or(|max| channels.is_some_and(|channels| channels <= max))
            })
        {
            return Some((
                container,
                HlsAudio::Copy {
                    index: track.index,
                    codec: if codec == "aac" {
                        CopiedAudio::Aac {
                            adts: source_container == "ts",
                        }
                    } else {
                        CopiedAudio::Opus
                    },
                },
            ));
        }

        let input_channels = channels.filter(|channels| *channels > 0)?;
        offers.find_map(|(container, entry)| {
            let codecs = entry
                .audio_codec
                .as_deref()
                .filter(|codecs| !codecs.is_empty())?;
            if !profile_contains(Some(codecs), "aac") {
                return None;
            }
            let max = entry.max_audio_channels.unwrap_or(2).min(input_channels);
            let surround = [("5.1", AacMix::Preserve), ("5.1(side)", AacMix::SideToBack)]
                .into_iter()
                .find_map(|(layout, mix)| {
                    (input_channels == 6 && track.channel_layout() == Some(layout)).then_some(mix)
                })
                .filter(|mix| {
                    let output = HlsAudio::Aac {
                        index: track.index,
                        channels: 6,
                        mix: *mix,
                    };
                    max_bitrate.is_none_or(|limit| {
                        output
                            .peak_bitrate(Some(track))
                            .is_some_and(|peak| limit.saturating_mul(95) / 100 >= peak + 128_000)
                    })
                });
            [
                (6, surround),
                (
                    2,
                    Some(if input_channels > 2 {
                        AacMix::StereoDownmix
                    } else {
                        AacMix::Preserve
                    }),
                ),
                (1, Some(AacMix::Preserve)),
            ]
            .into_iter()
            .filter_map(|(channels, mix)| mix.map(|mix| (channels, mix)))
            .filter(|(channels, _)| *channels <= max)
            .find(|(channels, _)| {
                self.permits_codec("VideoAudio", "aac", |property| match property {
                    "AudioProfile" => Some("LC".into()),
                    "AudioChannels" => Some(channels.to_string()),
                    "AudioSampleRate" => Some(AAC_SAMPLE_RATE.to_string()),
                    "AudioBitrate" => Some(aac_bitrate(*channels).to_string()),
                    _ => None,
                })
            })
            .map(|(channels, mix)| {
                (
                    container,
                    HlsAudio::Aac {
                        index: track.index,
                        channels,
                        mix,
                    },
                )
            })
        })
    }
}

// The upstream JSON API accepts quoted numbers. Web sends its selected track index as a string.
fn optional_number<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + std::str::FromStr,
    T::Err: std::fmt::Display,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number<T> {
        Literal(T),
        Quoted(String),
    }
    Option::<Number<T>>::deserialize(deserializer)?
        .map(|number| match number {
            Number::Literal(value) => Ok(value),
            Number::Quoted(value) => value.parse().map_err(de::Error::custom),
        })
        .transpose()
}

fn profile_contains(list: Option<&str>, value: &str) -> bool {
    list.is_none_or(|list| {
        list.is_empty()
            || list
                .split(',')
                .any(|entry| entry.trim().eq_ignore_ascii_case(value))
    })
}

async fn get_playback_info(
    server: &Server,
    scope: &Scope,
    id: &str,
    request: PlaybackRequest,
) -> ApiResult<Json<Value>> {
    let requested = scope.item(id)?;
    if let Some(user) = &request.user_id {
        check_user(user, &scope.session.account)?;
    }
    let source = request
        .media_source_id
        .as_deref()
        .or_else(|| scope.query.get("mediasourceid"));
    let item = scope.media_variant(requested, source)?;
    let video = item.video().ok_or(NOT_FOUND)?;
    if !scope.catalog.verify_root(item).await {
        return Err(ApiError(StatusCode::CONFLICT));
    }
    let (live, recording) = if let Some(file) = video.source.file() {
        let growing = cfg!(unix)
            && video.container == "ts"
            && file.recording_marker().await.map_err(anyhow::Error::from)?;
        let current = file
            .snapshot()
            .await
            .ok_or(ApiError(StatusCode::CONFLICT))?;
        if growing && file.accepts_append(&current) {
            (true, Some(current))
        } else if !growing && !video.growing() && &current == file {
            (false, None)
        } else {
            return Err(ApiError(StatusCode::CONFLICT));
        }
    } else {
        (true, None)
    };
    let selected_audio = request.audio_stream_index.or_else(|| {
        scope
            .query
            .get("audiostreamindex")
            .and_then(|value| value.parse().ok())
    });
    let audio = match selected_audio {
        Some(index) if index >= 0 => Some(
            video
                .tracks
                .iter()
                .find(|track| {
                    track.codec_type == "audio" && item.wire_stream_index(track.index) == index
                })
                .ok_or(BAD_REQUEST)?,
        ),
        _ => video.default_audio(&scope.session.account.playback),
    };
    let picture = video
        .tracks
        .iter()
        .find(|track| track.codec_type == "video");
    let direct = !live
        && !video.discontinuous()
        && request
            .enable_direct_play
            .or_else(|| scope.query.flag("enabledirectplay"))
            != Some(false)
        && request.device_profile.as_ref().is_none_or(|profile| {
            profile.direct_play_profiles.iter().any(|entry| {
                entry.kind.eq_ignore_ascii_case("video")
                    && profile_contains(entry.container.as_deref(), &video.container)
                    && picture.is_some_and(|track| {
                        track.codec_name.as_deref().is_some_and(|codec| {
                            profile_contains(entry.video_codec.as_deref(), codec)
                                && profile.permits_resolution(codec, track)
                                && profile.permits_video_property(codec, track, "VideoFramerate")
                                && profile.permits_video_property(codec, track, "VideoLevel")
                                && profile.permits_video_property(codec, track, "VideoBitDepth")
                                && profile.permits_video_property(codec, track, "VideoRangeType")
                                && profile.permits_video_property(codec, track, "IsInterlaced")
                        })
                    })
                    && audio.is_none_or(|track| {
                        track.codec_name.as_deref().is_some_and(|codec| {
                            profile_contains(entry.audio_codec.as_deref(), codec)
                        })
                    })
            })
        });
    let max_bitrate = request
        .max_streaming_bitrate
        .or_else(|| {
            scope
                .query
                .get("maxstreamingbitrate")
                .and_then(|value| value.parse().ok())
        })
        .or_else(|| {
            request
                .device_profile
                .as_ref()
                .and_then(|profile| profile.max_streaming_bitrate)
        })
        .filter(|value| *value > 0);
    let exceeds_bitrate = max_bitrate
        .zip(video.bitrate)
        .is_some_and(|(max, actual)| actual > max);
    let no_stream = || Json(json!({ "MediaSources": [], "ErrorCode": "NoCompatibleStream" }));
    let subtitle = request.subtitle_stream_index.or_else(|| {
        scope
            .query
            .get("subtitlestreamindex")
            .and_then(|value| value.parse().ok())
    });
    let preferences = &scope.session.account.playback;
    let transcode_policy = scope.session.account.transcode;
    let selected_subtitle = subtitle.or_else(|| item.recommended_subtitle(&video, preferences));
    let external_format = request
        .device_profile
        .as_ref()
        .and_then(|profile| profile.external_subtitle_format());
    let external_ass = server.remux.is_some()
        && request
            .device_profile
            .as_ref()
            .is_some_and(DeviceProfile::accepts_external_ass);
    let external_sidecar = external_format.is_some()
        && selected_subtitle.is_some_and(|index| item.external_subtitle(index).is_some());
    let embedded = selected_subtitle.and_then(|selected| {
        item.embedded_subtitles(&video)
            .find(|(track, _)| item.wire_stream_index(track.index) == selected)
            .map(|(track, codec)| (track.index, codec))
    });
    let external_embedded = external_ass && matches!(embedded, Some((_, EmbeddedSubtitle::Ass)));
    let external_subtitle = external_sidecar || external_embedded;
    let burn_in = embedded.filter(|_| request.device_profile.is_some() && !external_embedded);
    let asset_auth = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("ApiKey", &scope.token)
        .finish();
    let asset_base = format!("/Videos/{0}/{0}", item.id);
    let subtitle_url = |index: i32, extension: &str| {
        format!("{asset_base}/Subtitles/{index}/0/Stream.{extension}?{asset_auth}")
    };
    let media_source = |direct| {
        let mut dto = item.media_source(&video, direct, preferences);
        if live {
            dto["IsInfiniteStream"] = json!(true);
            dto["RunTimeTicks"] = Value::Null;
        }
        if let Some(format) = external_format {
            for track in dto["MediaStreams"].as_array_mut().expect("media streams") {
                if let Some(index) = track["Index"]
                    .as_i64()
                    .and_then(|index| i32::try_from(index).ok())
                    && item.external_subtitle(index).is_some()
                {
                    track["DeliveryMethod"] = json!("External");
                    track["DeliveryUrl"] = json!(subtitle_url(index, format.extension()));
                }
            }
        }
        if request.device_profile.is_some()
            && let Some(remux) = server.remux.as_ref()
        {
            let mut has_external_ass = false;
            for (track, codec) in item.embedded_subtitles(&video) {
                let index = item.wire_stream_index(track.index);
                let Some(stream) = dto["MediaStreams"]
                    .as_array_mut()
                    .and_then(|streams| streams.iter_mut().find(|dto| dto["Index"] == index))
                else {
                    continue;
                };
                if codec == EmbeddedSubtitle::Ass && external_ass {
                    has_external_ass = true;
                    stream["SupportsExternalStream"] = json!(true);
                    stream["DeliveryMethod"] = json!("External");
                    stream["DeliveryUrl"] = json!(subtitle_url(index, "ass"));
                } else if remux.can_burn_in(codec)
                    && picture.is_some_and(Track::hls_copy_compatible)
                {
                    stream["DeliveryMethod"] = json!("Encode");
                }
            }
            if has_external_ass {
                dto["MediaAttachments"] = json!(
                    video
                        .fonts
                        .iter()
                        .map(|font| {
                            let index = item.wire_stream_index(font.index);
                            json!({
                                "Index": index,
                                "FileName": font.filename,
                                "MimeType": font.mime,
                                "DeliveryUrl": format!("{asset_base}/Attachments/{index}?{asset_auth}"),
                            })
                        })
                        .collect::<Vec<_>>()
                );
            }
        }
        dto
    };
    let play = new_id();
    if (live || video.discontinuous()) && request.device_profile.is_none() {
        return Ok(Json(
            json!({ "MediaSources": [media_source(false)], "PlaySessionId": play }),
        ));
    }
    let allows =
        |value: Option<bool>, query| value.or_else(|| scope.query.flag(query)) != Some(false);
    if direct && !exceeds_bitrate && burn_in.is_none() {
        let mut dto = media_source(true);
        dto["DefaultAudioStreamIndex"] =
            json!(audio.map(|track| item.wire_stream_index(track.index)));
        let external_index = subtitle.filter(|&index| item.external_subtitle(index).is_some());
        if external_index.is_some() && request.device_profile.is_some() && external_format.is_none()
        {
            return Ok(no_stream());
        }
        if subtitle.is_some() {
            dto["DefaultSubtitleStreamIndex"] = json!(
                subtitle
                    .filter(|&index| index == -1 || external_index.is_some() || external_embedded)
            );
        } else if request.device_profile.is_some() && !external_subtitle {
            dto["DefaultSubtitleStreamIndex"] = Value::Null;
        }
        // Web uses this capability to offer a lower streaming quality from Direct Play.
        dto["SupportsTranscoding"] = json!(
            allows(request.enable_transcoding, "enabletranscoding")
                && transcode_policy.video()
                && server
                    .remux
                    .as_ref()
                    .zip(picture)
                    .is_some_and(|(remux, track)| remux.h264_input(track).is_some())
                && audio.is_none_or(Track::hls_copy_compatible)
        );
        return Ok(Json(
            json!({ "MediaSources": [dto], "PlaySessionId": play }),
        ));
    }
    let (Some(remux), Some(picture), Some(profile)) =
        (&server.remux, picture, &request.device_profile)
    else {
        return Ok(no_stream());
    };
    if !allows(request.enable_transcoding, "enabletranscoding")
        || (burn_in.is_none() && !external_subtitle && subtitle.is_some_and(|index| index >= 0))
        || burn_in
            .is_some_and(|(_, codec)| !remux.can_burn_in(codec) || !picture.hls_copy_compatible())
    {
        return Ok(no_stream());
    }
    let limits = SizeLimits {
        width: profile.h264_maximum("Width").map(|cap| cap.floor() as u32),
        height: profile.h264_maximum("Height").map(|cap| cap.floor() as u32),
    };
    let source_h264 = picture.codec_name.as_deref() == Some("h264");
    let interlaced_h264 = source_h264 && picture.is_interlaced();
    let exceeds_size = source_h264 && !profile.permits_resolution("h264", picture);
    let exceeds_rate =
        source_h264 && !profile.permits_video_property("h264", picture, "VideoFramerate");
    let exceeds_level =
        source_h264 && !profile.permits_video_property("h264", picture, "VideoLevel");
    let force_encode = !allows(request.enable_direct_play, "enabledirectplay")
        && !allows(request.enable_direct_stream, "enabledirectstream");
    let allow_video_copy = burn_in.is_none()
        && !exceeds_bitrate
        && allows(request.enable_direct_stream, "enabledirectstream")
        && allows(request.allow_video_stream_copy, "allowvideostreamcopy");
    // Upstream requires a known elementary-stream rate to allow HEVC copy under a bitrate cap.
    let hevc_bitrate_fits =
        || max_bitrate.is_none_or(|max| picture.bitrate().is_some_and(|rate| rate <= max));
    let copy_candidate = if source_h264 && picture.hls_copy_compatible() {
        Some(CopiedVideo::H264)
    } else if picture.hevc_hls_copy_compatible() && hevc_bitrate_fits() {
        Some(CopiedVideo::Hevc)
    } else if picture.is_hevc_hdr10() && profile.advertises_hdr10_hevc() && hevc_bitrate_fits() {
        Some(CopiedVideo::HevcHdr10)
    } else {
        None
    };
    let hls_format = |codec, allow_unspecified| {
        profile.hls_format(
            audio,
            &video.container,
            allows(request.allow_audio_stream_copy, "allowaudiostreamcopy"),
            codec,
            allow_unspecified,
            max_bitrate,
        )
    };
    let copy_offer = copy_candidate
        .filter(|codec| {
            allow_video_copy
                && profile.permits_codec("Video", codec.codec(), |property| {
                    picture.capability(property)
                })
        })
        .and_then(|codec| {
            hls_format(codec.codec(), codec == CopiedVideo::H264)
                .filter(|(_, audio)| {
                    transcode_policy.allows(false, matches!(audio, HlsAudio::Aac { .. }))
                })
                .map(|format| {
                    (
                        Some(HlsVideo::Copy {
                            index: picture.index,
                            codec,
                        }),
                        format,
                    )
                })
        });
    let hdr_encode_offer = || {
        if !transcode_policy.video()
            || !remux.software_hevc
            || burn_in.is_some()
            || !picture.is_hevc_hdr10()
        {
            return None;
        }
        let format = hls_format("hevc", false)?;
        let output = profile.hevc_hdr10_encode(picture, audio, format.1, max_bitrate?)?;
        Some((Some(output), format))
    };
    let av1_encode_offer = || {
        if !transcode_policy.video() {
            return None;
        }
        let input = remux.av1_input(picture)?;
        if burn_in.is_some() || (input.0 == Av1Input::Av1 && !exceeds_bitrate) {
            return None;
        }
        let format = hls_format("av1", false)?;
        let output = profile.av1_encode(picture, input, audio, format.1, max_bitrate?)?;
        Some((Some(output), format))
    };
    let Some((negotiated_video, (hls_container, hls_audio))) = copy_offer
        .or_else(hdr_encode_offer)
        .or_else(av1_encode_offer)
        .or_else(|| hls_format("h264", false).map(|format| (None, format)))
    else {
        return Ok(no_stream());
    };
    if matches!(hls_audio, HlsAudio::Aac { .. }) && !remux.software_aac {
        return Ok(no_stream());
    }
    let output = if let Some(output) = negotiated_video {
        output
    } else if transcode_policy.video()
        && (!source_h264
            || interlaced_h264
            || exceeds_bitrate
            || exceeds_size
            || exceeds_rate
            || exceeds_level
            || burn_in.is_some()
            || !transcode_policy.remux()
            || force_encode)
        && let Some((input, original_size)) = remux.h264_input(picture)
        && let Some(source_rate) = picture.frame_rate()
    {
        // Reserve bandwidth for audio and mux overhead before applying the VBV cap.
        let Some(audio_peak) = hls_audio.peak_bitrate(audio) else {
            return Ok(no_stream());
        };
        let frame_rate = profile
            .h264_maximum("VideoFramerate")
            .map_or(source_rate, |cap| cap.min(source_rate));
        if frame_rate < 1.0 && frame_rate < source_rate {
            return Ok(no_stream());
        }
        let nominal_audio = hls_audio.nominal_bitrate(audio);
        // The measured UHD encode is progressive HEVC HDR10 converted to SDR.
        let hdr10 = picture.is_hevc_hdr10();
        let allow_uhd = hdr10 && (original_size.width > 1920 || original_size.height > 1080);
        let max_level = profile
            .h264_maximum("VideoLevel")
            .map_or(if allow_uhd { 51 } else { 42 }, |cap| cap.floor() as u32);
        let untagged_sdr = matches!(
            input,
            H264Input::Main10 {
                color: Main10Color::UnspecifiedSdr,
                ..
            }
        );
        let video_cap = if hdr10 || untagged_sdr {
            profile
                .h264_maximum("VideoBitrate")
                .map_or(u64::MAX, |cap| cap.floor() as u64)
        } else {
            u64::MAX
        };
        let requested_video = max_bitrate
            .unwrap_or(8_000_000)
            .saturating_sub(nominal_audio)
            .min(video_cap);
        let sizing = H264Sizing {
            source: original_size,
            profile: limits,
            normalization_bitrate: (allow_uhd
                || picture
                    .bitrate()
                    .is_none_or(|input| requested_video < input))
            .then_some(requested_video),
            input,
            allow_uhd,
            allow_smaller: profile.codec_conditions("Video", "h264").all(|condition| {
                !matches!(condition.property.as_str(), "Width" | "Height")
                    || condition.condition == "LessThanEqual"
            }),
            source_rate,
            frame_rate,
            allow_slower: profile.codec_conditions("Video", "h264").all(|condition| {
                condition.property != "VideoFramerate" || condition.condition == "LessThanEqual"
            }),
        };
        let normalized = sizing.limits(SizeLimits::default(), frame_rate);
        let Some(size) = sizing.fit(normalized, max_level) else {
            return Ok(no_stream());
        };
        let Some(level) = h264_level(size, frame_rate).filter(|level| *level <= max_level) else {
            return Ok(no_stream());
        };
        let budget = max_bitrate.unwrap_or(if untagged_sdr { 8_000_000 } else { 3_000_000 });
        let available = (budget.saturating_mul(95) / 100).saturating_sub(audio_peak);
        let high_profile_limit = match level {
            31 => 17_500_000,
            32 | 40 => 25_000_000,
            _ => 62_500_000,
        };
        let bitrate = if untagged_sdr {
            hevc_main10_avc_bitrate(picture.bitrate(), available.min(video_cap))
                .min(high_profile_limit)
        } else if hdr10 {
            available.min(high_profile_limit).min(50_000_000)
        } else {
            (budget.min(3_000_000) * 95 / 100)
                .saturating_sub(audio_peak)
                .min(2_000_000)
        }
        .min(video_cap);
        let permits_output = profile
            .codec_conditions("Video", "h264")
            .filter(|condition| {
                !(limits.height.is_some()
                    && normalized.height.is_none()
                    && condition.property == "Height"
                    && condition.condition == "LessThanEqual")
            })
            .all(|condition| {
                condition.matches(match condition.property.as_str() {
                    "VideoProfile" => Some(H264_PROFILE.into()),
                    "VideoLevel" => Some(level.to_string()),
                    "VideoBitrate" => Some(bitrate.to_string()),
                    "VideoBitDepth" => Some("8".into()),
                    "VideoRangeType" => Some("SDR".into()),
                    "IsInterlaced" => Some("false".into()),
                    "VideoFramerate" => Some(frame_rate.to_string()),
                    "Width" => Some(size.width.to_string()),
                    "Height" => Some(size.height.to_string()),
                    property => picture.capability(property),
                })
            });
        if bitrate < 128_000 || !permits_output {
            return Ok(no_stream());
        }
        let max_level = if profile.codec_conditions("Video", "h264").all(|condition| {
            condition.property != "VideoLevel" || condition.condition == "LessThanEqual"
        }) {
            max_level
        } else {
            level
        };
        HlsVideo::H264 {
            index: picture.index,
            bitrate,
            bandwidth: ((bitrate + audio_peak) * 100).div_ceil(95),
            level,
            max_level,
            sizing,
        }
    } else {
        return Ok(no_stream());
    };
    if live
        && (selected_subtitle.is_some_and(|index| index >= 0)
            || !Plan::supports_live(output, hls_audio))
    {
        return Ok(no_stream());
    }
    let start_ticks = request
        .start_time_ticks
        .or_else(|| {
            scope
                .query
                .get("starttimeticks")
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(0);
    let auth = hls::playlist_auth(&play, &scope.token);
    let source = &item.id;
    let mut reasons = Vec::new();
    if request.device_profile.as_ref().is_some_and(|profile| {
        !profile.direct_play_profiles.iter().any(|entry| {
            entry.kind.eq_ignore_ascii_case("video")
                && profile_contains(entry.container.as_deref(), &video.container)
        })
    }) {
        reasons.push("ContainerNotSupported");
    }
    let video_options = match output {
        HlsVideo::Copy { .. } => String::new(),
        HlsVideo::Av1 {
            input,
            size,
            frame_rate,
            bitrate,
            ..
        } => {
            if input == Av1Input::Hevc && !direct {
                reasons.push("VideoCodecNotSupported");
            }
            if exceeds_bitrate {
                reasons.push("ContainerBitrateExceedsLimit");
            }
            if reasons.is_empty() {
                reasons.push("DirectPlayError");
            }
            format!(
                "&VideoBitrate={bitrate}&MaxWidth={}&MaxHeight={}&MaxFramerate={frame_rate}&av1-level={AV1_LEVEL}",
                size.width, size.height
            )
        }
        HlsVideo::HevcHdr10 {
            size,
            frame_rate,
            level,
            bitrate,
            ..
        } => {
            reasons.push("VideoBitrateNotSupported");
            format!(
                "&VideoBitrate={bitrate}&MaxWidth={}&MaxHeight={}&MaxFramerate={frame_rate}&hevc-level={level}&hevc-videobitdepth=10",
                size.width, size.height
            )
        }
        HlsVideo::H264 {
            bitrate, sizing, ..
        } => {
            if burn_in.is_some() {
                reasons.push("SubtitleCodecNotSupported");
            }
            if !source_h264 && !direct {
                reasons.push("VideoCodecNotSupported");
            }
            if exceeds_bitrate {
                reasons.push("ContainerBitrateExceedsLimit");
            } else if exceeds_size {
                reasons.push("VideoResolutionNotSupported");
            }
            if exceeds_rate {
                reasons.push("VideoFramerateNotSupported");
            }
            if exceeds_level {
                reasons.push("VideoLevelNotSupported");
            }
            if interlaced_h264 {
                reasons.push("InterlacedVideoNotSupported");
            }
            if reasons.is_empty() {
                reasons.push("DirectPlayError");
            }
            let mut options = format!("&VideoBitrate={bitrate}&MaxFramerate={}", sizing.frame_rate);
            for (property, limit) in [("MaxWidth", limits.width), ("MaxHeight", limits.height)] {
                if let Some(limit) = limit {
                    options.push_str(&format!("&{property}={limit}"));
                }
            }
            options
        }
    };
    let audio_options = match hls_audio {
        HlsAudio::Silent => String::new(),
        HlsAudio::Copy { index, .. } => {
            let codec = if output.encodes() {
                audio
                    .and_then(|track| track.codec_name.as_deref())
                    .unwrap_or("copy")
            } else {
                "copy"
            };
            let index = item.wire_stream_index(index);
            format!("&AudioStreamIndex={index}&AudioCodec={codec}")
        }
        HlsAudio::Aac {
            index, channels, ..
        } => {
            let bitrate = aac_bitrate(channels);
            let index = item.wire_stream_index(index);
            if audio.is_some_and(|track| track.codec_name.as_deref() != Some("aac")) {
                reasons.push("AudioCodecNotSupported");
            }
            format!(
                "&AudioStreamIndex={index}&AudioCodec=aac&AudioBitrate={bitrate}&TranscodingMaxAudioChannels={channels}"
            )
        }
    };
    let segment_container = hls_container.extension();
    let video_codec = output.codec();
    let mut url = format!(
        "/videos/{source}/master.m3u8?{auth}&MediaSourceId={source}&VideoCodec={video_codec}&SegmentContainer={segment_container}{video_options}{audio_options}"
    );
    if let Some((subtitle, _)) = burn_in {
        let index = item.wire_stream_index(subtitle);
        url.push_str(&format!(
            "&SubtitleStreamIndex={index}&SubtitleMethod=Encode"
        ));
    }
    if !reasons.is_empty() {
        url.push_str("&TranscodeReasons=");
        url.push_str(&reasons.join(","));
    }
    {
        // Policy updates and offer creation share this gate. An old request
        // cannot register a plan after the policy has withdrawn access.
        let _offers = server.playback_access.lock().expect("playback access");
        let session = server.store.authorize(&scope.token)?.ok_or(UNAUTHORIZED)?;
        let library = &scope.catalog.library_of(item).id;
        if !session.account.libraries.allows(library)
            || !server.catalog.snapshot().items.contains_key(&item.id)
        {
            return Err(NOT_FOUND);
        }
        let owner = OfferOwner {
            library_id: library.clone(),
            user_id: session.account.id,
            token_hash: session.token_hash,
            device_id: scope.device_id.clone(),
        };
        let plan = Plan::new(
            item.id.clone(),
            &video,
            output,
            (hls_container, hls_audio),
            owner,
            start_ticks,
            burn_in,
        )
        .with_reasons(reasons)
        .adaptive_web(
            scope.web_request
                && profile.codec_conditions("Video", "h264").all(|condition| {
                    !matches!(
                        condition.property.as_str(),
                        "Width" | "Height" | "VideoBitrate"
                    ) || condition.condition == "LessThanEqual"
                }),
        );
        if !plan.allows(session.account.transcode) {
            return Ok(no_stream());
        }
        let plan = if let Some(source) = recording {
            plan.follow_recording(source)
        } else {
            plan
        };
        if !remux.insert(&play, plan) {
            return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE));
        }
    }
    let mut dto = media_source(false);
    // Stock Web follows the HLS URL and reports Transcode for these HLS URLs.
    dto["SupportsTranscoding"] = json!(true);
    dto["TranscodingSubProtocol"] = json!("hls");
    dto["TranscodingContainer"] = json!(segment_container);
    dto["TranscodingUrl"] = json!(url);
    dto["DefaultAudioStreamIndex"] = json!(audio.map(|track| item.wire_stream_index(track.index)));
    if let Some((subtitle, _)) = burn_in {
        dto["DefaultSubtitleStreamIndex"] = json!(item.wire_stream_index(subtitle));
    } else if external_subtitle || subtitle == Some(-1) {
        dto["DefaultSubtitleStreamIndex"] = json!(selected_subtitle);
    }
    Ok(Json(
        json!({ "MediaSources": [dto], "PlaySessionId": play }),
    ))
}

fn hevc_main10_avc_bitrate(source: Option<u64>, budget: u64) -> u64 {
    let Some(estimate) = source else {
        return budget.min(8_000_000);
    };
    let base = match estimate {
        ..=2_000_000 => estimate.saturating_mul(5) / 2,
        2_000_001..=3_000_000 => estimate * 2,
        _ => estimate,
    }
    .min(budget);
    // Jellyfin compensates for both Main10 bit-depth reduction and HEVC's
    // higher coding efficiency before reapplying the requested cap.
    let compensation = match estimate {
        ..=4_000_000 => 1.5,
        4_000_001..=8_000_000 => 1.2,
        8_000_001..=12_000_000 => 1.1,
        _ => 1.05,
    };
    let adjusted = (base as f64 * compensation).round() as u64;
    let scale = if adjusted >= 30_000_000 {
        1.0
    } else {
        (1.0_f64 / 0.6).max(low_bitrate_boost(adjusted))
    };
    ((adjusted as f64 * scale).round() as u64).min(budget)
}

async fn playback_info_get(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    get_playback_info(&state.0, &scope, &id, PlaybackRequest::default()).await
}

async fn playback_info_post(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
    body: Option<Json<PlaybackRequest>>,
) -> ApiResult<Json<Value>> {
    get_playback_info(
        &state.0,
        &scope,
        &id,
        body.map(|Json(body)| body).unwrap_or_default(),
    )
    .await
}

fn report(
    server: &Server,
    scope: Scope,
    report: PlaybackReport,
    event: PlaybackEvent,
) -> ApiResult<StatusCode> {
    let requested = scope.item(&report.item_id)?;
    let item = scope
        .media_variant(requested, report.media_source_id.as_deref())
        .map_err(|_| BAD_REQUEST)?;
    let video = item.video().ok_or(NOT_FOUND)?;
    if report
        .play_session_id
        .as_ref()
        .is_some_and(|id| id.len() > 128)
        || report.previous_play_session_id.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 128
                || event == PlaybackEvent::Start
                || report
                    .play_session_id
                    .as_ref()
                    .is_none_or(|next| next.is_empty() || next == id)
        })
        || report.position_ticks.is_some_and(|position| position < 0)
    {
        return Err(BAD_REQUEST);
    }
    let active_offer = server
        .remux
        .as_ref()
        .zip(report.play_session_id.as_deref().and_then(key));
    let plan = active_offer
        .as_ref()
        .and_then(|(remux, play)| remux.find(play, &scope.session.token_hash, &item.id));
    let initialized = plan.as_ref().is_some_and(|plan| plan.initialized());
    let duration = if plan.as_ref().is_some_and(|plan| plan.is_live()) {
        None
    } else {
        video.duration_ticks()
    };
    if let Some((remux, play)) = active_offer.as_ref()
        && event == PlaybackEvent::Stop
    {
        remux.stop(&scope.session.token_hash, Some(play), Some(&item.id));
    }
    let saved = server.store.playback(
        &scope.session,
        item.watch_id(),
        duration,
        &report,
        event,
        |previous| {
            if let Some(expected) = &report.previous_play_session_id {
                // Direct Play has no encoder offer to prove the transition.
                return previous.strip_prefix("id:") == Some(expected.as_str())
                    && (initialized || report.play_method == Some(PlayMethod::DirectPlay));
            }
            // Web changes its HLS session when it changes quality and continues reporting
            // progress without sending another Start. Only an initialized, owned offer can
            // replace the prior session after Web has retired its encoding.
            initialized
                && active_offer.as_ref().is_some_and(|(remux, _)| {
                    previous.strip_prefix("id:").is_none_or(|old| {
                        remux
                            .find(old, &scope.session.token_hash, &item.id)
                            .is_none()
                    })
                })
        },
    )?;
    if saved {
        if event == PlaybackEvent::Stop {
            let watched = scope.item(item.watch_id())?;
            library::notify_watch(server, &scope, [&watched.id], true);
        }
        server.playback_sessions.reported(
            &scope,
            &server.store.server_id,
            &item.id,
            &report,
            event,
            plan.as_deref(),
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn started(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(body): Json<PlaybackReport>,
) -> ApiResult<StatusCode> {
    report(&state.0, scope, body, PlaybackEvent::Start)
}

async fn progress(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(body): Json<PlaybackReport>,
) -> ApiResult<StatusCode> {
    report(&state.0, scope, body, PlaybackEvent::Progress)
}

async fn stopped(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Json(body): Json<PlaybackReport>,
) -> ApiResult<StatusCode> {
    report(&state.0, scope, body, PlaybackEvent::Stop)
}

#[cfg(test)]
mod hls_audio_tests {
    use super::*;

    #[test]
    fn disabling_aac_copy_leaves_aac_encoding_available() {
        let profile: DeviceProfile = serde_json::from_value(json!({
            "TranscodingProfiles": [{
                "Type": "Video", "Protocol": "hls", "Container": "mp4",
                "VideoCodec": "h264", "AudioCodec": "aac", "MaxAudioChannels": 2
            }]
        }))
        .unwrap();
        let audio: Track = serde_json::from_value(json!({
            "index": 1, "codec_type": "audio", "codec_name": "aac", "profile": "LC",
            "sample_rate": "48000", "channels": 2, "channel_layout": "stereo",
        }))
        .unwrap();
        let format =
            |allow_copy| profile.hls_format(Some(&audio), "mp4", allow_copy, "h264", false, None);
        assert!(matches!(
            format(true),
            Some((HlsContainer::Fmp4, HlsAudio::Copy { index: 1, .. }))
        ));
        assert!(matches!(
            format(false),
            Some((
                HlsContainer::Fmp4,
                HlsAudio::Aac {
                    index: 1,
                    channels: 2,
                    ..
                }
            ))
        ));
    }

    #[test]
    fn aac_surround_requires_a_known_layout_and_an_explicit_channel_budget() {
        let picture_profile = |limit| {
            serde_json::from_value::<DeviceProfile>(json!({
                "TranscodingProfiles": [{
                    "Type": "Video", "Protocol": "hls", "Container": "ts",
                    "VideoCodec": "h264", "AudioCodec": "aac", "MaxAudioChannels": limit
                }]
            }))
            .unwrap()
        };
        for (limit, layout, channels, bitrate, expected) in [
            (Some(6), Some("5.1(side)"), 6, None, 6),
            (Some(6), Some("5.1"), 6, Some(8_000_000), 6),
            (Some(6), Some("5.1(side)"), 6, Some(1_500_000), 2),
            (None, Some("5.1(side)"), 6, None, 2),
            (Some(2), Some("5.1(side)"), 6, None, 2),
            (Some(6), None, 6, None, 2),
            (Some(6), Some("7.1"), 8, None, 2),
            (Some(6), Some("stereo"), 2, None, 2),
        ] {
            let audio: Track = serde_json::from_value(json!({
                "index": 1, "codec_type": "audio", "codec_name": "wavpack",
                "channels": channels, "channel_layout": layout,
            }))
            .unwrap();
            let (_, format) = picture_profile(limit)
                .hls_format(Some(&audio), "mkv", true, "h264", false, bitrate)
                .unwrap();
            assert!(matches!(format, HlsAudio::Aac { channels, .. } if channels == expected));
        }
    }
}

#[cfg(test)]
#[test]
fn hevc_main10_avc_budget_accounts_for_codec_and_bit_depth() {
    assert_eq!(
        hevc_main10_avc_bitrate(Some(5_000_000), 20_000_000),
        10_000_000
    );
    assert_eq!(
        hevc_main10_avc_bitrate(Some(5_000_000), 7_024_000),
        7_024_000
    );
    assert_eq!(
        hevc_main10_avc_bitrate(Some(5_000_000), 1_500_000),
        1_500_000
    );
}

#[cfg(test)]
mod av1_encode_tests {
    use super::*;

    #[test]
    fn av1_output_needs_an_av1_first_fmp4_offer() {
        for (container, codecs, expected) in [
            ("mp4", "av1,h264,vp9", true),
            ("ts,mp4", "av1,h264", true),
            ("ts", "av1,h264", false),
            ("mp4", "h264,av1", false),
            ("mp4", "h264", false),
        ] {
            let device: DeviceProfile = serde_json::from_value(json!({
                "TranscodingProfiles": [{
                    "Type": "Video", "Protocol": "hls", "Container": container,
                    "VideoCodec": codecs, "AudioCodec": "aac"
                }]
            }))
            .unwrap();
            let output = device.hls_format(None, "mkv", true, "av1", false, Some(1_500_000));
            assert_eq!(matches!(output, Some((HlsContainer::Fmp4, _))), expected);
        }
    }

    #[test]
    fn av1_output_checks_client_level_and_real_video_budget() {
        let picture = |bps: u64| -> Track {
            serde_json::from_value(json!({
                "index": 0, "codec_type": "video", "codec_name": "av1",
                "profile": "Main", "field_order": "progressive", "pix_fmt": "yuv420p",
                "color_range": "tv", "color_space": "bt709",
                "color_transfer": "bt709", "color_primaries": "bt709",
                "width": 1920, "height": 1080, "avg_frame_rate": "24/1",
                "tags": { "BPS": bps.to_string() }
            }))
            .unwrap()
        };
        let device = |level: u32| -> DeviceProfile {
            serde_json::from_value(json!({
                "CodecProfiles": [{
                    "Type": "Video", "Codec": "av1", "Conditions": [
                        {"Property": "VideoLevel", "Condition": "LessThanEqual", "Value": level.to_string()},
                        {"Property": "Height", "Condition": "LessThanEqual", "Value": "720"}
                    ]
                }]
            }))
            .unwrap()
        };
        let audio = HlsAudio::Aac {
            index: 1,
            channels: 2,
            mix: AacMix::Preserve,
        };
        let encode = |profile: DeviceProfile, bps| {
            let track = picture(bps);
            profile.av1_encode(
                &track,
                Av1Input::from_track(&track)?,
                None,
                audio,
                1_500_000,
            )
        };
        assert!(matches!(
            encode(device(19), 5_000_000),
            Some(HlsVideo::Av1 { size, bitrate: 849_000, bandwidth: 1_500_000, .. })
                if size.width == 1280 && size.height == 720
        ));
        assert!(encode(device(5), 5_000_000).is_none());
        assert!(encode(device(19), 1_000_000).is_none());
    }

    #[test]
    fn hevc_to_av1_keeps_geometry_when_the_video_fits_the_budget() {
        let stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc",
            "profile": "Main", "field_order": "progressive", "pix_fmt": "yuv420p",
            "color_range": "tv", "color_space": "bt709",
            "color_transfer": "bt709", "color_primaries": "bt709",
            "width": 1920, "height": 1080, "avg_frame_rate": "24/1",
            "tags": { "BPS": "937528" }
        });
        let track: Track = serde_json::from_value(stream.clone()).unwrap();
        let device: DeviceProfile = serde_json::from_value(json!({})).unwrap();
        assert!(matches!(
            device.av1_encode(&track, Av1Input::from_track(&track).unwrap(), None, HlsAudio::Silent, 120_000_000),
            Some(HlsVideo::Av1 { input: Av1Input::Hevc, size, bitrate: 4_687_640, .. })
                if size.width == 1920 && size.height == 1080
        ));
        let mut hdr = stream;
        hdr["color_transfer"] = json!("smpte2084");
        let hdr: Track = serde_json::from_value(hdr).unwrap();
        assert!(Av1Input::from_track(&hdr).is_none());
    }
}

#[cfg(test)]
mod hdr_encode_tests {
    use super::*;

    fn track(bps: u64) -> Track {
        serde_json::from_value(json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc",
            "profile": "Main 10", "field_order": "progressive", "pix_fmt": "yuv420p10le",
            "color_range": "tv", "color_space": "bt2020nc",
            "color_transfer": "smpte2084", "color_primaries": "bt2020",
            "width": 3840, "height": 2160, "avg_frame_rate": "24/1",
            "tags": { "BPS": bps.to_string() },
        }))
        .unwrap()
    }

    fn profile(range: &str, level: u32) -> DeviceProfile {
        serde_json::from_value(json!({
            "CodecProfiles": [{
                "Type": "Video", "Codec": "hevc",
                "Conditions": [
                    { "Property": "VideoRangeType", "Condition": "EqualsAny", "Value": range },
                    { "Property": "VideoLevel", "Condition": "LessThanEqual", "Value": level.to_string() },
                ],
            }],
        }))
        .unwrap()
    }

    #[test]
    fn hdr_encoding_requires_video_to_exceed_the_budget_after_selected_audio() {
        let device = profile("SDR|HDR10", 153);
        assert!(matches!(
            device.hevc_hdr10_encode(&track(166_000_000), None, HlsAudio::Silent, 120_000_000),
            Some(HlsVideo::HevcHdr10 { size, level: 150, bitrate: 25_000_000, .. })
                if size.width == 3840 && size.height == 2160
        ));
        let stereo = HlsAudio::Aac {
            index: 1,
            channels: 2,
            mix: AacMix::StereoDownmix,
        };
        // The original container can exceed 1 Mbps even though the video and new AAC fit.
        assert!(
            device
                .hevc_hdr10_encode(&track(700_000), None, stereo, 1_000_000)
                .is_none()
        );
        assert!(
            device
                .hevc_hdr10_encode(&track(900_000), None, stereo, 1_000_000)
                .is_some()
        );
        assert!(
            device
                .hevc_hdr10_encode(&track(0), None, stereo, 1_000_000)
                .is_none()
        );
    }

    #[test]
    fn hdr_encoding_respects_client_level_size_and_range() {
        let picture = track(166_000_000);
        for (budget, max_level, dimensions, level) in [
            (120_000_000, 120, (1920, 1080), 120),
            (8_000_000, 153, (1920, 1080), 120),
            (1_500_000, 153, (1280, 720), 93),
        ] {
            let output = profile("HDR10", max_level).hevc_hdr10_encode(
                &picture,
                None,
                HlsAudio::Silent,
                budget,
            );
            assert!(
                matches!(output, Some(HlsVideo::HevcHdr10 { size, level: actual, bandwidth, .. })
                if (size.width, size.height) == dimensions && actual == level && bandwidth <= budget)
            );
        }
        assert!(
            profile("SDR", 153)
                .hevc_hdr10_encode(&picture, None, HlsAudio::Silent, 120_000_000)
                .is_none()
        );
    }
}
