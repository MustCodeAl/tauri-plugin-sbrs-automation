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

use crate::models::*;
use crate::session::{LaunchError, Session};
use crate::store::{AppState, PersistError, make_session_id};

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
        .service(user_signin)
        .service(user_refresh_token)
        .service(bookmarks_export)
        .service(bookmarks_import)
        .service(twofa_setup)
        .service(twofa_enable);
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
    // Take the session out before closing it, so closing a slow browser does
    // not hold up every other session.
    let session = state.sessions.lock().await.remove(&session_id);
    state.session_info.lock().await.remove(&session_id);
    let mut session = session.ok_or_else(|| {
        ApiErrorResponse::new(StatusCode::NOT_FOUND, "NOT_FOUND", "Session not found")
    })?;
    session.quit().await.map_err(|error| {
        ApiErrorResponse::with_source(StatusCode::INTERNAL_SERVER_ERROR, "QUIT_FAILED", "", error)
    })?;
    info!(session_id = %session_id, "stopped profile via api");
    ok_msg(json!({ "stopped": true }), "Profile stopped")
}

#[post("/api/v1/profiles/{id}/clone")]
async fn profile_clone(state: web::Data<Arc<AppState>>, path: web::Path<String>) -> ApiResult {
    let id = path.into_inner();
    state.ensure_storage()?;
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
    clone.name = format!("{} (clone)", clone.name);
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

#[post("/api/v1/script_runner/start")]
async fn script_runner_start(
    state: web::Data<Arc<AppState>>,
    payload: web::Json<RunScriptRequest>,
) -> ApiResult {
    let payload = payload.into_inner();
    state.ensure_storage()?;
    let mut results = Vec::new();
    for profile_id in &payload.profile_ids {
        let profile = {
            let profiles = state.profiles.lock().await;
            profiles
                .iter()
                .find(|profile| profile.id == *profile_id)
                .cloned()
        };
        let Some(profile) = profile else { continue };
        let mut session = match Session::launch(&profile, None).await {
            Ok(session) => session,
            Err(error) => {
                results.push(json!({ "profile_id": profile_id, "error": error.to_string() }));
                continue;
            }
        };
        let result = match session.execute_script(&payload.script).await {
            Ok(output) => output,
            Err(error) => error.to_string(),
        };
        results.push(json!({ "profile_id": profile_id, "result": result }));
        if let Err(error) = session.quit().await {
            tracing::warn!(profile_id = %profile_id, error = %error, "failed to quit script runner session");
        }
    }
    ok_msg(json!({ "results": results }), "Script runner started")
}

#[post("/api/v1/script_runner/stop")]
async fn script_runner_stop() -> ApiResult {
    ok_msg(json!({ "stopped": true }), "Script runner stopped")
}

#[get("/api/v1/browser_cores")]
async fn browser_core_list() -> ApiResult {
    ok_msg(
        json!({ "cores": ["chrome-120", "chrome-121", "chrome-122"] }),
        "",
    )
}

#[post("/api/v1/load_browser_core")]
async fn load_browser_core() -> ApiResult {
    ok_msg(json!({ "message": "Download started" }), "")
}

#[delete("/api/v1/delete_browser_core")]
async fn delete_browser_core() -> ApiResult {
    ok_msg(json!({ "message": "" }), "")
}

#[get("/api/v1/stop_all")]
async fn stop_all(state: web::Data<Arc<AppState>>) -> ApiResult {
    let ids: Vec<String> = state.sessions.lock().await.keys().cloned().collect();
    for id in ids {
        // Close each session without holding the lock, so one slow browser
        // does not block the rest.
        let session = state.sessions.lock().await.remove(&id);
        if let Some(mut session) = session
            && let Err(error) = session.quit().await
        {
            tracing::warn!(session_id = %id, error = %error, "failed to quit session during stop_all");
        }
        state.session_info.lock().await.remove(&id);
    }
    ok_msg(json!({ "stopped_all": true }), "All profiles stopped")
}

#[get("/api/v1/workspaces")]
async fn workspaces() -> ApiResult {
    ok_msg(
        json!({ "workspaces": [{ "id": "default", "name": "Default Workspace" }] }),
        "",
    )
}

#[post("/api/v1/user/signin")]
async fn user_signin() -> ApiResult {
    ok_msg(json!({ "token": "dummy-token", "expires_in": 1800 }), "")
}

#[post("/api/v1/user/refresh_token")]
async fn user_refresh_token() -> ApiResult {
    ok_msg(json!({ "token": "dummy-token", "expires_in": 1800 }), "")
}

#[post("/api/v1/bookmarks/export")]
async fn bookmarks_export() -> ApiResult {
    ok_msg(json!({ "bookmarks": [] }), "")
}

#[post("/api/v1/bookmarks/import")]
async fn bookmarks_import() -> ApiResult {
    ok_msg(json!({ "imported": 0 }), "")
}

#[post("/api/v1/2fa/setup")]
async fn twofa_setup() -> ApiResult {
    ok_msg(json!({ "secret": "DUMMYSECRET", "qr": "" }), "")
}

#[post("/api/v1/2fa/enable")]
async fn twofa_enable() -> ApiResult {
    ok_msg(json!({ "enabled": true }), "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{App, http::StatusCode, test};

    fn test_state() -> web::Data<Arc<AppState>> {
        web::Data::new(Arc::new(AppState::new()))
    }

    #[actix_web::test]
    async fn tokens_match_rejects_wrong_and_short_tokens() {
        assert!(tokens_match("abc123", "abc123"));
        assert!(!tokens_match("abc124", "abc123"));
        assert!(!tokens_match("abc", "abc123"));
        assert!(!tokens_match("", "abc123"));
        assert!(!tokens_match("abc1234", "abc123"));
    }

    #[actix_web::test]
    async fn api_tokens_are_unique_per_run() {
        let first_token = AppState::new().api_token;
        let second_token = AppState::new().api_token;
        assert_ne!(
            first_token, second_token,
            "each run must mint its own token"
        );
        assert_eq!(first_token.len(), 64, "expected a 256-bit token as hex");
        assert!(first_token.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[actix_web::test]
    async fn cors_allows_only_the_app_window_origins() {
        // A page on an ordinary site must not be in the allow-list, or it
        // could read profile cookies straight out of the API.
        assert!(!ALLOWED_ORIGINS.contains(&"https://evil.example"));
        assert!(!ALLOWED_ORIGINS.contains(&"http://127.0.0.1:45001"));
        assert!(ALLOWED_ORIGINS.contains(&"tauri://localhost"));
    }

    /// Initializes the exact app `start_server` serves, CORS included.
    macro_rules! guarded_app {
        ($state:expr) => {
            test::init_service(api_app!($state)).await
        };
    }

    #[actix_web::test]
    async fn request_without_a_token_is_rejected() {
        let state = test_state();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[actix_web::test]
    async fn request_with_a_wrong_token_is_rejected() {
        let state = test_state();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .insert_header((header::AUTHORIZATION, "Bearer not-the-token"))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[actix_web::test]
    async fn request_with_the_right_token_is_allowed() {
        let state = test_state();
        let token = state.api_token.clone();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[actix_web::test]
    async fn rebound_host_header_is_rejected_even_with_a_valid_token() {
        let state = test_state();
        let token = state.api_token.clone();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "attacker.example"))
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    #[actix_web::test]
    async fn preflight_from_the_app_window_is_answered_without_a_token() {
        // The browser sends this before every authenticated call and omits the
        // Authorization header, so the token check must not see it.
        let state = test_state();
        let app = guarded_app!(state);
        let req = test::TestRequest::default()
            .method(actix_web::http::Method::OPTIONS)
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .insert_header((header::ORIGIN, "tauri://localhost"))
            .insert_header((header::ACCESS_CONTROL_REQUEST_METHOD, "GET"))
            .insert_header((header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization"))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert!(
            res.status().is_success(),
            "preflight was refused with {}",
            res.status()
        );
        assert_eq!(
            res.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("tauri://localhost")
        );
    }

    #[actix_web::test]
    async fn preflight_from_another_origin_is_refused() {
        let state = test_state();
        let app = guarded_app!(state);
        let req = test::TestRequest::default()
            .method(actix_web::http::Method::OPTIONS)
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .insert_header((header::ORIGIN, "https://evil.example"))
            .insert_header((header::ACCESS_CONTROL_REQUEST_METHOD, "GET"))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert!(
            !res.status().is_success(),
            "a foreign origin's preflight was accepted"
        );
        assert!(
            res.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    #[actix_web::test]
    async fn authenticated_response_to_the_app_window_carries_cors_headers() {
        let state = test_state();
        let token = state.api_token.clone();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .insert_header((header::ORIGIN, "tauri://localhost"))
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("tauri://localhost")
        );
    }

    #[actix_web::test]
    async fn foreign_origin_is_blocked_even_with_the_right_token() {
        // Defence in depth so even a leaked bearer token cannot let a foreign origin read responses.
        let state = test_state();
        let token = state.api_token.clone();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .insert_header((header::ORIGIN, "https://evil.example"))
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert!(
            !res.status().is_success(),
            "a foreign origin was served profile data"
        );
    }

    #[actix_web::test]
    async fn session_start_needs_a_token_too() {
        // This endpoint drives a logged-in browser to a caller-supplied URL,
        // and it is a plain GET, so an unauthenticated one would be reachable
        // from a page with nothing more than an image tag.
        let state = test_state();
        let app = guarded_app!(state);
        let req = test::TestRequest::get()
            .uri("/api/v1/profiles/any-id/start?url=https://evil.example")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[actix_web::test]
    async fn version_endpoint() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;
        let req = test::TestRequest::get().uri("/api/v1/version").to_request();
        let res = test::call_service(&app, req).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value = test::read_body_json(res).await;
        assert_eq!(body["status"]["error_code"].as_str(), Some(""));
    }

    #[actix_web::test]
    async fn profile_crud() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;

        let create = test::TestRequest::post()
            .uri("/api/v1/profiles")
            .insert_header(("content-type", "application/json"))
            .set_payload(
                r#"{"name":"Test","container_url":"http://localhost:4444","tags":["tag1"]}"#,
            )
            .to_request();
        let create_res = test::call_service(&app, create).await;
        assert_eq!(create_res.status(), StatusCode::OK);
        let body: Value = test::read_body_json(create_res).await;
        let id = body["data"]["id"].as_str().unwrap().to_string();

        let list = test::TestRequest::get()
            .uri("/api/v1/profiles")
            .to_request();
        let list_res = test::call_service(&app, list).await;
        let list_body: Value = test::read_body_json(list_res).await;
        assert_eq!(list_body["data"].as_array().unwrap().len(), 1);

        let get = test::TestRequest::get()
            .uri(&format!("/api/v1/profiles/{id}"))
            .to_request();
        assert_eq!(test::call_service(&app, get).await.status(), StatusCode::OK);

        let update = test::TestRequest::post()
            .uri(&format!("/api/v1/profiles/{id}"))
            .insert_header(("content-type", "application/json"))
            .set_payload(r#"{"name":"Updated"}"#)
            .to_request();
        assert_eq!(
            test::call_service(&app, update).await.status(),
            StatusCode::OK
        );

        let delete = test::TestRequest::delete()
            .uri(&format!("/api/v1/profiles/{id}"))
            .to_request();
        assert_eq!(
            test::call_service(&app, delete).await.status(),
            StatusCode::OK
        );
    }

    #[actix_web::test]
    async fn tags_and_folders() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;

        let tag = test::TestRequest::post()
            .uri("/api/v1/tags")
            .insert_header(("content-type", "application/json"))
            .set_payload(r##"{"name":"Work","color":"#ff0000"}"##)
            .to_request();
        assert_eq!(test::call_service(&app, tag).await.status(), StatusCode::OK);

        let folder = test::TestRequest::post()
            .uri("/api/v1/folders")
            .insert_header(("content-type", "application/json"))
            .set_payload(r#"{"name":"Clients"}"#)
            .to_request();
        assert_eq!(
            test::call_service(&app, folder).await.status(),
            StatusCode::OK
        );

        let list = test::TestRequest::get().uri("/api/v1/tags").to_request();
        let list_res = test::call_service(&app, list).await;
        let body: Value = test::read_body_json(list_res).await;
        assert!(!body["data"].as_array().unwrap().is_empty());
    }

    const FAKE_PASSPHRASE: &str = "fake-passphrase-for-tests";
    const FAKE_COOKIE: &str = "fake-cookie-value-123";

    /// State backed by a real vault in `dir`.
    async fn vault_state(dir: &std::path::Path) -> web::Data<Arc<AppState>> {
        let keychain = crate::passphrase::memory::MemorySecretStore::empty();
        let opened = crate::storage::open_storage(dir, Some(FAKE_PASSPHRASE), &keychain).await;
        assert!(
            matches!(opened.state, crate::storage::StorageState::Ready { .. }),
            "the vault did not open: {:?}",
            opened.state
        );
        web::Data::new(Arc::new(AppState::from_opened(opened)))
    }

    fn json_post(uri: &str, payload: &str) -> test::TestRequest {
        test::TestRequest::post()
            .uri(uri)
            .insert_header(("content-type", "application/json"))
            .set_payload(payload.to_owned())
    }

    #[actix_web::test]
    async fn changes_made_through_the_api_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let state = vault_state(dir.path()).await;
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;

        let created = test::call_service(
            &app,
            json_post(
                "/api/v1/profiles",
                r#"{"name":"Persisted","container_url":"http://localhost:4444"}"#,
            )
            .to_request(),
        )
        .await;
        assert_eq!(created.status(), StatusCode::OK);
        let body: Value = test::read_body_json(created).await;
        let id = body["data"]["id"].as_str().unwrap().to_owned();

        let cookies = format!(
            r#"{{"profile_id":"{id}","cookies":[{{"name":"session","value":"{FAKE_COOKIE}","domain":".example.com","path":"/"}}]}}"#
        );
        let imported = test::call_service(
            &app,
            json_post("/api/v1/cookie_import", &cookies).to_request(),
        )
        .await;
        assert_eq!(imported.status(), StatusCode::OK);

        let renamed = test::call_service(
            &app,
            json_post(&format!("/api/v1/profiles/{id}"), r#"{"name":"Renamed"}"#).to_request(),
        )
        .await;
        assert_eq!(renamed.status(), StatusCode::OK);
        let cloned = test::call_service(
            &app,
            json_post(&format!("/api/v1/profiles/{id}/clone"), "{}").to_request(),
        )
        .await;
        assert_eq!(cloned.status(), StatusCode::OK);
        let tag = test::call_service(
            &app,
            json_post("/api/v1/tags", r#"{"name":"Work"}"#).to_request(),
        )
        .await;
        assert_eq!(tag.status(), StatusCode::OK);
        let folder = test::call_service(
            &app,
            json_post("/api/v1/folders", r#"{"name":"Clients"}"#).to_request(),
        )
        .await;
        assert_eq!(folder.status(), StatusCode::OK);
        let deleted = test::call_service(
            &app,
            test::TestRequest::delete()
                .uri("/api/v1/profiles/profile-a")
                .to_request(),
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::OK);

        drop(app);
        drop(state);
        let restarted = vault_state(dir.path()).await;

        let profiles = restarted.profiles.lock().await;
        let names: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Renamed"), "{names:?}");
        assert!(names.contains(&"Renamed (clone)"), "{names:?}");
        assert!(names.contains(&"Container B (London)"), "{names:?}");
        assert!(
            !names.contains(&"Container A (NYC)"),
            "a deleted profile came back: {names:?}"
        );
        let renamed = profiles.iter().find(|p| p.name == "Renamed").unwrap();
        assert_eq!(renamed.cookies.len(), 1);
        assert_eq!(renamed.cookies[0].value, FAKE_COOKIE);
        assert!(restarted.tags.lock().await.iter().any(|t| t.name == "Work"));
        assert!(
            restarted
                .folders
                .lock()
                .await
                .iter()
                .any(|f| f.name == "Clients")
        );
    }

    #[actix_web::test]
    async fn a_locked_vault_answers_503_instead_of_an_empty_list() {
        let message = "the profile vault could not be opened: test";
        let state = web::Data::new(Arc::new(AppState::from_opened(crate::storage::Opened {
            state: crate::storage::StorageState::Unavailable {
                message: message.to_owned(),
            },
            data: crate::storage::LoadedData::default(),
        })));
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;

        let requests = [
            test::TestRequest::get()
                .uri("/api/v1/profiles")
                .to_request(),
            test::TestRequest::get().uri("/api/v1/tags").to_request(),
            test::TestRequest::get().uri("/api/v1/folders").to_request(),
            json_post(
                "/api/v1/profiles",
                r#"{"name":"Nope","container_url":"http://localhost:4444"}"#,
            )
            .to_request(),
            json_post("/api/v1/tags", r#"{"name":"Nope"}"#).to_request(),
        ];
        for request in requests {
            let response = test::call_service(&app, request).await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            let body: Value = test::read_body_json(response).await;
            assert_eq!(body["status"]["error_code"], "STORAGE_UNAVAILABLE");
            assert_eq!(body["status"]["message"], message);
        }
        assert!(state.profiles.lock().await.is_empty());
        assert!(state.tags.lock().await.is_empty());
    }

    #[actix_web::test]
    async fn a_profile_the_vault_refuses_is_not_kept_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let state = vault_state(dir.path()).await;
        let before = state.profiles.lock().await.len();
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;
        // The vault caps ids at 256 bytes, so this write fails.
        let payload = format!(
            r#"{{"id":"{}","name":"Too long","container_url":"http://localhost:4444"}}"#,
            "x".repeat(300)
        );

        let response = test::call_service(
            &app,
            json_post("/api/v1/profiles/import", &payload).to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body: Value = test::read_body_json(response).await;
        assert_eq!(body["status"]["error_code"], "STORAGE_FAILED");
        assert_eq!(
            state.profiles.lock().await.len(),
            before,
            "memory must not hold a profile the vault does not"
        );
    }

    #[actix_web::test]
    async fn importing_a_profile_is_routed_to_import_not_to_an_update() {
        let state = test_state();
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;
        let payload =
            r#"{"id":"imported-1","name":"Imported","container_url":"http://localhost:4444"}"#;

        let response = test::call_service(
            &app,
            json_post("/api/v1/profiles/import", payload).to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            state
                .profiles
                .lock()
                .await
                .iter()
                .any(|p| p.id == "imported-1")
        );
    }

    #[actix_web::test]
    async fn importing_the_same_profile_twice_keeps_two_profiles_with_different_ids() {
        let state = test_state();
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;
        let payload = r#"{"id":"same","name":"Imported","container_url":"http://localhost:4444"}"#;

        for _ in 0..2 {
            let response = test::call_service(
                &app,
                json_post("/api/v1/profiles/import", payload).to_request(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }

        let profiles = state.profiles.lock().await;
        assert_eq!(profiles.len(), 2);
        assert_ne!(profiles[0].id, profiles[1].id);
    }

    #[actix_web::test]
    async fn a_pure_cdp_profile_is_created_without_a_webdriver_url() {
        let state = test_state();
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;

        let response = test::call_service(
            &app,
            json_post(
                "/api/v1/profiles",
                r#"{"name":"Direct","engine":"PureCdp","headless":true}"#,
            )
            .to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = test::read_body_json(response).await;
        assert_eq!(body["data"]["engine"], "PureCdp");
        assert_eq!(body["data"]["container_url"], "");
    }

    #[actix_web::test]
    async fn a_webdriver_profile_without_a_url_is_a_bad_request() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;

        let response = test::call_service(
            &app,
            json_post("/api/v1/profiles", r#"{"name":"Needs a server"}"#).to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[actix_web::test]
    async fn the_engine_can_be_changed_but_not_to_something_unknown() {
        let state = test_state();
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;
        let created = test::call_service(
            &app,
            json_post(
                "/api/v1/profiles",
                r#"{"name":"Switch","container_url":"http://localhost:4444"}"#,
            )
            .to_request(),
        )
        .await;
        let body: Value = test::read_body_json(created).await;
        let id = body["data"]["id"].as_str().unwrap().to_owned();
        let uri = format!("/api/v1/profiles/{id}");

        let switched = test::call_service(
            &app,
            json_post(&uri, r#"{"engine":"pure_cdp"}"#).to_request(),
        )
        .await;
        assert_eq!(switched.status(), StatusCode::OK);
        let body: Value = test::read_body_json(switched).await;
        assert_eq!(body["data"]["engine"], "PureCdp");

        let unknown =
            test::call_service(&app, json_post(&uri, r#"{"engine":"Telnet"}"#).to_request()).await;
        assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
        assert_eq!(state.profiles.lock().await[0].engine, Engine::PureCdp);
    }

    #[actix_web::test]
    async fn a_webdriver_profile_cannot_have_its_url_removed() {
        let state = test_state();
        let app = test::init_service(App::new().app_data(state.clone()).configure(configure)).await;
        let created = test::call_service(
            &app,
            json_post(
                "/api/v1/profiles",
                r#"{"name":"Keep","container_url":"http://localhost:4444"}"#,
            )
            .to_request(),
        )
        .await;
        let body: Value = test::read_body_json(created).await;
        let id = body["data"]["id"].as_str().unwrap().to_owned();

        let response = test::call_service(
            &app,
            json_post(&format!("/api/v1/profiles/{id}"), r#"{"container_url":""}"#).to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            state.profiles.lock().await[0].container_url,
            "http://localhost:4444"
        );
    }

    #[actix_web::test]
    async fn starting_an_unknown_profile_is_a_404() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;

        let response = test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/v1/profiles/nope/start")
                .to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[actix_web::test]
    async fn stopping_a_profile_with_no_session_is_a_404() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;

        let response = test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/v1/profiles/nope/stop")
                .to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[actix_web::test]
    async fn a_launch_failure_reports_the_step_that_failed() {
        let failure = launch_failed(LaunchError::new(
            crate::session::Stage::Cookies,
            "no cookies today",
        ));

        assert_eq!(failure.inner.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(failure.inner.body.status.error_code, "COOKIE_FAILED");
        assert_eq!(failure.inner.body.status.message, "no cookies today");
    }

    #[actix_web::test]
    async fn the_webdriver_port_comes_from_the_url_or_defaults_to_4444() {
        assert_eq!(webdriver_port("http://localhost:4445"), 4445);
        assert_eq!(webdriver_port("http://localhost"), 4444);
        assert_eq!(webdriver_port(""), 4444);
    }

    /// A state holding one WebDriver profile, and that profile's id.
    async fn state_with_a_profile() -> (web::Data<Arc<AppState>>, String) {
        let state = test_state();
        let new: NewProfile = serde_json::from_value(json!({
            "name": "Subject",
            "container_url": "http://localhost:4444",
        }))
        .unwrap();
        let profile = Profile::from_new("subject".to_owned(), new).unwrap();
        state.add_profile(profile).await.unwrap();
        (state, "subject".to_owned())
    }

    #[actix_web::test]
    async fn randomizing_sets_a_reproducible_identity_that_the_profile_keeps() {
        let (state, id) = state_with_a_profile().await;
        let app = test::init_service(App::new().app_data(state).configure(configure)).await;

        let response = test::call_service(
            &app,
            json_post(
                &format!("/api/v1/profiles/{id}/randomize"),
                r#"{"os":"Macos","seed":7}"#,
            )
            .to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = test::read_body_json(response).await;
        assert_eq!(body["data"]["seed"], 7);
        assert_eq!(body["data"]["os"], "Macos");
        let user_agent = body["data"]["profile"]["fingerprint"]["user_agent"]
            .as_str()
            .expect("the profile has a user agent now");
        assert!(user_agent.contains("Macintosh"), "{user_agent}");

        let fetched = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/profiles/{id}"))
                .to_request(),
        )
        .await;
        let fetched: Value = test::read_body_json(fetched).await;
        assert_eq!(
            fetched["data"]["fingerprint"],
            body["data"]["profile"]["fingerprint"]
        );
    }

    #[actix_web::test]
    async fn randomizing_with_no_body_picks_the_os_and_seed_itself() {
        let (state, id) = state_with_a_profile().await;
        let app = test::init_service(App::new().app_data(state).configure(configure)).await;

        let response = test::call_service(
            &app,
            test::TestRequest::post()
                .uri(&format!("/api/v1/profiles/{id}/randomize"))
                .to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = test::read_body_json(response).await;
        assert!(body["data"]["seed"].as_u64().unwrap() < 1 << 53);
        assert!(body["data"]["os"].is_string());
    }

    #[actix_web::test]
    async fn a_randomized_fingerprint_can_be_sent_back_whole() {
        // The window edits a profile by posting its fingerprint back, so the
        // generated identity has to survive that round trip unchanged.
        let (state, id) = state_with_a_profile().await;
        let app = test::init_service(App::new().app_data(state).configure(configure)).await;
        let randomized = test::call_service(
            &app,
            json_post(
                &format!("/api/v1/profiles/{id}/randomize"),
                r#"{"os":"Linux","seed":3}"#,
            )
            .to_request(),
        )
        .await;
        let randomized: Value = test::read_body_json(randomized).await;
        let fingerprint = randomized["data"]["profile"]["fingerprint"].clone();

        let saved = test::call_service(
            &app,
            json_post(
                &format!("/api/v1/profiles/{id}"),
                &json!({ "fingerprint": fingerprint }).to_string(),
            )
            .to_request(),
        )
        .await;

        assert_eq!(saved.status(), StatusCode::OK);
        let saved: Value = test::read_body_json(saved).await;
        assert_eq!(saved["data"]["fingerprint"], fingerprint);
    }

    #[actix_web::test]
    async fn a_bad_randomize_request_is_a_400_and_an_unknown_profile_a_404() {
        let (state, id) = state_with_a_profile().await;
        let app = test::init_service(App::new().app_data(state).configure(configure)).await;
        let uri = format!("/api/v1/profiles/{id}/randomize");

        for bad in [r#"{"os":"Plan9"}"#, r#"{"seed":-1}"#, "not json"] {
            let response = test::call_service(&app, json_post(&uri, bad).to_request()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        let missing = test::call_service(
            &app,
            json_post("/api/v1/profiles/ghost/randomize", "{}").to_request(),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[actix_web::test]
    async fn randomizing_needs_the_api_token_like_everything_else() {
        let state = test_state();
        let app = guarded_app!(state);
        let req = json_post("/api/v1/profiles/any/randomize", "{}")
            .insert_header((header::HOST, "127.0.0.1:45001"))
            .to_request();

        let res = test::call_service(&app, req).await;

        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[actix_web::test]
    async fn an_empty_profile_name_is_a_bad_request() {
        let app = test::init_service(App::new().app_data(test_state()).configure(configure)).await;

        let response = test::call_service(
            &app,
            json_post(
                "/api/v1/profiles",
                r#"{"name":"  ","container_url":"http://localhost:4444"}"#,
            )
            .to_request(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
