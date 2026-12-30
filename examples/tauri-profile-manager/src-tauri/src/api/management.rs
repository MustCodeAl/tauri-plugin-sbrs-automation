use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::{
    AuthError, SESSION_TTL_SECS, StoredTotp, StoredUser, build_otpauth_uri, current_unix_secs,
    decode_base32, generate_totp_secret, hash_password, verify_password, verify_totp_at,
};
use crate::browser_cores::{
    BrowserCoreError, delete_managed_core, discover_system_cores_async, download_core,
    list_managed_cores, register_local_core, validate_core_id,
};
use crate::models::{
    BookmarkExportRequest, BookmarkImportRequest, CreateFolderRequest, CreateTagRequest,
    CreateWorkspaceRequest, DeleteBrowserCoreRequest, Folder, LoadBrowserCoreRequest,
    RefreshTokenRequest, RunScriptRequest, StopScriptRequest, Tag, TwoFaEnableRequest,
    TwoFaSetupRequest, UserSigninRequest, Workspace,
};
use crate::multi_login::{MultiLoginRequest, run_multi_login, validate_request};
use crate::session::Session;
use crate::store::AppState;

use super::{ApiErrorResponse, ApiResult, err, internal_source, ok, ok_msg, parse_optional_json};

pub(super) async fn tag_list(State(state): State<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    let tags = state.tags.lock().await;
    ok(&*tags)
}

pub(super) async fn tag_create(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CreateTagRequest>,
) -> ApiResult {
    let tag = Tag {
        id: Uuid::new_v4().to_string(),
        name: payload.name,
        color: payload.color.unwrap_or_else(|| "#396cd8".into()),
    };
    let response = ok_msg(&tag, "Tag created");
    state.add_tag(tag).await?;
    response
}

pub(super) async fn tag_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> ApiResult {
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
    if let Some(name) = payload.get("name").and_then(Value::as_str) {
        tag.name = name.to_owned();
    }
    if let Some(color) = payload.get("color").and_then(Value::as_str) {
        tag.color = color.to_owned();
    }
    let response = ok(&tag);
    state.update_tag(tag).await?;
    response
}

pub(super) async fn tag_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult {
    if !state.delete_tag(&id).await? {
        return err(StatusCode::NOT_FOUND, "Tag not found");
    }
    ok_msg(json!({ "deleted": true }), "Tag removed")
}

pub(super) async fn folder_list(State(state): State<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    let folders = state.folders.lock().await;
    ok(&*folders)
}

pub(super) async fn folder_create(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CreateFolderRequest>,
) -> ApiResult {
    let folder = Folder {
        id: Uuid::new_v4().to_string(),
        name: payload.name,
    };
    let response = ok_msg(&folder, "Folder created");
    state.add_folder(folder).await?;
    response
}

pub(super) async fn folder_update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(payload): Json<Value>,
) -> ApiResult {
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
    if let Some(name) = payload.get("name").and_then(Value::as_str) {
        folder.name = name.to_owned();
    }
    let response = ok(&folder);
    state.update_folder(folder).await?;
    response
}

pub(super) async fn folder_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult {
    if !state.delete_folder(&id).await? {
        return err(StatusCode::NOT_FOUND, "Folder not found");
    }
    ok_msg(json!({ "deleted": true }), "Folder removed")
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
            launched = Session::launch_with_cores_dir(
                &profile,
                None,
                state.browser_cores_dir.as_deref(),
            ) => launched,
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

pub(super) async fn script_runner_start(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<RunScriptRequest>,
) -> ApiResult {
    state.ensure_storage()?;

    let task_id = Uuid::new_v4().to_string();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let join_handle = tokio::spawn(run_script_batch(Arc::clone(&state), payload, cancel_rx));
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

pub(super) async fn script_runner_stop(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult {
    let payload: Option<StopScriptRequest> =
        parse_optional_json(&body, "Invalid stop script request")?;
    let task_id = payload
        .and_then(|req| req.task_id)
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

pub(super) async fn browser_core_list(State(state): State<Arc<AppState>>) -> ApiResult {
    let mut cores = discover_system_cores_async().await;
    if let Some(cores_dir) = &state.browser_cores_dir {
        cores.extend(list_managed_cores(cores_dir).await?);
    }
    ok_msg(json!({ "cores": cores }), "")
}

pub(super) async fn load_browser_core(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<LoadBrowserCoreRequest>,
) -> ApiResult {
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

pub(super) async fn delete_browser_core(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult {
    let payload: Option<DeleteBrowserCoreRequest> =
        parse_optional_json(&body, "Invalid delete browser core request")?;
    let raw_id = payload
        .map(|req| req.id)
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

pub(super) async fn workspaces(State(state): State<Arc<AppState>>) -> ApiResult {
    state.ensure_storage()?;
    let list = state.workspaces.lock().await;
    ok_msg(json!({ "workspaces": &*list }), "")
}

pub(super) async fn workspace_create(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<CreateWorkspaceRequest>,
) -> ApiResult {
    let trimmed = payload.name.trim();
    if trimmed.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Workspace name must not be empty");
    }
    let workspace = Workspace {
        id: Uuid::new_v4().to_string(),
        name: trimmed.to_owned(),
    };
    let response = ok_msg(&workspace, "Workspace created");
    state.add_workspace(workspace).await?;
    response
}

pub(super) async fn user_signin(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<UserSigninRequest>,
) -> ApiResult {
    state.ensure_storage()?;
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
        let totp_enabled = auth.totp.as_ref().is_some_and(|totp| totp.enabled);
        state.save_auth(auth).await?;
        totp_enabled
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

pub(super) async fn user_refresh_token(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<RefreshTokenRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let now = current_unix_secs()?;
    let claims = state.session_signer.verify_token_at(&payload.token, now)?;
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

pub(super) async fn bookmarks_export(State(state): State<Arc<AppState>>, body: Bytes) -> ApiResult {
    let payload: Option<BookmarkExportRequest> =
        parse_optional_json(&body, "Invalid bookmark export request")?;
    let profile_id = payload.and_then(|req| req.profile_id);
    let bookmarks = state.export_bookmarks(profile_id.as_deref()).await?;
    ok_msg(json!({ "bookmarks": bookmarks }), "")
}

pub(super) async fn bookmarks_import(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<BookmarkImportRequest>,
) -> ApiResult {
    let imported = state
        .import_bookmarks(payload.profile_id.as_deref(), payload.bookmarks)
        .await?;
    ok_msg(
        json!({ "imported": imported.len(), "bookmarks": imported }),
        "Bookmarks imported",
    )
}

pub(super) async fn twofa_setup(State(state): State<Arc<AppState>>, body: Bytes) -> ApiResult {
    state.ensure_storage()?;
    let payload: TwoFaSetupRequest =
        parse_optional_json(&body, "Invalid 2FA setup request")?.unwrap_or_default();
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

pub(super) async fn twofa_enable(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<TwoFaEnableRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let mut auth = state.auth.lock().await.clone();
    let Some(totp) = auth.totp.as_mut() else {
        return Err(AuthError::TotpNotSetup.into());
    };
    let secret = decode_base32(&totp.secret_base32)?;
    let now = current_unix_secs()?;
    if !verify_totp_at(&secret, &payload.code, now) {
        return Err(AuthError::InvalidTotpCode.into());
    }
    totp.enabled = true;
    state.save_auth(auth).await?;
    ok_msg(
        json!({ "enabled": true }),
        "Two-factor authentication enabled",
    )
}

pub(super) async fn multi_login_run(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<MultiLoginRequest>,
) -> ApiResult {
    state.ensure_storage()?;
    let validated = {
        let profiles = state.profiles.lock().await;
        validate_request(payload, &profiles)?
    };
    let report = run_multi_login(&validated).await?;
    ok_msg(report, "Multi-login run complete")
}
