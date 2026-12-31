use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

use tokio::sync::{Mutex, watch};
use tokio::task::AbortHandle;
use uuid::Uuid;

use seleniumbase_rs_stealth::identity::{Fingerprint, OsType};

use crate::auth::{SessionSigner, StoredAuth};
use crate::models::{
    Bookmark, BookmarkImportItem, Folder, Profile, RandomizeRequest, Randomized, SessionInfo,
    StorageStatus, Tag, Workspace,
};
use crate::session::Session;
use crate::storage::{
    Opened, ProfileStorage, StorageError, StorageState, ensure_default_folder,
    ensure_default_workspace,
};

/// Handle for cancelling and aborting an in-flight script runner task.
#[derive(Debug)]
pub struct ScriptTaskHandle {
    pub cancel: watch::Sender<bool>,
    pub abort: AbortHandle,
}

pub struct AppState {
    pub profiles: Mutex<Vec<Profile>>,
    pub sessions: Mutex<HashMap<String, Session>>,
    pub session_info: Mutex<HashMap<String, SessionInfo>>,
    pub tags: Mutex<Vec<Tag>>,
    pub folders: Mutex<Vec<Folder>>,
    pub workspaces: Mutex<Vec<Workspace>>,
    pub bookmarks: Mutex<Vec<Bookmark>>,
    pub auth: Mutex<StoredAuth>,
    pub session_signer: SessionSigner,
    pub script_tasks: Mutex<HashMap<String, ScriptTaskHandle>>,
    pub browser_cores_dir: Option<PathBuf>,
    /// Shared secret the local REST API requires on every request.
    ///
    /// The API listens on loopback, but any web page the user visits can also
    /// reach loopback, so binding there is not by itself an access control.
    /// This token is minted fresh each run and handed to the app's own window
    /// over Tauri IPC, which a web page cannot use.
    pub api_token: String,
    /// Where profiles, tags and folders are kept.
    pub storage: StorageState,
}

/// Errors returned while validating or persisting bookmarks.
#[derive(Debug)]
pub enum BookmarkError {
    Invalid(String),
    InvalidUrl {
        url: String,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    NotFound(String),
    Persist(PersistError),
}

impl fmt::Display for BookmarkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) | Self::NotFound(msg) => f.write_str(msg),
            Self::InvalidUrl { url, source } => write!(f, "Invalid bookmark URL {url:?}: {source}"),
            Self::Persist(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for BookmarkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidUrl { source, .. } => Some(source.as_ref()),
            Self::Persist(error) => Some(error),
            Self::Invalid(_) | Self::NotFound(_) => None,
        }
    }
}

impl From<PersistError> for BookmarkError {
    fn from(error: PersistError) -> Self {
        Self::Persist(error)
    }
}

impl From<StorageError> for BookmarkError {
    fn from(error: StorageError) -> Self {
        Self::Persist(PersistError::from(error))
    }
}

/// Why a change could not be saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistError {
    /// The vault could not be opened at startup, so nothing is shown or saved.
    Unavailable(String),
    /// Writing to the vault failed.
    Failed(String),
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => f.write_str(message),
            Self::Failed(reason) => write!(f, "Could not save to the profile vault: {reason}"),
        }
    }
}

impl std::error::Error for PersistError {}

impl From<PersistError> for crate::error::AppError {
    fn from(error: PersistError) -> Self {
        Self::from_source(error)
    }
}

impl From<StorageError> for PersistError {
    fn from(error: StorageError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl AppState {
    /// State that keeps nothing: every change lives in memory only.
    #[cfg(test)]
    pub fn new() -> Self {
        Self::from_opened(Opened {
            state: StorageState::Ephemeral,
            data: crate::storage::LoadedData::default(),
        })
    }

    /// Ephemeral state with a dedicated managed browser cores directory for tests.
    #[cfg(test)]
    pub fn with_cores_dir(cores_dir: PathBuf) -> Self {
        let mut state = Self::new();
        state.browser_cores_dir = Some(cores_dir);
        state
    }

    /// State backed by an opened store, holding what it loaded.
    pub fn from_opened(opened: Opened) -> Self {
        let mut folders = opened.data.folders;
        ensure_default_folder(&mut folders);
        let mut workspaces = opened.data.workspaces;
        ensure_default_workspace(&mut workspaces);
        let browser_cores_dir = match &opened.state {
            StorageState::Ready { storage, .. } => Some(storage.data_dir().join("browser_cores")),
            _ => None,
        };
        Self {
            profiles: Mutex::new(opened.data.profiles),
            sessions: Mutex::new(HashMap::new()),
            session_info: Mutex::new(HashMap::new()),
            tags: Mutex::new(opened.data.tags),
            folders: Mutex::new(folders),
            workspaces: Mutex::new(workspaces),
            bookmarks: Mutex::new(opened.data.bookmarks),
            auth: Mutex::new(opened.data.auth.unwrap_or_default()),
            session_signer: SessionSigner::generate(),
            script_tasks: Mutex::new(HashMap::new()),
            browser_cores_dir,
            api_token: generate_api_token(),
            storage: opened.state,
        }
    }

    /// What the window shows about the store.
    pub fn storage_status(&self) -> StorageStatus {
        self.storage.status()
    }

    /// Fails when the vault could not be opened.
    ///
    /// Call this before answering from `profiles`, `tags` or `folders`: when
    /// the vault is locked they are empty, and an empty list would be a lie.
    pub fn ensure_storage(&self) -> Result<(), PersistError> {
        self.writer().map(drop)
    }

    /// The store to write to; `None` for an ephemeral state.
    fn writer(&self) -> Result<Option<&ProfileStorage>, PersistError> {
        match &self.storage {
            #[cfg(test)]
            StorageState::Ephemeral => Ok(None),
            StorageState::Ready { storage, .. } => Ok(Some(storage.as_ref())),
            StorageState::Unavailable { message } => {
                Err(PersistError::Unavailable(message.clone()))
            }
        }
    }

    // The methods below change the in-memory list and the vault together.
    // The vault is written first, so a failed write leaves the list as it was
    // and the two never disagree. Each holds the list's lock for the whole
    // change, which keeps concurrent changes in order.

    /// Adds a profile. Fails if one with the same id exists, because the vault
    /// keeps one document per id and the list must not hold more.
    pub async fn add_profile(&self, profile: Profile) -> Result<(), PersistError> {
        let storage = self.writer()?;
        let mut profiles = self.profiles.lock().await;
        if profiles.iter().any(|existing| existing.id == profile.id) {
            return Err(PersistError::Failed(format!(
                "a profile with the id {} already exists",
                profile.id
            )));
        }
        if let Some(storage) = storage {
            storage.put_profile(&profile).await?;
        }
        tracing::info!(profile_id = %profile.id, name = %profile.name, "added profile");
        profiles.push(profile);
        Ok(())
    }

    /// Replaces the profile that has the same id. `false` when there is none.
    pub async fn update_profile(&self, profile: Profile) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut profiles = self.profiles.lock().await;
        let Some(slot) = profiles.iter_mut().find(|p| p.id == profile.id) else {
            return Ok(false);
        };
        if let Some(storage) = storage {
            storage.put_profile(&profile).await?;
        }
        *slot = profile;
        Ok(true)
    }

    /// Persists captured Pure CDP session cookies and origin `localStorage` back into the profile vault.
    ///
    /// # Errors
    ///
    /// Returns [`PersistError`] if the vault is unavailable or fails to write.
    pub async fn persist_session_snapshot(
        &self,
        profile_id: &str,
        snapshot: crate::session::SessionSnapshot,
    ) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut profiles = self.profiles.lock().await;
        let Some(slot) = profiles.iter_mut().find(|p| p.id == profile_id) else {
            return Ok(false);
        };
        let mut updated = slot.clone();
        if !snapshot.cookies.is_empty() || !updated.cookies.is_empty() {
            updated.cookies = snapshot.cookies;
        }
        for (origin, entries) in snapshot.local_storage {
            if entries.is_empty() {
                updated.local_storage.remove(&origin);
            } else {
                updated.local_storage.insert(origin, entries);
            }
        }
        if let Some(storage) = storage {
            storage.put_profile(&updated).await?;
        }
        *slot = updated;
        Ok(true)
    }

    /// Removes `session_id` from active tracking, snapshots any live Pure CDP
    /// cookies and origin `localStorage` back to the profile vault, and closes
    /// the browser session. Returns `Ok(false)` when no active session matches.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::AppError`] if closing the underlying
    /// browser session fails.
    pub async fn close_session(&self, session_id: &str) -> Result<bool, crate::error::AppError> {
        let mut session = {
            let mut sessions = self.sessions.lock().await;
            let Some(session) = sessions.remove(session_id) else {
                self.session_info.lock().await.remove(session_id);
                return Ok(false);
            };
            session
        };
        let profile_id = self
            .session_info
            .lock()
            .await
            .remove(session_id)
            .map(|info| info.profile_id);

        if let Some(ref pid) = profile_id {
            match session.snapshot_state().await {
                Ok(Some(snapshot)) => {
                    if let Err(error) = self.persist_session_snapshot(pid, snapshot).await {
                        tracing::warn!(
                            session_id = %session_id,
                            profile_id = %pid,
                            error = %error,
                            "failed to persist Pure CDP session snapshot"
                        );
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        session_id = %session_id,
                        profile_id = %pid,
                        error = %error,
                        "failed to snapshot Pure CDP session state before closing"
                    );
                }
            }
        }

        session.quit().await?;
        Ok(true)
    }

    /// Gives a profile a new, internally consistent identity: a randomized
    /// fingerprint that replaces whatever it had. `None` when there is no such
    /// profile.
    ///
    /// The identity claims this machine's operating system unless the request
    /// names another, because a page can still see the real graphics stack and
    /// fonts behind a different claim. Without a seed, a fresh one is drawn.
    pub async fn randomize_fingerprint(
        &self,
        id: &str,
        request: RandomizeRequest,
    ) -> Result<Option<Randomized>, PersistError> {
        self.ensure_storage()?;
        let os = request.os.unwrap_or_else(host_os);
        let seed = match request.seed {
            Some(seed) => seed,
            None => random_seed()?,
        };
        let found = self
            .profiles
            .lock()
            .await
            .iter()
            .find(|p| p.id == id)
            .cloned();
        let Some(mut profile) = found else {
            return Ok(None);
        };
        profile.fingerprint = Some(Fingerprint::randomized(os, seed));
        if !self.update_profile(profile.clone()).await? {
            return Ok(None);
        }
        Ok(Some(Randomized { os, seed, profile }))
    }

    /// Removes a profile. `false` when there is none.
    pub async fn delete_profile(&self, id: &str) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut profiles = self.profiles.lock().await;
        let Some(at) = profiles.iter().position(|p| p.id == id) else {
            return Ok(false);
        };
        if let Some(storage) = storage {
            storage.delete_profile(id).await?;
        }
        profiles.remove(at);
        Ok(true)
    }

    /// Persists a new tag to the vault (when open) and adds it to in-memory state.
    pub async fn add_tag(&self, tag: Tag) -> Result<(), PersistError> {
        let storage = self.writer()?;
        let mut tags = self.tags.lock().await;
        if let Some(storage) = storage {
            storage.put_tag(&tag).await?;
        }
        tags.push(tag);
        Ok(())
    }

    /// Replaces the tag that has the same id. `false` when there is none.
    pub async fn update_tag(&self, tag: Tag) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut tags = self.tags.lock().await;
        let Some(slot) = tags.iter_mut().find(|t| t.id == tag.id) else {
            return Ok(false);
        };
        if let Some(storage) = storage {
            storage.put_tag(&tag).await?;
        }
        *slot = tag;
        Ok(true)
    }

    /// Removes a tag. `false` when there is none.
    pub async fn delete_tag(&self, id: &str) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut tags = self.tags.lock().await;
        let Some(at) = tags.iter().position(|t| t.id == id) else {
            return Ok(false);
        };
        if let Some(storage) = storage {
            storage.delete_tag(id).await?;
        }
        tags.remove(at);
        Ok(true)
    }

    /// Persists a new folder to the vault (when open) and adds it to in-memory state.
    pub async fn add_folder(&self, folder: Folder) -> Result<(), PersistError> {
        let storage = self.writer()?;
        let mut folders = self.folders.lock().await;
        if let Some(storage) = storage {
            storage.put_folder(&folder).await?;
        }
        folders.push(folder);
        Ok(())
    }

    /// Replaces the folder that has the same id. `false` when there is none.
    pub async fn update_folder(&self, folder: Folder) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut folders = self.folders.lock().await;
        let Some(slot) = folders.iter_mut().find(|f| f.id == folder.id) else {
            return Ok(false);
        };
        if let Some(storage) = storage {
            storage.put_folder(&folder).await?;
        }
        *slot = folder;
        Ok(true)
    }

    /// Removes a folder. `false` when there is none.
    pub async fn delete_folder(&self, id: &str) -> Result<bool, PersistError> {
        let storage = self.writer()?;
        let mut folders = self.folders.lock().await;
        let Some(at) = folders.iter().position(|f| f.id == id) else {
            return Ok(false);
        };
        if let Some(storage) = storage {
            storage.delete_folder(id).await?;
        }
        folders.remove(at);
        Ok(true)
    }

    /// Tracks an active script runner task for cancellation/abort via `script_runner/stop`.
    pub async fn register_script_task(
        &self,
        task_id: String,
        cancel: watch::Sender<bool>,
        abort: AbortHandle,
    ) {
        self.script_tasks
            .lock()
            .await
            .insert(task_id, ScriptTaskHandle { cancel, abort });
    }

    /// Removes a finished or cancelled script runner task from tracking.
    pub async fn unregister_script_task(&self, task_id: &str) {
        self.script_tasks.lock().await.remove(task_id);
    }

    /// Cancels and aborts either the named script task or all active script tasks.
    pub async fn stop_script_tasks(&self, task_id: Option<&str>) -> usize {
        let handles: Vec<ScriptTaskHandle> = {
            let mut tasks = self.script_tasks.lock().await;
            if let Some(id) = task_id {
                tasks.remove(id).into_iter().collect()
            } else {
                tasks.drain().map(|(_, handle)| handle).collect()
            }
        };
        let count = handles.len();
        for handle in handles {
            if handle.cancel.send(true).is_err() {
                tracing::debug!("script task cancellation receiver already dropped");
            }
            handle.abort.abort();
        }
        count
    }

    /// Persists a new workspace to the vault (when open) and adds it to in-memory state.
    pub async fn add_workspace(&self, workspace: Workspace) -> Result<(), PersistError> {
        let storage = self.writer()?;
        let mut workspaces = self.workspaces.lock().await;
        if workspaces
            .iter()
            .any(|existing| existing.id == workspace.id)
        {
            return Err(PersistError::Failed(format!(
                "a workspace with the id {} already exists",
                workspace.id
            )));
        }
        if let Some(storage) = storage {
            storage.put_workspace(&workspace).await?;
        }
        workspaces.push(workspace);
        Ok(())
    }

    /// Validates and persists imported bookmarks, returning the stored bookmarks.
    pub async fn import_bookmarks(
        &self,
        default_profile_id: Option<&str>,
        items: Vec<BookmarkImportItem>,
    ) -> Result<Vec<Bookmark>, BookmarkError> {
        let storage = self.writer()?;
        let profile_ids: std::collections::HashSet<String> = {
            let profiles = self.profiles.lock().await;
            profiles.iter().map(|p| p.id.clone()).collect()
        };

        let mut validated = Vec::with_capacity(items.len());
        for item in items {
            let profile_id = item
                .profile_id
                .as_deref()
                .or(default_profile_id)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    BookmarkError::Invalid("Bookmark must specify a valid profile_id".to_owned())
                })?
                .to_owned();
            if !profile_ids.contains(&profile_id) {
                return Err(BookmarkError::NotFound(format!(
                    "Profile not found: {profile_id}"
                )));
            }
            let title = item.title.trim();
            if title.is_empty() {
                return Err(BookmarkError::Invalid(
                    "Bookmark title must not be empty".to_owned(),
                ));
            }
            let url = item.url.trim();
            let parsed = reqwest::Url::parse(url).map_err(|error| BookmarkError::InvalidUrl {
                url: url.to_owned(),
                source: Box::new(error),
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(BookmarkError::Invalid(format!(
                    "Bookmark URL must use http or https: {url:?}"
                )));
            }
            let id = item
                .id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map_or_else(|| Uuid::new_v4().to_string(), ToOwned::to_owned);
            let folder = item
                .folder
                .as_deref()
                .map(str::trim)
                .filter(|f| !f.is_empty())
                .map(ToOwned::to_owned);
            validated.push(Bookmark {
                id,
                profile_id,
                title: title.to_owned(),
                url: parsed.to_string(),
                folder,
            });
        }

        let mut bookmarks = self.bookmarks.lock().await;
        for bookmark in &validated {
            if let Some(storage) = storage {
                storage.put_bookmark(bookmark).await?;
            }
            if let Some(slot) = bookmarks
                .iter_mut()
                .find(|existing| existing.id == bookmark.id)
            {
                *slot = bookmark.clone();
            } else {
                bookmarks.push(bookmark.clone());
            }
        }
        Ok(validated)
    }

    /// Returns stored bookmarks, optionally filtered to `profile_id`.
    pub async fn export_bookmarks(
        &self,
        profile_id: Option<&str>,
    ) -> Result<Vec<Bookmark>, PersistError> {
        self.ensure_storage()?;
        let bookmarks = self.bookmarks.lock().await;
        let filter = profile_id.map(str::trim).filter(|id| !id.is_empty());
        Ok(match filter {
            Some(pid) => bookmarks
                .iter()
                .filter(|b| b.profile_id == pid)
                .cloned()
                .collect(),
            None => bookmarks.clone(),
        })
    }

    /// Persists updated authentication state (user credentials / TOTP secret) to the vault.
    pub async fn save_auth(&self, auth: StoredAuth) -> Result<(), PersistError> {
        let storage = self.writer()?;
        let mut slot = self.auth.lock().await;
        if let Some(storage) = storage {
            storage.put_auth(&auth).await?;
        }
        *slot = auth;
        Ok(())
    }
}

/// The operating system this machine runs.
fn host_os() -> OsType {
    if cfg!(target_os = "macos") {
        OsType::Macos
    } else if cfg!(target_os = "windows") {
        OsType::Windows
    } else {
        OsType::Linux
    }
}

/// Mask for the 53-bit integer precision limit of JavaScript `Number`.
const JS_SAFE_SEED_MASK: u64 = (1 << 53) - 1;
/// Default loopback HTTP port for the local profile manager API.
const DEFAULT_API_PORT: u16 = 45001;

/// A random seed of 53 bits, the most a JavaScript number holds exactly, so
/// the window can show it and send it back unchanged.
fn random_seed() -> Result<u64, PersistError> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| {
        PersistError::Failed("the operating system could not supply a random seed".to_owned())
    })?;
    Ok(u64::from_le_bytes(bytes) & JS_SAFE_SEED_MASK)
}

/// Mints a 256-bit API token as hex.
///
/// Built from two v4 UUIDs, whose random bytes come from the operating
/// system's cryptographically secure generator.
fn generate_api_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn next_api_port() -> u16 {
    DEFAULT_API_PORT
}

pub fn make_session_id() -> String {
    Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::NewProfile;
    use crate::passphrase::memory::MemorySecretStore;
    use crate::storage::{LoadedData, open_storage};

    const FAKE_PASSPHRASE: &str = "fake-passphrase-for-tests";

    fn new_profile(id: &str, name: &str) -> Profile {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": name,
            "container_url": "http://localhost:4444",
        }))
        .expect("deserialize JSON value");
        Profile::from_new(id.to_owned(), new).expect("construct profile from input")
    }

    async fn vault_state(dir: &std::path::Path) -> AppState {
        let keychain = MemorySecretStore::empty();
        let opened = open_storage(dir, Some(FAKE_PASSPHRASE), &keychain).await;
        assert!(matches!(opened.state, StorageState::Ready { .. }));
        AppState::from_opened(opened)
    }

    #[tokio::test]
    async fn the_vault_is_written_before_the_list_so_a_failed_write_changes_nothing() {
        let dir = tempfile::tempdir().expect("create temp directory");
        let state = vault_state(dir.path()).await;
        let before = state.profiles.lock().await.len();

        // Exceed the vault's 256-byte id cap so persistence fails before mutating the list.
        let error = state
            .add_profile(new_profile(&"x".repeat(300), "Too long"))
            .await
            .expect_err("add profile should fail");

        assert!(matches!(error, PersistError::Failed(_)), "{error}");
        assert_eq!(state.profiles.lock().await.len(), before);
    }

    #[tokio::test]
    async fn the_same_os_and_seed_give_the_same_coherent_identity() {
        let state = AppState::new();
        state
            .add_profile(new_profile("a", "A"))
            .await
            .expect("add profile to store");
        state
            .add_profile(new_profile("b", "B"))
            .await
            .expect("add profile to store");
        let request = RandomizeRequest {
            os: Some(OsType::Macos),
            seed: Some(7),
        };

        let first = state
            .randomize_fingerprint("a", request.clone())
            .await
            .expect("randomize fingerprint")
            .expect("randomized profile should be present");
        let second = state
            .randomize_fingerprint("b", request)
            .await
            .expect("randomize fingerprint")
            .expect("randomized profile should be present");

        let fingerprint = first
            .profile
            .fingerprint
            .as_ref()
            .expect("expected Some value");
        assert!(fingerprint.validate().is_coherent());
        assert_eq!(first.profile.fingerprint, second.profile.fingerprint);
        assert_eq!((first.os, first.seed), (OsType::Macos, 7));
        assert_eq!(
            state.profiles.lock().await[0].fingerprint,
            first.profile.fingerprint,
            "the stored profile must carry the new identity"
        );
    }

    #[tokio::test]
    async fn without_a_request_this_machines_os_and_a_fresh_seed_are_used() {
        let state = AppState::new();
        state
            .add_profile(new_profile("a", "A"))
            .await
            .expect("add profile to store");

        let first = state
            .randomize_fingerprint("a", RandomizeRequest::default())
            .await
            .expect("randomize fingerprint")
            .expect("randomized profile should be present");
        let second = state
            .randomize_fingerprint("a", RandomizeRequest::default())
            .await
            .expect("randomize fingerprint")
            .expect("randomized profile should be present");

        assert_eq!(first.os, host_os());
        assert_ne!(first.seed, second.seed, "each request draws its own seed");
        for seed in [first.seed, second.seed] {
            assert!(seed < 1 << 53, "{seed} would lose digits in JavaScript");
        }
    }

    #[tokio::test]
    async fn a_randomized_identity_survives_the_vault() {
        let dir = tempfile::tempdir().expect("create temp directory");
        let state = vault_state(dir.path()).await;
        state
            .add_profile(new_profile("a", "A"))
            .await
            .expect("add profile to store");
        let randomized = state
            .randomize_fingerprint(
                "a",
                RandomizeRequest {
                    os: Some(OsType::Windows),
                    seed: Some(99),
                },
            )
            .await
            .expect("randomize fingerprint")
            .expect("randomized profile should be present");
        drop(state);

        let reopened = vault_state(dir.path()).await;

        let profiles = reopened.profiles.lock().await;
        let stored = profiles
            .iter()
            .find(|p| p.id == "a")
            .expect("matching item should exist");
        assert_eq!(stored.fingerprint, randomized.profile.fingerprint);
    }

    #[tokio::test]
    async fn randomizing_a_missing_profile_finds_nothing() {
        let state = AppState::new();

        let outcome = state
            .randomize_fingerprint("ghost", RandomizeRequest::default())
            .await;

        assert_eq!(
            outcome.expect("outcome should succeed").map(|r| r.seed),
            None
        );
    }

    #[tokio::test]
    async fn an_unavailable_store_refuses_to_randomize() {
        let state = AppState::from_opened(Opened {
            state: StorageState::Unavailable {
                message: "locked".to_owned(),
            },
            data: LoadedData::default(),
        });

        let error = state
            .randomize_fingerprint("a", RandomizeRequest::default())
            .await
            .expect_err("randomize fingerprint should fail");

        assert_eq!(error, PersistError::Unavailable("locked".to_owned()));
    }

    #[tokio::test]
    async fn a_second_profile_with_the_same_id_is_refused() {
        let state = AppState::new();
        state
            .add_profile(new_profile("same", "First"))
            .await
            .expect("add profile to store");

        let error = state
            .add_profile(new_profile("same", "Second"))
            .await
            .expect_err("add profile should fail");

        assert!(matches!(error, PersistError::Failed(_)), "{error}");
        let profiles = state.profiles.lock().await;
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "First");
    }

    #[tokio::test]
    async fn updating_or_deleting_something_missing_reports_false_and_writes_nothing() {
        let dir = tempfile::tempdir().expect("create temp directory");
        let state = vault_state(dir.path()).await;

        assert!(
            !state
                .update_profile(new_profile("ghost", "Ghost"))
                .await
                .expect("update profile")
        );
        assert!(!state.delete_profile("ghost").await.expect("delete profile"));
        assert!(
            !state
                .delete_tag("ghost")
                .await
                .expect("delete tag should succeed")
        );
        assert!(
            !state
                .delete_folder("ghost")
                .await
                .expect("delete folder should succeed")
        );

        drop(state);
        let again = vault_state(dir.path()).await;
        assert!(again.profiles.lock().await.iter().all(|p| p.id != "ghost"));
    }

    #[tokio::test]
    async fn an_unavailable_store_refuses_every_change() {
        let state = AppState::from_opened(Opened {
            state: StorageState::Unavailable {
                message: "locked".to_owned(),
            },
            data: LoadedData::default(),
        });

        let unavailable = PersistError::Unavailable("locked".to_owned());
        assert_eq!(state.ensure_storage(), Err(unavailable.clone()));
        assert_eq!(
            state.add_profile(new_profile("p", "P")).await,
            Err(unavailable.clone())
        );
        assert_eq!(
            state.update_profile(new_profile("p", "P")).await,
            Err(unavailable.clone())
        );
        assert_eq!(state.delete_profile("p").await, Err(unavailable));
        assert!(state.profiles.lock().await.is_empty());
        assert!(!state.storage_status().ok);
    }

    #[tokio::test]
    async fn script_task_stop_cancels_and_aborts_active_tasks() {
        let state = AppState::new();
        let (tx1, mut rx1) = watch::channel(false);
        let handle1 = tokio::spawn(std::future::pending::<()>());
        let (tx2, mut rx2) = watch::channel(false);
        let handle2 = tokio::spawn(std::future::pending::<()>());

        state
            .register_script_task("task-1".into(), tx1, handle1.abort_handle())
            .await;
        state
            .register_script_task("task-2".into(), tx2, handle2.abort_handle())
            .await;

        assert_eq!(state.stop_script_tasks(Some("unknown")).await, 0);
        assert_eq!(state.stop_script_tasks(Some("task-1")).await, 1);
        assert!(*rx1.borrow_and_update());
        assert!(
            handle1
                .await
                .expect_err("handle1 task should fail")
                .is_cancelled()
        );
        assert!(!*rx2.borrow());

        assert_eq!(state.stop_script_tasks(None).await, 1);
        assert!(*rx2.borrow_and_update());
        assert!(
            handle2
                .await
                .expect_err("handle2 task should fail")
                .is_cancelled()
        );
        assert_eq!(state.stop_script_tasks(None).await, 0);
    }

    #[tokio::test]
    async fn bookmarks_and_workspaces_persist_in_vault_and_reject_bad_inputs() {
        let dir = tempfile::tempdir().expect("create temp directory");
        let state = vault_state(dir.path()).await;
        state
            .add_profile(new_profile("p1", "Profile 1"))
            .await
            .expect("add profile to store");

        let ws = Workspace {
            id: "ws-1".into(),
            name: "Research".into(),
        };
        state
            .add_workspace(ws.clone())
            .await
            .expect("add workspace should succeed");

        let imported = state
            .import_bookmarks(
                Some("p1"),
                vec![BookmarkImportItem {
                    id: Some("bm-1".into()),
                    profile_id: None,
                    title: "Example".into(),
                    url: "https://example.com".into(),
                    folder: Some("General".into()),
                }],
            )
            .await
            .expect("import bookmarks should succeed");
        assert_eq!(imported.len(), 1);

        let bad_url = state
            .import_bookmarks(
                Some("p1"),
                vec![BookmarkImportItem {
                    id: None,
                    profile_id: None,
                    title: "XSS".into(),
                    url: "javascript:alert(1)".into(),
                    folder: None,
                }],
            )
            .await
            .expect_err("import bookmarks should fail");
        assert!(matches!(bad_url, BookmarkError::Invalid(_)));

        drop(state);
        let reopened = vault_state(dir.path()).await;
        assert!(reopened.workspaces.lock().await.contains(&ws));
        let exported = reopened
            .export_bookmarks(Some("p1"))
            .await
            .expect("export bookmarks should succeed");
        assert_eq!(exported, imported);
    }

    #[tokio::test]
    async fn close_session_persists_pure_cdp_cookies_into_vault() {
        let dir = tempfile::tempdir().expect("create temp directory");
        let state = vault_state(dir.path()).await;
        let profile: Profile = serde_json::from_value(serde_json::json!({
            "id": "p-cdp",
            "name": "Direct CDP",
            "engine": "PureCdp",
            "headless": true
        }))
        .expect("deserialize JSON value");
        state
            .add_profile(profile.clone())
            .await
            .expect("add profile to store");

        let (browser, mock) = seleniumbase_rs::sb_cdp::Browser::new_mocked();
        mock.reply(
            "Target.createBrowserContext",
            serde_json::json!({ "browserContextId": "CTX_PERSIST" }),
        );
        mock.reply(
            "Target.getTargetInfo",
            serde_json::json!({ "targetInfo": { "browserContextId": "CTX_PERSIST" } }),
        );
        mock.reply(
            "Network.getAllCookies",
            serde_json::json!({
                "cookies": [{
                    "name": "auth",
                    "value": "persisted-jwt",
                    "domain": "example.com",
                    "path": "/",
                    "httpOnly": true,
                    "secure": true,
                    "sameSite": "Lax"
                }]
            }),
        );

        let config = crate::models::build_config(&profile).expect("build configuration");
        let cdp_session =
            crate::session::PureCdpSession::start_for_browser(browser, &profile, &config, None)
                .await
                .expect("PureCdpSession::start_for_browser should succeed");
        let sid = make_session_id();
        state
            .sessions
            .lock()
            .await
            .insert(sid.clone(), Session::PureCdp(Box::new(cdp_session)));
        state.session_info.lock().await.insert(
            sid.clone(),
            SessionInfo {
                session_id: sid.clone(),
                profile_id: profile.id.clone(),
                profile_name: profile.name.clone(),
                container_url: String::new(),
                engine: crate::models::Engine::PureCdp,
            },
        );

        assert!(
            state
                .close_session(&sid)
                .await
                .expect("close session should succeed")
        );
        drop(state);

        let reopened = vault_state(dir.path()).await;
        let profiles = reopened.profiles.lock().await;
        let saved = profiles
            .iter()
            .find(|p| p.id == "p-cdp")
            .expect("matching item should exist");
        assert_eq!(saved.cookies.len(), 1);
        assert_eq!(saved.cookies[0].name, "auth");
        assert_eq!(saved.cookies[0].value, "persisted-jwt");
    }
}
