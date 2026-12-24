use std::fmt;
use std::path::{Component, PathBuf};

use serde::{Deserialize, Serialize};

use seleniumbase_rs::{Browser, BrowserConfig, DriverMode, SeleniumBaseError};
use seleniumbase_rs_stealth::identity::Fingerprint;
use seleniumbase_rs_stealth::identity::profile_payloads::ProfileParams;

const HTTP_OK: u16 = 200;
const HTTP_BAD_REQUEST: u16 = 400;

/// Default geolocation accuracy radius (in meters) when unspecified on a profile.
pub(crate) const DEFAULT_GEOLOCATION_ACCURACY_METERS: f64 = 100.0;

const NYC_LATITUDE: f64 = 40.7128;
const NYC_LONGITUDE: f64 = -74.0060;
const LONDON_LATITUDE: f64 = 51.5074;
const LONDON_LONGITUDE: f64 = -0.1278;

/// Common API status wrapper.
#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

/// A `{ url_match, replace_with, policy }` referrer override rule saved with a profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Serialize, Deserialize)]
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
    #[serde(default)]
    pub browser: Browser,
    #[serde(default)]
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
    pub external_profile: Option<ProfileParams>,
    /// Custom masking / anti-fingerprint settings for this profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<seleniumbase_rs_stealth::identity::Fingerprint>,
    /// Optional persistent Chrome `user-data-dir` path for Pure CDP launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
#[derive(Clone, Debug, Deserialize)]
pub struct NewProfile {
    pub name: String,
    /// WebDriver URL; may be left out for a Pure CDP profile.
    #[serde(default)]
    pub container_url: String,
    #[serde(default)]
    pub engine: Engine,
    #[serde(default)]
    pub browser: Browser,
    #[serde(default)]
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
    pub external_profile: Option<ProfileParams>,
    /// Custom masking / anti-fingerprint settings (partial payloads allowed).
    #[serde(default)]
    pub fingerprint: Option<seleniumbase_rs_stealth::identity::Fingerprint>,
    /// Optional persistent Chrome `user-data-dir` path for Pure CDP launches.
    #[serde(default)]
    pub user_data_dir: Option<PathBuf>,
    /// Optional per-URL referrer override rules.
    #[serde(default)]
    pub referrer_rules: Vec<ReferrerRule>,
}

/// Information returned after launching a profile.
#[derive(Clone, Debug, Serialize)]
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
#[derive(Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RandomizeRequest {
    /// The operating system the identity claims. Defaults to this machine's.
    pub os: Option<seleniumbase_rs_stealth::identity::OsType>,
    /// Makes the identity reproducible: the same operating system and seed
    /// give the same identity. Defaults to a fresh random seed.
    pub seed: Option<u64>,
}

/// The identity a randomize request gave a profile.
#[derive(Clone, Debug, Serialize)]
pub struct Randomized {
    /// The operating system the identity claims.
    pub os: seleniumbase_rs_stealth::identity::OsType,
    /// The seed that produced it. Pass it back to get the same identity again.
    pub seed: u64,
    /// The profile, with its new fingerprint.
    pub profile: Profile,
}

/// Whether the profile store is usable, for the app window to show.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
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

#[derive(Clone, Debug, Deserialize)]
pub struct CreateTagRequest {
    pub name: String,
    pub color: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CloneProfileRequest {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateFolderRequest {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RunScriptRequest {
    pub profile_ids: Vec<String>,
    pub script: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct StopScriptRequest {
    #[serde(default)]
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LoadBrowserCoreRequest {
    pub id: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DeleteBrowserCoreRequest {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateWorkspaceRequest {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// The two sample profiles a new install starts with.
pub(crate) fn default_profiles() -> Vec<Profile> {
    vec![
        Profile {
            id: "profile-a".into(),
            name: "Container A (NYC)".into(),
            container_url: "http://localhost:4444".into(),
            engine: Engine::WebDriver,
            browser: Browser::Chrome,
            mode: DriverMode::WebDriver,
            user_agent: Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into()),
            proxy: None,
            locale: Some("en-US".into()),
            latitude: Some(NYC_LATITUDE),
            longitude: Some(NYC_LONGITUDE),
            accuracy: Some(DEFAULT_GEOLOCATION_ACCURACY_METERS),
            headless: false,
            tags: vec![],
            folder_id: "default".into(),
            cookies: vec![],
            external_profile: None,
            fingerprint: None,
            user_data_dir: None,
            referrer_rules: vec![],
            local_storage: std::collections::BTreeMap::new(),
        },
        Profile {
            id: "profile-b".into(),
            name: "Container B (London)".into(),
            container_url: "http://localhost:4445".into(),
            engine: Engine::WebDriver,
            browser: Browser::Chrome,
            mode: DriverMode::WebDriver,
            user_agent: Some("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into()),
            proxy: None,
            locale: Some("en-GB".into()),
            latitude: Some(LONDON_LATITUDE),
            longitude: Some(LONDON_LONGITUDE),
            accuracy: Some(DEFAULT_GEOLOCATION_ACCURACY_METERS),
            headless: false,
            tags: vec![],
            folder_id: "default".into(),
            cookies: vec![],
            external_profile: None,
            fingerprint: None,
            user_data_dir: None,
            referrer_rules: vec![],
            local_storage: std::collections::BTreeMap::new(),
        },
    ]
}

/// The browser configuration a launch of `profile` uses.
///
/// An imported profile supplies the base configuration. Otherwise the profile's
/// own browser, address, proxy and locale do, and no driver is started here. A
/// fingerprint on the profile replaces an imported one.
///
/// # Errors
///
/// [`SeleniumBaseError`] when the configuration is refused.
pub fn build_config(profile: &Profile) -> Result<BrowserConfig, SeleniumBaseError> {
    let builder = if let Some(params) = profile.external_profile.as_ref() {
        params
            .to_browser_config(&profile.container_url)
            .into_builder()
    } else {
        let mut builder = BrowserConfig::builder()
            .webdriver_url(profile.container_url.clone())
            .browser(profile.browser)
            .headless(profile.headless)
            .mode(profile.mode);
        if let Some(user_agent) = &profile.user_agent {
            builder = builder.user_agent(user_agent.as_str());
        }
        if let Some(proxy) = &profile.proxy {
            builder = builder.proxy(proxy.as_str());
        }
        if let Some(locale) = &profile.locale {
            builder = builder.locale(locale.as_str());
        }
        builder
    };
    let mut config = builder.build()?;
    if profile.external_profile.is_none() {
        config.session.auto_start_driver = false;
    }
    Ok(config)
}

/// The effective fingerprint a launch or app window of `profile` uses: the
/// profile's own fingerprint, else the one converted from an imported profile.
pub fn resolve_fingerprint(profile: &Profile) -> Option<Fingerprint> {
    profile.fingerprint.clone().or_else(|| {
        profile
            .external_profile
            .as_ref()
            .map(ProfileParams::to_fingerprint)
    })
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
        .unwrap()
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
            let engine: Engine = serde_json::from_value(serde_json::json!(spelling)).unwrap();
            assert_eq!(engine, Engine::PureCdp, "{spelling}");
        }
        let json = serde_json::to_value(Engine::PureCdp).unwrap();
        assert_eq!(
            serde_json::from_value::<Engine>(json).unwrap(),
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
        .unwrap();

        let profile = Profile::from_new("p".to_owned(), new).unwrap();

        assert_eq!(profile.engine, Engine::PureCdp);
        assert!(profile.container_url.is_empty());
    }

    #[test]
    fn a_webdriver_profile_without_a_url_is_refused() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Needs a server",
        }))
        .unwrap();

        let error = Profile::from_new("p".to_owned(), new).unwrap_err();

        assert_eq!(error, ProfileValidationError::MissingWebDriverUrl);
        assert!(error.to_string().contains("WebDriver URL"), "{error}");
    }

    #[test]
    fn a_profile_needs_a_name() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "   ",
            "container_url": "http://localhost:4444",
        }))
        .unwrap();

        assert!(Profile::from_new("p".to_owned(), new).is_err());
    }

    #[test]
    fn a_new_profile_lands_in_the_default_folder_with_no_cookies() {
        let new: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Shop",
            "container_url": "http://localhost:4444",
        }))
        .unwrap();

        let profile = Profile::from_new("p".to_owned(), new).unwrap();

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
        .unwrap();
        assert!(Profile::from_new("p".to_owned(), bad_dir).is_err());

        let bad_rule: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "BadRule",
            "engine": "PureCdp",
            "referrer_rules": [{ "url_match": "https://a.test/*", "replace_with": "bad\r\nheader" }],
        }))
        .unwrap();
        assert!(Profile::from_new("p".to_owned(), bad_rule).is_err());

        let ok_prof: NewProfile = serde_json::from_value(serde_json::json!({
            "name": "Persisted",
            "engine": "PureCdp",
            "user_data_dir": "/tmp/sbrs-profile-persisted",
            "referrer_rules": [{ "url_match": "https://shop.example/*", "replace_with": "https://shop.example/" }],
        }))
        .unwrap();
        let created = Profile::from_new("p".to_owned(), ok_prof).unwrap();
        assert_eq!(created.referrer_rules.len(), 1);
    }
}
