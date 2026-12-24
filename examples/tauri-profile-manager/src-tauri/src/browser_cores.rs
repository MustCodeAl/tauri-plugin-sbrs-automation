//! Local browser core discovery and managed core cache management.

use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const MANIFEST_FILE: &str = "core.json";
const CORE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Origin of a discovered browser core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserCoreSource {
    System,
    Managed,
}

/// A locally available or managed browser binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCore {
    pub id: String,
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

/// Scans standard OS locations and `PATH` for locally installed browser executables.
pub fn discover_system_cores() -> Vec<BrowserCore> {
    let mut found = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut seen_ids = HashSet::new();

    for (base_id, kind, candidates) in system_candidates() {
        for path in candidates {
            try_push_system_core(
                base_id,
                kind,
                &path,
                &mut seen_paths,
                &mut seen_ids,
                &mut found,
            );
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        let bin_names = [
            ("system-chrome", "chrome", "google-chrome"),
            ("system-chromium", "chromium", "chromium"),
            ("system-chromium-browser", "chromium", "chromium-browser"),
            ("system-edge", "edge", "msedge"),
            ("system-firefox", "firefox", "firefox"),
            ("system-brave", "brave", "brave-browser"),
            ("system-brave-alt", "brave", "brave"),
        ];
        for dir in std::env::split_paths(&path_var) {
            for (base_id, kind, bin) in bin_names {
                let candidate = dir.join(bin);
                try_push_system_core(
                    base_id,
                    kind,
                    &candidate,
                    &mut seen_paths,
                    &mut seen_ids,
                    &mut found,
                );
            }
        }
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

fn system_candidates() -> Vec<(&'static str, &'static str, Vec<PathBuf>)> {
    #[cfg(target_os = "macos")]
    {
        vec![
            (
                "system-chrome",
                "chrome",
                vec![PathBuf::from(
                    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                )],
            ),
            (
                "system-chromium",
                "chromium",
                vec![PathBuf::from(
                    "/Applications/Chromium.app/Contents/MacOS/Chromium",
                )],
            ),
            (
                "system-edge",
                "edge",
                vec![PathBuf::from(
                    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                )],
            ),
            (
                "system-firefox",
                "firefox",
                vec![PathBuf::from(
                    "/Applications/Firefox.app/Contents/MacOS/firefox",
                )],
            ),
            (
                "system-brave",
                "brave",
                vec![PathBuf::from(
                    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
                )],
            ),
        ]
    }
    #[cfg(target_os = "linux")]
    {
        vec![
            (
                "system-chrome",
                "chrome",
                vec![
                    PathBuf::from("/usr/bin/google-chrome"),
                    PathBuf::from("/usr/bin/google-chrome-stable"),
                    PathBuf::from("/opt/google/chrome/chrome"),
                ],
            ),
            (
                "system-chromium",
                "chromium",
                vec![
                    PathBuf::from("/usr/bin/chromium"),
                    PathBuf::from("/usr/bin/chromium-browser"),
                    PathBuf::from("/snap/bin/chromium"),
                ],
            ),
            (
                "system-edge",
                "edge",
                vec![
                    PathBuf::from("/usr/bin/microsoft-edge"),
                    PathBuf::from("/usr/bin/microsoft-edge-stable"),
                ],
            ),
            (
                "system-firefox",
                "firefox",
                vec![
                    PathBuf::from("/usr/bin/firefox"),
                    PathBuf::from("/snap/bin/firefox"),
                ],
            ),
            (
                "system-brave",
                "brave",
                vec![
                    PathBuf::from("/usr/bin/brave-browser"),
                    PathBuf::from("/usr/bin/brave"),
                ],
            ),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let mut out = Vec::new();
        let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .collect();
        let mut chrome = Vec::new();
        let mut edge = Vec::new();
        let mut firefox = Vec::new();
        let mut brave = Vec::new();
        for root in &roots {
            chrome.push(root.join(r"Google\Chrome\Application\chrome.exe"));
            edge.push(root.join(r"Microsoft\Edge\Application\msedge.exe"));
            firefox.push(root.join(r"Mozilla Firefox\firefox.exe"));
            brave.push(root.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
        }
        out.push(("system-chrome", "chrome", chrome));
        out.push(("system-edge", "edge", edge));
        out.push(("system-firefox", "firefox", firefox));
        out.push(("system-brave", "brave", brave));
        out
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Vec::new()
    }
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

    let client = reqwest::Client::builder()
        .timeout(CORE_DOWNLOAD_TIMEOUT)
        .build()?;
    let response = client.get(parsed.clone()).send().await?;
    if !response.status().is_success() {
        return Err(BrowserCoreError::BadStatus {
            status: response.status().as_u16(),
        });
    }
    let bytes = response.bytes().await?;
    if bytes.is_empty() {
        return Err(BrowserCoreError::Unavailable(
            "Downloaded browser core payload is empty".to_owned(),
        ));
    }

    let target_dir = cores_dir.join(id);
    tokio::fs::create_dir_all(&target_dir).await?;
    let file_name = sanitized_download_filename(&parsed, id);
    let binary_path = target_dir.join(file_name);
    tokio::fs::write(&binary_path, &bytes).await?;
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
    for known in ["chrome", "chromium", "edge", "firefox", "brave"] {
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
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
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
            assert_eq!(validate_core_id(good).unwrap(), good);
        }
    }

    #[tokio::test]
    async fn managed_core_register_list_and_delete_round_trip() {
        let root = tempfile::tempdir().unwrap();
        let cores_dir = root.path().join("browser_cores");
        let bin = create_fake_executable(root.path(), "mock-chrome");

        let core = register_local_core(&cores_dir, &[], "custom-chrome", Some("Chrome"), &bin)
            .await
            .unwrap();
        assert_eq!(core.id, "custom-chrome");
        assert_eq!(core.kind, "chrome");
        assert_eq!(core.source, BrowserCoreSource::Managed);

        let listed = list_managed_cores(&cores_dir).await.unwrap();
        assert_eq!(listed, vec![core]);

        delete_managed_core(&cores_dir, &[], "custom-chrome")
            .await
            .unwrap();
        assert!(list_managed_cores(&cores_dir).await.unwrap().is_empty());
        assert!(!cores_dir.join("custom-chrome").exists());
    }

    #[tokio::test]
    async fn delete_refuses_system_cores_and_missing_or_traversal_ids() {
        let root = tempfile::tempdir().unwrap();
        let cores_dir = root.path().join("browser_cores");
        let system_cores = vec![BrowserCore {
            id: "system-chrome".into(),
            path: PathBuf::from("/usr/bin/google-chrome"),
            kind: "chrome".into(),
            source: BrowserCoreSource::System,
        }];

        let forbidden = delete_managed_core(&cores_dir, &system_cores, "system-chrome")
            .await
            .unwrap_err();
        assert!(matches!(forbidden, BrowserCoreError::Forbidden(_)));

        let traversal = delete_managed_core(&cores_dir, &system_cores, "../etc")
            .await
            .unwrap_err();
        assert!(matches!(traversal, BrowserCoreError::InvalidId(_)));

        let missing = delete_managed_core(&cores_dir, &system_cores, "nonexistent")
            .await
            .unwrap_err();
        assert!(matches!(missing, BrowserCoreError::NotFound(_)));
    }

    #[tokio::test]
    async fn register_rejects_missing_or_traversal_binary_paths() {
        let root = tempfile::tempdir().unwrap();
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
        let root = tempfile::tempdir().unwrap();
        let cores_dir = root.path().join("browser_cores");

        assert!(matches!(
            download_core(&cores_dir, &[], "bad-scheme", None, "file:///etc/passwd").await,
            Err(BrowserCoreError::InvalidUrl { .. })
        ));

        // Bind an ephemeral port and drop the listener immediately so connection is refused cleanly.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let url = format!("http://127.0.0.1:{port}/chrome.tar.gz");
        let err = download_core(&cores_dir, &[], "offline-core", None, &url)
            .await
            .unwrap_err();
        assert!(matches!(err, BrowserCoreError::Http(_)), "{err}");
    }
}
