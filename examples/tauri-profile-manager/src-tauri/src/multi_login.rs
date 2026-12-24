//! Real Pure CDP isolated `BrowserContext` multi-login orchestration and
//! pairwise cookie-jar isolation verification.

use std::collections::HashSet;
use std::fmt;
use std::time::Instant;

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::task::JoinSet;

use seleniumbase_rs::SeleniumBaseError;
use seleniumbase_rs::sb_cdp::{Browser as CdpBrowser, ContextOptions, LaunchOptions, Page, Proxy};
use seleniumbase_rs_stealth::client::PageFingerprintExt;
use seleniumbase_rs_stealth::identity::Fingerprint;

use crate::models::{BrowserCookie, Profile, resolve_fingerprint};

/// Selectors used when an account specifies login credentials.
#[derive(Clone, Default, Deserialize)]
pub struct MultiLoginSelectors {
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub submit: Option<String>,
}

impl fmt::Debug for MultiLoginSelectors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiLoginSelectors")
            .field("has_username", &self.username.is_some())
            .field("has_password", &self.password.is_some())
            .field("has_submit", &self.submit.is_some())
            .finish()
    }
}

/// One account / persona to run inside its own isolated `BrowserContext`.
#[derive(Clone, Deserialize)]
pub struct MultiLoginAccount {
    pub name: String,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub user_agent: Option<String>,
}

impl fmt::Debug for MultiLoginAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiLoginAccount")
            .field("name", &self.name)
            .field("profile_id", &self.profile_id)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("proxy", &self.proxy.as_ref().map(|_| "<redacted>"))
            .field("user_agent", &self.user_agent)
            .finish()
    }
}

/// Payload for `POST /api/v1/multi_login/run`.
#[derive(Clone, Debug, Deserialize)]
pub struct MultiLoginRequest {
    pub target_url: String,
    #[serde(default)]
    pub selectors: MultiLoginSelectors,
    #[serde(default)]
    pub accounts: Vec<MultiLoginAccount>,
}

/// Per-context result returned by `POST /api/v1/multi_login/run`.
#[derive(Clone, Serialize)]
pub struct MultiLoginContextResult {
    pub account_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub context_id: String,
    pub cookies: Vec<BrowserCookie>,
    pub cookies_count: usize,
    pub partition_digest: String,
    pub authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl fmt::Debug for MultiLoginContextResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MultiLoginContextResult")
            .field("account_name", &self.account_name)
            .field("profile_id", &self.profile_id)
            .field("context_id", &self.context_id)
            .field("cookies_count", &self.cookies_count)
            .field("partition_digest", &self.partition_digest)
            .field("authenticated", &self.authenticated)
            .field("error", &self.error)
            .finish()
    }
}

/// Pairwise comparison between two contexts' cookie jars.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PairwiseIsolationEntry {
    pub account_a: String,
    pub account_b: String,
    pub context_a: String,
    pub context_b: String,
    pub shared_tokens: Vec<String>,
    pub isolated: bool,
}

/// Error recorded for a specific account context during a multi-login run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MultiLoginErrorEntry {
    pub account_name: String,
    pub message: String,
}

/// Structured multi-login isolation report returned by `POST /api/v1/multi_login/run`.
#[derive(Clone, Debug, Serialize)]
pub struct MultiLoginReport {
    pub target_url: String,
    pub contexts: Vec<MultiLoginContextResult>,
    pub cookies_count: usize,
    pub isolated: bool,
    pub pairwise: Vec<PairwiseIsolationEntry>,
    pub elapsed_ms: u64,
    pub errors: Vec<MultiLoginErrorEntry>,
}

/// Validated multi-login inputs ready for Pure CDP execution.
#[derive(Clone, Debug)]
pub struct ValidatedMultiLoginRequest {
    pub target_url: String,
    pub selectors: MultiLoginSelectors,
    pub accounts: Vec<ValidatedAccount>,
}

#[derive(Clone)]
pub struct ValidatedAccount {
    pub name: String,
    pub profile_id: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub proxy: Option<Proxy>,
    pub user_agent: Option<String>,
    pub fingerprint: Option<Fingerprint>,
}

impl fmt::Debug for ValidatedAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidatedAccount")
            .field("name", &self.name)
            .field("profile_id", &self.profile_id)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("has_proxy", &self.proxy.is_some())
            .field("user_agent", &self.user_agent)
            .field("has_fingerprint", &self.fingerprint.is_some())
            .finish()
    }
}

/// Validation or browser launch failure for multi-login runs.
#[derive(Debug)]
pub enum MultiLoginError {
    InvalidInput {
        message: String,
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    BrowserLaunch(SeleniumBaseError),
}

impl MultiLoginError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidInput {
            message: message.into(),
            source: None,
        }
    }

    fn invalid_with_source(
        message: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        let context = message.into();
        Self::InvalidInput {
            message: format!("{context}: {source}"),
            source: Some(Box::new(source)),
        }
    }
}

impl fmt::Display for MultiLoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput { message, .. } => f.write_str(message),
            Self::BrowserLaunch(err) => write!(f, "Failed to launch CDP browser: {err}"),
        }
    }
}

impl std::error::Error for MultiLoginError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidInput { source, .. } => source
                .as_deref()
                .map(|err| err as &(dyn std::error::Error + 'static)),
            Self::BrowserLaunch(err) => Some(err),
        }
    }
}

#[derive(Debug)]
struct ContextStepError {
    message: String,
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl ContextStepError {
    fn with_source(
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        let context = context.into();
        Self {
            message: format!("{context}: {source}"),
            source: Box::new(source),
        }
    }
}

impl fmt::Display for ContextStepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ContextStepError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Validates target URL (`http`/`https`), account list, and optional proxies.
///
/// # Errors
///
/// Returns [`MultiLoginError::InvalidInput`] when the URL is not `http`/`https`,
/// no accounts are supplied, an account name is blank, a referenced profile does
/// not exist, or a proxy specification cannot be parsed.
pub fn validate_request(
    req: MultiLoginRequest,
    profiles: &[Profile],
) -> Result<ValidatedMultiLoginRequest, MultiLoginError> {
    let raw_url = req.target_url.trim();
    let parsed_url = reqwest::Url::parse(raw_url).map_err(|error| {
        MultiLoginError::invalid_with_source(format!("Invalid target_url {raw_url:?}"), error)
    })?;
    if !matches!(parsed_url.scheme(), "http" | "https") || !parsed_url.has_host() {
        return Err(MultiLoginError::invalid(
            "target_url must be an http or https URL with a host",
        ));
    }
    if req.accounts.is_empty() {
        return Err(MultiLoginError::invalid(
            "Provide at least one account or profile",
        ));
    }

    let mut accounts = Vec::with_capacity(req.accounts.len());
    for entry in req.accounts {
        let name = entry.name.trim().to_owned();
        if name.is_empty() {
            return Err(MultiLoginError::invalid(
                "Every account needs a non-empty name",
            ));
        }
        let linked = match entry
            .profile_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(pid) => {
                let found = profiles
                    .iter()
                    .find(|p| p.id == pid)
                    .ok_or_else(|| MultiLoginError::invalid(format!("Profile not found: {pid}")))?;
                Some(found)
            }
            None => None,
        };
        let proxy_spec = entry
            .proxy
            .as_deref()
            .or_else(|| linked.and_then(|p| p.proxy.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let proxy = match proxy_spec {
            Some(spec) => Some(Proxy::parse(spec).map_err(|error| {
                MultiLoginError::invalid_with_source(format!("Invalid proxy for {name}"), error)
            })?),
            None => None,
        };
        let user_agent = entry
            .user_agent
            .as_deref()
            .or_else(|| linked.and_then(|p| p.user_agent.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        accounts.push(ValidatedAccount {
            name,
            profile_id: linked.map(|p| p.id.clone()),
            username: entry.username.filter(|s| !s.is_empty()),
            password: entry.password.filter(|s| !s.is_empty()),
            proxy,
            user_agent,
            fingerprint: linked.and_then(resolve_fingerprint),
        });
    }

    Ok(ValidatedMultiLoginRequest {
        target_url: parsed_url.to_string(),
        selectors: req.selectors,
        accounts,
    })
}

/// Launches a headless Pure CDP browser, runs each account in its own isolated
/// `BrowserContext`, reads `Network.getCookies` per context, verifies pairwise
/// isolation, and closes the browser cleanly.
///
/// # Errors
///
/// Returns [`MultiLoginError::BrowserLaunch`] if Chrome cannot be started.
pub async fn run_multi_login(
    req: &ValidatedMultiLoginRequest,
) -> Result<MultiLoginReport, MultiLoginError> {
    let options = LaunchOptions::builder()
        .headless(true)
        .build()
        .map_err(MultiLoginError::BrowserLaunch)?;
    let browser = CdpBrowser::launch(options)
        .await
        .map_err(MultiLoginError::BrowserLaunch)?;
    let report = run_multi_login_with_browser(&browser, req).await;
    if let Err(error) = browser.close().await {
        tracing::warn!(error = %error, "failed to close multi-login CDP browser");
    }
    Ok(report)
}

/// Runs concurrent isolated `BrowserContext` sessions against an existing [`CdpBrowser`].
pub async fn run_multi_login_with_browser(
    browser: &CdpBrowser,
    req: &ValidatedMultiLoginRequest,
) -> MultiLoginReport {
    let started = Instant::now();
    let mut join_set = JoinSet::new();
    for (idx, account) in req.accounts.iter().cloned().enumerate() {
        let browser = browser.clone();
        let target_url = req.target_url.clone();
        let selectors = req.selectors.clone();
        join_set.spawn(async move {
            let outcome = run_single_context(&browser, &target_url, &selectors, &account).await;
            (idx, account, outcome)
        });
    }

    let mut ordered: Vec<Option<MultiLoginContextResult>> = vec![None; req.accounts.len()];
    let mut errors = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((idx, _account, Ok(result))) => {
                if let Some(msg) = &result.error {
                    errors.push(MultiLoginErrorEntry {
                        account_name: result.account_name.clone(),
                        message: msg.clone(),
                    });
                }
                if let Some(slot) = ordered.get_mut(idx) {
                    *slot = Some(result);
                }
            }
            Ok((idx, account, Err(step_error))) => {
                let msg = step_error.to_string();
                errors.push(MultiLoginErrorEntry {
                    account_name: account.name.clone(),
                    message: msg.clone(),
                });
                if let Some(slot) = ordered.get_mut(idx) {
                    *slot = Some(MultiLoginContextResult {
                        account_name: account.name,
                        profile_id: account.profile_id,
                        context_id: String::new(),
                        cookies: Vec::new(),
                        cookies_count: 0,
                        partition_digest: compute_partition_digest("", &[]),
                        authenticated: false,
                        error: Some(msg),
                    });
                }
            }
            Err(join_error) => {
                errors.push(MultiLoginErrorEntry {
                    account_name: "context-task".to_owned(),
                    message: join_error.to_string(),
                });
            }
        }
    }

    let contexts: Vec<MultiLoginContextResult> = ordered.into_iter().flatten().collect();
    let cookies_count = contexts.iter().map(|c| c.cookies_count).sum();
    let (isolated, pairwise) = verify_pairwise_isolation(&contexts);
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    MultiLoginReport {
        target_url: req.target_url.clone(),
        contexts,
        cookies_count,
        isolated: isolated && errors.is_empty(),
        pairwise,
        elapsed_ms,
        errors,
    }
}

async fn run_single_context(
    browser: &CdpBrowser,
    target_url: &str,
    selectors: &MultiLoginSelectors,
    account: &ValidatedAccount,
) -> Result<MultiLoginContextResult, ContextStepError> {
    let options = match &account.proxy {
        Some(proxy) => ContextOptions::new().proxy(proxy.clone()),
        None => ContextOptions::new(),
    };
    let context = browser
        .new_context_with(options)
        .await
        .map_err(|e| ContextStepError::with_source("Failed to create browser context", e))?;
    let context_id = context.id().to_owned();

    let step_result: Result<(Vec<BrowserCookie>, bool, Option<String>), ContextStepError> = async {
        let page = context
            .new_page()
            .await
            .map_err(|e| ContextStepError::with_source("Failed to open page in context", e))?;
        if let Some(fp) = &account.fingerprint {
            page.apply_fingerprint(fp)
                .await
                .map_err(|e| ContextStepError::with_source("Failed to apply fingerprint", e))?;
        } else if let Some(ua) = &account.user_agent {
            page.execute("Network.setUserAgentOverride", json!({ "userAgent": ua }))
                .await
                .map_err(|e| ContextStepError::with_source("Failed to set user agent", e))?;
        }
        page.goto(target_url)
            .await
            .map_err(|e| ContextStepError::with_source("Navigation failed", e))?;

        let mut step_error = None;
        let authenticated = match maybe_submit_credentials(&page, selectors, account).await {
            Ok(submitted) => submitted,
            Err(err) => {
                step_error = Some(err.to_string());
                false
            }
        };
        let cookies = read_context_cookies(&page, target_url)
            .await
            .map_err(|e| ContextStepError::with_source("Failed to read cookies", e))?;
        Ok((cookies, authenticated, step_error))
    }
    .await;

    if let Err(dispose_error) = context.dispose().await {
        tracing::warn!(
            context_id = %context_id,
            error = %dispose_error,
            "failed to dispose isolated multi-login context"
        );
    }

    let (cookies, authenticated, error) = step_result?;
    let cookies_count = cookies.len();
    let partition_digest = compute_partition_digest(&context_id, &cookies);
    Ok(MultiLoginContextResult {
        account_name: account.name.clone(),
        profile_id: account.profile_id.clone(),
        context_id,
        cookies,
        cookies_count,
        partition_digest,
        authenticated,
        error,
    })
}

async fn maybe_submit_credentials(
    page: &Page,
    selectors: &MultiLoginSelectors,
    account: &ValidatedAccount,
) -> Result<bool, ContextStepError> {
    let (Some(username), Some(password)) = (&account.username, &account.password) else {
        return Ok(false);
    };
    let user_sel = selectors
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let pass_sel = selectors
        .password
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let submit_sel = selectors
        .submit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (Some(u_sel), Some(p_sel), Some(s_sel)) = (user_sel, pass_sel, submit_sel) else {
        return Ok(false);
    };

    page.locator(u_sel).fill(username).await.map_err(|e| {
        ContextStepError::with_source(format!("Failed to fill username ({u_sel})"), e)
    })?;
    page.locator(p_sel).fill(password).await.map_err(|e| {
        ContextStepError::with_source(format!("Failed to fill password ({p_sel})"), e)
    })?;
    page.locator(s_sel).click().await.map_err(|e| {
        ContextStepError::with_source(format!("Failed to submit form ({s_sel})"), e)
    })?;
    Ok(true)
}

async fn read_context_cookies(
    page: &Page,
    target_url: &str,
) -> Result<Vec<BrowserCookie>, SeleniumBaseError> {
    let response = page
        .execute("Network.getCookies", json!({ "urls": [target_url] }))
        .await?;
    Ok(response["cookies"]
        .as_array()
        .map_or_default(|items| items.iter().map(cookie_from_protocol_value).collect()))
}

fn cookie_from_protocol_value(value: &Value) -> BrowserCookie {
    BrowserCookie {
        name: value["name"].as_str().unwrap_or_default().to_owned(),
        value: value["value"].as_str().unwrap_or_default().to_owned(),
        domain: value["domain"].as_str().unwrap_or_default().to_owned(),
        path: value["path"].as_str().unwrap_or("/").to_owned(),
        expires: value["expires"].as_f64().filter(|seconds| *seconds >= 0.0),
        secure: value["secure"].as_bool().unwrap_or(false),
        http_only: value["httpOnly"].as_bool().unwrap_or(false),
        same_site: value["sameSite"].as_str().unwrap_or_default().to_owned(),
    }
}

fn compute_partition_digest(context_id: &str, cookies: &[BrowserCookie]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut payload = String::from(context_id);
    for cookie in cookies {
        payload.push('|');
        payload.push_str(&cookie.domain);
        payload.push(':');
        payload.push_str(&cookie.name);
        payload.push('=');
        payload.push_str(&cookie.value);
    }
    let hash = digest(&SHA256, payload.as_bytes());
    let mut hex = String::with_capacity(16);
    for &byte in hash.as_ref().iter().take(8) {
        hex.push(HEX[usize::from(byte >> 4)] as char);
        hex.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    format!("sha256:{hex}")
}

/// Checks pairwise cookie-jar isolation across all context results.
pub fn verify_pairwise_isolation(
    contexts: &[MultiLoginContextResult],
) -> (bool, Vec<PairwiseIsolationEntry>) {
    let mut entries = Vec::new();
    let mut all_isolated = true;
    for (i, left) in contexts.iter().enumerate() {
        let left_values: HashSet<&str> = left
            .cookies
            .iter()
            .map(|c| c.value.as_str())
            .filter(|v| !v.is_empty())
            .collect();
        for right in contexts.iter().skip(i + 1) {
            let shared_tokens: Vec<String> = right
                .cookies
                .iter()
                .filter(|c| !c.value.is_empty() && left_values.contains(c.value.as_str()))
                .map(|c| format!("{}=<shared>", c.name))
                .collect();
            let distinct_context_ids =
                !left.context_id.is_empty() && left.context_id != right.context_id;
            let pair_isolated = distinct_context_ids && shared_tokens.is_empty();
            if !pair_isolated {
                all_isolated = false;
            }
            entries.push(PairwiseIsolationEntry {
                account_a: left.account_name.clone(),
                account_b: right.account_name.clone(),
                context_a: left.context_id.clone(),
                context_b: right.context_id.clone(),
                shared_tokens,
                isolated: pair_isolated,
            });
        }
    }
    (all_isolated, entries)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn validates_target_url_and_accounts() {
        let bad_scheme = validate_request(
            MultiLoginRequest {
                target_url: "javascript:alert(1)".to_owned(),
                selectors: MultiLoginSelectors::default(),
                accounts: vec![MultiLoginAccount {
                    name: "Alice".to_owned(),
                    profile_id: None,
                    username: None,
                    password: None,
                    proxy: None,
                    user_agent: None,
                }],
            },
            &[],
        );
        assert!(matches!(
            bad_scheme,
            Err(MultiLoginError::InvalidInput { .. })
        ));

        let empty_accounts = validate_request(
            MultiLoginRequest {
                target_url: "https://example.com/login".to_owned(),
                selectors: MultiLoginSelectors::default(),
                accounts: vec![],
            },
            &[],
        );
        assert!(matches!(
            empty_accounts,
            Err(MultiLoginError::InvalidInput { .. })
        ));
    }

    #[tokio::test]
    async fn mocked_multi_login_runs_isolated_contexts_and_cleans_up() {
        let (browser, mock) = CdpBrowser::new_mocked();
        let ctx_seq = AtomicUsize::new(0);
        mock.on("Target.createBrowserContext", move |_| {
            let n = ctx_seq.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({ "browserContextId": format!("CTX-{n}") }))
        });
        let target_seq = AtomicUsize::new(0);
        mock.on("Target.createTarget", move |_| {
            let n = target_seq.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({ "targetId": format!("T-{n}") }))
        });
        let sess_seq = AtomicUsize::new(0);
        mock.on("Target.attachToTarget", move |_| {
            let n = sess_seq.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({ "sessionId": format!("S-{n}") }))
        });
        let nav_mock = mock.clone();
        mock.on("Page.navigate", move |_| {
            for sid in ["S-1", "S-2"] {
                nav_mock.emit(
                    "Page.loadEventFired",
                    json!({ "timestamp": 0.0 }),
                    Some(sid),
                );
            }
            Ok(json!({ "frameId": "F1", "loaderId": "L1" }))
        });
        mock.on("Runtime.evaluate", |params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            if expr.contains("readyState") {
                Ok(json!({ "result": { "value": "complete" } }))
            } else {
                Ok(json!({ "result": { "value": true } }))
            }
        });
        let cookie_seq = AtomicUsize::new(0);
        mock.on("Network.getCookies", move |_| {
            let n = cookie_seq.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(json!({
                "cookies": [{
                    "name": "session_id",
                    "value": format!("token-{n}"),
                    "domain": "example.com",
                    "path": "/",
                    "httpOnly": true,
                    "secure": true,
                    "sameSite": "Lax"
                }]
            }))
        });

        let validated = validate_request(
            MultiLoginRequest {
                target_url: "https://example.com/login".to_owned(),
                selectors: MultiLoginSelectors::default(),
                accounts: vec![
                    MultiLoginAccount {
                        name: "Alice".to_owned(),
                        profile_id: None,
                        username: None,
                        password: None,
                        proxy: None,
                        user_agent: None,
                    },
                    MultiLoginAccount {
                        name: "Bob".to_owned(),
                        profile_id: None,
                        username: None,
                        password: None,
                        proxy: None,
                        user_agent: None,
                    },
                ],
            },
            &[],
        )
        .unwrap();

        let report = run_multi_login_with_browser(&browser, &validated).await;

        assert!(report.isolated, "expected isolated report: {report:?}");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.contexts.len(), 2);
        assert_eq!(report.cookies_count, 2);
        assert_eq!(report.pairwise.len(), 1);
        assert!(report.pairwise[0].isolated);
        assert!(report.contexts[0].partition_digest.starts_with("sha256:"));
        assert_eq!(mock.calls_to("Target.createBrowserContext").len(), 2);
        assert_eq!(mock.calls_to("Network.getCookies").len(), 2);
        assert_eq!(mock.calls_to("Target.disposeBrowserContext").len(), 2);
    }

    #[test]
    fn pairwise_isolation_flags_shared_cookie_tokens() {
        let shared = BrowserCookie {
            name: "session_id".to_owned(),
            value: "shared-secret".to_owned(),
            domain: "example.com".to_owned(),
            path: "/".to_owned(),
            expires: None,
            secure: true,
            http_only: true,
            same_site: "Lax".to_owned(),
        };
        let contexts = vec![
            MultiLoginContextResult {
                account_name: "Alice".to_owned(),
                profile_id: None,
                context_id: "CTX-1".to_owned(),
                cookies: vec![shared.clone()],
                cookies_count: 1,
                partition_digest: "sha256:a".to_owned(),
                authenticated: false,
                error: None,
            },
            MultiLoginContextResult {
                account_name: "Bob".to_owned(),
                profile_id: None,
                context_id: "CTX-2".to_owned(),
                cookies: vec![shared],
                cookies_count: 1,
                partition_digest: "sha256:b".to_owned(),
                authenticated: false,
                error: None,
            },
        ];

        let (isolated, pairwise) = verify_pairwise_isolation(&contexts);

        assert!(!isolated);
        assert_eq!(pairwise.len(), 1);
        assert!(!pairwise[0].isolated);
        assert_eq!(pairwise[0].shared_tokens, vec!["session_id=<shared>"]);
    }
}
