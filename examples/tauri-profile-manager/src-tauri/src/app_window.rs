//! A profile opened in a window of the app itself, with the profile's identity.
//!
//! The app runs on CEF on every desktop. The window gets the profile's whole
//! stealth plan through `tauri-plugin-sbrs-automation`'s `stealth` feature: the
//! init script ([`StealthScriptExt::stealth_script`]) and, over the CEF
//! DevTools channel (`stealth::cef::channel`), the overrides (user agent and
//! Client Hints, locale, time zone, screen) and the profile's cookies, before
//! it goes to the page. It has the profile's proxy, whose password prompts it
//! answers itself over the same channel, and a CEF profile of its
//! own; a window the plan cannot reach is closed rather than shown to the
//! site.
//!
//!
//! Each window is new, so it starts with the profile's current
//! fingerprint, keeps nothing on disk and shares no storage with the app's own
//! window. No capability names its label, so the site it shows cannot call the
//! app.

use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use seleniumbase_rs::sb_cdp::Proxy;

use tauri::webview::{PageLoadEvent, WebviewBuilder};
use tauri::window::WindowBuilder;
use tauri::{
    Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Runtime, Url,
    WebviewUrl, WindowEvent,
};
use tauri_plugin_sbrs_automation::stealth::StealthPlan;

use crate::models::Profile;
use crate::models::{build_config, resolve_fingerprint};
use serde_json::{Value, json};
use std::collections::HashMap;
use tauri::Webview;
use tauri_plugin_sbrs_automation::stealth::{
    DevToolsChannel, Interception, SeleniumBaseError, cef,
};
use tauri_runtime_cef::{
    AsCefWebviewDispatcher, DevToolsProtocol, WebviewCefExt, allocate_devtools_message_id,
};
use tracing::{error, warn};

use crate::models::{BrowserCookie, ReferrerRule};
use crate::session::{compile_referrer_rules, cookie_params};

/// Why opening or controlling a profile's app window failed.
#[derive(Debug)]
pub struct AppWindowError {
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for AppWindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AppWindowError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

impl From<SeleniumBaseError> for AppWindowError {
    fn from(error: SeleniumBaseError) -> Self {
        Self::from_source(error)
    }
}

impl AppWindowError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            source: None,
        }
    }

    fn with_source(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        let context = context.into();
        let message = format!("{context}: {source}");
        Self {
            message,
            source: Some(Box::new(source)),
        }
    }

    fn from_source(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self {
            message: source.to_string(),
            source: Some(Box::new(source)),
        }
    }
}

/// A proxy address a webview takes: `http`, `https` or `socks5`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyUrl(pub Url);

/// The profile's proxy as a webview takes it, with no user name or password in
/// the address, and the proxy's login when it has one; `None` when it has none or
/// names something else.
fn proxy_url(proxy: Option<&str>) -> Option<(ProxyUrl, Option<Proxy>)> {
    let text = proxy?.trim();
    let mut url = Url::parse(text).ok()?;
    if !matches!(url.scheme(), "http" | "https" | "socks5") {
        return None;
    }
    // CEF ignores a login written into the address; the window answers the
    // proxy's prompts instead, so the address keeps no secret.
    let login = Proxy::parse(text).ok().filter(Proxy::has_credentials);
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    Some((ProxyUrl(url), login))
}

const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;
const FNV1A_64_SEED_LO: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_SEED_HI: u64 = 0x8422_2325_cbf2_9ce4;
const DATA_STORE_HALF_BYTES: usize = 8;

/// The window's own CEF profile: 16 bytes from its label (FNV-1a, twice), so
/// each window has storage of its own.
fn data_store_id(label: &str) -> [u8; 16] {
    let fnv = |seed: u64| {
        label.bytes().fold(seed, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(FNV1A_64_PRIME)
        })
    };
    let mut id = [0u8; 16];
    id[..DATA_STORE_HALF_BYTES].copy_from_slice(&fnv(FNV1A_64_SEED_LO).to_le_bytes());
    id[DATA_STORE_HALF_BYTES..].copy_from_slice(&fnv(FNV1A_64_SEED_HI).to_le_bytes());
    id
}

/// Joins the window's CEF DevTools channel to the plugin's bridge. The
/// observer only hands answers on, so it never blocks CEF's UI thread.
fn connect<R>(window: &Webview<R>, login: Option<Proxy>) -> Result<DevToolsChannel, AppWindowError>
where
    R: Runtime,
    R::WebviewDispatcher: AsCefWebviewDispatcher,
{
    let sender = window.clone();
    let (channel, observer) = cef::channel(
        move |message| Ok(sender.send_dev_tools_message(message)?),
        || Ok(allocate_devtools_message_id()?),
    );
    let answerer = window.clone();
    let answered = Mutex::new(HashSet::new());
    window
        .on_dev_tools_protocol(move |protocol| match protocol {
            DevToolsProtocol::MethodResult {
                message_id,
                success,
                result,
            } => observer.method_result(message_id, success, &result),
            // Intercept Fetch events locally because the library never enables Fetch for proxy auth.
            DevToolsProtocol::Event { method, params } => match &login {
                Some(login) if method.starts_with("Fetch.") => {
                    answer_fetch(&answerer, &method, &params, login, &answered);
                }
                _ => observer.event(&method, &params),
            },
            DevToolsProtocol::Message(_) => {}
        })
        .map_err(|e| AppWindowError::with_source("Could not reach the window's DevTools", e))?;
    Ok(channel)
}

/// Answers one `Fetch` event of the window. It runs on CEF's UI thread, so it
/// only sends and never waits; the result comes back with an id the plugin's
/// observer did not allocate, which it ignores.
fn answer_fetch<R>(
    window: &Webview<R>,
    method: &str,
    params: &[u8],
    login: &Proxy,
    answered: &Mutex<HashSet<String>>,
) where
    R: Runtime,
    R::WebviewDispatcher: AsCefWebviewDispatcher,
{
    let params = match serde_json::from_slice::<Value>(params) {
        Ok(params) => params,
        Err(error) => {
            warn!(method, error = %error, "ignoring Fetch event with invalid JSON parameters");
            return;
        }
    };
    let answer = {
        let mut answered = answered.lock().unwrap_or_else(PoisonError::into_inner);
        fetch_answer(method, &params, login, &mut answered)
    };
    let Some((command, params)) = answer else {
        return;
    };
    let sent = allocate_devtools_message_id()
        .map_err(AppWindowError::from_source)
        .and_then(|id| {
            let message = json!({ "id": id, "method": command, "params": params });
            window
                .send_dev_tools_message(message.to_string().as_bytes())
                .map_err(AppWindowError::from_source)
        });
    if let Err(error) = sent {
        warn!(command, error = %error, "could not answer a paused request or a password prompt");
    }
}

/// What the window answers a `Fetch` event with, as a command and its
/// parameters. A paused request goes on unchanged. A password prompt from
/// the proxy gets `login` once per request; asked again, the login was wrong
/// and the prompt is cancelled rather than answered in a loop. Any other
/// prompt (a website's `401`) gets the browser's default and never the
/// proxy's account.
fn fetch_answer(
    method: &str,
    params: &Value,
    login: &Proxy,
    answered: &mut HashSet<String>,
) -> Option<(&'static str, Value)> {
    let request_id = params["requestId"].as_str()?.to_owned();
    match method {
        "Fetch.requestPaused" => {
            Some(("Fetch.continueRequest", json!({ "requestId": request_id })))
        }
        "Fetch.authRequired" => {
            let response = if params["authChallenge"]["source"].as_str() != Some("Proxy") {
                json!({ "response": "Default" })
            } else if answered.insert(request_id.clone()) {
                let (username, password) = login.credentials()?;
                json!({ "response": "ProvideCredentials", "username": username, "password": password })
            } else {
                json!({ "response": "CancelAuth" })
            };
            Some((
                "Fetch.continueWithAuth",
                json!({ "requestId": request_id, "authChallengeResponse": response }),
            ))
        }
        _ => None,
    }
}

/// Sends the plan's overrides, then the profile's cookies and referrer rules.
async fn prepare(
    channel: &DevToolsChannel,
    plan: &StealthPlan,
    cookies: &[BrowserCookie],
    referrer_rules: &[ReferrerRule],
    answers_proxy: bool,
) -> Result<Option<Interception>, SeleniumBaseError> {
    channel.apply(plan).await?;
    if !cookies.is_empty() {
        let cookies: Vec<Value> = cookies.iter().map(cookie_params).collect();
        channel
            .browser()
            .execute("Network.setCookies", json!({ "cookies": cookies }))
            .await?;
    }
    let interception = if referrer_rules.is_empty() {
        None
    } else {
        Some(
            channel
                .intercept(compile_referrer_rules(referrer_rules))
                .await?,
        )
    };
    if answers_proxy {
        // Enable Fetch auth handling so `answer_fetch` can answer proxy credential prompts.
        channel
            .browser()
            .execute(
                "Fetch.enable",
                json!({ "handleAuthRequests": true, "patterns": [{ "urlPattern": "*" }] }),
            )
            .await?;
    }
    Ok(interception)
}

/// The page a window opens when it is given none.
const BLANK: &str = "about:blank";

/// Numbers the windows, so each one gets a label of its own.
static OPENED: AtomicU64 = AtomicU64::new(0);

/// A window to open for a profile.
pub struct ProfileWindow {
    /// The window's label: `profile-`, the profile's id and a number.
    pub label: String,
    /// The window's title: the profile's name.
    pub title: String,
    /// The page the window goes to, once the stealth is in place.
    pub url: Url,
    /// The stealth of the profile's fingerprint.
    pub plan: StealthPlan,
    /// The profile's cookies, set before the window goes to `url`.
    pub cookies: Vec<BrowserCookie>,
    /// The profile's proxy, when it names one a webview can use.
    pub proxy: Option<ProxyUrl>,
    /// The proxy's login, when it has one: the window answers the proxy's
    /// password prompts with it, and with nothing else. Its `Debug` hides the
    /// password.
    pub proxy_login: Option<Proxy>,
    /// Optional per-URL referrer header rules compiled onto the window channel.
    pub referrer_rules: Vec<ReferrerRule>,
}

impl fmt::Debug for ProfileWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileWindow")
            .field("label", &self.label)
            .field("title", &self.title)
            .field("url", &self.url)
            .field("plan", &self.plan)
            .field("cookies_len", &self.cookies.len())
            .field("proxy", &self.proxy)
            .field("proxy_login", &self.proxy_login)
            .field("referrer_rules", &self.referrer_rules)
            .finish()
    }
}

impl ProfileWindow {
    /// Plans a window for `profile` at `url` (`about:blank` when `None` or
    /// empty), with the fingerprint a launch of the profile would use: its
    /// own, else its imported profile's.
    ///
    /// # Errors
    ///
    /// When the profile has no fingerprint, its id cannot be part of a window
    /// label, or `url` is not an `http` or `https` address.
    pub fn plan(profile: &Profile, url: Option<&str>) -> Result<Self, AppWindowError> {
        let url = start_url(url)?;
        let label = window_label(&profile.id)?;
        let config = build_config(profile)?;
        let fingerprint = resolve_fingerprint(profile).ok_or_else(|| {
            AppWindowError::new(format!(
                "\"{}\" has no fingerprint to open with: randomize it or set one first",
                profile.name
            ))
        })?;
        let (proxy, proxy_login) = proxy_url(config.browser.proxy.server.as_deref()).unzip();
        let proxy_login = proxy_login.flatten();
        if config.browser.proxy.server.is_some() && proxy.is_none() {
            warn!(profile_id = %profile.id, "the proxy is not an http or socks5 address: the window opens without it");
        }
        Ok(Self {
            label,
            title: profile.name.clone(),
            url,
            plan: StealthPlan::new(&fingerprint),
            cookies: profile.cookies.clone(),
            proxy,
            proxy_login,
            referrer_rules: profile.referrer_rules.clone(),
        })
    }

    /// Opens the window.
    ///
    /// # Errors
    ///
    /// What Tauri reports when it cannot build the window.
    pub fn open<R, M>(self, manager: &M) -> Result<(), AppWindowError>
    where
        R: Runtime,
        R::WebviewDispatcher: AsCefWebviewDispatcher,
        M: Manager<R>,
    {
        let Self {
            label,
            title,
            url,
            plan,
            cookies,
            proxy,
            proxy_login,
            referrer_rules,
        } = self;
        let failed = |e: tauri::Error| AppWindowError::with_source("Could not open the window", e);
        let window = WindowBuilder::new(manager, &label)
            .title(title)
            .inner_size(WIDTH, HEIGHT)
            .min_inner_size(MIN_WIDTH, MIN_HEIGHT)
            .build()
            .map_err(failed)?;
        // Isolate the toolbar in an app-origin child webview so external pages cannot invoke IPC (`capabilities/toolbar.json`).
        let toolbar = window
            .add_child(
                WebviewBuilder::new(
                    toolbar_label(&label),
                    WebviewUrl::App("toolbar.html".into()),
                )
                .position(LogicalPosition::new(0.0, 0.0))
                .size(LogicalSize::new(WIDTH, TOOLBAR_HEIGHT)),
            )
            .map_err(failed)?;
        // Open on `about:blank` first so stealth overrides apply before the first navigation request.
        let reports_to = toolbar.label().to_owned();
        let mut page =
            WebviewBuilder::new(page_label(&label), WebviewUrl::External(start_url(None)?))
                .position(LogicalPosition::new(0.0, TOOLBAR_HEIGHT))
                .size(LogicalSize::new(WIDTH, HEIGHT - TOOLBAR_HEIGHT))
                .incognito(true)
                .data_store_identifier(data_store_id(&label))
                .initialization_script_for_all_frames(plan.init_script())
                .on_page_load(move |page, payload| {
                    let report = json!({
                        "url": payload.url().as_str(),
                        "loading": matches!(payload.event(), PageLoadEvent::Started),
                    });
                    let _ = page.emit_to(reports_to.as_str(), PAGE_EVENT, report);
                });
        if let Some(proxy) = proxy {
            page = page.proxy_url(proxy.0);
        }
        let page = window.add_child(page).map_err(failed)?;
        lay_out(&window, &toolbar, &page, manager.app_handle().clone());
        let answers_proxy = proxy_login.is_some();
        let channel = connect(&page, proxy_login)?;
        manager
            .state::<OpenWindows>()
            .insert(&label, channel.clone());
        let app_handle = manager.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            // Destroy the window if stealth setup fails so the site never sees the unmasked browser.
            match prepare(&channel, &plan, &cookies, &referrer_rules, answers_proxy).await {
                Err(error) => {
                    error!(window = %label, error = %error, "could not apply the profile's stealth: closing the window");
                    let _ = window.destroy();
                }
                Ok(interception) => {
                    if let Some(interception) = interception {
                        app_handle
                            .state::<OpenWindows>()
                            .keep_interception(&label, interception);
                    }
                    if url.as_str() != BLANK
                        && let Err(error) = page.navigate(url)
                    {
                        error!(window = %label, error = %error, "could not go to the page");
                    }
                }
            }
        });
        Ok(())
    }
}

/// The window's first size, in logical pixels.
const WIDTH: f64 = 1280.0;
const HEIGHT: f64 = 820.0;
const MIN_WIDTH: f64 = 480.0;
/// The height of the toolbar above the page, in logical pixels.
const TOOLBAR_HEIGHT: f64 = 44.0;
/// Minimum window height (three toolbar heights) so toolbar and content stay usable.
const MIN_HEIGHT: f64 = TOOLBAR_HEIGHT * 3.0;
/// The event the page's loads are reported to its toolbar with.
const PAGE_EVENT: &str = "profile-page";

/// The label of a window's toolbar webview.
fn toolbar_label(window: &str) -> String {
    format!("{window}-toolbar")
}

/// The label of a window's page webview.
fn page_label(window: &str) -> String {
    format!("{window}-page")
}

/// Keeps the toolbar at the top and the page under it as the window is
/// resized, and forgets the window's channel when it closes.
fn lay_out<R: Runtime>(
    window: &tauri::Window<R>,
    toolbar: &Webview<R>,
    page: &Webview<R>,
    app: tauri::AppHandle<R>,
) {
    let (sized, toolbar, page) = (window.clone(), toolbar.clone(), page.clone());
    let label = window.label().to_owned();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(size) => {
            let scale = sized.scale_factor().unwrap_or(1.0);
            let bar = (TOOLBAR_HEIGHT * scale).round() as u32;
            let _ = toolbar.set_position(PhysicalPosition::new(0, 0));
            let _ = toolbar.set_size(PhysicalSize::new(size.width, bar));
            let _ = page.set_position(PhysicalPosition::new(0, bar));
            let _ = page.set_size(PhysicalSize::new(
                size.width,
                size.height.saturating_sub(bar),
            ));
        }
        WindowEvent::Destroyed => app.state::<OpenWindows>().remove(&label),
        _ => {}
    });
}

#[derive(Debug, Default)]
struct OpenWindowEntry {
    channel: Option<DevToolsChannel>,
    interception: Option<Interception>,
}

/// The DevTools channel of every open profile window's page, by window label,
/// for its toolbar, alongside active request interceptions kept alive for its lifetime.
#[derive(Debug, Default)]
pub struct OpenWindows(Mutex<HashMap<String, OpenWindowEntry>>);

impl OpenWindows {
    fn insert(&self, window: &str, channel: DevToolsChannel) {
        self.lock().entry(window.to_owned()).or_default().channel = Some(channel);
    }

    fn keep_interception(&self, window: &str, interception: Interception) {
        if let Some(entry) = self.lock().get_mut(window) {
            entry.interception = Some(interception);
        }
    }

    fn remove(&self, window: &str) {
        self.lock().remove(window);
    }

    /// The page channel of the window whose toolbar is `toolbar`, or `None`
    /// when `toolbar` is not a profile window's toolbar.
    fn for_toolbar(&self, toolbar: &str) -> Option<DevToolsChannel> {
        let window = toolbar.strip_suffix("-toolbar")?;
        self.lock()
            .get(window)
            .and_then(|entry| entry.channel.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, OpenWindowEntry>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A toolbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageAction {
    Back,
    Forward,
    Reload,
    Stop,
}

/// Does what the toolbar `toolbar` asked of its page: a button, or going to
/// what was typed in the address bar. It goes over the page's DevTools
/// channel, so the page cannot tell a person from the toolbar.
///
/// # Errors
///
/// When `toolbar` is not a profile window's toolbar, the address is not a web
/// address, or the page did not answer.
pub async fn control(
    windows: &OpenWindows,
    toolbar: &str,
    action: Option<PageAction>,
    typed: Option<&str>,
) -> Result<(), AppWindowError> {
    let channel = windows.for_toolbar(toolbar).ok_or_else(|| {
        AppWindowError::new(format!(
            "{toolbar} is not the toolbar of an open profile window"
        ))
    })?;
    let browser = channel.browser();
    let sent = match (action, typed) {
        (_, Some(typed)) => {
            let url = address(typed)?;
            browser
                .execute("Page.navigate", json!({ "url": url.as_str() }))
                .await
        }
        (Some(PageAction::Reload), None) => browser.execute("Page.reload", json!({})).await,
        (Some(PageAction::Stop), None) => browser.execute("Page.stopLoading", json!({})).await,
        (Some(step), None) => {
            let history = browser
                .execute("Page.getNavigationHistory", json!({}))
                .await;
            match history.map(|history| history_step(&history, step)) {
                Ok(Some(entry)) => {
                    browser
                        .execute("Page.navigateToHistoryEntry", json!({ "entryId": entry }))
                        .await
                }
                Ok(None) => return Ok(()),
                Err(error) => Err(error),
            }
        }
        (None, None) => return Ok(()),
    };
    sent.map(drop).map_err(AppWindowError::from)
}

/// The id of the history entry one step back or forward of the current one,
/// from `Page.getNavigationHistory`'s answer; `None` at either end.
fn history_step(history: &Value, step: PageAction) -> Option<i64> {
    let current = history["currentIndex"].as_i64()?;
    let index = match step {
        PageAction::Back => current.checked_sub(1)?,
        PageAction::Forward => current.checked_add(1)?,
        PageAction::Reload | PageAction::Stop => return None,
    };
    history["entries"].get(usize::try_from(index).ok()?)?["id"].as_i64()
}

/// What the address bar goes to: an `http` or `https` address, with
/// `https://` added when none is typed.
fn address(typed: &str) -> Result<Url, AppWindowError> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(AppWindowError::new("Type an address"));
    }
    let full = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let url = Url::parse(&full)
        .map_err(|e| AppWindowError::with_source(format!("Not a web address: {typed}"), e))?;
    if matches!(url.scheme(), "http" | "https") {
        Ok(url)
    } else {
        Err(AppWindowError::new(format!(
            "Only http and https pages open here, not {typed}"
        )))
    }
}

/// The page to open: an `http` or `https` address, or `about:blank`.
fn start_url(url: Option<&str>) -> Result<Url, AppWindowError> {
    let text = url
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(BLANK);
    let parsed = Url::parse(text)
        .map_err(|e| AppWindowError::with_source(format!("Not a web address: {text}"), e))?;
    if parsed.as_str() == BLANK || matches!(parsed.scheme(), "http" | "https") {
        Ok(parsed)
    } else {
        Err(AppWindowError::new(format!(
            "Only http and https pages open in an app window, not {text}"
        )))
    }
}

/// A label no other window has. An id of anything but ASCII letters, digits,
/// `-` and `_` is refused rather than changed, so two profiles can never
/// share a label.
fn window_label(id: &str) -> Result<String, AppWindowError> {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if id.is_empty() || !id.chars().all(fits) {
        return Err(AppWindowError::new(format!(
            "The profile id {id:?} cannot name a window"
        )));
    }
    let number = OPENED.fetch_add(1, Ordering::Relaxed);
    Ok(format!("profile-{id}-{number}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::default_profiles;
    use tauri_plugin_sbrs_automation::stealth::{Fingerprint, OsType};

    #[test]
    fn only_http_https_and_socks5_proxies_reach_the_window() {
        for proxy in [
            "http://10.0.0.1:8080",
            "https://p.example:443",
            "socks5://127.0.0.1:9050",
        ] {
            assert!(proxy_url(Some(proxy)).is_some(), "{proxy}");
        }
        for proxy in ["", "10.0.0.1:8080", "ftp://p.example", "not a url"] {
            assert!(proxy_url(Some(proxy)).is_none(), "{proxy}");
        }
        assert!(proxy_url(None).is_none());
    }

    /// The login of a fake proxy, as a profile names it.
    const FAKE_LOGIN: &str = "http://alice:fake-pw-7@proxy.example:8080";

    fn login() -> Proxy {
        Proxy::parse(FAKE_LOGIN).unwrap()
    }

    #[test]
    fn the_proxy_login_stays_out_of_the_address_and_the_debug_output() {
        let mut profile = masked();
        profile.proxy = Some(FAKE_LOGIN.into());
        let window = ProfileWindow::plan(&profile, None).unwrap();
        let address = &window.proxy.as_ref().unwrap().0;
        assert_eq!(address.as_str(), "http://proxy.example:8080/");
        let login = window.proxy_login.as_ref().unwrap();
        assert_eq!(login.credentials(), Some(("alice", "fake-pw-7")));
        assert!(!format!("{window:?}").contains("fake-pw-7"));
    }

    #[test]
    fn a_proxy_without_a_login_needs_no_answers() {
        let (_, login) = proxy_url(Some("socks5://127.0.0.1:9050")).unwrap();
        assert!(login.is_none());
    }

    #[test]
    fn the_proxys_prompt_gets_the_login_once() {
        let mut answered = HashSet::new();
        let prompt = json!({
            "requestId": "r1",
            "authChallenge": { "source": "Proxy", "origin": "http://proxy.example:8080" },
        });
        let (method, params) =
            fetch_answer("Fetch.authRequired", &prompt, &login(), &mut answered).unwrap();
        assert_eq!(method, "Fetch.continueWithAuth");
        assert_eq!(params["requestId"], "r1");
        assert_eq!(
            params["authChallengeResponse"],
            json!({ "response": "ProvideCredentials", "username": "alice", "password": "fake-pw-7" })
        );
        // Cancel on repeat challenges for the same request so wrong credentials never loop.
        let (_, again) =
            fetch_answer("Fetch.authRequired", &prompt, &login(), &mut answered).unwrap();
        assert_eq!(again["authChallengeResponse"]["response"], "CancelAuth");
    }

    #[test]
    fn a_websites_prompt_never_gets_the_proxy_login() {
        let mut answered = HashSet::new();
        for source in [json!("Server"), Value::Null] {
            let prompt = json!({
                "requestId": "r2",
                "authChallenge": { "source": source, "origin": "https://site.example" },
            });
            let (_, params) =
                fetch_answer("Fetch.authRequired", &prompt, &login(), &mut answered).unwrap();
            assert_eq!(
                params["authChallengeResponse"],
                json!({ "response": "Default" })
            );
        }
    }

    #[test]
    fn a_paused_request_goes_on_unchanged() {
        let mut answered = HashSet::new();
        let paused = json!({ "requestId": "r3", "request": { "url": "https://site.example/" } });
        assert_eq!(
            fetch_answer("Fetch.requestPaused", &paused, &login(), &mut answered),
            Some(("Fetch.continueRequest", json!({ "requestId": "r3" })))
        );
        assert_eq!(
            fetch_answer(
                "Network.requestWillBeSent",
                &paused,
                &login(),
                &mut answered
            ),
            None
        );
    }

    #[test]
    fn each_label_gets_a_data_store_of_its_own_and_the_same_one_every_time() {
        assert_eq!(data_store_id("profile-a-0"), data_store_id("profile-a-0"));
        assert_ne!(data_store_id("profile-a-0"), data_store_id("profile-a-1"));
    }

    #[test]
    fn back_and_forward_step_through_the_history() {
        let history = json!({
            "currentIndex": 1,
            "entries": [{ "id": 10 }, { "id": 11 }, { "id": 12 }],
        });
        assert_eq!(history_step(&history, PageAction::Back), Some(10));
        assert_eq!(history_step(&history, PageAction::Forward), Some(12));
        let first = json!({ "currentIndex": 0, "entries": [{ "id": 10 }] });
        assert_eq!(history_step(&first, PageAction::Back), None);
        assert_eq!(history_step(&first, PageAction::Forward), None);
        assert_eq!(history_step(&history, PageAction::Reload), None);
    }

    #[test]
    fn the_address_bar_takes_web_addresses_only() {
        assert_eq!(
            address("example.com").unwrap().as_str(),
            "https://example.com/"
        );
        assert_eq!(
            address(" http://127.0.0.1:8080/a ").unwrap().as_str(),
            "http://127.0.0.1:8080/a"
        );
        for typed in [
            "",
            "  ",
            "file:///etc/passwd",
            "javascript://x",
            "ftp://p.example",
        ] {
            assert!(address(typed).is_err(), "{typed:?} was accepted");
        }
    }

    #[test]
    fn a_toolbar_reaches_only_its_own_windows_page() {
        let windows = OpenWindows::default();
        assert!(windows.for_toolbar("profile-a-0-toolbar").is_none());
        assert!(windows.for_toolbar("profile-a-0-page").is_none());
        assert!(windows.for_toolbar("main").is_none());
        assert_eq!(toolbar_label("profile-a-0"), "profile-a-0-toolbar");
        assert_eq!(page_label("profile-a-0"), "profile-a-0-page");
    }

    fn masked() -> Profile {
        let mut profile = default_profiles().remove(0);
        profile.fingerprint = Some(Fingerprint::randomized(OsType::Windows, 7));
        profile
    }

    #[test]
    fn the_window_runs_the_profiles_fingerprint_script() {
        let mut profile = masked();
        profile.referrer_rules.push(ReferrerRule {
            url_match: "https://example.com/*".to_owned(),
            replace_with: Some("https://example.com/".to_owned()),
            policy: Some("origin".to_owned()),
        });
        let window = ProfileWindow::plan(&profile, Some("https://example.com/")).unwrap();
        let expected = StealthPlan::new(profile.fingerprint.as_ref().unwrap());
        assert_eq!(window.plan.init_script(), expected.init_script());
        assert_eq!(window.url.as_str(), "https://example.com/");
        assert_eq!(window.title, profile.name);
        assert_eq!(window.referrer_rules.len(), 1);
    }

    #[test]
    fn a_profile_without_a_fingerprint_is_refused() {
        let mut profile = masked();
        profile.fingerprint = None;
        let error = ProfileWindow::plan(&profile, None).unwrap_err().to_string();
        assert!(error.contains("no fingerprint"), "{error}");
    }

    #[test]
    fn without_an_address_the_window_opens_a_blank_page() {
        for url in [None, Some(""), Some("  ")] {
            let window = ProfileWindow::plan(&masked(), url).unwrap();
            assert_eq!(window.url.as_str(), BLANK, "{url:?}");
        }
    }

    #[test]
    fn only_web_pages_open() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "tauri://localhost/",
            "about:config",
            "example.com",
        ] {
            assert!(
                ProfileWindow::plan(&masked(), Some(url)).is_err(),
                "{url} was accepted"
            );
        }
        assert!(ProfileWindow::plan(&masked(), Some("http://127.0.0.1:8080/")).is_ok());
    }

    #[test]
    fn each_window_gets_a_label_of_its_own() {
        let profile = masked();
        let first = ProfileWindow::plan(&profile, None).unwrap().label;
        let second = ProfileWindow::plan(&profile, None).unwrap().label;
        assert_ne!(first, second);
        for label in [&first, &second] {
            assert!(
                label.starts_with(&format!("profile-{}-", profile.id)),
                "{label}"
            );
        }
    }

    #[test]
    fn an_id_that_cannot_name_a_window_is_refused() {
        for id in ["", "a b", "a/b", "ä"] {
            let mut profile = masked();
            profile.id = id.to_owned();
            assert!(
                ProfileWindow::plan(&profile, None).is_err(),
                "{id:?} was accepted"
            );
        }
    }
}
