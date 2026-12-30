use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::info;
use uuid::Uuid;

use seleniumbase_rs_stealth::identity::profile_payloads::ProfileParams;

use crate::models::{
    CloneProfileRequest, Engine, NewProfile, Profile, RandomizeRequest, ReferrerRule,
};
use crate::store::AppState;

use super::{
    ApiErrorResponse, ApiResult, bad_request_source, err, ok, ok_msg, parse_optional_json,
};

pub(super) async fn profile_search(State(state): State<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await;
    ok(&*profiles)
}

pub(super) async fn profile_create(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<NewProfile>,
) -> ApiResult {
    let profile = Profile::from_new(Uuid::new_v4().to_string(), payload)?;
    let response = ok_msg(&profile, "Profile created");
    state.add_profile(profile).await?;
    response
}

pub(super) async fn profile_get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await;
    match profiles.iter().find(|profile| profile.id == id) {
        Some(profile) => ok(profile),
        None => err(StatusCode::NOT_FOUND, "Profile not found"),
    }
}

fn apply_profile_scalars(profile: &mut Profile, payload: &Value) -> Result<(), ApiErrorResponse> {
    if let Some(name) = payload.get("name").and_then(Value::as_str) {
        profile.name = name.to_owned();
    }
    if let Some(container_url) = payload.get("container_url").and_then(Value::as_str) {
        profile.container_url = container_url.to_owned();
    }
    if let Some(engine_value) = payload.get("engine") {
        match Engine::deserialize(engine_value) {
            Ok(engine) => profile.engine = engine,
            Err(_) => {
                return Err(ApiErrorResponse::new(
                    StatusCode::BAD_REQUEST,
                    "ERROR",
                    "Invalid engine: expected \"WebDriver\" or \"PureCdp\"",
                ));
            }
        }
    }
    if let Some(browser_name) = payload.get("browser").and_then(Value::as_str) {
        match serde_json::from_value::<seleniumbase_rs::Browser>(json!(browser_name))
            .or_else(|_| browser_name.parse::<seleniumbase_rs::Browser>())
        {
            Ok(browser) => profile.browser = browser,
            Err(_) => {
                return Err(ApiErrorResponse::new(
                    StatusCode::BAD_REQUEST,
                    "ERROR",
                    format!("Invalid browser: {browser_name:?}"),
                ));
            }
        }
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
    Ok(())
}

fn apply_profile_structured_fields(
    profile: &mut Profile,
    payload: &Value,
) -> Result<(), ApiErrorResponse> {
    if let Some(fingerprint_value) = payload.get("fingerprint") {
        if fingerprint_value.is_null() {
            profile.fingerprint = None;
        } else {
            match seleniumbase_rs_stealth::identity::Fingerprint::deserialize(fingerprint_value) {
                Ok(fp) => profile.fingerprint = Some(fp),
                Err(error) => {
                    return Err(ApiErrorResponse::new(
                        StatusCode::BAD_REQUEST,
                        "ERROR",
                        format!("Invalid fingerprint payload: {error}"),
                    ));
                }
            }
        }
    }
    if let Some(params_value) = payload.get("parameters") {
        match ProfileParams::deserialize(params_value) {
            Ok(params) => profile.external_profile = Some(params),
            Err(error) => {
                return Err(ApiErrorResponse::new(
                    StatusCode::BAD_REQUEST,
                    "ERROR",
                    format!("Invalid parameters: {error}"),
                ));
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
            return Err(ApiErrorResponse::new(
                StatusCode::BAD_REQUEST,
                "ERROR",
                "Invalid user_data_dir: expected a string or null",
            ));
        }
    }
    if let Some(core_value) = payload.get("browser_core_id") {
        if core_value.is_null() {
            profile.browser_core_id = None;
        } else if let Some(raw) = core_value.as_str() {
            let trimmed = raw.trim();
            profile.browser_core_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        } else {
            return Err(ApiErrorResponse::new(
                StatusCode::BAD_REQUEST,
                "ERROR",
                "Invalid browser_core_id: expected a string or null",
            ));
        }
    }
    if let Some(exec_value) = payload.get("executable_path") {
        if exec_value.is_null() {
            profile.executable_path = None;
        } else if let Some(raw) = exec_value.as_str() {
            let trimmed = raw.trim();
            profile.executable_path = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        } else {
            return Err(ApiErrorResponse::new(
                StatusCode::BAD_REQUEST,
                "ERROR",
                "Invalid executable_path: expected a string or null",
            ));
        }
    }
    if let Some(rules_value) = payload.get("referrer_rules") {
        match Vec::<ReferrerRule>::deserialize(rules_value) {
            Ok(rules) => profile.referrer_rules = rules,
            Err(error) => {
                return Err(ApiErrorResponse::new(
                    StatusCode::BAD_REQUEST,
                    "ERROR",
                    format!("Invalid referrer_rules: {error}"),
                ));
            }
        }
    }
    Ok(())
}

pub(super) async fn profile_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> ApiResult {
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
    apply_profile_scalars(&mut profile, &payload)?;
    apply_profile_structured_fields(&mut profile, &payload)?;
    profile.validate()?;
    let response = ok(&profile);
    state.update_profile(profile).await?;
    response
}

pub(super) async fn profile_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult {
    if !state.delete_profile(&id).await? {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    }
    ok_msg(json!({ "deleted": true }), "Profile removed")
}

pub(super) async fn profile_clone(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult {
    state.ensure_storage()?;
    let request: CloneProfileRequest =
        parse_optional_json(&body, "Invalid clone request")?.unwrap_or_default();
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
    let response = ok_msg(&clone, "Profile cloned");
    let clone_id = clone.id.clone();
    state.add_profile(clone).await?;
    info!(source_id = %id, clone_id = %clone_id, "cloned profile via api");
    response
}

/// Gives a profile a new randomized identity.
///
/// The body is optional. `{"os": "Macos", "seed": 7}` picks the operating
/// system the identity claims and makes it reproducible; either may be left
/// out, and an empty body leaves both to the server.
pub(super) async fn profile_randomize(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult {
    let request: RandomizeRequest =
        parse_optional_json(&body, "Invalid randomize request")?.unwrap_or_default();
    match state.randomize_fingerprint(&id, request).await? {
        Some(randomized) => {
            info!(profile_id = %id, os = ?randomized.os, "randomized fingerprint via api");
            ok_msg(randomized, "Fingerprint randomized")
        }
        None => err(StatusCode::NOT_FOUND, "Profile not found"),
    }
}

pub(super) async fn profile_export(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await;
    match profiles.iter().find(|profile| profile.id == id) {
        Some(profile) => ok_msg(
            serde_json::to_value(profile).unwrap_or_default(),
            "Profile exported",
        ),
        None => err(StatusCode::NOT_FOUND, "Profile not found"),
    }
}

pub(super) async fn profile_import(
    State(state): State<Arc<AppState>>,
    Json(value): Json<Value>,
) -> ApiResult {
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
            browser_core_id: None,
            executable_path: None,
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
    let response = ok_msg(&profile, "Profile imported");
    state.add_profile(profile).await?;
    response
}
