use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;

use seleniumbase_rs::BrowserConfig;
use seleniumbase_rs::sb_cdp::{
    Browser as CdpBrowser, BrowserContext, ContextOptions, Cookie, Interception, LaunchOptions,
    Page, Proxy, Rule, SameSite,
};
use seleniumbase_rs_stealth::client::StealthPlan;

use crate::error::{AppError, LaunchError, Stage};
use crate::models::{
    BrowserCookie, Profile, ReferrerRule, build_config_with_executable, resolve_fingerprint,
};

use super::{SessionSnapshot, geolocation, local_storage_restore_script};

/// A Chrome the app launched and drives over the DevTools Protocol.
///
/// The tab lives in its own browser context, so the profile's cookies and
/// storage are separate from everything else in the browser. Quitting disposes
/// the context and closes the browser.
#[derive(Debug)]
pub struct PureCdpSession {
    browser: CdpBrowser,
    context: BrowserContext,
    page: Page,
    _interception: Option<Interception>,
    extra_interceptions: Arc<Mutex<Vec<Interception>>>,
    tab_watcher: Option<AbortHandle>,
}

impl Drop for PureCdpSession {
    fn drop(&mut self) {
        if let Some(handle) = self.tab_watcher.take() {
            handle.abort();
        }
    }
}

impl PureCdpSession {
    pub(super) async fn launch(
        profile: &Profile,
        start_url: Option<&str>,
        resolved_executable: Option<&Path>,
    ) -> Result<Self, LaunchError> {
        let config = build_config_with_executable(profile, resolved_executable)
            .map_err(|error| LaunchError::from_source(Stage::Launch, error))?;
        let options = launch_options(profile, &config)
            .map_err(|error| LaunchError::from_source(Stage::Launch, error))?;
        let browser = CdpBrowser::launch(options)
            .await
            .map_err(|e| LaunchError::from_source(Stage::Launch, e))?;
        match Self::start(browser.clone(), profile, &config, start_url).await {
            Ok(session) => Ok(session),
            Err(error) => {
                if let Err(close_error) = browser.close().await {
                    tracing::warn!(
                        error = %close_error,
                        "failed to close CDP browser after launch error"
                    );
                }
                Err(error)
            }
        }
    }

    /// Everything after the browser is up: the context, the tab and the
    /// profile's identity. Takes the browser so a test can hand it a mock.
    ///
    /// A failure disposes the context again; closing `browser` is the
    /// caller's job.
    #[cfg(test)]
    pub(crate) async fn start_for_browser(
        browser: CdpBrowser,
        profile: &Profile,
        config: &BrowserConfig,
        start_url: Option<&str>,
    ) -> Result<Self, LaunchError> {
        Self::start(browser, profile, config, start_url).await
    }

    /// Everything after the browser is up: the context, the tab and the
    /// profile's identity. Takes the browser so a test can hand it a mock.
    ///
    /// A failure disposes the context again; closing `browser` is the
    /// caller's job.
    pub(super) async fn start(
        browser: CdpBrowser,
        profile: &Profile,
        config: &BrowserConfig,
        start_url: Option<&str>,
    ) -> Result<Self, LaunchError> {
        let options = context_options(config.browser.proxy.server.as_deref())
            .map_err(|error| LaunchError::from_source(Stage::Launch, error))?;
        let context = browser
            .new_context_with(options)
            .await
            .map_err(|e| LaunchError::from_source(Stage::Launch, e))?;
        let extra_interceptions = Arc::new(Mutex::new(Vec::new()));
        match prepare(
            &browser,
            &context,
            profile,
            config,
            start_url,
            &extra_interceptions,
        )
        .await
        {
            Ok((page, interception, tab_watcher)) => Ok(Self {
                browser,
                context,
                page,
                _interception: interception,
                extra_interceptions,
                tab_watcher: Some(tab_watcher),
            }),
            Err(error) => {
                if let Err(dispose_error) = context.dispose().await {
                    tracing::warn!(
                        error = %dispose_error,
                        "failed to dispose browser context after launch error"
                    );
                }
                Err(error)
            }
        }
    }

    pub(super) fn debug_endpoint(&self) -> (u16, String) {
        (
            self.browser.debugging_port(),
            self.browser.websocket_url().to_owned(),
        )
    }

    pub(super) async fn open(&self, url: &str) -> Result<(), AppError> {
        self.page.goto(url).await?;
        Ok(())
    }

    pub(super) async fn screenshot_into(&self, dir: &Path) -> Result<PathBuf, AppError> {
        let png = self.page.screenshot().await?;
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| AppError::with_source(format!("cannot create {}", dir.display()), e))?;
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let path = dir.join(format!("screenshot_{millis}.png"));
        tokio::fs::write(&path, png)
            .await
            .map_err(|e| AppError::with_source(format!("cannot write {}", path.display()), e))?;
        Ok(path)
    }

    pub(super) async fn set_geolocation(
        &self,
        latitude: f64,
        longitude: f64,
        accuracy: f64,
    ) -> Result<(), AppError> {
        // Grant permission here too because the profile may not have had a location at launch.
        grant_geolocation(&self.browser, &self.context).await?;
        self.page
            .emulation()
            .geolocation(latitude, longitude, accuracy)
            .await?;
        Ok(())
    }

    pub(super) async fn set_cookies(&self, cookies: &[BrowserCookie]) -> Result<(), AppError> {
        set_page_cookies(&self.page, cookies).await
    }

    pub(super) async fn execute_script(&self, script: &str) -> Result<String, AppError> {
        Ok(self.page.evaluate(script).await?.to_string())
    }

    pub(super) async fn snapshot_state(&self) -> Result<SessionSnapshot, AppError> {
        let raw_cookies = self.page.cookies().all().await?;
        let cookies = raw_cookies.into_iter().map(from_cdp_cookie).collect();
        let mut local_storage = BTreeMap::new();
        if let Ok(url) = self.page.url().await
            && let Some(origin) = origin_from_url(&url)
            && let Ok(entries) = self.page.local_storage().entries().await
            && !entries.is_empty()
        {
            local_storage.insert(origin, entries);
        }
        if let Ok(infos) = self.browser.list_pages().await {
            for info in infos {
                if info.id == self.page.id() {
                    continue;
                }
                let Some(origin) = origin_from_url(&info.url) else {
                    continue;
                };
                if local_storage.contains_key(&origin) {
                    continue;
                }
                if let Ok(tab) = self.browser.page(&info.id).await
                    && let Ok(entries) = tab.local_storage().entries().await
                    && !entries.is_empty()
                {
                    local_storage.insert(origin, entries);
                }
            }
        }
        Ok(SessionSnapshot {
            cookies,
            local_storage,
        })
    }

    pub(super) async fn quit(&mut self) -> Result<(), AppError> {
        if let Some(handle) = self.tab_watcher.take() {
            handle.abort();
        }
        self.extra_interceptions.lock().await.clear();
        let disposed = self.context.dispose().await;
        let closed = self.browser.close().await;
        disposed.and(closed)?;
        Ok(())
    }
}

/// How to start a Chromium-based browser for a Pure CDP profile.
///
/// Passes the resolved executable path (from `executable_path` or
/// `browser_core_id`) or `config.browser.kind` to `LaunchOptions`. The proxy
/// is not set here; it goes to the profile's browser context instead so its
/// password is answered for that context's tabs only.
pub(super) fn launch_options(
    profile: &Profile,
    config: &BrowserConfig,
) -> Result<LaunchOptions, AppError> {
    if !config.browser.kind.is_chromium_based() {
        return Err(AppError::msg(format!(
            "Pure CDP requires a Chromium-based browser; {} is not supported",
            config.browser.kind
        )));
    }
    let mut builder = LaunchOptions::builder().headless(config.browser.headless);
    if let Some(exec_path) = config.browser.executable_path.as_deref() {
        builder = builder.executable_path(exec_path);
    } else {
        builder = builder.browser(config.browser.kind);
    }
    if let Some(dir) = &profile.user_data_dir {
        builder = builder.user_data_dir(dir);
    }
    if let Some(user_agent) = &config.browser.user_agent {
        builder = builder.user_agent(user_agent.as_str());
    }
    if let Some(locale) = &config.browser.lang {
        builder = builder.lang(locale.as_str());
    }
    if let Some((width, height)) = resolve_fingerprint(profile)
        .and_then(|fp| fp.screen().value().copied())
        .map(|screen| (screen.width, screen.height))
    {
        builder = builder.window_size(width, height);
    }
    builder.build().map_err(AppError::SeleniumBase)
}

/// Options for the profile's browser context: its proxy, if it has one.
fn context_options(proxy: Option<&str>) -> Result<ContextOptions, AppError> {
    let options = ContextOptions::new();
    match proxy.map(str::trim).filter(|spec| !spec.is_empty()) {
        Some(spec) => Ok(options.proxy(Proxy::parse(spec)?)),
        None => Ok(options),
    }
}

/// Compiles a profile's named/per-URL referrer rules into CDP interception [`Rule`]s.
pub(crate) fn compile_referrer_rules(rules: &[ReferrerRule]) -> Vec<Rule> {
    rules
        .iter()
        .map(|entry| {
            let mut rule = match &entry.replace_with {
                Some(value) => Rule::modify().set_header("Referer", value.clone()),
                None => Rule::modify().remove_header("Referer"),
            };
            if let Some(policy) = &entry.policy {
                rule = rule.set_header("Referrer-Policy", policy.clone());
            }
            rule.url(entry.url_match.clone())
        })
        .collect()
}

/// Precomputed stealth plan, storage restore script, and referrer rules built once per session
/// launch and shared with the background tab watcher.
struct SessionIdentity {
    plan: Option<StealthPlan>,
    fallback_locale: Option<String>,
    geolocation: Option<(f64, f64, f64)>,
    screen: Option<(u32, u32, f64)>,
    local_storage_script: Option<String>,
    referrer_rules: Vec<Rule>,
}

impl SessionIdentity {
    fn from_profile(profile: &Profile, config: &BrowserConfig) -> Self {
        let fingerprint = resolve_fingerprint(profile);
        let fallback_locale = config.browser.lang.clone().filter(|_| {
            fingerprint
                .as_ref()
                .is_none_or(|fp| fp.locale().is_natural())
        });
        let plan = fingerprint.as_ref().map(StealthPlan::new);
        let screen = profile
            .external_profile
            .as_ref()
            .and_then(|p| p.parameters.fingerprint.screen.as_ref())
            .map(|s| (s.width, s.height, s.pixel_ratio));
        Self {
            plan,
            fallback_locale,
            geolocation: geolocation(profile),
            screen,
            local_storage_script: local_storage_restore_script(&profile.local_storage),
            referrer_rules: compile_referrer_rules(&profile.referrer_rules),
        }
    }
}

/// Distinguishes the initial session tab from subsequently opened tabs in the same context.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabRegistration {
    /// Initial tab: grants context-wide browser permissions alongside per-tab overrides.
    Initial,
    /// Subsequent tab: browser-wide init scripts and context permissions are already installed,
    /// so only per-tab protocol overrides are applied.
    Subsequent,
}

/// Registers the profile's stealth and `localStorage` init scripts browser-wide so the
/// initial tab and every future tab receive each script exactly once.
async fn register_init_scripts(
    browser: &CdpBrowser,
    identity: &SessionIdentity,
) -> Result<(), LaunchError> {
    if let Some(plan) = identity.plan.as_ref() {
        let script = plan.init_script();
        if !script.is_empty() {
            browser
                .add_init_script(script)
                .await
                .map_err(|e| LaunchError::from_source(Stage::Overrides, e))?;
        }
    }
    if let Some(ls_script) = identity.local_storage_script.as_deref() {
        browser
            .add_init_script(ls_script)
            .await
            .map_err(|e| LaunchError::from_source(Stage::Overrides, e))?;
    }
    Ok(())
}

/// Opens the tab and gives it the profile's identity, cookies and start page.
async fn prepare(
    browser: &CdpBrowser,
    context: &BrowserContext,
    profile: &Profile,
    config: &BrowserConfig,
    start_url: Option<&str>,
    extra_interceptions: &Arc<Mutex<Vec<Interception>>>,
) -> Result<(Page, Option<Interception>, AbortHandle), LaunchError> {
    let identity = Arc::new(SessionIdentity::from_profile(profile, config));
    let page = context
        .new_page()
        .await
        .map_err(|e| LaunchError::from_source(Stage::Launch, e))?;
    register_init_scripts(browser, &identity).await?;
    apply_identity(browser, context, &page, &identity, TabRegistration::Initial)
        .await
        .map_err(|error| LaunchError::from_source(Stage::Overrides, error))?;
    let interception = if identity.referrer_rules.is_empty() {
        None
    } else {
        Some(
            page.intercept(identity.referrer_rules.clone())
                .await
                .map_err(|e| {
                    LaunchError::with_source(Stage::Overrides, "Failed to apply referrer rules", e)
                })?,
        )
    };
    if !profile.cookies.is_empty() {
        set_page_cookies(&page, &profile.cookies)
            .await
            .map_err(|error| LaunchError::from_source(Stage::Cookies, error))?;
    }
    let tab_watcher = install_multi_tab_propagation(
        browser,
        context,
        page.id(),
        Arc::clone(&identity),
        extra_interceptions,
    )
    .await;
    if let Some(url) = start_url.or(config.browser.url.as_deref())
        && let Err(error) = page.goto(url).await
    {
        tab_watcher.abort();
        return Err(LaunchError::from_source(Stage::Open, error));
    }
    Ok((page, interception, tab_watcher))
}

async fn install_multi_tab_propagation(
    browser: &CdpBrowser,
    context: &BrowserContext,
    initial_page_id: &str,
    identity: Arc<SessionIdentity>,
    extra_interceptions: &Arc<Mutex<Vec<Interception>>>,
) -> AbortHandle {
    let mut events = browser.events();
    if let Err(error) = browser
        .execute("Target.setDiscoverTargets", json!({ "discover": true }))
        .await
    {
        tracing::debug!(
            error = %error,
            "Target.setDiscoverTargets unavailable; relying on auto-attach events"
        );
    }

    let browser = browser.clone();
    let context = context.clone();
    let context_id = context.id().to_owned();
    let extra_interceptions = Arc::clone(extra_interceptions);
    let mut seen_targets = HashSet::from([initial_page_id.to_owned()]);

    let handle = tokio::spawn(async move {
        while let Some(event) = events.next().await {
            if !matches!(
                event.method.as_str(),
                "Target.targetCreated" | "Target.attachedToTarget"
            ) {
                continue;
            }
            let info = &event.params["targetInfo"];
            if info["type"].as_str() != Some("page") {
                continue;
            }
            if info["browserContextId"].as_str() != Some(context_id.as_str()) {
                continue;
            }
            let Some(target_id) = info["targetId"].as_str() else {
                continue;
            };
            if !seen_targets.insert(target_id.to_owned()) {
                continue;
            }
            let page = match browser.page(target_id).await {
                Ok(page) => page,
                Err(error) => {
                    tracing::debug!(
                        target_id = %target_id,
                        error = %error,
                        "new tab closed or unavailable before identity propagation"
                    );
                    continue;
                }
            };
            if let Err(error) = apply_identity(
                &browser,
                &context,
                &page,
                &identity,
                TabRegistration::Subsequent,
            )
            .await
            {
                tracing::warn!(
                    target_id = %target_id,
                    error = %error,
                    "failed to propagate identity to new tab"
                );
            }
            if !identity.referrer_rules.is_empty() {
                match page.intercept(identity.referrer_rules.clone()).await {
                    Ok(interception) => extra_interceptions.lock().await.push(interception),
                    Err(error) => {
                        tracing::warn!(
                            target_id = %target_id,
                            error = %error,
                            "failed to propagate referrer rules to new tab"
                        );
                    }
                }
            }
        }
    });
    handle.abort_handle()
}

async fn apply_plan_to_page(
    browser: &CdpBrowser,
    context: &BrowserContext,
    page: &Page,
    plan: &StealthPlan,
    registration: TabRegistration,
) -> Result<(), AppError> {
    for (method, params) in plan.overrides() {
        page.execute(method, params.clone())
            .await
            .map_err(|e| AppError::with_source("Failed to apply the fingerprint", e))?;
    }
    if registration == TabRegistration::Initial
        && let Some(grant) = plan.permission_grant(Some(context.id()))
    {
        browser
            .execute("Browser.grantPermissions", grant)
            .await
            .map_err(|e| AppError::with_source("Failed to apply the fingerprint", e))?;
    }
    Ok(())
}

/// Applies the precomputed fingerprint plan first and the profile's own settings after it, so
/// a profile's location and screen win over the fingerprint's.
async fn apply_identity(
    browser: &CdpBrowser,
    context: &BrowserContext,
    page: &Page,
    identity: &SessionIdentity,
    registration: TabRegistration,
) -> Result<(), AppError> {
    if let Some(plan) = identity.plan.as_ref() {
        apply_plan_to_page(browser, context, page, plan, registration).await?;
    }

    // A second locale override on the same tab can be refused, so only set one
    // when the fingerprint did not.
    if let Some(locale) = identity.fallback_locale.as_deref() {
        page.emulation()
            .locale(locale)
            .await
            .map_err(|e| AppError::with_source("Failed to set the locale", e))?;
        // The locale override changes `Intl`, but `navigator.language` and the
        // `Accept-Language` header follow the user agent override, so a page
        // would otherwise see two different languages.
        let user_agent = page
            .user_agent()
            .await
            .map_err(|e| AppError::with_source("Failed to read the user agent", e))?;
        page.execute(
            "Emulation.setUserAgentOverride",
            json!({
                // Strip HeadlessChrome so headless sessions do not advertise automation in the UA.
                "userAgent": user_agent.replace("HeadlessChrome", "Chrome"),
                "acceptLanguage": accept_language(locale),
            }),
        )
        .await
        .map_err(|e| AppError::with_source("Failed to set the language", e))?;
    }

    if let Some((latitude, longitude, accuracy)) = identity.geolocation {
        if registration == TabRegistration::Initial {
            grant_geolocation(browser, context)
                .await
                .map_err(|e| AppError::with_source("Failed to allow geolocation", e))?;
        }
        page.emulation()
            .geolocation(latitude, longitude, accuracy)
            .await
            .map_err(|e| AppError::with_source("Failed to set geolocation", e))?;
    }

    if let Some((width, height, pixel_ratio)) = identity.screen {
        page.execute(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": pixel_ratio,
                "mobile": false,
            }),
        )
        .await
        .map_err(|e| AppError::with_source("Failed to set screen size", e))?;
    }
    Ok(())
}

/// An `Accept-Language` value for a locale: `fr-FR` becomes `fr-FR,fr;q=0.9`,
/// the way a browser set to French sends it.
pub(super) fn accept_language(locale: &str) -> String {
    match locale.split_once('-') {
        Some((language, _region)) if !language.is_empty() => format!("{locale},{language};q=0.9"),
        _ => locale.to_owned(),
    }
}

/// Lets pages in the profile's context read the location it reports.
async fn grant_geolocation(
    browser: &CdpBrowser,
    context: &BrowserContext,
) -> Result<(), seleniumbase_rs::SeleniumBaseError> {
    browser
        .execute(
            "Browser.grantPermissions",
            json!({ "permissions": ["geolocation"], "browserContextId": context.id() }),
        )
        .await
        .map(drop)
}

async fn set_page_cookies(page: &Page, cookies: &[BrowserCookie]) -> Result<(), AppError> {
    let cookies: Vec<Cookie> = cookies.iter().map(to_cdp_cookie).collect();
    page.cookies().set(&cookies).await?;
    Ok(())
}

pub(super) fn to_cdp_cookie(cookie: &BrowserCookie) -> Cookie {
    let mut converted = Cookie::new(&cookie.name, &cookie.value)
        .domain(&cookie.domain)
        .path(&cookie.path)
        .http_only(cookie.http_only)
        .secure(cookie.secure);
    if let Some(expires) = cookie.expires {
        converted = converted.expires(expires);
    }
    match cookie.same_site.to_ascii_lowercase().as_str() {
        "strict" => converted.same_site(SameSite::Strict),
        "lax" => converted.same_site(SameSite::Lax),
        "none" | "no_restriction" => converted.same_site(SameSite::None),
        // Leave unset because CDP rejects unrecognized SameSite enum strings.
        _ => converted,
    }
}

fn from_cdp_cookie(cookie: Cookie) -> BrowserCookie {
    let same_site = match cookie.same_site {
        Some(SameSite::Strict) => "Strict",
        Some(SameSite::Lax) => "Lax",
        Some(SameSite::None) => "None",
        None => "",
        _ => "",
    };
    BrowserCookie {
        name: cookie.name,
        value: cookie.value,
        domain: cookie.domain,
        path: cookie.path,
        expires: cookie.expires,
        secure: cookie.secure,
        http_only: cookie.http_only,
        same_site: same_site.to_owned(),
    }
}

fn origin_from_url(raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}
