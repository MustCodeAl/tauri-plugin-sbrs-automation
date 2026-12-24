use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use seleniumbase_rs::init_tracing;
use tauri::{AppHandle, Manager, Runtime, State, command, generate_context, generate_handler};
use tauri_runtime_cef::AsCefWebviewDispatcher;
use tracing::{error, info};

mod api;
mod app_window;
mod auth;
mod browser_cores;
mod models;
mod multi_login;
mod passphrase;
mod session;
mod storage;
mod store;

/// Locks `mutex`, recovering if a handler panicked so app window operations keep working.
#[expect(
    clippy::disallowed_methods,
    reason = "centralized single-operation lock helper so a panicking handler cannot poison app window state"
)]
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

use app_window::{AppWindowError, ProfileWindow};
use models::{
    NewProfile, Profile, ProfileValidationError, RandomizeRequest, Randomized, SessionInfo,
    StorageStatus,
};
use seleniumbase_rs::SeleniumBaseError;
use seleniumbase_rs_stealth::identity::OsType;
use session::{LaunchError, Session, SessionError};
use store::{AppState, PersistError, next_api_port};

#[derive(Debug)]
struct CommandError {
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CommandError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

impl serde::Serialize for CommandError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.message)
    }
}

impl CommandError {
    fn msg(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            source: None,
        }
    }

    fn from_source(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self {
            message: source.to_string(),
            source: Some(Box::new(source)),
        }
    }
}

impl From<PersistError> for CommandError {
    fn from(error: PersistError) -> Self {
        Self::from_source(error)
    }
}

impl From<LaunchError> for CommandError {
    fn from(error: LaunchError) -> Self {
        Self::from_source(error)
    }
}

impl From<SessionError> for CommandError {
    fn from(error: SessionError) -> Self {
        Self::from_source(error)
    }
}

impl From<AppWindowError> for CommandError {
    fn from(error: AppWindowError) -> Self {
        Self::from_source(error)
    }
}

impl From<SeleniumBaseError> for CommandError {
    fn from(error: SeleniumBaseError) -> Self {
        Self::from_source(error)
    }
}

impl From<ProfileValidationError> for CommandError {
    fn from(error: ProfileValidationError) -> Self {
        Self::from_source(error)
    }
}

/// Whether the profile vault opened, for the window to explain when it did not.
#[command]
fn storage_status(state: State<'_, Arc<AppState>>) -> StorageStatus {
    state.storage_status()
}

#[command]
async fn list_profiles(state: State<'_, Arc<AppState>>) -> Result<Vec<Profile>, CommandError> {
    state.ensure_storage()?;
    let profiles = state.profiles.lock().await.clone();
    info!(count = profiles.len(), "listed profiles");
    Ok(profiles)
}

#[command]
async fn create_profile(
    state: State<'_, Arc<AppState>>,
    new: NewProfile,
) -> Result<Profile, CommandError> {
    let profile = Profile::from_new(uuid::Uuid::new_v4().to_string(), new)?;
    state.add_profile(profile.clone()).await?;
    info!(profile_id = %profile.id, name = %profile.name, "created profile");
    Ok(profile)
}

#[command]
async fn delete_profile(state: State<'_, Arc<AppState>>, id: String) -> Result<(), CommandError> {
    state.delete_profile(&id).await?;
    info!(profile_id = %id, "deleted profile");
    Ok(())
}

/// Gives a profile a new randomized identity; see
/// [`AppState::randomize_fingerprint`].
#[command]
async fn randomize_fingerprint(
    state: State<'_, Arc<AppState>>,
    id: String,
    os: Option<OsType>,
    seed: Option<u64>,
) -> Result<Randomized, CommandError> {
    let randomized = state
        .randomize_fingerprint(&id, RandomizeRequest { os, seed })
        .await?
        .ok_or_else(|| CommandError::msg("Profile not found"))?;
    info!(profile_id = %id, os = ?randomized.os, "randomized fingerprint");
    Ok(randomized)
}

#[command]
async fn launch_profile(
    state: State<'_, Arc<AppState>>,
    id: String,
    start_url: Option<String>,
) -> Result<SessionInfo, CommandError> {
    let profile = {
        let profiles = state.profiles.lock().await;
        profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| CommandError::msg("Profile not found"))?
    };

    let session = Session::launch(&profile, start_url.as_deref())
        .await
        .inspect_err(
            |e| tracing::warn!(profile_id = %id, error = %e, "could not launch the profile"),
        )?;

    let session_id = store::make_session_id();
    let info = SessionInfo {
        session_id: session_id.clone(),
        profile_id: profile.id,
        profile_name: profile.name,
        container_url: profile.container_url,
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
        .insert(session_id, info.clone());
    info!(
        session_id = %info.session_id,
        profile_id = %info.profile_id,
        engine = ?info.engine,
        "launched profile"
    );
    Ok(info)
}

/// Opens a profile in a window of the app itself, with its fingerprint's
/// script in every page, through the plugin's stealth (see [`app_window`]).
#[command]
async fn open_profile_window<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, Arc<AppState>>,
    id: String,
    url: Option<String>,
) -> Result<(), CommandError>
where
    R::WebviewDispatcher: AsCefWebviewDispatcher,
{
    let profile = state
        .profiles
        .lock()
        .await
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| CommandError::msg("Profile not found"))?;
    // A profile with no fingerprint gets one drawn for this machine's
    // system and saved first, as `Randomize` does, so the window never shows
    // the real browser and the profile keeps the same identity next time.
    let _ = models::build_config(&profile)?;
    let profile = if models::resolve_fingerprint(&profile).is_some() {
        profile
    } else {
        let randomized = state
            .randomize_fingerprint(
                &id,
                RandomizeRequest {
                    os: None,
                    seed: None,
                },
            )
            .await?
            .ok_or_else(|| CommandError::msg("Profile not found"))?;
        info!(profile_id = %id, os = ?randomized.os, "drew a fingerprint for the app window");
        randomized.profile
    };
    let window = ProfileWindow::plan(&profile, url.as_deref()).inspect_err(
        |e| tracing::warn!(profile_id = %id, error = %e, "could not open the profile in an app window"),
    )?;
    let label = window.label.clone();
    window.open(&app).inspect_err(
        |e| tracing::warn!(profile_id = %id, error = %e, "could not open the profile in an app window"),
    )?;
    info!(profile_id = %profile.id, window = %label, "opened profile in an app window");
    Ok(())
}

#[command]
async fn list_sessions(state: State<'_, Arc<AppState>>) -> Result<Vec<SessionInfo>, CommandError> {
    Ok(state.session_info.lock().await.values().cloned().collect())
}

#[command]
async fn navigate_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    url: String,
) -> Result<(), CommandError> {
    let mut sessions = state.sessions.lock().await;
    let session = sessions
        .get_mut(&session_id)
        .ok_or_else(|| CommandError::msg("Session not found"))?;
    Ok(session.open(&url).await?)
}

#[command]
async fn take_screenshot(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<PathBuf, CommandError> {
    let mut sessions = state.sessions.lock().await;
    let session = sessions
        .get_mut(&session_id)
        .ok_or_else(|| CommandError::msg("Session not found"))?;
    Ok(session.screenshot().await?)
}

#[command]
async fn set_session_geolocation(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    latitude: f64,
    longitude: f64,
    accuracy: Option<f64>,
) -> Result<(), CommandError> {
    let mut sessions = state.sessions.lock().await;
    let session = sessions
        .get_mut(&session_id)
        .ok_or_else(|| CommandError::msg("Session not found"))?;
    Ok(session
        .set_geolocation(
            latitude,
            longitude,
            accuracy.unwrap_or(models::DEFAULT_GEOLOCATION_ACCURACY_METERS),
        )
        .await?)
}

#[command]
async fn close_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<(), CommandError> {
    if !state.close_session(&session_id).await? {
        return Err(CommandError::msg("Session not found"));
    }
    info!(session_id = %session_id, "closed session");
    Ok(())
}

#[command]
async fn api_base() -> Result<String, CommandError> {
    Ok(format!("http://127.0.0.1:{}", next_api_port()))
}

/// A button or the address bar of a profile window's toolbar. The caller's
/// own label says which window it belongs to, so only a toolbar can use it.
#[command]
async fn control_profile_window<R: Runtime>(
    webview: tauri::Webview<R>,
    windows: State<'_, app_window::OpenWindows>,
    action: Option<app_window::PageAction>,
    address: Option<String>,
) -> Result<(), CommandError> {
    Ok(app_window::control(&windows, webview.label(), action, address.as_deref()).await?)
}

/// Hands this run's API token to the app window.
///
/// Reaching the token requires Tauri IPC, which is available only to the
/// app's own frontend. A web page can send requests to the loopback API but
/// has no way to obtain the token they must carry.
#[command]
async fn api_token(state: State<'_, Arc<AppState>>) -> Result<String, CommandError> {
    Ok(state.api_token.clone())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_tracing();

    let builder = tauri::Builder::default()
        // Tauri 3 runs no runtime unless the app names one; without this the
        // app stops at once with `RuntimeNotConfigured`.
        .runtime(tauri_runtime_cef::Cef::default())
        .plugin(tauri_plugin_opener::init())
        .manage(app_window::OpenWindows::default());
    // Only register the WebDriver endpoint under `e2e` so shipped builds expose no automation port.
    #[cfg(feature = "e2e")]
    let builder = builder.plugin(tauri_plugin_sbrs_automation::init());

    builder
        .setup(|app| {
            // Open the vault before anything can ask for a profile. This takes
            // a fraction of a second, because deriving the key is meant to be
            // slow.
            let data_dir = app.path().app_data_dir()?;
            let opened = tauri::async_runtime::block_on(storage::open_default(&data_dir));
            let state = Arc::new(AppState::from_opened(opened));
            app.manage(state.clone());

            std::thread::spawn(move || {
                actix_web::rt::System::new().block_on(async move {
                    let addr = std::net::SocketAddr::from((
                        std::net::Ipv4Addr::LOCALHOST,
                        next_api_port(),
                    ));
                    if let Err(error) = api::start_server(state, addr).await {
                        error!(error = %error, "external profile API server stopped");
                    }
                });
            });
            Ok(())
        })
        .invoke_handler(generate_handler![
            storage_status,
            list_profiles,
            create_profile,
            delete_profile,
            randomize_fingerprint,
            launch_profile,
            open_profile_window,
            control_profile_window,
            list_sessions,
            navigate_session,
            take_screenshot,
            set_session_geolocation,
            close_session,
            api_base,
            api_token,
        ])
        .run(generate_context!())
        .expect("error while running tauri application");
}
