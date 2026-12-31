//! Local browser core discovery and managed core cache management.

use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use seleniumbase_rs::Browser;
use seleniumbase_rs::browser::binaries::{self, Platform};
use seleniumbase_rs::undetected::patcher::find_system_chrome;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::io::{AsyncWriteExt as _, BufWriter};

const MANIFEST_FILE: &str = "core.json";

/// Browser kinds probed when discovering system-installed browser cores.
///
/// `Chromium` precedes `Chrome` so a system that only has Chromium installed
/// claims its canonical path as `system-chromium` before `find_system_chrome`
/// falls back to Chromium.
const SYSTEM_BROWSERS: [Browser; 9] = [
    Browser::Chromium,
    Browser::Chrome,
    Browser::Edge,
    Browser::Firefox,
    Browser::Brave,
    Browser::Opera,
    Browser::Vivaldi,
    Browser::Comet,
    Browser::Safari,
];
const CORE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

static DOWNLOAD_CLIENT: LazyLock<Option<reqwest::Client>> = LazyLock::new(|| {
    seleniumbase_rs::install_tls_provider();
    match reqwest::Client::builder()
        .timeout(CORE_DOWNLOAD_TIMEOUT)
        .build()
    {
        Ok(client) => Some(client),
        Err(error) => {
            tracing::warn!(error = %error, "failed to initialize shared browser core download client");
            None
        }
    }
});

async fn remove_partial_download(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %error, "failed to remove incomplete browser core download");
    }
}

/// Origin of a discovered browser core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BrowserCoreSource {
    System,
    Managed,
}

/// A locally available or managed browser binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BrowserCore {
    pub id: String,
    #[specta(type = String)]
    pub path: PathBuf,
    pub kind: String,
    pub source: BrowserCoreSource,
}

/// Errors returned while discovering, registering, downloading, or deleting browser cores.
#[derive(Debug)]
pub enum BrowserCoreError {
    InvalidId(String),
    InvalidPath(String),
    InvalidUrl {
        message: String,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    Forbidden(String),
    NotFound(String),
    Unavailable(String),
    BadStatus {
        status: u16,
    },
    Io(io::Error),
    Http(reqwest::Error),
    Serde(serde_json::Error),
}

impl BrowserCoreError {
    fn invalid_url(
        message: impl Into<String>,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self::InvalidUrl {
            message: message.into(),
            source,
        }
    }
}

impl fmt::Display for BrowserCoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(msg)
            | Self::InvalidPath(msg)
            | Self::Forbidden(msg)
            | Self::NotFound(msg)
            | Self::Unavailable(msg) => f.write_str(msg),
            Self::InvalidUrl {
                message,
                source: Some(source),
            } => write!(f, "{message}: {source}"),
            Self::InvalidUrl {
                message,
                source: None,
            } => f.write_str(message),
            Self::BadStatus { status } => {
                write!(f, "Browser core download failed with HTTP {status}")
            }
            Self::Io(error) => write!(f, "Browser core filesystem error: {error}"),
            Self::Http(error) => write!(f, "Browser core download failed: {error}"),
            Self::Serde(error) => write!(f, "Invalid browser core manifest: {error}"),
        }
    }
}

impl std::error::Error for BrowserCoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidUrl { source, .. } => source
                .as_deref()
                .map(|error| error as &(dyn std::error::Error + 'static)),
            Self::Io(error) => Some(error),
            Self::Http(error) => Some(error),
            Self::Serde(error) => Some(error),
            Self::InvalidId(_)
            | Self::InvalidPath(_)
            | Self::Forbidden(_)
            | Self::NotFound(_)
            | Self::Unavailable(_)
            | Self::BadStatus { .. } => None,
        }
    }
}

impl From<io::Error> for BrowserCoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<reqwest::Error> for BrowserCoreError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error)
    }
}

impl From<serde_json::Error> for BrowserCoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Serde(error)
    }
}

/// Validates a managed browser core identifier, rejecting empty strings and path traversal.
///
/// # Errors
///
/// Returns [`BrowserCoreError::InvalidId`] if `id` is empty, starts with `.`, contains path
/// separators or `..`, or contains characters outside ASCII alphanumerics, `.`, `_`, and `-`.
pub fn validate_core_id(id: &str) -> Result<&str, BrowserCoreError> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(BrowserCoreError::InvalidId(format!(
            "Invalid browser core id: {id:?}"
        )));
    }
    Ok(trimmed)
}

/// Scans standard OS locations and `PATH` for locally installed browser executables
/// using [`seleniumbase_rs::browser::binaries`] (and [`find_system_chrome`] for Chrome).
pub fn discover_system_cores() -> Vec<BrowserCore> {
    let mut found = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut seen_ids = HashSet::new();

    for (browser, candidates) in
        system_candidates_for(Platform::current(), &|name| std::env::var(name).ok())
    {
        let kind = browser.as_str();
        let base_id = format!("system-{kind}");
        for path in candidates {
            try_push_system_core(
                &base_id,
                kind,
                &path,
                &mut seen_paths,
                &mut seen_ids,
                &mut found,
            );
        }
    }

    for browser in SYSTEM_BROWSERS {
        let kind = browser.as_str();
        let base_id = format!("system-{kind}");
        if let Some(located) = binaries::locate(browser) {
            try_push_system_core(
                &base_id,
                kind,
                &located,
                &mut seen_paths,
                &mut seen_ids,
                &mut found,
            );
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for browser in SYSTEM_BROWSERS {
                let kind = browser.as_str();
                let base_id = format!("system-{kind}");
                for bin in binaries::path_names(browser) {
                    let candidate = dir.join(bin);
                    try_push_system_core(
                        &base_id,
                        kind,
                        &candidate,
                        &mut seen_paths,
                        &mut seen_ids,
                        &mut found,
                    );
                }
            }
        }
    }

    // `seleniumbase_rs::browser::binaries` does not yet include `Browser::Chrome`
    // in `install_locations`/`path_names`, so probe via `find_system_chrome()`.
    // Probing after `Browser::Chromium` ensures a Chromium-only host keeps the
    // canonical path labeled as `system-chromium` via `seen_paths` deduplication.
    if let Some(chrome) = find_system_chrome() {
        try_push_system_core(
            "system-chrome",
            Browser::Chrome.as_str(),
            &chrome,
            &mut seen_paths,
            &mut seen_ids,
            &mut found,
        );
    }

    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// Async wrapper around [`discover_system_cores`] that offloads filesystem probes off the runtime worker.
pub async fn discover_system_cores_async() -> Vec<BrowserCore> {
    match tokio::task::spawn_blocking(discover_system_cores).await {
        Ok(cores) => cores,
        Err(error) => {
            tracing::warn!(error = %error, "system browser core discovery task failed");
            Vec::new()
        }
    }
}

fn try_push_system_core(
    base_id: &str,
    kind: &str,
    path: &Path,
    seen_paths: &mut HashSet<PathBuf>,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<BrowserCore>,
) {
    if !is_executable_file(path) {
        return;
    }
    let canonical = match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::debug!(
                path = %path.display(),
                error = %error,
                "skipping browser core candidate that could not be canonicalized"
            );
            return;
        }
    };
    if !seen_paths.insert(canonical.clone()) {
        return;
    }
    let mut id = base_id.to_owned();
    let mut suffix = 2_usize;
    while !seen_ids.insert(id.clone()) {
        id = format!("{base_id}-{suffix}");
        suffix += 1;
    }
    out.push(BrowserCore {
        id,
        path: canonical,
        kind: kind.to_owned(),
        source: BrowserCoreSource::System,
    });
}

fn system_candidates_for(
    platform: Option<Platform>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<(Browser, Vec<PathBuf>)> {
    let Some(platform) = platform else {
        return Vec::new();
    };
    SYSTEM_BROWSERS
        .into_iter()
        .map(|browser| (browser, binaries::install_locations(browser, platform, env)))
        .filter(|(_, paths)| !paths.is_empty())
        .collect()
}

/// Lists valid managed cores registered or installed under `cores_dir`.
///
/// # Errors
///
/// Returns [`BrowserCoreError::Io`] if `cores_dir` cannot be read.
pub async fn list_managed_cores(cores_dir: &Path) -> Result<Vec<BrowserCore>, BrowserCoreError> {
    if !tokio::fs::try_exists(cores_dir).await? {
        return Ok(Vec::new());
    }
    let mut entries = tokio::fs::read_dir(cores_dir).await?;
    let mut cores = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let file_type = entry.file_type().await?;
        if !file_type.is_dir() {
            continue;
        }
        let dir_name = entry.file_name();
        let Some(name) = dir_name.to_str() else {
            continue;
        };
        if validate_core_id(name).is_err() {
            continue;
        }
        let manifest_path = entry.path().join(MANIFEST_FILE);
        if !tokio::fs::try_exists(&manifest_path).await? {
            continue;
        }
        let bytes = tokio::fs::read(&manifest_path).await?;
        let core: BrowserCore = serde_json::from_slice(&bytes)?;
        if is_executable_file_async(&core.path).await {
            cores.push(core);
        }
    }
    cores.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(cores)
}

/// Resolves a browser core identifier against managed cores under `cores_dir`
/// and discovered system browser cores.
///
/// # Errors
///
/// Returns [`BrowserCoreError::InvalidId`] if `core_id` is invalid,
/// [`BrowserCoreError::NotFound`] if no executable core matches `core_id`,
/// or [`BrowserCoreError::Io`] / [`BrowserCoreError::Serde`] if reading `cores_dir` fails.
pub async fn resolve_core_executable(
    cores_dir: Option<&Path>,
    core_id: &str,
) -> Result<BrowserCore, BrowserCoreError> {
    let id = validate_core_id(core_id)?;
    if let Some(dir) = cores_dir
        && let Some(core) = list_managed_cores(dir)
            .await?
            .into_iter()
            .find(|core| core.id == id)
    {
        return Ok(core);
    }
    if let Some(core) = discover_system_cores_async()
        .await
        .into_iter()
        .find(|core| core.id == id)
    {
        return Ok(core);
    }
    Err(BrowserCoreError::NotFound(format!(
        "Browser core {id:?} was not found"
    )))
}

/// Registers and validates an existing local browser core binary under `cores_dir/<id>`.
///
/// # Errors
///
/// Returns an error if `id` is invalid or collides with a system core, `binary_path` contains
/// parent-directory traversal or is not an executable file, or writing the manifest fails.
pub async fn register_local_core(
    cores_dir: &Path,
    system_cores: &[BrowserCore],
    id: &str,
    kind: Option<&str>,
    binary_path: &Path,
) -> Result<BrowserCore, BrowserCoreError> {
    let id = validate_core_id(id)?;
    if system_cores.iter().any(|core| core.id == id) {
        return Err(BrowserCoreError::Forbidden(format!(
            "Core id {id:?} conflicts with a system-installed browser core"
        )));
    }
    validate_binary_path(binary_path)?;
    if !is_executable_file_async(binary_path).await {
        return Err(BrowserCoreError::InvalidPath(format!(
            "Browser core binary does not exist or is not executable: {}",
            binary_path.display()
        )));
    }
    let canonical = tokio::fs::canonicalize(binary_path).await?;
    let resolved_kind = resolve_kind(kind, id);
    let core = BrowserCore {
        id: id.to_owned(),
        path: canonical,
        kind: resolved_kind,
        source: BrowserCoreSource::Managed,
    };
    write_manifest(cores_dir, &core).await?;
    Ok(core)
}

/// Downloads a browser core artifact from `url` into `cores_dir/<id>` and registers it.
///
/// # Errors
///
/// Returns an error if `id` or `url` is invalid, the network request fails or returns a non-2xx
/// status, or writing the downloaded binary fails.
pub async fn download_core(
    cores_dir: &Path,
    system_cores: &[BrowserCore],
    id: &str,
    kind: Option<&str>,
    url: &str,
) -> Result<BrowserCore, BrowserCoreError> {
    let id = validate_core_id(id)?;
    if system_cores.iter().any(|core| core.id == id) {
        return Err(BrowserCoreError::Forbidden(format!(
            "Core id {id:?} conflicts with a system-installed browser core"
        )));
    }
    let parsed = reqwest::Url::parse(url.trim()).map_err(|error| {
        BrowserCoreError::invalid_url("Invalid download URL", Some(Box::new(error)))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(BrowserCoreError::invalid_url(
            "Browser core download URL must use http or https with a host",
            None,
        ));
    }

    let owned_client;
    let client = match DOWNLOAD_CLIENT.as_ref() {
        Some(shared) => shared,
        None => {
            seleniumbase_rs::install_tls_provider();
            owned_client = reqwest::Client::builder()
                .timeout(CORE_DOWNLOAD_TIMEOUT)
                .build()?;
            &owned_client
        }
    };
    let mut response = client.get(parsed.clone()).send().await?;
    if !response.status().is_success() {
        return Err(BrowserCoreError::BadStatus {
            status: response.status().as_u16(),
        });
    }

    let target_dir = cores_dir.join(id);
    tokio::fs::create_dir_all(&target_dir).await?;
    let file_name = sanitized_download_filename(&parsed, id);
    let binary_path = target_dir.join(file_name);
    let file = tokio::fs::File::create(&binary_path).await?;
    let mut writer = BufWriter::new(file);
    let mut total_bytes = 0usize;
    let stream_result: Result<(), BrowserCoreError> = async {
        while let Some(chunk) = response.chunk().await? {
            if chunk.is_empty() {
                continue;
            }
            writer.write_all(&chunk).await?;
            total_bytes = total_bytes.saturating_add(chunk.len());
        }
        writer.flush().await?;
        Ok(())
    }
    .await;
    drop(writer);
    if let Err(error) = stream_result {
        remove_partial_download(&binary_path).await;
        return Err(error);
    }
    if total_bytes == 0 {
        remove_partial_download(&binary_path).await;
        return Err(BrowserCoreError::Unavailable(
            "Downloaded browser core payload is empty".to_owned(),
        ));
    }
    set_executable(&binary_path).await?;
    let canonical = tokio::fs::canonicalize(&binary_path).await?;

    let core = BrowserCore {
        id: id.to_owned(),
        path: canonical,
        kind: resolve_kind(kind, id),
        source: BrowserCoreSource::Managed,
    };
    write_manifest(cores_dir, &core).await?;
    Ok(core)
}

/// Deletes a managed browser core directory from `cores_dir`, refusing system cores and traversal.
///
/// # Errors
///
/// Returns [`BrowserCoreError::InvalidId`] on invalid/traversal ids,
/// [`BrowserCoreError::Forbidden`] for system-installed cores, [`BrowserCoreError::NotFound`] if
/// the managed core directory does not exist, or [`BrowserCoreError::Io`] on removal failure.
pub async fn delete_managed_core(
    cores_dir: &Path,
    system_cores: &[BrowserCore],
    id: &str,
) -> Result<(), BrowserCoreError> {
    let id = validate_core_id(id)?;
    if system_cores.iter().any(|core| core.id == id) {
        return Err(BrowserCoreError::Forbidden(format!(
            "Cannot delete system-installed browser core {id:?}"
        )));
    }
    let candidate = cores_dir.join(id);
    if !tokio::fs::try_exists(&candidate).await? {
        return Err(BrowserCoreError::NotFound(format!(
            "Managed browser core {id:?} not found"
        )));
    }
    let canon_root = tokio::fs::canonicalize(cores_dir).await?;
    let canon_target = tokio::fs::canonicalize(&candidate).await?;
    if canon_target == canon_root || !canon_target.starts_with(&canon_root) {
        return Err(BrowserCoreError::InvalidId(format!(
            "Refusing to delete outside managed browser cores directory: {id:?}"
        )));
    }
    tokio::fs::remove_dir_all(&canon_target).await?;
    Ok(())
}

async fn write_manifest(cores_dir: &Path, core: &BrowserCore) -> Result<(), BrowserCoreError> {
    let core_dir = cores_dir.join(&core.id);
    tokio::fs::create_dir_all(&core_dir).await?;
    let manifest_path = core_dir.join(MANIFEST_FILE);
    let json = serde_json::to_vec_pretty(core)?;
    tokio::fs::write(&manifest_path, json).await?;
    Ok(())
}

fn validate_binary_path(path: &Path) -> Result<(), BrowserCoreError> {
    let text = path.to_string_lossy();
    if text.trim().is_empty()
        || text.contains('\0')
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(BrowserCoreError::InvalidPath(
            "Browser core binary path must be non-empty and must not contain '..'".to_owned(),
        ));
    }
    Ok(())
}

fn resolve_kind(kind: Option<&str>, id: &str) -> String {
    if let Some(kind) = kind.map(str::trim).filter(|k| !k.is_empty()) {
        return kind.to_ascii_lowercase();
    }
    let lower = id.to_ascii_lowercase();
    for browser in SYSTEM_BROWSERS {
        let known = browser.as_str();
        if lower.contains(known) {
            return known.to_owned();
        }
    }
    "custom".to_owned()
}

fn sanitized_download_filename(url: &reqwest::Url, fallback: &str) -> String {
    let candidate = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .map(str::trim)
        .filter(|segment| {
            !segment.is_empty()
                && *segment != "."
                && *segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
    candidate.unwrap_or(fallback).to_owned()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    metadata_is_executable(&meta)
}

async fn is_executable_file_async(path: &Path) -> bool {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    metadata_is_executable(&meta)
}

fn metadata_is_executable(meta: &std::fs::Metadata) -> bool {
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

async fn set_executable(path: &Path) -> Result<(), BrowserCoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = tokio::fs::metadata(path).await?.permissions();
        perms.set_mode(0o755);
        tokio::fs::set_permissions(path, perms).await?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_fake_executable(dir: &Path, name: &str) -> PathBuf {
        let bin = dir.join(name);
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write test file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = std::fs::metadata(&bin)
                .expect("read file metadata")
                .permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).expect("set file permissions");
        }
        bin
    }

    #[test]
    fn core_id_validation_rejects_traversal_and_special_characters() {
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "../escape",
            "a/b",
            "a\\b",
            ".hidden",
            "chrome..120",
            "bad\0id",
            "bad id",
        ] {
            assert!(
                validate_core_id(bad).is_err(),
                "expected invalid id rejection for {bad:?}"
            );
        }
        for good in ["chrome-131", "custom_core.1", "edge-beta"] {
            assert_eq!(
                validate_core_id(good).expect("validate core id should succeed"),
                good
            );
        }
    }

    #[tokio::test]
    async fn managed_core_register_list_and_delete_round_trip() {
        let root = tempfile::tempdir().expect("create temp directory");
        let cores_dir = root.path().join("browser_cores");
        let bin = create_fake_executable(root.path(), "mock-chrome");

        let core = register_local_core(&cores_dir, &[], "custom-chrome", Some("Chrome"), &bin)
            .await
            .expect("register local core should succeed");
        assert_eq!(core.id, "custom-chrome");
        assert_eq!(core.kind, "chrome");
        assert_eq!(core.source, BrowserCoreSource::Managed);

        let listed = list_managed_cores(&cores_dir)
            .await
            .expect("list managed browser cores");
        assert_eq!(listed, vec![core]);

        delete_managed_core(&cores_dir, &[], "custom-chrome")
            .await
            .expect("delete managed browser core");
        assert!(
            list_managed_cores(&cores_dir)
                .await
                .expect("list managed browser cores")
                .is_empty()
        );
        assert!(!cores_dir.join("custom-chrome").exists());
    }

    #[tokio::test]
    async fn delete_refuses_system_cores_and_missing_or_traversal_ids() {
        let root = tempfile::tempdir().expect("create temp directory");
        let cores_dir = root.path().join("browser_cores");
        let system_cores = vec![BrowserCore {
            id: "system-chrome".into(),
            path: PathBuf::from("/usr/bin/google-chrome"),
            kind: "chrome".into(),
            source: BrowserCoreSource::System,
        }];

        let forbidden = delete_managed_core(&cores_dir, &system_cores, "system-chrome")
            .await
            .expect_err("delete managed core should fail");
        assert!(matches!(forbidden, BrowserCoreError::Forbidden(_)));

        let traversal = delete_managed_core(&cores_dir, &system_cores, "../etc")
            .await
            .expect_err("delete managed core should fail");
        assert!(matches!(traversal, BrowserCoreError::InvalidId(_)));

        let missing = delete_managed_core(&cores_dir, &system_cores, "nonexistent")
            .await
            .expect_err("delete managed core should fail");
        assert!(matches!(missing, BrowserCoreError::NotFound(_)));
    }

    #[tokio::test]
    async fn register_rejects_missing_or_traversal_binary_paths() {
        let root = tempfile::tempdir().expect("create temp directory");
        let cores_dir = root.path().join("browser_cores");

        let missing = root.path().join("does-not-exist");
        assert!(matches!(
            register_local_core(&cores_dir, &[], "missing-core", None, &missing).await,
            Err(BrowserCoreError::InvalidPath(_))
        ));

        let traversal = PathBuf::from("../mock-chrome");
        assert!(matches!(
            register_local_core(&cores_dir, &[], "traversal-core", None, &traversal).await,
            Err(BrowserCoreError::InvalidPath(_))
        ));
    }

    #[tokio::test]
    async fn download_core_rejects_bad_urls_and_reports_unreachable_endpoints() {
        let root = tempfile::tempdir().expect("create temp directory");
        let cores_dir = root.path().join("browser_cores");

        assert!(matches!(
            download_core(&cores_dir, &[], "bad-scheme", None, "file:///etc/passwd").await,
            Err(BrowserCoreError::InvalidUrl { .. })
        ));

        // Bind an ephemeral port and drop the listener immediately so connection is refused cleanly.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test TCP listener");
        let port = listener
            .local_addr()
            .expect("read local socket address")
            .port();
        drop(listener);
        let url = format!("http://127.0.0.1:{port}/chrome.tar.gz");
        let err = download_core(&cores_dir, &[], "offline-core", None, &url)
            .await
            .expect_err("download core should fail");
        assert!(matches!(err, BrowserCoreError::Http(_)), "{err}");
    }

    #[test]
    fn system_candidates_delegate_to_seleniumbase_binaries() {
        let no_env = |_: &str| -> Option<String> { None };
        let win_env = |name: &str| -> Option<String> {
            match name {
                "LOCALAPPDATA" => Some(r"C:\Users\demo\AppData\Local".to_owned()),
                "PROGRAMFILES" => Some(r"C:\Program Files".to_owned()),
                _ => None,
            }
        };
        let no_env_fn: &dyn Fn(&str) -> Option<String> = &no_env;
        let win_env_fn: &dyn Fn(&str) -> Option<String> = &win_env;

        for (platform, env) in [
            (Platform::MacOs, no_env_fn),
            (Platform::Linux, no_env_fn),
            (Platform::Windows, win_env_fn),
        ] {
            let candidates = system_candidates_for(Some(platform), env);
            let kinds: HashSet<&str> = candidates
                .iter()
                .map(|(browser, _)| browser.as_str())
                .collect();
            for expected in [
                "chromium", "edge", "firefox", "brave", "opera", "vivaldi", "comet",
            ] {
                assert!(
                    kinds.contains(expected),
                    "expected {expected} on {platform:?}: {kinds:?}"
                );
            }
            if platform == Platform::Linux {
                let has_flatpak = candidates
                    .iter()
                    .flat_map(|(_, paths)| paths.iter())
                    .any(|path| path.to_string_lossy().contains("flatpak"));
                assert!(has_flatpak, "Linux candidates should inherit Flatpak paths");
            }
        }
        assert!(system_candidates_for(None, &no_env).is_empty());
        assert_eq!(resolve_kind(None, "custom-opera-gx"), "opera");
        assert_eq!(resolve_kind(None, "vivaldi-snapshot"), "vivaldi");
        assert_eq!(resolve_kind(None, "safari-tp"), "safari");
    }

    #[tokio::test]
    async fn resolve_core_executable_finds_managed_core_and_rejects_bad_or_missing_ids() {
        let root = tempfile::tempdir().expect("create tempdir for core resolution test");
        let cores_dir = root.path().join("browser_cores");
        let bin = create_fake_executable(root.path(), "mock-vivaldi");

        let registered =
            register_local_core(&cores_dir, &[], "managed-vivaldi", Some("vivaldi"), &bin)
                .await
                .expect("register managed core");
        let resolved = resolve_core_executable(Some(&cores_dir), "managed-vivaldi")
            .await
            .expect("resolve registered managed core");
        assert_eq!(resolved.path, registered.path);
        assert_eq!(resolved.kind, "vivaldi");

        let invalid = resolve_core_executable(Some(&cores_dir), "../escape")
            .await
            .expect_err("traversal core id should fail");
        assert!(matches!(invalid, BrowserCoreError::InvalidId(_)));

        let missing = resolve_core_executable(Some(&cores_dir), "does-not-exist")
            .await
            .expect_err("unknown core id should fail");
        assert!(matches!(missing, BrowserCoreError::NotFound(_)));
    }
}
