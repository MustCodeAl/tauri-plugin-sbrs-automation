mod management;
mod network;
mod profiles;
mod sessions;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::info;

use crate::auth::AuthError;
use crate::browser_cores::BrowserCoreError;
use crate::models::{ApiResponse, ApiStatus, ProfileValidationError};
use crate::multi_login::MultiLoginError;
use crate::store::{AppState, BookmarkError, PersistError};

#[cfg(test)]
use sessions::{launch_failed, webdriver_port};

#[derive(Debug)]
struct ApiErrorInner {
    status: StatusCode,
    body: ApiResponse<Value>,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

#[derive(Debug)]
pub(crate) struct ApiErrorResponse {
    inner: Box<ApiErrorInner>,
}

impl ApiErrorResponse {
    pub(super) fn new(status: StatusCode, error_code: &str, message: impl Into<String>) -> Self {
        Self {
            inner: Box::new(ApiErrorInner {
                status,
                body: ApiResponse::err(ApiStatus::err(error_code, message)),
                source: None,
            }),
        }
    }

    pub(super) fn with_source(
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

impl IntoResponse for ApiErrorResponse {
    fn into_response(self) -> Response {
        (self.inner.status, Json(self.inner.body)).into_response()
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

pub(crate) type ApiResult = Result<Response, ApiErrorResponse>;

const CORS_PREFLIGHT_MAX_AGE_SECS: u64 = 600;

pub(super) fn err(status_code: StatusCode, msg: impl Into<String>) -> ApiResult {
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

pub(super) fn ok<T: Serialize>(data: T) -> ApiResult {
    Ok((StatusCode::OK, Json(ApiResponse::ok(data))).into_response())
}

pub(super) fn ok_msg<T: Serialize>(data: T, msg: impl Into<String>) -> ApiResult {
    Ok((StatusCode::OK, Json(ApiResponse::ok_msg(data, msg))).into_response())
}

pub(super) fn bad_request_source(
    context: &str,
    source: impl std::error::Error + Send + Sync + 'static,
) -> ApiErrorResponse {
    ApiErrorResponse::with_source(StatusCode::BAD_REQUEST, "BAD_REQUEST", context, source)
}

pub(super) fn internal_source(
    source: impl std::error::Error + Send + Sync + 'static,
) -> ApiErrorResponse {
    ApiErrorResponse::with_source(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "",
        source,
    )
}

pub(super) fn bad_gateway_source(
    source: impl std::error::Error + Send + Sync + 'static,
) -> ApiErrorResponse {
    ApiErrorResponse::with_source(StatusCode::BAD_GATEWAY, "BAD_GATEWAY", "", source)
}

pub(super) fn parse_optional_json<T: DeserializeOwned>(
    body: &Bytes,
    context: &str,
) -> Result<Option<T>, ApiErrorResponse> {
    if body.iter().all(u8::is_ascii_whitespace) {
        Ok(None)
    } else {
        serde_json::from_slice(body)
            .map(Some)
            .map_err(|error| bad_request_source(context, error))
    }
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
/// `tower_http::cors::CorsLayer` omits CORS headers for unknown origins without
/// blocking the request itself, so `enforce_loopback_and_origin` sits outside
/// this layer to refuse disallowed `Origin` headers outright. Requests with no
/// `Origin` header, such as `curl` or other local tools, pass through untouched.
fn cors_policy() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(
            ALLOWED_ORIGINS.map(HeaderValue::from_static),
        ))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
        .max_age(Duration::from_secs(CORS_PREFLIGHT_MAX_AGE_SECS))
}

/// Returns `true` when the request's Host header names a loopback address.
fn host_is_loopback(req: &Request) -> bool {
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
    let name = if host.starts_with('[') {
        host.find(']').map_or(host, |end| &host[..=end])
    } else {
        host.rsplit_once(':').map_or(host, |(name, _port)| name)
    };
    ALLOWED_HOST_NAMES.contains(&name)
}

/// Returns `true` when the request has no `Origin` header or an allowed one.
fn origin_is_allowed(req: &Request) -> bool {
    let Some(origin) = req.headers().get(header::ORIGIN) else {
        return true;
    };
    origin
        .to_str()
        .ok()
        .is_some_and(|value| ALLOWED_ORIGINS.contains(&value))
}

/// Reads the bearer token from the `Authorization` header.
fn bearer_token(req: &Request) -> Option<&str> {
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
    let diff = provided
        .bytes()
        .zip(expected.bytes())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    std::hint::black_box(diff) == 0
}

/// Builds a refusal in the same envelope the handlers use.
fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    let body = ApiResponse::<()>::err(ApiStatus {
        error_code: code.to_owned(),
        http_code: status.as_u16(),
        message: message.to_owned(),
    });
    (status, Json(body)).into_response()
}

/// Blocks DNS-rebound Host headers and foreign browser origins before CORS or routing.
async fn enforce_loopback_and_origin(req: Request, next: Next) -> Response {
    if !host_is_loopback(&req) {
        return refuse(
            StatusCode::FORBIDDEN,
            "FORBIDDEN_HOST",
            "Request host is not a loopback address",
        );
    }
    if !origin_is_allowed(&req) {
        return refuse(
            StatusCode::FORBIDDEN,
            "FORBIDDEN_ORIGIN",
            "Request origin is not allowed",
        );
    }
    next.run(req).await
}

/// Rejects any request that does not carry this run's API token.
///
/// Without this, every endpoint is reachable by any page the user happens to
/// visit: `GET /api/v1/profiles` alone would hand over saved cookies and proxy
/// credentials, and `GET /api/v1/profiles/{id}/start` would drive a logged-in
/// browser session to a URL of the caller's choosing.
async fn require_api_token(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    match bearer_token(&req) {
        Some(token) if tokens_match(token, &state.api_token) => next.run(req).await,
        _ => refuse(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Missing or invalid API token",
        ),
    }
}

fn api_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v1/version", get(sessions::version))
        .route("/api/v1/status", get(sessions::status_all))
        .route("/api/v1/profile_status", get(sessions::profile_status))
        .route(
            "/api/v1/profiles",
            get(profiles::profile_search).post(profiles::profile_create),
        )
        // `import` must come before `{id}`, or `POST /profiles/import` is taken
        // for an update of a profile whose id is "import".
        .route("/api/v1/profiles/import", post(profiles::profile_import))
        .route(
            "/api/v1/profiles/{id}",
            get(profiles::profile_get)
                .post(profiles::profile_update)
                .delete(profiles::profile_delete),
        )
        .route("/api/v1/profiles/{id}/start", get(sessions::profile_start))
        .route("/api/v1/profiles/{id}/stop", get(sessions::profile_stop))
        .route("/api/v1/profiles/{id}/clone", post(profiles::profile_clone))
        .route(
            "/api/v1/profiles/{id}/randomize",
            post(profiles::profile_randomize),
        )
        .route(
            "/api/v1/profiles/{id}/export",
            get(profiles::profile_export),
        )
        .route("/api/v1/cookie_import", post(network::cookie_import))
        .route("/api/v1/cookie_export", post(network::cookie_export))
        .route("/api/v1/proxy/validate", post(network::proxy_validate))
        .route(
            "/api/v1/tags",
            get(management::tag_list).post(management::tag_create),
        )
        .route(
            "/api/v1/tags/{id}",
            post(management::tag_update).delete(management::tag_delete),
        )
        .route(
            "/api/v1/folders",
            get(management::folder_list).post(management::folder_create),
        )
        .route(
            "/api/v1/folders/{id}",
            post(management::folder_update).delete(management::folder_delete),
        )
        .route("/api/v1/screen_resolution", get(network::screen_resolution))
        .route(
            "/api/v1/script_runner/start",
            post(management::script_runner_start),
        )
        .route(
            "/api/v1/script_runner/stop",
            post(management::script_runner_stop),
        )
        .route("/api/v1/browser_cores", get(management::browser_core_list))
        .route(
            "/api/v1/load_browser_core",
            post(management::load_browser_core),
        )
        .route(
            "/api/v1/delete_browser_core",
            delete(management::delete_browser_core),
        )
        .route("/api/v1/stop_all", get(sessions::stop_all))
        .route(
            "/api/v1/workspaces",
            get(management::workspaces).post(management::workspace_create),
        )
        .route("/api/v1/user/signin", post(management::user_signin))
        .route(
            "/api/v1/user/refresh_token",
            post(management::user_refresh_token),
        )
        .route(
            "/api/v1/bookmarks/export",
            post(management::bookmarks_export),
        )
        .route(
            "/api/v1/bookmarks/import",
            post(management::bookmarks_import),
        )
        .route("/api/v1/2fa/setup", post(management::twofa_setup))
        .route("/api/v1/2fa/enable", post(management::twofa_enable))
        .route("/api/v1/multi_login/run", post(management::multi_login_run))
}

#[cfg(test)]
fn routes(state: Arc<AppState>) -> Router {
    api_router().with_state(state)
}

/// Builds the API router with its full security and CORS middleware stack.
///
/// Order matters. Axum applies the last `.layer(...)` first on incoming requests:
/// `enforce_loopback_and_origin` rejects rebound hosts and foreign origins first;
/// `cors_policy` answers allowed browser `OPTIONS` preflights directly without
/// requiring a bearer token; `require_api_token` guards every actual route.
pub(crate) fn app(state: Arc<AppState>) -> Router {
    api_router()
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            require_api_token,
        ))
        .layer(cors_policy())
        .layer(middleware::from_fn(enforce_loopback_and_origin))
        .with_state(state)
}

pub(crate) async fn start_server(
    state: Arc<AppState>,
    addr: std::net::SocketAddr,
) -> std::io::Result<()> {
    start_server_with_shutdown(state, addr, shutdown_signal()).await
}

pub(crate) async fn start_server_with_shutdown<F>(
    state: Arc<AppState>,
    addr: std::net::SocketAddr,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_listener_with_shutdown(listener, state, shutdown).await
}

pub(crate) async fn serve_listener_with_shutdown<F>(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let addr = listener.local_addr()?;
    info!(%addr, "starting external profile api server");
    axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown)
        .await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %error, "failed to listen for Ctrl+C shutdown signal");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::warn!(error = %error, "failed to install SIGTERM shutdown handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

#[cfg(test)]
#[path = "../api_tests.rs"]
mod tests;
