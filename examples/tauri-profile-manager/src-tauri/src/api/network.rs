use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use tracing::info;

use crate::models::{
    CookieExportRequest, CookieImportRequest, ProxyValidateData, ProxyValidateRequest,
};
use crate::store::AppState;

use super::{
    ApiErrorResponse, ApiResult, bad_gateway_source, bad_request_source, err, internal_source,
    ok_msg,
};

const PROXY_VALIDATION_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) async fn cookie_import(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CookieImportRequest>,
) -> ApiResult {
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
    let imported = payload.cookies.len();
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
        profile.cookies = payload.cookies.clone();
        state.update_profile(profile).await?;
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
    } else {
        profile.cookies = payload.cookies;
        state.update_profile(profile).await?;
    }

    ok_msg(
        json!({ "imported": imported }),
        "Cookies successfully imported",
    )
}

pub(super) async fn cookie_export(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CookieExportRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await;
    match profiles.iter().find(|p| p.id == payload.profile_id) {
        Some(profile) => ok_msg(json!({ "cookies": &profile.cookies }), "Cookies exported"),
        None => ok_msg(json!({ "cookies": [] }), "Cookies exported"),
    }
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

pub(super) async fn proxy_validate(Json(payload): Json<ProxyValidateRequest>) -> ApiResult {
    let proxy_url = if let (Some(username), Some(password)) = (payload.username, payload.password) {
        format!(
            "{}://{}:{}@{}:{}",
            payload.proxy_type, username, password, payload.host, payload.port
        )
    } else {
        format!("{}://{}:{}", payload.proxy_type, payload.host, payload.port)
    };

    seleniumbase_rs::install_tls_provider();
    let proxy = reqwest::Proxy::all(&proxy_url)
        .map_err(|error| bad_request_source("Invalid proxy", error))?;

    let client = reqwest::Client::builder()
        .proxy(proxy)
        .connect_timeout(PROXY_VALIDATION_TIMEOUT)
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

pub(super) async fn screen_resolution() -> ApiResult {
    ok_msg(
        json!({ "resolutions": ["1920x1080", "1366x768", "1440x900", "1536x864", "1280x720"] }),
        "",
    )
}
