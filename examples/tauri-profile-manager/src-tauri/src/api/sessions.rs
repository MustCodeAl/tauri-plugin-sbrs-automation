use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde_json::json;
use tracing::info;

use crate::models::{SessionInfo, StartProfileData};
use crate::session::{LaunchError, Session};
use crate::store::{AppState, make_session_id};

use super::{ApiErrorResponse, ApiResult, err, ok_msg};

const DEFAULT_WEBDRIVER_PORT: u16 = 4444;

pub(super) async fn version() -> ApiResult {
    ok_msg(
        json!({ "version": "0.1.0", "launcher": "seleniumbase-rs" }),
        "",
    )
}

pub(super) async fn status_all(State(state): State<Arc<AppState>>) -> ApiResult {
    let sessions = state.session_info.lock().await;
    ok_msg(json!({ "sessions": &*sessions }), "")
}

pub(super) async fn profile_status(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    let id = query.get("profile_id").map_or("", String::as_str);
    let active = state
        .session_info
        .lock()
        .await
        .values()
        .any(|s| s.profile_id == id);
    ok_msg(json!({ "profile_id": id, "active": active }), "")
}

pub(super) async fn profile_start(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    state.ensure_storage()?;
    let profile = {
        let profiles = state.profiles.lock().await;
        profiles.iter().find(|profile| profile.id == id).cloned()
    };
    let Some(profile) = profile else {
        return err(StatusCode::NOT_FOUND, "Profile not found");
    };

    let session = Session::launch_with_cores_dir(
        &profile,
        query.get("url").map(String::as_str),
        state.browser_cores_dir.as_deref(),
    )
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
    let response = ok_msg(
        StartProfileData {
            profile_id: profile.id.clone(),
            session_id: session_id.clone(),
            port,
            ws_endpoint,
            message: "Profile started".into(),
        },
        "Profile started",
    );
    let engine = profile.engine;
    info!(
        session_id = %session_id,
        profile_id = %profile.id,
        engine = ?engine,
        "started profile via api"
    );
    let info = SessionInfo {
        session_id: session_id.clone(),
        profile_id: profile.id,
        profile_name: profile.name,
        container_url: profile.container_url,
        engine,
    };
    state
        .sessions
        .lock()
        .await
        .insert(session_id.clone(), session);
    state.session_info.lock().await.insert(session_id, info);
    response
}

/// Reports a session that could not be started, naming the step that failed.
pub(super) fn launch_failed(error: LaunchError) -> ApiErrorResponse {
    ApiErrorResponse::with_source(StatusCode::INTERNAL_SERVER_ERROR, error.code(), "", error)
}

/// The port of a WebDriver server's address, or Selenium's default.
pub(super) fn webdriver_port(container_url: &str) -> u16 {
    container_url
        .rsplit(':')
        .next()
        .and_then(|port_str| port_str.parse().ok())
        .unwrap_or(DEFAULT_WEBDRIVER_PORT)
}

pub(super) async fn profile_stop(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult {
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

pub(super) async fn stop_all(State(state): State<Arc<AppState>>) -> ApiResult {
    let ids: Vec<String> = state.sessions.lock().await.keys().cloned().collect();
    let mut tasks = tokio::task::JoinSet::new();
    for id in ids {
        let state = Arc::clone(&state);
        tasks.spawn(async move {
            if let Err(error) = state.close_session(&id).await {
                tracing::warn!(session_id = %id, error = %error, "failed to quit session during stop_all");
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        if let Err(error) = result {
            tracing::warn!(error = %error, "session quit task failed during stop_all");
        }
    }
    ok_msg(json!({ "stopped_all": true }), "All profiles stopped")
}
