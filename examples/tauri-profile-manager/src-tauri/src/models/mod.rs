use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use seleniumbase_rs::{Browser, DriverMode};
use seleniumbase_rs_stealth::identity::profile_payloads::ProfileParams;

mod config;

pub use config::{build_config, build_config_with_executable, resolve_fingerprint};
pub(crate) use config::{default_profiles, profile_geolocation};

const HTTP_OK: u16 = 200;
const HTTP_BAD_REQUEST: u16 = 400;

/// Default geolocation accuracy radius (in meters) when unspecified on a profile.
pub(crate) const DEFAULT_GEOLOCATION_ACCURACY_METERS: f64 = 100.0;

/// Common API status wrapper.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct ApiStatus {
    pub error_code: String,
    pub http_code: u16,
    pub message: String,
}

impl ApiStatus {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            error_code: "".into(),
            http_code: HTTP_OK,
            message: message.into(),
        }
    }

    pub fn err(code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self {
            error_code: code.into(),
            http_code: HTTP_BAD_REQUEST,
            message: msg.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct ApiResponse<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    pub status: ApiStatus,
}

impl<T> ApiResponse<T> {
    pub fn ok(data: T) -> Self {
        Self {
            data: Some(data),
            status: ApiStatus::ok(""),
        }
    }

    pub fn ok_msg(data: T, msg: impl Into<String>) -> Self {
        Self {
            data: Some(data),
            status: ApiStatus::ok(msg),
        }
    }

    pub fn err(status: ApiStatus) -> Self {
        Self { data: None, status }
    }
}

/// What drives the browser for a profile.
///
/// Profiles saved before this existed have no engine and keep using
/// WebDriver, so nothing about an existing profile changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum Engine {
    /// A WebDriver server, normally a `selenium/standalone-chrome` container.
    #[default]
    WebDriver,
    /// Chrome launched directly and driven over the DevTools Protocol, with no
    /// Docker and no WebDriver. Each launch gets its own isolated browser
    /// context.
    #[serde(alias = "pure_cdp")]
    PureCdp,
}

impl Engine {
    /// Whether the engine needs the URL of a WebDriver server.
    pub fn needs_container(self) -> bool {
        self == Self::WebDriver
    }
}

fn deserialize_browser<'de, D>(deserializer: D) -> Result<Browser, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    serde_json::from_value::<Browser>(serde_json::Value::String(raw.clone()))
        .or_else(|_| raw.parse::<Browser>())
        .map_err(serde::de::Error::custom)
}

/// A `{ url_match, replace_with, policy }` referrer override rule saved with a profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReferrerRule {
    pub url_match: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace_with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
}

/// A saved browser profile: one isolated browser identity.
///
/// `Debug` hides everything that can hold a secret (proxy credentials,
/// cookies and the external or fingerprint payloads), so a profile is safe to
/// log.
#[derive(Clone, Serialize, Deserialize, Type)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// WebDriver URL. Empty for a Pure CDP profile, which needs none.
    #[serde(default)]
    pub container_url: String,
    /// Which engine drives the browser. Absent in profiles saved by older
    /// versions, which are WebDriver profiles.
    #[serde(default)]
    pub engine: Engine,
    #[serde(default, deserialize_with = "deserialize_browser")]
    #[specta(type = String)]
    pub browser: Browser,
    /// Optional managed or system browser core ID resolved at launch (see `browser_cores`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_core_id: Option<String>,
    /// Optional explicit browser executable path overriding `browser_core_id` and auto-discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    #[serde(default)]
    #[specta(type = String)]
    pub mode: DriverMode,
    pub user_agent: Option<String>,
    pub proxy: Option<String>,
    pub locale: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub accuracy: Option<f64>,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub folder_id: String,
    #[serde(default)]
    pub cookies: Vec<BrowserCookie>,
    /// Full external profile parameters, when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<serde_json::Value>)]
    pub external_profile: Option<ProfileParams>,
    /// Custom masking / anti-fingerprint settings for this profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<serde_json::Value>)]
    pub fingerprint: Option<seleniumbase_rs_stealth::identity::Fingerprint>,
    /// Optional persistent browser profile / `user-data-dir` path for Pure CDP and WebDriver launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    pub user_data_dir: Option<PathBuf>,
    /// Optional per-URL referrer header rules applied on start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referrer_rules: Vec<ReferrerRule>,
    /// Persisted `localStorage` snapshot keyed by origin (`scheme://host[:port]`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub local_storage:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("engine", &self.engine)
            .field("container_url", &self.container_url)
            .field("proxy", &self.proxy.as_ref().map(|_| "<redacted>"))
            .field("cookies", &self.cookies.len())
            .finish_non_exhaustive()
    }
}

/// Why a [`Profile`] cannot be created or launched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileValidationError {
    EmptyName,
    MissingWebDriverUrl,
    InvalidUserDataDir,
    InvalidBrowserCoreId(String),
    InvalidExecutablePath,
    InvalidReferrerUrlMatch(String),
    ReferrerHeaderLineBreak,
}

impl fmt::Display for ProfileValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("A profile needs a name"),
            Self::MissingWebDriverUrl => f.write_str("A WebDriver profile needs a WebDriver URL"),
            Self::InvalidUserDataDir => {
                f.write_str("user_data_dir must be non-empty without NUL or `..` segments")
            }
            Self::InvalidBrowserCoreId(id) => {
                write!(f, "Invalid browser_core_id `{id}`")
            }
            Self::InvalidExecutablePath => {
                f.write_str("executable_path must be non-empty without NUL or `..` segments")
            }
            Self::InvalidReferrerUrlMatch(url_match) => {
                write!(f, "Invalid referrer rule url_match `{url_match}`")
            }
            Self::ReferrerHeaderLineBreak => {
                f.write_str("Referrer rule header values cannot contain line breaks")
            }
        }
    }
}

impl std::error::Error for ProfileValidationError {}

impl From<ProfileValidationError> for crate::error::AppError {
    fn from(error: ProfileValidationError) -> Self {
        Self::from_source(error)
    }
}

impl Profile {
    /// Builds a profile from a creation payload.
    ///
    /// # Errors
    ///
    /// See [`validate`](Self::validate).
    pub fn from_new(id: String, new: NewProfile) -> Result<Self, ProfileValidationError> {
        let profile = Self {
            id,
            name: new.name,
            container_url: new.container_url,
            engine: new.engine,
            browser: new.browser,
            browser_core_id: new.browser_core_id,
            executable_path: new.executable_path,
            mode: new.mode,
            user_agent: new.user_agent,
            proxy: new.proxy,
            locale: new.locale,
            latitude: new.latitude,
            longitude: new.longitude,
            accuracy: new.accuracy,
            headless: new.headless,
            tags: new.tags,
            folder_id: if new.folder_id.is_empty() {
                "default".into()
            } else {
                new.folder_id
            },
            cookies: vec![],
            external_profile: new.external_profile,
            fingerprint: new.fingerprint,
            user_data_dir: new.user_data_dir,
            referrer_rules: new.referrer_rules,
            local_storage: std::collections::BTreeMap::new(),
        };
        profile.validate()?;
        Ok(profile)
    }

    /// Checks that the profile can be launched.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileValidationError`] when the name is empty, a WebDriver
    /// profile has no URL, `user_data_dir` is unsafe, or a referrer rule is
    /// malformed. A Pure CDP profile needs no URL.
    pub fn validate(&self) -> Result<(), ProfileValidationError> {
        if self.name.trim().is_empty() {
            return Err(ProfileValidationError::EmptyName);
        }
        if self.engine.needs_container() && self.container_url.trim().is_empty() {
            return Err(ProfileValidationError::MissingWebDriverUrl);
        }
        if let Some(ref dir) = self.user_data_dir {
            let text = dir.to_string_lossy();
            if text.trim().is_empty()
                || text.contains('\0')
                || dir.components().any(|c| matches!(c, Component::ParentDir))
            {
                return Err(ProfileValidationError::InvalidUserDataDir);
            }
        }
        if let Some(ref core_id) = self.browser_core_id
            && crate::browser_cores::validate_core_id(core_id).is_err()
        {
            return Err(ProfileValidationError::InvalidBrowserCoreId(
                core_id.clone(),
            ));
        }
        if let Some(ref exec_path) = self.executable_path {
            let path = Path::new(exec_path);
            if exec_path.trim().is_empty()
                || exec_path.contains('\0')
                || path.components().any(|c| matches!(c, Component::ParentDir))
            {
                return Err(ProfileValidationError::InvalidExecutablePath);
            }
        }
        for rule in &self.referrer_rules {
            if rule.url_match.is_empty()
                || rule
                    .url_match
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(ProfileValidationError::InvalidReferrerUrlMatch(
                    rule.url_match.clone(),
                ));
            }
            for header in rule.replace_with.iter().chain(rule.policy.iter()) {
                if header.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
                    return Err(ProfileValidationError::ReferrerHeaderLineBreak);
                }
            }
        }
        Ok(())
    }
}

/// Input payload for creating a profile.
#[derive(Clone, Debug, Deserialize, Type)]
pub struct NewProfile {
    pub name: String,
    /// WebDriver URL; may be left out for a Pure CDP profile.
    #[serde(default)]
    pub container_url: String,
    #[serde(default)]
    pub engine: Engine,
    #[serde(default, deserialize_with = "deserialize_browser")]
    #[specta(type = String)]
    pub browser: Browser,
    /// Optional managed or system browser core ID resolved at launch (see `browser_cores`).
    #[serde(default)]
    pub browser_core_id: Option<String>,
    /// Optional explicit browser executable path overriding `browser_core_id` and auto-discovery.
    #[serde(default)]
    pub executable_path: Option<String>,
    #[serde(default)]
    #[specta(type = String)]
    pub mode: DriverMode,
    pub user_agent: Option<String>,
    pub proxy: Option<String>,
    pub locale: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub accuracy: Option<f64>,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub folder_id: String,
    /// Raw external profile parameters (flags, fingerprints, storage, proxy, ...).
    #[serde(default, rename = "parameters")]
    #[specta(type = Option<serde_json::Value>)]
    pub external_profile: Option<ProfileParams>,
    /// Custom masking / anti-fingerprint settings (partial payloads allowed).
    #[serde(default)]
    #[specta(type = Option<serde_json::Value>)]
    pub fingerprint: Option<seleniumbase_rs_stealth::identity::Fingerprint>,
    /// Optional persistent browser profile / `user-data-dir` path for Pure CDP and WebDriver launches.
    #[serde(default)]
    #[specta(type = Option<String>)]
    pub user_data_dir: Option<PathBuf>,
    /// Optional per-URL referrer override rules.
    #[serde(default)]
    pub referrer_rules: Vec<ReferrerRule>,
}

/// Information returned after launching a profile.
#[derive(Clone, Debug, Serialize, Type)]
pub struct SessionInfo {
    pub session_id: String,
    pub profile_id: String,
    pub profile_name: String,
    pub container_url: String,
    pub engine: Engine,
}

/// A cookie as stored in a profile.
///
/// The value is a credential, so `Debug` hides it.
#[derive(Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct BrowserCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<f64>,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub same_site: String,
}

impl fmt::Debug for BrowserCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserCookie")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("domain", &self.domain)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Body of a randomize request; every field is optional.
#[derive(Clone, Debug, Default, Deserialize, Type)]
pub struct RandomizeRequest {
    /// The operating system the identity claims. Defaults to this machine's.
    #[specta(type = Option<String>)]
    pub os: Option<seleniumbase_rs_stealth::identity::OsType>,
    /// Makes the identity reproducible: the same operating system and seed
    /// give the same identity. Defaults to a fresh random seed.
    pub seed: Option<u64>,
}

/// The identity a randomize request gave a profile.
#[derive(Clone, Debug, Serialize, Type)]
pub struct Randomized {
    /// The operating system the identity claims.
    #[specta(type = String)]
    pub os: seleniumbase_rs_stealth::identity::OsType,
    /// The seed that produced it. Pass it back to get the same identity again.
    pub seed: u64,
    /// The profile, with its new fingerprint.
    pub profile: Profile,
}

/// Whether the profile store is usable, for the app window to show.
#[derive(Clone, Debug, Serialize, PartialEq, Eq, Type)]
pub struct StorageStatus {
    /// `true` when profiles are loaded and changes are saved.
    pub ok: bool,
    /// Why the store could not be opened. Never contains a passphrase.
    pub error: Option<String>,
    /// Something worth knowing even though the store works.
    pub warning: Option<String>,
    /// Where the passphrase came from: `environment` or `keychain`.
    pub passphrase_source: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct ProxyValidateRequest {
    #[serde(rename = "type")]
    pub proxy_type: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl fmt::Debug for ProxyValidateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyValidateRequest")
            .field("proxy_type", &self.proxy_type)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ProxyValidateData {
    pub ip: String,
    pub country_code: String,
    pub latitude: f64,
    pub longitude: f64,
    pub timezone: String,
}

#[derive(Clone, Deserialize)]
pub struct CookieImportRequest {
    pub profile_id: String,
    #[serde(default)]
    pub folder_id: String,
    #[serde(default)]
    pub import_advanced_cookies: bool,
    #[serde(default)]
    pub cookies: Vec<BrowserCookie>,
}

impl fmt::Debug for CookieImportRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieImportRequest")
            .field("profile_id", &self.profile_id)
            .field("folder_id", &self.folder_id)
            .field("import_advanced_cookies", &self.import_advanced_cookies)
            .field("cookies_len", &self.cookies.len())
            .finish()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CookieExportRequest {
    pub profile_id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct StartProfileData {
    pub profile_id: String,
    pub session_id: String,
    pub port: u16,
    pub ws_endpoint: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct CreateTagRequest {
    pub name: String,
    pub color: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug, Default, Deserialize, Type)]
pub struct CloneProfileRequest {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct CreateFolderRequest {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct Folder {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct RunScriptRequest {
    pub profile_ids: Vec<String>,
    pub script: String,
}

#[derive(Clone, Debug, Default, Deserialize, Type)]
pub struct StopScriptRequest {
    #[serde(default)]
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct LoadBrowserCoreRequest {
    pub id: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    #[specta(type = Option<String>)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct DeleteBrowserCoreRequest {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Workspace {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct CreateWorkspaceRequest {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Bookmark {
    pub id: String,
    pub profile_id: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct BookmarkExportRequest {
    #[serde(default)]
    pub profile_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BookmarkImportItem {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BookmarkImportRequest {
    #[serde(default)]
    pub profile_id: Option<String>,
    pub bookmarks: Vec<BookmarkImportItem>,
}

#[derive(Clone, Deserialize)]
pub struct UserSigninRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub totp_code: Option<String>,
}

impl fmt::Debug for UserSigninRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserSigninRequest")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("totp_code", &self.totp_code.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Clone, Deserialize)]
pub struct RefreshTokenRequest {
    pub token: String,
}

impl fmt::Debug for RefreshTokenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshTokenRequest")
            .field("token", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct TwoFaSetupRequest {
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub issuer: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct TwoFaEnableRequest {
    pub code: String,
}

impl fmt::Debug for TwoFaEnableRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TwoFaEnableRequest")
            .field("code", &"<redacted>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_PROXY_PASSWORD: &str = "fake-proxy-password";
    const FAKE_COOKIE: &str = "fake-cookie-value-123";

    fn profile_with_secrets() -> Profile {
        serde_json::from_value(serde_json::json!({
            "id": "p1",
            "name": "Shop",
            "container_url": "http://localhost:4444",
            "user_agent": null,
            "proxy": format!("http://alice:{FAKE_PROXY_PASSWORD}@proxy.example:8080"),
            "locale": null,
            "latitude": null,
            "longitude": null,
            "accuracy": null,
            "cookies": [{
                "name": "session",
                "value": FAKE_COOKIE,
                "domain": ".example.com",
                "path": "/",
            }],
        }))
        .expect("deserialize JSON value")
    }

    #[test]
    fn debug_output_hides_proxy_passwords_and_cookie_values() {
        let profile = profile_with_secrets();

        let shown = format!("{profile:?} {:?}", profile.cookies);

        assert!(!shown.contains(FAKE_PROXY_PASSWORD), "{shown}");
        assert!(!shown.contains(FAKE_COOKIE), "{shown}");
        assert!(shown.contains("Shop"), "the name is still shown: {shown}");
    }

    #[test]
    fn a_profile_saved_before_engines_existed_is_a_webdriver_profile() {
        let profile = profile_with_secrets();

        assert_eq!(profile.engine, Engine::WebDriver);
        assert!(profile.validate().is_ok());
    }

    #[test]
    fn the_engine_accepts_both_spellings_and_round_trips() {
        for spelling in ["PureCdp", "pure_cdp"] {
            let engine: Engine = serde_json::from_value(serde_json::json!(spelling))
                .expect("deserialize JSON value");
            assert_eq!(engine, Engine::PureCdp, "{spelling}");
        }
        let json = serde_json::to_value(Engine::PureCdp).expect("serialize to JSON value");
        assert_eq!(
            serde_json::from_value::<Engine>(json).expect("deserialize JSON value"),
            Engine::PureCdp
        );
        assert!(serde_json::from_value::<Engine>(serde_json::json!("Telnet")).is_err());
    }

    #[test]
    fn a_pure_cdp_profile_needs_no_webdriver_url() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Direct",
            "engine": "PureCdp",
        }))
        .expect("deserialize JSON value");

        let profile = Profile::from_new("p".to_owned(), new).expect("construct profile from input");

        assert_eq!(profile.engine, Engine::PureCdp);
        assert!(profile.container_url.is_empty());
    }

    #[test]
    fn a_webdriver_profile_without_a_url_is_refused() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Needs a server",
        }))
        .expect("deserialize JSON value");

        let error =
            Profile::from_new("p".to_owned(), new).expect_err("Profile::from_new should fail");

        assert_eq!(error, ProfileValidationError::MissingWebDriverUrl);
        assert!(error.to_string().contains("WebDriver URL"), "{error}");
    }

    #[test]
    fn a_profile_needs_a_name() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "   ",
            "container_url": "http://localhost:4444",
        }))
        .expect("deserialize JSON value");

        assert!(Profile::from_new("p".to_owned(), new).is_err());
    }

    #[test]
    fn a_new_profile_lands_in_the_default_folder_with_no_cookies() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Shop",
            "container_url": "http://localhost:4444",
        }))
        .expect("deserialize JSON value");

        let profile = Profile::from_new("p".to_owned(), new).expect("construct profile from input");

        assert_eq!(profile.folder_id, "default");
        assert!(profile.cookies.is_empty());
    }

    #[test]
    fn user_data_dir_traversal_and_bad_referrer_rules_are_refused() {
        let bad_dir: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "BadDir",
            "engine": "PureCdp",
            "user_data_dir": "../escape",
        }))
        .expect("deserialize JSON value");
        assert!(Profile::from_new("p".to_owned(), bad_dir).is_err());

        let bad_rule: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "BadRule",
            "engine": "PureCdp",
            "referrer_rules": [{ "url_match": "https://a.test/*", "replace_with": "bad\r\nheader" }],
        }))
        .expect("deserialize JSON value");
        assert!(Profile::from_new("p".to_owned(), bad_rule).is_err());

        let ok_prof: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Persisted",
            "engine": "PureCdp",
            "user_data_dir": "/tmp/sbrs-profile-persisted",
            "referrer_rules": [{ "url_match": "https://shop.example/*", "replace_with": "https://shop.example/" }],
        }))
        .expect("deserialize JSON value");
        let created =
            Profile::from_new("p".to_owned(), ok_prof).expect("construct profile from input");
        assert_eq!(created.referrer_rules.len(), 1);
    }

    #[test]
    fn browser_core_id_executable_path_and_multi_browser_names_validate_and_round_trip() {
        for (raw, expected) in [
            ("Chrome", Browser::Chrome),
            ("chromium", Browser::Chromium),
            ("Edge", Browser::Edge),
            ("brave", Browser::Brave),
            ("Opera", Browser::Opera),
            ("vivaldi", Browser::Vivaldi),
            ("Firefox", Browser::Firefox),
            ("safari", Browser::Safari),
        ] {
            let new: NewProfile = serde_json::from_value(serde_json::json!({
                "name": "Multi",
                "engine": "PureCdp",
                "browser": raw,
                "browser_core_id": "custom-core-1",
                "executable_path": "/opt/browsers/bin/browser",
            }))
            .expect("deserialize NewProfile with browser and core fields");
            let profile = Profile::from_new("p".to_owned(), new).expect("valid profile");
            assert_eq!(profile.browser, expected, "{raw}");
            assert_eq!(profile.browser_core_id.as_deref(), Some("custom-core-1"));
            assert_eq!(
                profile.executable_path.as_deref(),
                Some("/opt/browsers/bin/browser")
            );
        }

        let bad_core: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "BadCore",
            "engine": "PureCdp",
            "browser_core_id": "../escape",
        }))
        .expect("deserialize bad core payload");
        assert!(matches!(
            Profile::from_new("p".to_owned(), bad_core),
            Err(ProfileValidationError::InvalidBrowserCoreId(_))
        ));

        let bad_exec: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "BadExec",
            "engine": "PureCdp",
            "executable_path": "../bin/chrome",
        }))
        .expect("deserialize bad executable payload");
        assert_eq!(
            Profile::from_new("p".to_owned(), bad_exec).expect_err("traversal executable fails"),
            ProfileValidationError::InvalidExecutablePath
        );
    }

    #[test]
    fn build_config_forwards_user_data_dir_executable_path_and_firefox_bidi() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let profile_dir = dir.path().join("ff-profile");
        let resolved_bin = dir.path().join("firefox-core");
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Firefox Profile",
            "engine": "WebDriver",
            "container_url": "http://localhost:4444",
            "browser": "Firefox",
            "locale": "de-DE",
            "latitude": 52.52,
            "longitude": 13.405,
            "user_data_dir": profile_dir,
        }))
        .expect("deserialize Firefox profile");
        let profile = Profile::from_new("ff".to_owned(), new).expect("valid Firefox profile");

        let config = build_config_with_executable(&profile, Some(&resolved_bin))
            .expect("build Firefox BrowserConfig");
        assert_eq!(config.browser.kind, Browser::Firefox);
        assert!(config.session.bidi, "Firefox WebDriver should enable BiDi");
        assert_eq!(
            config.browser.user_data_dir.as_deref(),
            Some(profile_dir.as_path())
        );
        assert_eq!(
            config.browser.executable_path.as_deref(),
            Some(resolved_bin.as_path())
        );
        assert_eq!(
            config.browser.geolocation,
            Some((52.52, 13.405, Some(DEFAULT_GEOLOCATION_ACCURACY_METERS)))
        );
    }

    #[test]
    fn typescript_bindings_match_checked_in_types() {
        use crate::browser_cores::{BrowserCore, BrowserCoreSource};
        use crate::multi_login::{
            MultiLoginAccount, MultiLoginContextResult, MultiLoginErrorEntry, MultiLoginReport,
            MultiLoginRequest, MultiLoginSelectors, PairwiseIsolationEntry,
        };

        let types = specta::Types::default()
            .register::<ApiStatus>()
            .register::<Engine>()
            .register::<ReferrerRule>()
            .register::<Profile>()
            .register::<NewProfile>()
            .register::<SessionInfo>()
            .register::<BrowserCookie>()
            .register::<RandomizeRequest>()
            .register::<Randomized>()
            .register::<StorageStatus>()
            .register::<Tag>()
            .register::<Folder>()
            .register::<Workspace>()
            .register::<Bookmark>()
            .register::<BrowserCoreSource>()
            .register::<BrowserCore>()
            .register::<MultiLoginSelectors>()
            .register::<MultiLoginAccount>()
            .register::<MultiLoginRequest>()
            .register::<MultiLoginContextResult>()
            .register::<PairwiseIsolationEntry>()
            .register::<MultiLoginErrorEntry>()
            .register::<MultiLoginReport>();
        let remapped = specta_util::Remapper::new()
            .dangerous_bigints_as_number()
            .remap_types(types);
        let exporter = specta_typescript::Typescript::default();
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/generated_types.ts");
        if std::env::var_os("SB_UPDATE_TYPES").is_some() {
            exporter
                .export_to(&path, &remapped, specta_serde::Format)
                .expect("write ../src/generated_types.ts via specta");
        }
        let rendered = exporter
            .export(&remapped, specta_serde::Format)
            .expect("render TypeScript bindings via specta");
        if path.exists() {
            let existing =
                std::fs::read_to_string(&path).expect("read checked-in generated_types.ts");
            assert_eq!(
                existing, rendered,
                "src/generated_types.ts is out of date; run `bun run types` to regenerate via specta"
            );
        }
    }
}
