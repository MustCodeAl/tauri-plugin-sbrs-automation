//! A running browser session, whichever engine drives it.
//!
//! A [`Engine::WebDriver`] profile is driven through [`BaseCase`] against a
//! Selenium server. A [`Engine::PureCdp`] profile is a Chrome the app launches
//! itself and drives over the DevTools Protocol: no Docker and no WebDriver.
//! Each Pure CDP launch gets a new browser and, inside it, its own isolated
//! browser context, so its cookies and storage are shared with nothing else.
//!
//! [`Session`] is the one type the commands and the REST API hold, so they do
//! not care which engine is behind a session.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use seleniumbase_rs::sb_cdp::BrowserPolicy;
use seleniumbase_rs::{
    BaseCase, Browser, CookieExpiry, GeolocationCoordinates, SeleniumBaseError,
    WebDriverBidiPolicyHandle,
};
use seleniumbase_rs_stealth::client::StealthPlan;

use crate::browser_cores::resolve_core_executable;
use crate::error::AppError;
pub use crate::error::{LaunchError, Stage};
use crate::models::{
    BrowserCookie, Engine, Profile, ReferrerRule, build_config_with_executable,
    profile_geolocation, resolve_fingerprint,
};

mod pure_cdp;

pub use pure_cdp::PureCdpSession;
pub(crate) use pure_cdp::compile_referrer_rules;
use pure_cdp::to_cdp_cookie;

/// Where screenshots go, relative to the working directory.
const LOGS_DIR: &str = "latest_logs";

/// A running WebDriver session holding its [`BaseCase`] and any active BiDi policy
/// handle (such as referrer-rule interception and preload scripts).
#[derive(Debug)]
pub struct WebDriverSession {
    sb: BaseCase,
    policy_handle: Option<WebDriverBidiPolicyHandle>,
}

/// A running browser session.
pub enum Session {
    /// Driven through WebDriver.
    WebDriver(Box<WebDriverSession>),
    /// Driven directly over the DevTools Protocol.
    PureCdp(Box<PureCdpSession>),
}

impl Session {
    /// Starts a session for `profile` with its identity applied: fingerprint,
    /// location, screen size and saved cookies. Opens `start_url` last.
    ///
    /// Resolves `profile.browser_core_id` against managed cores under `cores_dir`
    /// and local system cores when `profile.executable_path` is not explicitly set.
    /// A session that fails part-way is shut down before the error is returned,
    /// so a failed launch leaves no browser behind.
    pub async fn launch_with_cores_dir(
        profile: &Profile,
        start_url: Option<&str>,
        cores_dir: Option<&Path>,
    ) -> Result<Self, LaunchError> {
        let resolved_executable = resolve_profile_executable(profile, cores_dir).await?;
        match profile.engine {
            Engine::WebDriver => {
                launch_webdriver(profile, start_url, resolved_executable.as_deref()).await
            }
            Engine::PureCdp => {
                PureCdpSession::launch(profile, start_url, resolved_executable.as_deref())
                    .await
                    .map(|session| Self::PureCdp(Box::new(session)))
            }
        }
    }

    /// The port and WebSocket address an automation client can connect to,
    /// for a session that has its own DevTools endpoint.
    pub fn debug_endpoint(&self) -> Option<(u16, String)> {
        match self {
            Self::WebDriver(_) => None,
            Self::PureCdp(session) => Some(session.debug_endpoint()),
        }
    }

    /// Navigates to `url`.
    pub async fn open(&mut self, url: &str) -> Result<(), AppError> {
        match self {
            Self::WebDriver(session) => session.sb.open(url).await.map_err(AppError::SeleniumBase),
            Self::PureCdp(session) => session.open(url).await,
        }
    }

    /// Saves a screenshot under `latest_logs` and returns its path.
    pub async fn screenshot(&mut self) -> Result<PathBuf, AppError> {
        match self {
            Self::WebDriver(session) => session
                .sb
                .save_screenshot_to_logs()
                .await
                .map_err(AppError::SeleniumBase),
            Self::PureCdp(session) => session.screenshot_into(Path::new(LOGS_DIR)).await,
        }
    }

    /// Reports a location to pages.
    pub async fn set_geolocation(
        &mut self,
        latitude: f64,
        longitude: f64,
        accuracy: f64,
    ) -> Result<(), AppError> {
        match self {
            Self::WebDriver(session) => {
                set_webdriver_geolocation(&session.sb, latitude, longitude, accuracy)
                    .await
                    .map_err(AppError::SeleniumBase)
            }
            Self::PureCdp(session) => session.set_geolocation(latitude, longitude, accuracy).await,
        }
    }

    /// Sets cookies in the session's browser.
    pub async fn set_cookies(&mut self, cookies: &[BrowserCookie]) -> Result<(), AppError> {
        match self {
            Self::WebDriver(session) => set_webdriver_cookies(&session.sb, cookies).await,
            Self::PureCdp(session) => session.set_cookies(cookies).await,
        }
    }

    /// Runs a script in the current page and returns its result as text.
    ///
    /// A WebDriver session runs `script` as the body of a function, so it
    /// needs `return`. A Pure CDP session evaluates it as an expression.
    pub async fn execute_script(&mut self, script: &str) -> Result<String, AppError> {
        match self {
            Self::WebDriver(session) => Ok(session.sb.execute_script(script).await?.to_string()),
            Self::PureCdp(session) => session.execute_script(script).await,
        }
    }

    /// Captures live cookies and origin `localStorage` from a Pure CDP session
    /// before closing it. Returns `Ok(None)` for WebDriver sessions.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if querying the browser's cookie jar fails.
    pub async fn snapshot_state(&self) -> Result<Option<SessionSnapshot>, AppError> {
        match self {
            Self::WebDriver(_) => Ok(None),
            Self::PureCdp(session) => session.snapshot_state().await.map(Some),
        }
    }

    /// Ends the session and closes its browser.
    pub async fn quit(&mut self) -> Result<(), AppError> {
        match self {
            Self::WebDriver(session) => {
                if let Some(handle) = session.policy_handle.take()
                    && let Err(error) = handle.stop().await
                {
                    tracing::debug!(
                        error = %error,
                        "failed to stop WebDriver BiDi policy handle on quit"
                    );
                }
                session.sb.quit().await.map_err(AppError::SeleniumBase)
            }
            Self::PureCdp(session) => session.quit().await,
        }
    }
}

/// Persisted cookies and origin `localStorage` captured from a Pure CDP session.
#[derive(Clone, Default, PartialEq)]
pub struct SessionSnapshot {
    pub cookies: Vec<BrowserCookie>,
    pub local_storage: BTreeMap<String, BTreeMap<String, String>>,
}

impl fmt::Debug for SessionSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSnapshot")
            .field("cookies_len", &self.cookies.len())
            .field("local_storage_origins", &self.local_storage.len())
            .finish()
    }
}

async fn resolve_profile_executable(
    profile: &Profile,
    cores_dir: Option<&Path>,
) -> Result<Option<PathBuf>, LaunchError> {
    if let Some(path) = profile
        .executable_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        return Ok(Some(PathBuf::from(path)));
    }
    let Some(core_id) = profile
        .browser_core_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    let core = resolve_core_executable(cores_dir, core_id)
        .await
        .map_err(|error| {
            LaunchError::with_source(
                Stage::Launch,
                format!("Failed to resolve browser core {core_id:?}"),
                error,
            )
        })?;
    Ok(Some(core.path))
}

async fn launch_webdriver(
    profile: &Profile,
    start_url: Option<&str>,
    resolved_executable: Option<&Path>,
) -> Result<Session, LaunchError> {
    let config = build_config_with_executable(profile, resolved_executable)
        .map_err(|error| LaunchError::from_source(Stage::Launch, error))?;
    let mut sb = BaseCase::new(config)
        .await
        .map_err(|e| LaunchError::from_source(Stage::Launch, e))?;
    match prepare_webdriver(&mut sb, profile, start_url).await {
        Ok(policy_handle) => Ok(Session::WebDriver(Box::new(WebDriverSession {
            sb,
            policy_handle,
        }))),
        Err(error) => {
            // Quit the remote session so a failed setup does not leak a browser on the server.
            if let Err(quit_error) = sb.quit().await {
                tracing::warn!(
                    error = %quit_error,
                    "failed to quit WebDriver session after launch error"
                );
            }
            Err(error)
        }
    }
}

async fn prepare_webdriver(
    sb: &mut BaseCase,
    profile: &Profile,
    start_url: Option<&str>,
) -> Result<Option<WebDriverBidiPolicyHandle>, LaunchError> {
    let policy_handle = apply_webdriver_overrides(sb, profile)
        .await
        .map_err(|error| LaunchError::from_source(Stage::Overrides, error))?;
    let nav_result = finish_webdriver_cookies_and_navigation(sb, profile, start_url).await;
    if let Err(error) = nav_result {
        if let Some(handle) = policy_handle
            && let Err(stop_error) = handle.stop().await
        {
            tracing::debug!(
                error = %stop_error,
                "failed to stop WebDriver BiDi policy handle after launch error"
            );
        }
        return Err(error);
    }
    Ok(policy_handle)
}

async fn finish_webdriver_cookies_and_navigation(
    sb: &mut BaseCase,
    profile: &Profile,
    start_url: Option<&str>,
) -> Result<(), LaunchError> {
    if sb.is_chromium() {
        if !profile.cookies.is_empty() {
            set_webdriver_cookies(sb, &profile.cookies)
                .await
                .map_err(|error| LaunchError::from_source(Stage::Cookies, error))?;
        }
        if let Some(url) = start_url {
            sb.open(url)
                .await
                .map_err(|e| LaunchError::from_source(Stage::Open, e))?;
        }
        return Ok(());
    }
    if let Some(url) = start_url {
        sb.open(url)
            .await
            .map_err(|e| LaunchError::from_source(Stage::Open, e))?;
        if !profile.cookies.is_empty() {
            set_webdriver_cookies(sb, &profile.cookies)
                .await
                .map_err(|error| LaunchError::from_source(Stage::Cookies, error))?;
        }
    } else if !profile.cookies.is_empty() {
        tracing::warn!(
            browser = %sb.browser_config().browser.kind,
            cookie_count = profile.cookies.len(),
            "skipping saved cookies on non-Chromium WebDriver launch without a start URL; W3C WebDriver requires an active origin"
        );
    }
    Ok(())
}

async fn apply_webdriver_overrides(
    sb: &mut BaseCase,
    profile: &Profile,
) -> Result<Option<WebDriverBidiPolicyHandle>, AppError> {
    let policy_handle = if sb.is_chromium() {
        apply_chromium_webdriver_overrides(sb, profile).await?;
        None
    } else if sb.browser_config().browser.kind == Browser::Firefox {
        apply_firefox_webdriver_overrides(sb, profile).await
    } else {
        warn_unsupported_webdriver_overrides(sb.browser_config().browser.kind, profile);
        None
    };

    apply_external_screen_size(sb, profile).await?;
    Ok(policy_handle)
}

async fn apply_chromium_webdriver_overrides(
    sb: &BaseCase,
    profile: &Profile,
) -> Result<(), AppError> {
    if let Some(fingerprint) = resolve_fingerprint(profile) {
        let plan = StealthPlan::new(&fingerprint);
        for (method, params) in plan.commands() {
            sb.execute_cdp_with_params(method, params.clone())
                .await
                .map_err(|e| {
                    AppError::with_source(
                        format!("Failed to apply fingerprint command {method}"),
                        e,
                    )
                })?;
        }
    }

    if let Some(ls_script) = local_storage_restore_script(&profile.local_storage) {
        sb.execute_cdp_with_params(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": ls_script }),
        )
        .await
        .map_err(|e| AppError::with_source("Failed to install localStorage restore script", e))?;
    }

    if let Some(ref_script) = referrer_rules_init_script(&profile.referrer_rules) {
        sb.execute_cdp_with_params(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": ref_script }),
        )
        .await
        .map_err(|e| AppError::with_source("Failed to install referrer rules init script", e))?;
    }

    if let Some(headers) = global_referrer_headers(&profile.referrer_rules) {
        sb.execute_cdp_with_params("Network.enable", json!({}))
            .await
            .map_err(|e| {
                AppError::with_source("Failed to enable Network domain for referrer rules", e)
            })?;
        sb.execute_cdp_with_params("Network.setExtraHTTPHeaders", json!({ "headers": headers }))
            .await
            .map_err(|e| AppError::with_source("Failed to apply referrer header rules", e))?;
    }

    if let Some((latitude, longitude, accuracy)) = geolocation(profile) {
        set_webdriver_geolocation(sb, latitude, longitude, accuracy)
            .await
            .map_err(|e| AppError::with_source("Failed to set geolocation", e))?;
    }

    Ok(())
}

fn build_firefox_bidi_policy(
    profile: &Profile,
    fingerprint: Option<&seleniumbase_rs_stealth::identity::Fingerprint>,
) -> BrowserPolicy {
    let mut policy = BrowserPolicy::new();
    if let Some(fp) = fingerprint {
        let script = StealthPlan::new(fp).init_script().to_owned();
        if !script.is_empty() {
            policy = policy.init_script(script);
        }
    }
    if let Some(ls_script) = local_storage_restore_script(&profile.local_storage) {
        policy = policy.init_script(ls_script);
    }
    if !profile.referrer_rules.is_empty() {
        if let Some(ref_script) = referrer_rules_init_script(&profile.referrer_rules) {
            policy = policy.init_script(ref_script);
        }
        for rule in compile_referrer_rules(&profile.referrer_rules) {
            policy = policy.intercept_rule(rule);
        }
    }
    policy
}

async fn apply_firefox_webdriver_overrides(
    sb: &BaseCase,
    profile: &Profile,
) -> Option<WebDriverBidiPolicyHandle> {
    let fingerprint = resolve_fingerprint(profile);
    let policy = build_firefox_bidi_policy(profile, fingerprint.as_ref());
    let policy_handle = if !policy.init_scripts.is_empty() || !policy.intercept_rules.is_empty() {
        match sb.bidi_apply_policy(&policy).await {
            Ok(handle) => Some(handle),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "Firefox WebDriver BiDi policy unavailable; continuing with Firefox launch preferences"
                );
                None
            }
        }
    } else {
        None
    };

    let effective_locale = fingerprint
        .as_ref()
        .and_then(|fp| fp.locale().as_str())
        .or(profile.locale.as_deref());
    if let Some(locale) = effective_locale
        && let Err(error) = sb.bidi_set_locale_override(Some(locale)).await
    {
        tracing::warn!(
            locale = %locale,
            error = %error,
            "Firefox BiDi locale override unavailable; relying on Firefox intl.accept_languages preference"
        );
    }

    if let Some(timezone) = fingerprint.as_ref().and_then(|fp| fp.timezone().as_str())
        && let Err(error) = sb.set_timezone(timezone).await
    {
        tracing::warn!(
            timezone = %timezone,
            error = %error,
            "Firefox BiDi timezone override unavailable"
        );
    }

    if let Some((latitude, longitude, accuracy)) = geolocation(profile)
        && let Err(error) = set_webdriver_geolocation(sb, latitude, longitude, accuracy).await
    {
        tracing::warn!(
            error = %error,
            "Firefox BiDi geolocation override unavailable; relying on Firefox geo preferences"
        );
    }

    policy_handle
}

fn warn_unsupported_webdriver_overrides(browser: Browser, profile: &Profile) {
    let has_protocol_overrides = resolve_fingerprint(profile).is_some()
        || geolocation(profile).is_some()
        || !profile.referrer_rules.is_empty()
        || !profile.local_storage.is_empty();
    if has_protocol_overrides {
        tracing::warn!(
            browser = %browser,
            "skipping CDP/BiDi-only profile overrides on non-Chromium WebDriver session"
        );
    }
}

async fn apply_external_screen_size(sb: &mut BaseCase, profile: &Profile) -> Result<(), AppError> {
    if let Some(screen) = profile
        .external_profile
        .as_ref()
        .and_then(|p| p.parameters.fingerprint.screen.as_ref())
    {
        sb.set_window_size(screen.width, screen.height)
            .await
            .map_err(|e| AppError::with_source("Failed to set screen size", e))?;
    }
    Ok(())
}

async fn set_webdriver_geolocation(
    sb: &BaseCase,
    latitude: f64,
    longitude: f64,
    accuracy: f64,
) -> seleniumbase_rs::Result<()> {
    if sb.is_chromium() {
        let params = json!({
            "latitude": latitude,
            "longitude": longitude,
            "accuracy": accuracy,
        });
        sb.execute_cdp_with_params("Emulation.setGeolocationOverride", params)
            .await
            .map(|_| ())
    } else if sb.browser_config().browser.kind == Browser::Firefox {
        sb.bidi_set_geolocation_override(Some(GeolocationCoordinates {
            latitude,
            longitude,
            accuracy: Some(accuracy),
            altitude: None,
            altitude_accuracy: None,
            heading: None,
            speed: None,
        }))
        .await
    } else {
        Err(SeleniumBaseError::unsupported(format!(
            "Geolocation override is not supported on {} WebDriver sessions",
            sb.browser_config().browser.kind
        )))
    }
}

async fn set_webdriver_cookies(sb: &BaseCase, cookies: &[BrowserCookie]) -> Result<(), AppError> {
    if sb.is_chromium() {
        let cdp_cookies: Vec<Value> = cookies.iter().map(cookie_params).collect();
        sb.execute_cdp_with_params("Network.setCookies", json!({ "cookies": cdp_cookies }))
            .await?;
        return Ok(());
    }
    for cookie in cookies {
        let webdriver_cookie = to_cdp_cookie(cookie);
        sb.add_cookie(&webdriver_cookie)
            .expiry(CookieExpiry::Saved)
            .await?;
    }
    Ok(())
}

/// A cookie as `Network.setCookies` takes it. Absent values are left out
/// rather than sent empty, which the protocol rejects.
pub(crate) fn cookie_params(cookie: &BrowserCookie) -> Value {
    let mut params = json!({
        "name": cookie.name,
        "value": cookie.value,
        "domain": cookie.domain,
        "path": cookie.path,
        "secure": cookie.secure,
        "httpOnly": cookie.http_only,
    });
    if !cookie.same_site.is_empty() {
        params["sameSite"] = json!(cookie.same_site);
    }
    if let Some(expires) = cookie.expires {
        params["expires"] = json!(expires);
    }
    params
}

/// The latitude, longitude and accuracy a profile asks to report: the
/// external profile's geolocation when it has one, else the flat fields.
fn geolocation(profile: &Profile) -> Option<(f64, f64, f64)> {
    profile_geolocation(profile)
}

fn local_storage_restore_script(
    storage: &BTreeMap<String, BTreeMap<String, String>>,
) -> Option<String> {
    if storage.is_empty() {
        return None;
    }
    let serialized = serde_json::to_string(storage).ok()?;
    Some(format!(
        "(() => {{ try {{ const map = {serialized}; const origin = window.location && window.location.origin; const entries = origin ? map[origin] : null; if (!entries) return; for (const [k, v] of Object.entries(entries)) {{ if (window.localStorage.getItem(k) === null) window.localStorage.setItem(k, v); }} }} catch (_) {{}} }})();"
    ))
}

const REFERRER_RULES_SCRIPT_TEMPLATE: &str = r#"(() => { try { const rules = __RULES__; const href = (window.location && window.location.href) || ""; const matches = (pattern, url) => { if (pattern === "*" || pattern === "<all_urls>") return true; const escaped = pattern.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*"); return new RegExp("^" + escaped + "$").test(url); }; const rule = rules.find((r) => matches(r.url_match, href)); if (!rule) return; const refValue = typeof rule.replace_with === "string" ? rule.replace_with : ""; Object.defineProperty(Document.prototype, "referrer", { get: () => refValue, configurable: true }); if (typeof rule.policy === "string" && rule.policy.length > 0) { const applyMeta = () => { const head = document.head || document.documentElement; if (!head) return; let meta = document.querySelector('meta[name="referrer"]'); if (!meta) { meta = document.createElement("meta"); meta.name = "referrer"; head.appendChild(meta); } meta.content = rule.policy; }; if (document.head || document.documentElement) applyMeta(); else document.addEventListener("DOMContentLoaded", applyMeta, { once: true }); } } catch (_) {} })();"#;

fn referrer_rules_init_script(rules: &[ReferrerRule]) -> Option<String> {
    if rules.is_empty() {
        return None;
    }
    let serialized = serde_json::to_string(rules).ok()?;
    Some(REFERRER_RULES_SCRIPT_TEMPLATE.replacen("__RULES__", &serialized, 1))
}

fn global_referrer_headers(rules: &[ReferrerRule]) -> Option<serde_json::Map<String, Value>> {
    let first = rules.first()?;
    if !matches!(first.url_match.as_str(), "*" | "*://*/*" | "<all_urls>") {
        return None;
    }
    let mut headers = serde_json::Map::new();
    if let Some(referer) = &first.replace_with {
        headers.insert("Referer".to_owned(), json!(referer));
    }
    if let Some(policy) = &first.policy {
        headers.insert("Referrer-Policy".to_owned(), json!(policy));
    }
    (!headers.is_empty()).then_some(headers)
}

#[cfg(test)]
mod tests;
