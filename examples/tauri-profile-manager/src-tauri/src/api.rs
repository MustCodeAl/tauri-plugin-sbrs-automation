use std::collections::HashMap;
use std::sync::Arc;

use actix_cors::Cors;
use actix_web::body::{BoxBody, MessageBody};
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::middleware::{Next, from_fn};
use actix_web::{
    App, HttpResponse, HttpServer, ResponseError, delete, get, http::StatusCode, http::header,
    post, web,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::info;
use uuid::Uuid;

use seleniumbase_rs_stealth::identity::profile_payloads::ProfileParams;

use crate::auth::{
    AuthError, SESSION_TTL_SECS, StoredTotp, StoredUser, build_otpauth_uri, current_unix_secs,
    decode_base32, generate_totp_secret, hash_password, verify_password, verify_totp_at,
};
use crate::browser_cores::{
    BrowserCoreError, delete_managed_core, discover_system_cores_async, download_core,
    list_managed_cores, register_local_core, validate_core_id,
};
use crate::models::*;
use crate::multi_login::{MultiLoginError, MultiLoginRequest, run_multi_login, validate_request};
use crate::session::{LaunchError, Session};
use crate::store::{AppState, BookmarkError, PersistError, make_session_id};

#[derive(Debug)]
struct ApiErrorInner {
    status: StatusCode,
    body: ApiResponse<Value>,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

#[derive(Debug)]
pub struct ApiErrorResponse {
    inner: Box<ApiErrorInner>,
}

impl ApiErrorResponse {
    fn new(status: StatusCode, error_code: &str, message: impl Into<String>) -> Self {
        Self {
            inner: Box::new(ApiErrorInner {
                status,
                body: ApiResponse::err(ApiStatus::err(error_code, message)),
                source: None,
            }),
        }
    }

    fn with_source(
        status: StatusCode,
        error_code: &str,
        context: &str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        let message = if context.is_empty() {
            source.to_string()
        } else {
            format!("{context}: {source}")
        };
        Self {
            inner: Box::new(ApiErrorInner {
                status,
                body: ApiResponse::err(ApiStatus::err(error_code, message)),
                source: Some(Box::new(source)),
            }),
        }
    }
}

impl std::fmt::Display for ApiErrorResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            serde_json::to_string(&self.inner.body).unwrap_or_default()
        )
    }
}

impl std::error::Error for ApiErrorResponse {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.inner
            .source
            .as_deref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

impl ResponseError for ApiErrorResponse {
    fn status_code(&self) -> StatusCode {
        self.inner.status
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.inner.status).json(&self.inner.body)
    }
}

impl From<ProfileValidationError> for ApiErrorResponse {
    fn from(error: ProfileValidationError) -> Self {
        bad_request_source("", error)
    }
}

impl From<PersistError> for ApiErrorResponse {
    /// A profile store that cannot be read or written is a server-side
    /// condition, not a mistake in the request.
    fn from(error: PersistError) -> Self {
        let (status, code) = match error {
            PersistError::Unavailable(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, "STORAGE_UNAVAILABLE")
            }
            PersistError::Failed(_) => (StatusCode::INTERNAL_SERVER_ERROR, "STORAGE_FAILED"),
        };
        Self::with_source(status, code, "", error)
    }
}

impl From<AuthError> for ApiErrorResponse {
    fn from(error: AuthError) -> Self {
        let (status, code) = match error {
            AuthError::InvalidInput(_) => (StatusCode::BAD_REQUEST, "INVALID_INPUT"),
            AuthError::TotpNotSetup => (StatusCode::BAD_REQUEST, "TOTP_NOT_SETUP"),
            AuthError::InvalidCredentials => (StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS"),
            AuthError::TotpRequired => (StatusCode::UNAUTHORIZED, "TOTP_REQUIRED"),
            AuthError::InvalidTotpCode => (StatusCode::UNAUTHORIZED, "INVALID_TOTP"),
            AuthError::InvalidToken => (StatusCode::UNAUTHORIZED, "INVALID_TOKEN"),
            AuthError::ExpiredToken => (StatusCode::UNAUTHORIZED, "EXPIRED_TOKEN"),
            AuthError::RandomFailed | AuthError::ClockError => {
                (StatusCode::INTERNAL_SERVER_ERROR, "AUTH_FAILED")
            }
        };
        Self::with_source(status, code, "", error)
    }
}

impl From<BrowserCoreError> for ApiErrorResponse {
    fn from(error: BrowserCoreError) -> Self {
        let (status, code) = match error {
            BrowserCoreError::InvalidId(_) => (StatusCode::BAD_REQUEST, "INVALID_CORE_ID"),
            BrowserCoreError::InvalidPath(_) => (StatusCode::BAD_REQUEST, "INVALID_CORE_PATH"),
            BrowserCoreError::InvalidUrl { .. } => (StatusCode::BAD_REQUEST, "INVALID_CORE_URL"),
            BrowserCoreError::Forbidden(_) => (StatusCode::FORBIDDEN, "FORBIDDEN_CORE_OP"),
            BrowserCoreError::NotFound(_) => (StatusCode::NOT_FOUND, "CORE_NOT_FOUND"),
            BrowserCoreError::Unavailable(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, "CORES_UNAVAILABLE")
            }
            BrowserCoreError::BadStatus { .. } | BrowserCoreError::Http(_) => {
                (StatusCode::BAD_GATEWAY, "CORE_DOWNLOAD_FAILED")
            }
            BrowserCoreError::Io(_) | BrowserCoreError::Serde(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "CORE_STORAGE_FAILED")
            }
        };
        Self::with_source(status, code, "", error)
    }
}

impl From<BookmarkError> for ApiErrorResponse {
    fn from(error: BookmarkError) -> Self {
        match error {
            BookmarkError::Invalid(_) | BookmarkError::InvalidUrl { .. } => {
                Self::with_source(StatusCode::BAD_REQUEST, "INVALID_BOOKMARK", "", error)
            }
            BookmarkError::NotFound(_) => {
                Self::with_source(StatusCode::NOT_FOUND, "PROFILE_NOT_FOUND", "", error)
            }
            BookmarkError::Persist(persist) => Self::from(persist),
        }
    }
}

pub type ApiResult = Result<HttpResponse, ApiErrorResponse>;

const CORS_PREFLIGHT_MAX_AGE_SECS: usize = 600;
const DEFAULT_WEBDRIVER_PORT: u16 = 4444;
const PROXY_VALIDATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn err(status_code: StatusCode, msg: impl Into<String>) -> ApiResult {
    let status = ApiStatus {
        error_code: "ERROR".into(),
        http_code: status_code.as_u16(),
        message: msg.into(),
    };
    Err(ApiErrorResponse {
        inner: Box::new(ApiErrorInner {
            status: status_code,
            body: ApiResponse::err(status),
            source: None,
        }),
    })
}

fn ok<T: Serialize>(data: T) -> ApiResult {
    Ok(HttpResponse::Ok().json(ApiResponse::ok(data)))
}

fn ok_msg<T: Serialize>(data: T, msg: impl Into<String>) -> ApiResult {
    Ok(HttpResponse::Ok().json(ApiResponse::ok_msg(data, msg)))
}

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(version)
        .service(status_all)
        .service(profile_status)
        .service(profile_search)
        .service(profile_create)
        // `import` must come before `{id}`, or `POST /profiles/import` is taken
        // for an update of a profile whose id is "import".
        .service(profile_import)
        .service(profile_get)
        .service(profile_update)
        .service(profile_delete)
        .service(profile_start)
        .service(profile_stop)
        .service(profile_clone)
        .service(profile_randomize)
        .service(profile_export)
        .service(cookie_import)
        .service(cookie_export)
        .service(proxy_validate)
        .service(tag_list)
        .service(tag_create)
        .service(tag_update)
        .service(tag_delete)
        .service(folder_list)
        .service(folder_create)
        .service(folder_update)
        .service(folder_delete)
        .service(screen_resolution)
        .service(script_runner_start)
        .service(script_runner_stop)
        .service(browser_core_list)
        .service(load_browser_core)
        .service(delete_browser_core)
        .service(stop_all)
        .service(workspaces)
        .service(workspace_create)
        .service(user_signin)
        .service(user_refresh_token)
        .service(bookmarks_export)
        .service(bookmarks_import)
        .service(twofa_setup)
        .service(twofa_enable)
        .service(multi_login_run);
}

/// Origins the app's own window is served from (`tauri://localhost` on macOS/Linux/iOS,
/// `http(s)://tauri.localhost` on Windows/Android, and `http://localhost:1420` for `tauri dev`).
///
/// Tauri serves the frontend from a custom scheme rather than from the API's
/// origin, so the window is cross-origin to this server and needs an explicit
/// CORS allowance. Everything else is refused, which stops an ordinary web
/// page from reading a response even though it can reach loopback.
const ALLOWED_ORIGINS: [&str; 4] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "http://localhost:1420",
];

/// Host header values this server will answer to.
///
/// A name that resolves to 127.0.0.1 is not automatically trustworthy: DNS
/// rebinding lets an attacker point their own hostname at loopback and reach
/// this server from a page they control. Pinning the Host header to the
/// literal loopback addresses closes that path.
const ALLOWED_HOST_NAMES: [&str; 2] = ["127.0.0.1", "[::1]"];

/// Builds the CORS policy for the local API.
///
/// A browser enforces CORS by hiding a response from the calling page, which
/// protects nothing if the server has already acted on the request. So
/// mismatched origins are blocked outright: actix-cors only does that when
/// asked, and its default is to run the handler and merely omit the CORS
/// headers. Requests with no `Origin` header, such as `curl` or other local
/// tools, are not browser-originated and pass through untouched.
fn cors_policy() -> Cors {
    let mut cors = Cors::default()
        .allowed_methods(["GET", "POST", "DELETE"])
        .allowed_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
        .block_on_origin_mismatch(true)
        .max_age(CORS_PREFLIGHT_MAX_AGE_SECS);
    for origin in ALLOWED_ORIGINS {
        cors = cors.allowed_origin(origin);
    }
    cors
}

/// Returns `true` when the request's Host header names a loopback address.
fn host_is_loopback(req: &ServiceRequest) -> bool {
    let Some(host) = req
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        // Fall back to the URI host because HTTP/2 omits Host in favour of :authority.
        return req
            .uri()
            .host()
            .is_some_and(|host| ALLOWED_HOST_NAMES.contains(&host));
    };
    let name = host.rsplit_once(':').map_or(host, |(name, _port)| name);
    ALLOWED_HOST_NAMES.contains(&name)
}

/// Reads the bearer token from the `Authorization` header.
fn bearer_token(req: &ServiceRequest) -> Option<&str> {
    req.headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

/// Compares two tokens without leaking their contents through timing.
fn tokens_match(provided: &str, expected: &str) -> bool {
    if provided.len() != expected.len() {
        return false;
    }
    provided
        .bytes()
        .zip(expected.bytes())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

/// Rejects any request that does not carry this run's API token, or that
/// arrives addressed to a host other than loopback.
///
/// Without this, every endpoint is reachable by any page the user happens to
/// visit: `GET /api/v1/profiles` alone would hand over saved cookies and proxy
/// credentials, and `GET /api/v1/profiles/{id}/start` would drive a logged-in
/// browser session to a URL of the caller's choosing.
async fn require_api_token(
    req: ServiceRequest,
    next: Next<impl MessageBody + 'static>,
) -> Result<ServiceResponse<BoxBody>, actix_web::Error> {
    /// Builds a refusal in the same envelope the handlers use.
    fn refuse(
        req: ServiceRequest,
        status: StatusCode,
        code: &str,
        message: &str,
    ) -> ServiceResponse<BoxBody> {
        let body = ApiResponse::<()>::err(ApiStatus {
            error_code: code.to_owned(),
            http_code: status.as_u16(),
            message: message.to_owned(),
        });
        req.into_response(HttpResponse::build(status).json(body))
    }

    if !host_is_loopback(&req) {
        return Ok(refuse(
            req,
            StatusCode::FORBIDDEN,
            "FORBIDDEN_HOST",
            "Request host is not a loopback address",
        ));
    }

    let expected = req
        .app_data::<web::Data<Arc<AppState>>>()
        .map(|state| state.api_token.clone());
    let Some(expected) = expected else {
        return Ok(refuse(
            req,
            StatusCode::INTERNAL_SERVER_ERROR,
            "NO_TOKEN",
            "API token unavailable",
        ));
    };

    match bearer_token(&req) {
        Some(token) if tokens_match(token, &expected) => next
            .call(req)
            .await
            .map(ServiceResponse::map_into_boxed_body),
        _ => Ok(refuse(
            req,
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Missing or invalid API token",
        )),
    }
}

/// Builds the API app with its full middleware stack.
///
/// A macro rather than a function because the concrete `App` type cannot be
/// named in a signature, and one definition is what lets the tests exercise
/// exactly what `start_server` serves.
///
/// Order matters. Actix applies the last `wrap` first, so CORS sits outside the
/// token check. A browser sends its preflight `OPTIONS` request without the
/// `Authorization` header, and that preflight has to be answered by the CORS
/// layer before the token check would reject it.
macro_rules! api_app {
    ($data:expr) => {
        App::new()
            .app_data($data)
            .wrap(from_fn(require_api_token))
            .wrap(cors_policy())
            .configure(configure)
    };
}

pub async fn start_server(state: Arc<AppState>, addr: std::net::SocketAddr) -> std::io::Result<()> {
    info!(%addr, "starting external profile api server");
    HttpServer::new(move || api_app!(web::Data::new(state.clone())))
        .bind(addr)?
        .run()
        .await
}

#[get("/api/v1/version")]
async fn version() -> ApiResult {
    ok_msg(
        json!({ "version": "0.1.0", "launcher": "seleniumbase-rs" }),
        "",
    )
}

#[get("/api/v1/status")]
async fn status_all(state: web::Data<Arc<AppState>>) -> ApiResult {
    let sessions = state.session_info.lock().await.clone();
    ok_msg(json!({ "sessions": sessions }), "")
}

#[get("/api/v1/profile_status")]
async fn profile_status(
    state: web::Data<Arc<AppState>>,
    query: web::Query<HashMap<String, String>>,
) -> ApiResult {
    let id = query.get("profile_id").cloned().unwrap_or_default();
    let active = state
        .session_info
        .lock()
        .await
        .values()
        .any(|s| s.profile_id == id);
    ok_msg(json!({ "profile_id": id, "active": active }), "")
}

#[get("/api/v1/profiles")]
async fn profile_search(state: web::Data<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await.clone();
    ok(profiles)
}

#[post("/api/v1/profiles")]
async fn profile_create(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<NewProfile>,
) -> ApiResult {
    let profile = Profile::from_new(Uuid::new_v4().to_string(), payload.into_inner())?;
    state.add_profile(profile.clone()).await?;
    info!(profile_id = %profile.id, name = %profile.name, "created profile via api");
    ok_msg(profile, "Profile created")
}

#[get("/api/v1/profiles/{id}")]
async fn profile_get(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    state.ensure_storage()?;
    let id = path.into_inner();
    let profiles = state.profiles.lock().await;
    match profiles.iter().find(|profile| profile.id == id).cloned() {
        Some(profile) => ok(profile),
        None => err(StatusCode::NOT_FOUND, "Profile not found"),
    }
}

#[post("/api/v1/profiles/{id}")]
async fn profile_update(
    state: web::Data<Arc<AppState>>,
    path: web::Path<String>,
    payload: web::Json<Value>,
) -> ApiResult {
    let id = path.into_inner();
    state.ensure_storage()?;
    let found = state
        .profiles
        .lock()
        .await
        .iter()
        .find(|profile| profile.id == id)
        .cloned();
    let Some(mut profile) = found else {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    };
    let payload = payload.into_inner();
    if let Some(name) = payload.get("name").and_then(Value::as_str) {
        profile.name = name.to_owned();
    }
    if let Some(container_url) = payload.get("container_url").and_then(Value::as_str) {
        profile.container_url = container_url.to_owned();
    }
    if let Some(engine_value) = payload.get("engine") {
        match serde_json::from_value::<Engine>(engine_value.clone()) {
            Ok(engine) => profile.engine = engine,
            Err(_) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "Invalid engine: expected \"WebDriver\" or \"PureCdp\"",
                );
            }
        }
    }
    if let Some(browser_name) = payload.get("browser").and_then(Value::as_str)
        && let Ok(browser) = serde_json::from_value::<seleniumbase_rs::Browser>(json!(browser_name))
    {
        profile.browser = browser;
    }
    if let Some(mode_name) = payload.get("mode").and_then(Value::as_str)
        && let Ok(mode) = serde_json::from_value::<seleniumbase_rs::DriverMode>(json!(mode_name))
    {
        profile.mode = mode;
    }
    if let Some(folder_id) = payload.get("folder_id").and_then(Value::as_str) {
        profile.folder_id = folder_id.to_owned();
    }
    if let Some(user_agent) = payload.get("user_agent").and_then(Value::as_str) {
        profile.user_agent = Some(user_agent.to_owned());
    }
    if let Some(proxy) = payload.get("proxy").and_then(Value::as_str) {
        profile.proxy = Some(proxy.to_owned());
    }
    if let Some(locale) = payload.get("locale").and_then(Value::as_str) {
        profile.locale = Some(locale.to_owned());
    }
    if let Some(latitude) = payload.get("latitude").and_then(Value::as_f64) {
        profile.latitude = Some(latitude);
    }
    if let Some(longitude) = payload.get("longitude").and_then(Value::as_f64) {
        profile.longitude = Some(longitude);
    }
    if let Some(accuracy) = payload.get("accuracy").and_then(Value::as_f64) {
        profile.accuracy = Some(accuracy);
    }
    if let Some(headless) = payload.get("headless").and_then(Value::as_bool) {
        profile.headless = headless;
    }
    if let Some(tags) = payload.get("tags").and_then(Value::as_array) {
        profile.tags = tags
            .iter()
            .filter_map(|tag| tag.as_str().map(String::from))
            .collect();
    }
    if let Some(fingerprint_value) = payload.get("fingerprint") {
        if fingerprint_value.is_null() {
            profile.fingerprint = None;
        } else {
            match serde_json::from_value::<seleniumbase_rs_stealth::identity::Fingerprint>(
                fingerprint_value.clone(),
            ) {
                Ok(fp) => profile.fingerprint = Some(fp),
                Err(error) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        format!("Invalid fingerprint payload: {error}"),
                    );
                }
            }
        }
    }
    if payload.get("parameters").is_some() {
        match serde_json::from_value::<
            seleniumbase_rs_stealth::identity::profile_payloads::ProfileParams,
        >(payload.get("parameters").cloned().unwrap_or_default())
        {
            Ok(params) => profile.external_profile = Some(params),
            Err(error) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    format!("Invalid parameters: {error}"),
                );
            }
        }
    }
    if let Some(dir_value) = payload.get("user_data_dir") {
        if dir_value.is_null() {
            profile.user_data_dir = None;
        } else if let Some(raw) = dir_value.as_str() {
            let trimmed = raw.trim();
            profile.user_data_dir =
                (!trimmed.is_empty()).then(|| std::path::PathBuf::from(trimmed));
        } else {
            return err(
                StatusCode::BAD_REQUEST,
                "Invalid user_data_dir: expected a string or null",
            );
        }
    }
    if let Some(rules_value) = payload.get("referrer_rules") {
        match serde_json::from_value::<Vec<ReferrerRule>>(rules_value.clone()) {
            Ok(rules) => profile.referrer_rules = rules,
            Err(error) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    format!("Invalid referrer_rules: {error}"),
                );
            }
        }
    }
    profile.validate()?;
    state.update_profile(profile.clone()).await?;
    ok(profile)
}

#[delete("/api/v1/profiles/{id}")]
async fn profile_delete(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    let id = path.into_inner();
    if !state.delete_profile(&id).await? {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    }
    ok_msg(json!({ "deleted": true }), "Profile removed")
}

#[get("/api/v1/profiles/{id}/start")]
async fn profile_start(
    state: web::Data<Arc<AppState>>,
    path: web::Path<String>,
    query: web::Query<HashMap<String, String>>,
) -> ApiResult {
    let id = path.into_inner();
    state.ensure_storage()?;
    let profile = {
        let profiles = state.profiles.lock().await;
        profiles.iter().find(|profile| profile.id == id).cloned()
    };
    let Some(profile) = profile else {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    };

    let session = Session::launch(&profile, query.get("url").map(String::as_str))
        .await
        .map_err(launch_failed)?;
    // Fall back to the container URL because only Pure CDP sessions expose a DevTools endpoint.
    let (port, ws_endpoint) = session.debug_endpoint().unwrap_or_else(|| {
        (
            webdriver_port(&profile.container_url),
            profile.container_url.clone(),
        )
    });

    let session_id = make_session_id();
    let info = SessionInfo {
        session_id: session_id.clone(),
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        container_url: profile.container_url.clone(),
        engine: profile.engine,
    };
    state
        .sessions
        .lock()
        .await
        .insert(session_id.clone(), session);
    state
        .session_info
        .lock()
        .await
        .insert(session_id.clone(), info);
    info!(
        session_id = %session_id,
        profile_id = %profile.id,
        engine = ?profile.engine,
        "started profile via api"
    );

    ok_msg(
        StartProfileData {
            profile_id: profile.id,
            session_id,
            port,
            ws_endpoint,
            message: "Profile started".into(),
        },
        "Profile started",
    )
}

/// Reports a session that could not be started, naming the step that failed.
fn launch_failed(error: LaunchError) -> ApiErrorResponse {
    ApiErrorResponse::with_source(StatusCode::INTERNAL_SERVER_ERROR, error.code(), "", error)
}

/// The port of a WebDriver server's address, or Selenium's default.
fn webdriver_port(container_url: &str) -> u16 {
    container_url
        .rsplit(':')
        .next()
        .and_then(|port_str| port_str.parse().ok())
        .unwrap_or(DEFAULT_WEBDRIVER_PORT)
}

#[get("/api/v1/profiles/{id}/stop")]
async fn profile_stop(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    let id = path.into_inner();
    let session_id = {
        let infos = state.session_info.lock().await;
        infos
            .values()
            .find(|info| info.profile_id == id)
            .map(|info| info.session_id.clone())
    };
    let Some(session_id) = session_id else {
        return err(StatusCode::NOT_FOUND, "No active session for profile");
    };
    let found = state.close_session(&session_id).await.map_err(|error| {
        ApiErrorResponse::with_source(StatusCode::INTERNAL_SERVER_ERROR, "QUIT_FAILED", "", error)
    })?;
    if !found {
        return err(StatusCode::NOT_FOUND, "Session not found");
    }
    info!(session_id = %session_id, "stopped profile via api");
    ok_msg(json!({ "stopped": true }), "Profile stopped")
}

#[post("/api/v1/profiles/{id}/clone")]
async fn profile_clone(
    state: web::Data<Arc<AppState>>,
    path: web::Path<String>,
    body: web::Bytes,
) -> ApiResult {
    let id = path.into_inner();
    state.ensure_storage()?;
    let request = if body.iter().all(u8::is_ascii_whitespace) {
        CloneProfileRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| bad_request_source("Invalid clone request", error))?
    };
    let source = state
        .profiles
        .lock()
        .await
        .iter()
        .find(|profile| profile.id == id)
        .cloned();
    let Some(mut clone) = source else {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    };
    clone.id = Uuid::new_v4().to_string();
    clone.name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| format!("{} (clone)", clone.name), ToOwned::to_owned);
    state.add_profile(clone.clone()).await?;
    info!(source_id = %id, clone_id = %clone.id, "cloned profile via api");
    ok_msg(clone, "Profile cloned")
}

/// Gives a profile a new randomized identity.
///
/// The body is optional. `{"os": "Macos", "seed": 7}` picks the operating
/// system the identity claims and makes it reproducible; either may be left
/// out, and an empty body leaves both to the server.
#[post("/api/v1/profiles/{id}/randomize")]
async fn profile_randomize(
    state: web::Data<Arc<AppState>>,
    path: web::Path<String>,
    body: web::Bytes,
) -> ApiResult {
    let id = path.into_inner();
    let request = if body.iter().all(u8::is_ascii_whitespace) {
        RandomizeRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| bad_request_source("Invalid randomize request", error))?
    };
    match state.randomize_fingerprint(&id, request).await? {
        Some(randomized) => {
            info!(profile_id = %id, os = ?randomized.os, "randomized fingerprint via api");
            ok_msg(randomized, "Fingerprint randomized")
        }
        None => err(StatusCode::NOT_FOUND, "Profile not found"),
    }
}

#[get("/api/v1/profiles/{id}/export")]
async fn profile_export(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    state.ensure_storage()?;
    let id = path.into_inner();
    let profiles = state.profiles.lock().await;
    match profiles.iter().find(|profile| profile.id == id).cloned() {
        Some(profile) => ok_msg(
            serde_json::to_value(profile).unwrap_or_default(),
            "Profile exported",
        ),
        None => err(StatusCode::NOT_FOUND, "Profile not found"),
    }
}

#[post("/api/v1/profiles/import")]
async fn profile_import(state: web::Data<Arc<AppState>>, payload: web::Json<Value>) -> ApiResult {
    let value = payload.into_inner();
    let mut profile = if value.get("container_url").is_some() || value.get("engine").is_some() {
        serde_json::from_value::<Profile>(value).map_err(|e| bad_request_source("", e))?
    } else if value.get("parameters").is_some() {
        let params: ProfileParams =
            serde_json::from_value(value).map_err(|e| bad_request_source("", e))?;
        let geo = params.parameters.fingerprint.geolocation.as_ref();
        Profile {
            id: Uuid::new_v4().to_string(),
            name: params.name.clone(),
            container_url: "http://localhost:4444".into(),
            engine: Engine::WebDriver,
            browser: params.browser(),
            mode: if matches!(params.browser_type.as_str(), "firefox" | "stealthfox") {
                seleniumbase_rs::DriverMode::WebDriver
            } else {
                seleniumbase_rs::DriverMode::Uc
            },
            user_agent: params.user_agent(),
            proxy: params.proxy_string(),
            locale: params.locale(),
            latitude: geo.map(|g| g.latitude),
            longitude: geo.map(|g| g.longitude),
            accuracy: geo.map(|g| g.accuracy),
            headless: false,
            tags: params.tags.clone(),
            folder_id: if params.folder_id.is_empty() {
                "default".into()
            } else {
                params.folder_id.clone()
            },
            cookies: vec![],
            local_storage: std::collections::BTreeMap::new(),
            external_profile: Some(params),
            fingerprint: None,
            user_data_dir: None,
            referrer_rules: vec![],
        }
    } else {
        return err(
            StatusCode::BAD_REQUEST,
            "Unrecognized profile JSON: expected container_url or parameters",
        );
    };
    profile.validate()?;
    // Reassign colliding ids on import so two profiles never share a vault key.
    let taken = state
        .profiles
        .lock()
        .await
        .iter()
        .any(|existing| existing.id == profile.id);
    if taken {
        profile.id = Uuid::new_v4().to_string();
    }
    state.add_profile(profile.clone()).await?;
    ok_msg(profile, "Profile imported")
}

#[post("/api/v1/cookie_import")]
async fn cookie_import(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<CookieImportRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    state.ensure_storage()?;
    let found = state
        .profiles
        .lock()
        .await
        .iter()
        .find(|profile| profile.id == payload.profile_id)
        .cloned();
    let Some(mut profile) = found else {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    };
    profile.cookies = payload.cookies.clone();
    state.update_profile(profile).await?;

    let session_id = {
        state
            .session_info
            .lock()
            .await
            .values()
            .find(|s| s.profile_id == payload.profile_id)
            .map(|s| s.session_id.clone())
    };
    if let Some(session_id) = session_id {
        let mut sessions = state.sessions.lock().await;
        if let Some(session) = sessions.get_mut(&session_id) {
            session.set_cookies(&payload.cookies).await.map_err(|e| {
                ApiErrorResponse::with_source(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "COOKIE_FAILED",
                    "",
                    e,
                )
            })?;
        }
    }

    ok_msg(
        json!({ "imported": payload.cookies.len() }),
        "Cookies successfully imported",
    )
}

#[post("/api/v1/cookie_export")]
async fn cookie_export(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<CookieExportRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await;
    let cookies = profiles
        .iter()
        .find(|p| p.id == payload.profile_id)
        .map(|p| p.cookies.clone())
        .unwrap_or_default();
    ok_msg(json!({ "cookies": cookies }), "Cookies exported")
}

fn bad_request_source(
    context: &str,
    source: impl std::error::Error + Send + Sync + 'static,
) -> ApiErrorResponse {
    ApiErrorResponse::with_source(StatusCode::BAD_REQUEST, "BAD_REQUEST", context, source)
}

fn internal_source(source: impl std::error::Error + Send + Sync + 'static) -> ApiErrorResponse {
    ApiErrorResponse::with_source(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "",
        source,
    )
}

fn bad_gateway_source(source: impl std::error::Error + Send + Sync + 'static) -> ApiErrorResponse {
    ApiErrorResponse::with_source(StatusCode::BAD_GATEWAY, "BAD_GATEWAY", "", source)
}

#[derive(Default, Deserialize)]
struct IpInfoResponse {
    #[serde(default)]
    ip: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    loc: Option<String>,
    #[serde(default)]
    timezone: String,
}

fn parse_coords(loc: Option<&str>) -> (f64, f64) {
    let Some(loc) = loc else {
        return (0.0, 0.0);
    };
    let Some((lat_raw, lon_raw)) = loc.split_once(',') else {
        tracing::warn!(loc = %loc, "unexpected loc format from ipinfo");
        return (0.0, 0.0);
    };
    let lat = match lat_raw.trim().parse::<f64>() {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(loc = %loc, error = %error, "invalid latitude from ipinfo");
            0.0
        }
    };
    let lon = match lon_raw.trim().parse::<f64>() {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(loc = %loc, error = %error, "invalid longitude from ipinfo");
            0.0
        }
    };
    (lat, lon)
}

#[post("/api/v1/proxy/validate")]
async fn proxy_validate(payload: web::Json<ProxyValidateRequest>) -> ApiResult {
    let payload = payload.into_inner();
    let proxy_url = if let (Some(username), Some(password)) = (payload.username, payload.password) {
        format!(
            "{}://{}:{}@{}:{}",
            payload.proxy_type, username, password, payload.host, payload.port
        )
    } else {
        format!("{}://{}:{}", payload.proxy_type, payload.host, payload.port)
    };

    let proxy = reqwest::Proxy::all(&proxy_url)
        .map_err(|error| bad_request_source("Invalid proxy", error))?;

    let client = reqwest::Client::builder()
        .proxy(proxy)
        .timeout(PROXY_VALIDATION_TIMEOUT)
        .build()
        .map_err(internal_source)?;

    let resp = client
        .get("https://ipinfo.io/json")
        .send()
        .await
        .map_err(bad_gateway_source)?;

    let data: IpInfoResponse = resp.json().await.map_err(bad_gateway_source)?;
    let (lat, lon) = parse_coords(data.loc.as_deref());

    info!(host = %payload.host, port = %payload.port, "validated proxy");
    ok_msg(
        ProxyValidateData {
            ip: data.ip,
            country_code: data.country,
            latitude: lat,
            longitude: lon,
            timezone: data.timezone,
        },
        "",
    )
}

#[get("/api/v1/tags")]
async fn tag_list(state: web::Data<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    ok(state.tags.lock().await.clone())
}

#[post("/api/v1/tags")]
async fn tag_create(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<CreateTagRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    let tag = Tag {
        id: Uuid::new_v4().to_string(),
        name: payload.name,
        color: payload.color.unwrap_or_else(|| "#396cd8".into()),
    };
    state.add_tag(tag.clone()).await?;
    ok_msg(tag, "Tag created")
}

#[post("/api/v1/tags/{id}")]
async fn tag_update(
    state: web::Data<Arc<AppState>>,
    path: web::Path<String>,
    payload: web::Json<Value>,
) -> ApiResult {
    let id = path.into_inner();
    state.ensure_storage()?;
    let found = state
        .tags
        .lock()
        .await
        .iter()
        .find(|tag| tag.id == id)
        .cloned();
    let Some(mut tag) = found else {
        return err(StatusCode::NOT_FOUND, "Tag not found");
    };
    let payload = payload.into_inner();
    if let Some(name) = payload.get("name").and_then(Value::as_str) {
        tag.name = name.to_owned();
    }
    if let Some(color) = payload.get("color").and_then(Value::as_str) {
        tag.color = color.to_owned();
    }
    state.update_tag(tag.clone()).await?;
    ok(tag)
}

#[delete("/api/v1/tags/{id}")]
async fn tag_delete(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    let id = path.into_inner();
    if !state.delete_tag(&id).await? {
        return err(StatusCode::NOT_FOUND, "Tag not found");
    }
    ok_msg(json!({ "deleted": true }), "Tag removed")
}

#[get("/api/v1/folders")]
async fn folder_list(state: web::Data<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    ok(state.folders.lock().await.clone())
}

#[post("/api/v1/folders")]
async fn folder_create(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<CreateFolderRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    let folder = Folder {
        id: Uuid::new_v4().to_string(),
        name: payload.name,
    };
    state.add_folder(folder.clone()).await?;
    ok_msg(folder, "Folder created")
}

#[post("/api/v1/folders/{id}")]
async fn folder_update(
    state: web::Data<Arc<AppState>>,
    path: web::Path<String>,
    payload: web::Json<Value>,
) -> ApiResult {
    let id = path.into_inner();
    state.ensure_storage()?;
    let found = state
        .folders
        .lock()
        .await
        .iter()
        .find(|folder| folder.id == id)
        .cloned();
    let Some(mut folder) = found else {
        return err(StatusCode::NOT_FOUND, "Folder not found");
    };
    if let Some(name) = payload.into_inner().get("name").and_then(Value::as_str) {
        folder.name = name.to_owned();
    }
    state.update_folder(folder.clone()).await?;
    ok(folder)
}

#[delete("/api/v1/folders/{id}")]
async fn folder_delete(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    let id = path.into_inner();
    if !state.delete_folder(&id).await? {
        return err(StatusCode::NOT_FOUND, "Folder not found");
    }
    ok_msg(json!({ "deleted": true }), "Folder removed")
}

#[get("/api/v1/screen_resolution")]
async fn screen_resolution() -> ApiResult {
    ok_msg(
        json!({ "resolutions": ["1920x1080", "1366x768", "1440x900", "1536x864", "1280x720"] }),
        "",
    )
}

async fn run_script_batch(
    state: Arc<AppState>,
    payload: RunScriptRequest,
    mut cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> (Vec<Value>, bool) {
    let mut results = Vec::new();
    let mut cancelled = false;
    for profile_id in &payload.profile_ids {
        if *cancel_rx.borrow() {
            cancelled = true;
            break;
        }
        let profile = {
            let profiles = state.profiles.lock().await;
            profiles
                .iter()
                .find(|profile| profile.id == *profile_id)
                .cloned()
        };
        let Some(profile) = profile else { continue };
        let launch_result = tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                cancelled = true;
                break;
            }
            launched = Session::launch(&profile, None) => launched,
        };
        let mut session = match launch_result {
            Ok(session) => session,
            Err(error) => {
                results.push(json!({ "profile_id": profile_id, "error": error.to_string() }));
                continue;
            }
        };
        let exec_result = tokio::select! {
            biased;
            _ = cancel_rx.changed() => {
                cancelled = true;
                None
            }
            output = session.execute_script(&payload.script) => Some(output),
        };
        if let Some(output) = exec_result {
            let result = match output {
                Ok(value) => value,
                Err(error) => error.to_string(),
            };
            results.push(json!({ "profile_id": profile_id, "result": result }));
        }
        if let Err(error) = session.quit().await {
            tracing::warn!(profile_id = %profile_id, error = %error, "failed to quit script runner session");
        }
        if cancelled {
            break;
        }
    }
    (results, cancelled)
}

#[post("/api/v1/script_runner/start")]
async fn script_runner_start(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<RunScriptRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    state.ensure_storage()?;

    let task_id = Uuid::new_v4().to_string();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let join_handle = tokio::spawn(run_script_batch(
        Arc::clone(state.get_ref()),
        payload,
        cancel_rx,
    ));
    state
        .register_script_task(task_id.clone(), cancel_tx, join_handle.abort_handle())
        .await;

    let outcome = join_handle.await;
    state.unregister_script_task(&task_id).await;

    match outcome {
        Ok((results, cancelled)) => ok_msg(
            json!({ "task_id": task_id, "cancelled": cancelled, "results": results }),
            if cancelled {
                "Script runner cancelled"
            } else {
                "Script runner completed"
            },
        ),
        Err(join_error) if join_error.is_cancelled() => ok_msg(
            json!({ "task_id": task_id, "cancelled": true, "results": [] }),
            "Script runner cancelled",
        ),
        Err(join_error) => Err(internal_source(join_error)),
    }
}

#[post("/api/v1/script_runner/stop")]
async fn script_runner_stop(
    state: web::Data<Arc<AppState>>,
    payload: Option<web::Json<StopScriptRequest>>,
) -> ApiResult {
    let task_id = payload
        .and_then(|body| body.into_inner().task_id)
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());
    let cancelled_count = state.stop_script_tasks(task_id.as_deref()).await;
    let stopped = cancelled_count > 0;
    let message = if stopped {
        "Script runner stopped"
    } else {
        "No active script runner tasks"
    };
    ok_msg(
        json!({ "stopped": stopped, "cancelled_count": cancelled_count }),
        message,
    )
}

#[get("/api/v1/browser_cores")]
async fn browser_core_list(state: web::Data<Arc<AppState>>) -> ApiResult {
    let mut cores = discover_system_cores_async().await;
    if let Some(cores_dir) = &state.browser_cores_dir {
        cores.extend(list_managed_cores(cores_dir).await?);
    }
    ok_msg(json!({ "cores": cores }), "")
}

#[post("/api/v1/load_browser_core")]
async fn load_browser_core(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<LoadBrowserCoreRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    let Some(cores_dir) = &state.browser_cores_dir else {
        return Err(ApiErrorResponse::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "CORES_UNAVAILABLE",
            "Managed browser cores directory is unavailable",
        ));
    };
    let system_cores = discover_system_cores_async().await;
    if let Some(path) = payload.path.as_deref() {
        let core = register_local_core(
            cores_dir,
            &system_cores,
            &payload.id,
            payload.kind.as_deref(),
            path,
        )
        .await?;
        return ok_msg(json!({ "core": core }), "Browser core registered");
    }
    if let Some(url) = payload.url.as_deref() {
        let core = download_core(
            cores_dir,
            &system_cores,
            &payload.id,
            payload.kind.as_deref(),
            url,
        )
        .await?;
        return ok_msg(json!({ "core": core }), "Browser core downloaded");
    }
    err(
        StatusCode::BAD_REQUEST,
        "Provide either a local binary `path` or a download `url`",
    )
}

#[delete("/api/v1/delete_browser_core")]
async fn delete_browser_core(
    state: web::Data<Arc<AppState>>,
    payload: Option<web::Json<DeleteBrowserCoreRequest>>,
    query: web::Query<HashMap<String, String>>,
) -> ApiResult {
    let raw_id = payload
        .map(|body| body.into_inner().id)
        .or_else(|| query.get("id").cloned())
        .ok_or_else(|| {
            ApiErrorResponse::new(
                StatusCode::BAD_REQUEST,
                "INVALID_CORE_ID",
                "Missing browser core id",
            )
        })?;
    let id = validate_core_id(&raw_id)?.to_owned();
    let system_cores = discover_system_cores_async().await;
    if system_cores.iter().any(|core| core.id == id) {
        return Err(BrowserCoreError::Forbidden(format!(
            "Cannot delete system-installed browser core {id:?}"
        ))
        .into());
    }
    let Some(cores_dir) = &state.browser_cores_dir else {
        return Err(ApiErrorResponse::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "CORES_UNAVAILABLE",
            "Managed browser cores directory is unavailable",
        ));
    };
    delete_managed_core(cores_dir, &system_cores, &id).await?;
    ok_msg(json!({ "deleted": true, "id": id }), "Browser core removed")
}

#[get("/api/v1/stop_all")]
async fn stop_all(state: web::Data<Arc<AppState>>) -> ApiResult {
    let ids: Vec<String> = state.sessions.lock().await.keys().cloned().collect();
    for id in ids {
        if let Err(error) = state.close_session(&id).await {
            tracing::warn!(session_id = %id, error = %error, "failed to quit session during stop_all");
        }
    }
    ok_msg(json!({ "stopped_all": true }), "All profiles stopped")
}

#[get("/api/v1/workspaces")]
async fn workspaces(state: web::Data<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    let list = state.workspaces.lock().await.clone();
    ok_msg(json!({ "workspaces": list }), "")
}

#[post("/api/v1/workspaces")]
async fn workspace_create(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<CreateWorkspaceRequest>,
) -> ApiResult {
    let name = payload.into_inner().name;
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Workspace name must not be empty");
    }
    let workspace = Workspace {
        id: Uuid::new_v4().to_string(),
        name: trimmed.to_owned(),
    };
    state.add_workspace(workspace.clone()).await?;
    ok_msg(workspace, "Workspace created")
}

#[post("/api/v1/user/signin")]
async fn user_signin(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<UserSigninRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let payload = payload.into_inner();
    let username = payload.username.trim();
    if username.is_empty() || payload.password.is_empty() {
        return Err(AuthError::InvalidInput("Username and password must not be empty").into());
    }
    let now = current_unix_secs()?;
    let mut auth = state.auth.lock().await.clone();
    let totp_enabled = if let Some(user) = &auth.user {
        if user.username != username
            || !verify_password(&payload.password, &user.salt_hex, &user.password_hash_hex)?
        {
            return Err(AuthError::InvalidCredentials.into());
        }
        let totp_enabled = auth.totp.as_ref().is_some_and(|totp| totp.enabled);
        if let Some(totp) = auth.totp.as_ref().filter(|totp| totp.enabled) {
            let code = payload
                .totp_code
                .as_deref()
                .ok_or(AuthError::TotpRequired)?;
            let secret = decode_base32(&totp.secret_base32)?;
            if !verify_totp_at(&secret, code, now) {
                return Err(AuthError::InvalidTotpCode.into());
            }
        }
        totp_enabled
    } else {
        let (salt_hex, password_hash_hex) = hash_password(&payload.password)?;
        auth.user = Some(StoredUser {
            username: username.to_owned(),
            salt_hex,
            password_hash_hex,
        });
        state.save_auth(auth.clone()).await?;
        auth.totp.as_ref().is_some_and(|totp| totp.enabled)
    };

    let token = state
        .session_signer
        .issue_token_at(username, now, SESSION_TTL_SECS)?;
    ok_msg(
        json!({
            "token": token,
            "expires_in": SESSION_TTL_SECS,
            "username": username,
            "totp_enabled": totp_enabled,
        }),
        "Signed in",
    )
}

#[post("/api/v1/user/refresh_token")]
async fn user_refresh_token(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<RefreshTokenRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let now = current_unix_secs()?;
    let claims = state
        .session_signer
        .verify_token_at(&payload.into_inner().token, now)?;
    let user_matches = state
        .auth
        .lock()
        .await
        .user
        .as_ref()
        .is_some_and(|user| user.username == claims.sub);
    if !user_matches {
        return Err(AuthError::InvalidToken.into());
    }
    let token = state
        .session_signer
        .issue_token_at(&claims.sub, now, SESSION_TTL_SECS)?;
    ok_msg(
        json!({
            "token": token,
            "expires_in": SESSION_TTL_SECS,
            "username": claims.sub,
        }),
        "Token refreshed",
    )
}

#[post("/api/v1/bookmarks/export")]
async fn bookmarks_export(
    state: web::Data<Arc<AppState>>,
    payload: Option<web::Json<BookmarkExportRequest>>,
) -> ApiResult {
    let profile_id = payload.and_then(|body| body.into_inner().profile_id);
    let bookmarks = state.export_bookmarks(profile_id.as_deref()).await?;
    ok_msg(json!({ "bookmarks": bookmarks }), "")
}

#[post("/api/v1/bookmarks/import")]
async fn bookmarks_import(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<BookmarkImportRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    let imported = state
        .import_bookmarks(payload.profile_id.as_deref(), payload.bookmarks)
        .await?;
    ok_msg(
        json!({ "imported": imported.len(), "bookmarks": imported }),
        "Bookmarks imported",
    )
}

#[post("/api/v1/2fa/setup")]
async fn twofa_setup(
    state: web::Data<Arc<AppState>>,
    payload: Option<web::Json<TwoFaSetupRequest>>,
) -> ApiResult {
    state.ensure_storage()?;
    let payload = payload.map(web::Json::into_inner).unwrap_or_default();
    let (_, secret_base32) = generate_totp_secret()?;
    let mut auth = state.auth.lock().await.clone();
    let account = payload
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| auth.user.as_ref().map(|u| u.username.clone()))
        .unwrap_or_else(|| "local-user".to_owned());
    let issuer = payload
        .issuer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("SeleniumBase Profile Manager");
    let otpauth_uri = build_otpauth_uri(issuer, &account, &secret_base32);
    auth.totp = Some(StoredTotp {
        secret_base32: secret_base32.clone(),
        enabled: false,
    });
    state.save_auth(auth).await?;
    ok_msg(
        json!({ "secret": secret_base32, "otpauth_uri": otpauth_uri }),
        "Two-factor setup initialized",
    )
}

#[post("/api/v1/2fa/enable")]
async fn twofa_enable(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<TwoFaEnableRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let code = payload.into_inner().code;
    let mut auth = state.auth.lock().await.clone();
    let Some(totp) = auth.totp.as_mut() else {
        return Err(AuthError::TotpNotSetup.into());
    };
    let secret = decode_base32(&totp.secret_base32)?;
    let now = current_unix_secs()?;
    if !verify_totp_at(&secret, &code, now) {
        return Err(AuthError::InvalidTotpCode.into());
    }
    totp.enabled = true;
    state.save_auth(auth).await?;
    ok_msg(
        json!({ "enabled": true }),
        "Two-factor authentication enabled",
    )
}

impl From<MultiLoginError> for ApiErrorResponse {
    fn from(error: MultiLoginError) -> Self {
        match error {
            MultiLoginError::InvalidInput { message, source } => Self {
                inner: Box::new(ApiErrorInner {
                    status: StatusCode::BAD_REQUEST,
                    body: ApiResponse::err(ApiStatus::err("BAD_REQUEST", message)),
                    source,
                }),
            },
            MultiLoginError::BrowserLaunch(source) => Self::with_source(
                StatusCode::INTERNAL_SERVER_ERROR,
                "LAUNCH_FAILED",
                "",
                source,
            ),
        }
    }
}

#[post("/api/v1/multi_login/run")]
async fn multi_login_run(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<MultiLoginRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await.clone();
    let validated = validate_request(payload.into_inner(), &profiles)?;
    let report = run_multi_login(&validated).await?;
    ok_msg(report, "Multi-login run complete")
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
