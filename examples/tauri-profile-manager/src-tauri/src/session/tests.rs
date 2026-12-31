use seleniumbase_rs::sb_cdp::{Browser as CdpBrowser, MockCtrl, SameSite};
use seleniumbase_rs_stealth::client::evasions::session_script;
use seleniumbase_rs_stealth::identity::{Fingerprint, OsType, ProxyConfig};

use super::pure_cdp::{accept_language, launch_options};
use super::*;
use crate::models::build_config;

const FAKE_PROXY_PASSWORD: &str = "fake-proxy-password";
const FAKE_COOKIE: &str = "fake-cookie-value-123";

fn pure_cdp_profile(extra: Value) -> Profile {
    let mut profile = json!({
        "id": "p1",
        "name": "Direct",
        "engine": "PureCdp",
        "user_agent": null,
        "proxy": null,
        "locale": null,
        "latitude": null,
        "longitude": null,
        "accuracy": null,
        "headless": true,
    });
    for (key, value) in extra.as_object().expect("an object") {
        profile[key] = value.clone();
    }
    serde_json::from_value(profile).expect("a valid profile")
}

fn mocked() -> (CdpBrowser, MockCtrl) {
    let (browser, mock) = CdpBrowser::new_mocked();
    mock.reply(
        "Target.createBrowserContext",
        json!({ "browserContextId": "CTX1" }),
    );
    mock.reply(
        "Target.getTargetInfo",
        json!({ "targetInfo": { "browserContextId": "CTX1" } }),
    );
    (browser, mock)
}

async fn start(
    browser: &CdpBrowser,
    profile: &Profile,
    start_url: Option<&str>,
) -> Result<PureCdpSession, LaunchError> {
    let config =
        build_config(profile).map_err(|error| LaunchError::from_source(Stage::Launch, error))?;
    PureCdpSession::start(browser.clone(), profile, &config, start_url).await
}

fn methods(mock: &MockCtrl) -> Vec<String> {
    mock.calls().into_iter().map(|call| call.method).collect()
}

fn position(mock: &MockCtrl, method: &str) -> usize {
    methods(mock)
        .iter()
        .position(|m| m == method)
        .unwrap_or_else(|| panic!("{method} was never sent"))
}

#[tokio::test]
async fn a_session_gets_its_own_context_and_a_tab_inside_it() {
    let (browser, mock) = mocked();

    start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect("start session or service");

    let contexts = mock.calls_to("Target.createBrowserContext");
    assert_eq!(contexts.len(), 1);
    assert!(contexts[0].params.get("proxyServer").is_none());
    let tabs = mock.calls_to("Target.createTarget");
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].params["browserContextId"], "CTX1");
}

#[tokio::test]
async fn the_proxy_goes_to_the_context_and_its_password_goes_nowhere_else() {
    let (browser, mock) = mocked();
    let profile = pure_cdp_profile(json!({
        "proxy": format!("http://alice:{FAKE_PROXY_PASSWORD}@proxy.example:8080"),
    }));

    start(&browser, &profile, None)
        .await
        .expect("start session or service");

    let contexts = mock.calls_to("Target.createBrowserContext");
    assert_eq!(
        contexts[0].params["proxyServer"],
        "http://proxy.example:8080"
    );
    let everything = format!("{:?}", mock.calls());
    assert!(
        !everything.contains(FAKE_PROXY_PASSWORD),
        "the password must not be sent as a protocol parameter"
    );
}

#[tokio::test]
async fn an_unusable_proxy_is_refused_before_anything_is_created() {
    let (browser, mock) = mocked();
    let profile = pure_cdp_profile(json!({ "proxy": format!("alice:{FAKE_PROXY_PASSWORD}@") }));

    let error = start(&browser, &profile, None)
        .await
        .expect_err("start should fail");

    assert_eq!(error.stage(), Stage::Launch);
    assert!(!error.to_string().contains(FAKE_PROXY_PASSWORD), "{error}");
    assert!(mock.calls_to("Target.createBrowserContext").is_empty());
}

#[tokio::test]
async fn a_blank_proxy_means_no_proxy() {
    let (browser, mock) = mocked();

    start(&browser, &pure_cdp_profile(json!({ "proxy": "   " })), None)
        .await
        .expect("start session or service");

    let contexts = mock.calls_to("Target.createBrowserContext");
    assert!(contexts[0].params.get("proxyServer").is_none());
}

#[tokio::test]
async fn the_location_is_allowed_in_the_context_and_reported() {
    let (browser, mock) = mocked();
    let profile = pure_cdp_profile(json!({ "latitude": 51.5, "longitude": -0.12 }));

    start(&browser, &profile, None)
        .await
        .expect("start session or service");

    let grants = mock.calls_to("Browser.grantPermissions");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].params["browserContextId"], "CTX1");
    assert_eq!(grants[0].params["permissions"], json!(["geolocation"]));
    let location = mock.calls_to("Emulation.setGeolocationOverride");
    assert_eq!(location.len(), 1);
    assert_eq!(location[0].params["latitude"], 51.5);
    assert_eq!(location[0].params["longitude"], -0.12);
    assert_eq!(location[0].params["accuracy"], 100.0);
}

#[tokio::test]
async fn no_location_means_no_geolocation_calls() {
    let (browser, mock) = mocked();

    start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect("start session or service");

    assert!(mock.calls_to("Emulation.setGeolocationOverride").is_empty());
    assert!(mock.calls_to("Browser.grantPermissions").is_empty());
}

#[tokio::test]
async fn the_locale_and_the_language_header_are_set_when_there_is_no_fingerprint() {
    let (browser, mock) = mocked();
    mock.reply(
        "Runtime.evaluate",
        json!({ "result": { "value": "Mozilla/5.0 HeadlessChrome/130.0.0.0" } }),
    );

    start(
        &browser,
        &pure_cdp_profile(json!({ "locale": "de-DE" })),
        None,
    )
    .await
    .expect("start session or service");

    let locale = mock.calls_to("Emulation.setLocaleOverride");
    assert_eq!(locale.len(), 1);
    assert_eq!(locale[0].params["locale"], "de-DE");
    // Assert on the second override because `Emulation::locale` sends a bare-locale UA before we rewrite it.
    let language = mock.calls_to("Emulation.setUserAgentOverride");
    assert_eq!(language.len(), 2);
    let last = &language[1].params;
    assert_eq!(last["acceptLanguage"], "de-DE,de;q=0.9");
    assert_eq!(
        last["userAgent"], "Mozilla/5.0 Chrome/130.0.0.0",
        "a headless browser must not name itself"
    );
}

#[test]
fn accept_language_adds_the_bare_language_after_a_regional_locale() {
    assert_eq!(accept_language("fr-FR"), "fr-FR,fr;q=0.9");
    assert_eq!(accept_language("en"), "en");
    assert_eq!(accept_language("-US"), "-US");
}

#[tokio::test]
async fn a_fingerprint_is_installed_before_the_page_loads_anything() {
    let (browser, mock) = mocked();
    let fingerprint = Fingerprint::randomized(OsType::Macos, 7);
    let profile = pure_cdp_profile(json!({
        "fingerprint": serde_json::to_value(&fingerprint).expect("serialize to JSON value"),
        "locale": "fr-FR",
    }));

    start(&browser, &profile, Some("https://example.com/"))
        .await
        .expect("start session or service");

    let script = session_script(&fingerprint);
    let installed = mock
        .calls_to("Page.addScriptToEvaluateOnNewDocument")
        .iter()
        .position(|call| call.params["source"] == script.as_str());
    assert!(
        installed.is_some(),
        "the fingerprint script was not installed"
    );
    let user_agent = mock.calls_to("Network.setUserAgentOverride");
    assert_eq!(user_agent.len(), 1);
    assert_eq!(
        user_agent[0].params["userAgent"].as_str(),
        fingerprint.user_agent().as_str()
    );
    assert!(
        position(&mock, "Network.setUserAgentOverride") < position(&mock, "Page.navigate"),
        "the identity must be in place before the first navigation"
    );
    assert_eq!(mock.calls_to("Emulation.setLocaleOverride").len(), 1);
}

#[tokio::test]
async fn a_fingerprints_proxy_password_is_never_sent_as_a_header() {
    let (browser, mock) = mocked();
    let fingerprint = Fingerprint::randomized(OsType::Linux, 3)
        .to_builder()
        .proxy(ProxyConfig {
            r#type: "http".to_owned(),
            host: "proxy.example".to_owned(),
            port: 8080,
            username: Some("alice".to_owned()),
            password: Some(FAKE_PROXY_PASSWORD.to_owned()),
            save_traffic: false,
        })
        .build()
        .expect("build instance");
    let profile = pure_cdp_profile(json!({
        "fingerprint": serde_json::to_value(&fingerprint).expect("serialize to JSON value"),
    }));

    start(&browser, &profile, None)
        .await
        .expect("start session or service");

    assert!(mock.calls_to("Network.setExtraHTTPHeaders").is_empty());
    assert!(
        !format!("{:?}", mock.calls()).contains(FAKE_PROXY_PASSWORD),
        "a proxy password reached the protocol"
    );
}

#[tokio::test]
async fn saved_cookies_are_set_in_the_tab_before_the_start_page() {
    let (browser, mock) = mocked();
    let profile = pure_cdp_profile(json!({
        "cookies": [{
            "name": "session",
            "value": FAKE_COOKIE,
            "domain": ".example.com",
            "path": "/",
            "secure": true,
            "http_only": true,
            "same_site": "Lax",
            "expires": 1893456000,
        }],
    }));

    start(&browser, &profile, Some("https://example.com/"))
        .await
        .expect("start session or service");

    let set = mock.calls_to("Network.setCookies");
    assert_eq!(set.len(), 1);
    let cookie = &set[0].params["cookies"][0];
    assert_eq!(cookie["name"], "session");
    assert_eq!(cookie["value"], FAKE_COOKIE);
    assert_eq!(cookie["domain"], ".example.com");
    assert_eq!(cookie["sameSite"], "Lax");
    assert_eq!(cookie["httpOnly"], true);
    assert_eq!(cookie["secure"], true);
    assert!(position(&mock, "Network.setCookies") < position(&mock, "Page.navigate"));
    let navigations = mock.calls_to("Page.navigate");
    assert_eq!(navigations[0].params["url"], "https://example.com/");
}

#[tokio::test]
async fn without_a_start_url_nothing_is_opened() {
    let (browser, mock) = mocked();

    start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect("start session or service");

    assert!(mock.calls_to("Page.navigate").is_empty());
}

#[tokio::test]
async fn a_failed_step_disposes_the_context_and_names_the_stage() {
    let (browser, mock) = mocked();
    mock.fail("Network.setCookies", "no cookies today");
    let profile = pure_cdp_profile(json!({
        "cookies": [{ "name": "a", "value": "b", "domain": "example.com", "path": "/" }],
    }));

    let error = start(&browser, &profile, None)
        .await
        .expect_err("start should fail");

    assert_eq!(error.stage(), Stage::Cookies);
    assert_eq!(error.code(), "COOKIE_FAILED");
    let disposed = mock.calls_to("Target.disposeBrowserContext");
    assert_eq!(disposed.len(), 1, "the context must not be left behind");
    assert_eq!(disposed[0].params["browserContextId"], "CTX1");
}

#[tokio::test]
async fn a_failing_override_is_an_override_error_that_names_the_command() {
    let (browser, mock) = mocked();
    mock.fail("Emulation.setGeolocationOverride", "denied");
    let profile = pure_cdp_profile(json!({ "latitude": 1.0, "longitude": 2.0 }));

    let error = start(&browser, &profile, None)
        .await
        .expect_err("start should fail");

    assert_eq!(error.stage(), Stage::Overrides);
    assert!(error.to_string().contains("geolocation"), "{error}");
}

#[tokio::test]
async fn a_context_the_browser_refuses_is_a_launch_error() {
    let (browser, mock) = mocked();
    mock.fail("Target.createBrowserContext", "no contexts");

    let error = start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect_err("start should fail");

    assert_eq!(error.stage(), Stage::Launch);
    assert!(mock.calls_to("Target.disposeBrowserContext").is_empty());
}

#[tokio::test]
async fn a_failing_start_page_is_an_open_error() {
    let (browser, mock) = mocked();
    mock.fail("Page.navigate", "net::ERR_NAME_NOT_RESOLVED");

    let error = start(
        &browser,
        &pure_cdp_profile(json!({})),
        Some("https://nowhere.invalid/"),
    )
    .await
    .expect_err("start should fail");

    assert_eq!(error.stage(), Stage::Open);
}

#[tokio::test]
async fn quitting_disposes_the_context_and_closes_the_browser() {
    let (browser, mock) = mocked();
    let session = start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect("start session or service");
    let mut session = Session::PureCdp(Box::new(session));

    session.quit().await.expect("quit session");

    assert_eq!(mock.calls_to("Target.disposeBrowserContext").len(), 1);
    assert!(!browser.is_connected());
}

#[tokio::test]
async fn a_session_navigates_runs_scripts_and_sets_cookies() {
    let (browser, mock) = mocked();
    mock.reply("Runtime.evaluate", json!({ "result": { "value": 42 } }));
    let mut session = Session::PureCdp(Box::new(
        start(&browser, &pure_cdp_profile(json!({})), None)
            .await
            .expect("start session or service"),
    ));

    session
        .open("https://example.com/next")
        .await
        .expect("open file or resource");
    let answer = session
        .execute_script("6 * 7")
        .await
        .expect("execute script");
    session
        .set_cookies(&[BrowserCookie {
            name: "a".into(),
            value: "b".into(),
            domain: "example.com".into(),
            path: "/".into(),
            expires: None,
            secure: false,
            http_only: false,
            same_site: String::new(),
        }])
        .await
        .expect("set cookies");
    session
        .set_geolocation(1.0, 2.0, 5.0)
        .await
        .expect("set geolocation should succeed");

    assert_eq!(answer, "42");
    let navigated = mock.calls_to("Page.navigate");
    assert_eq!(
        navigated.last().expect("slice should be non-empty").params["url"],
        "https://example.com/next"
    );
    assert_eq!(mock.calls_to("Network.setCookies").len(), 1);
    let location = mock.calls_to("Emulation.setGeolocationOverride");
    assert_eq!(
        location.last().expect("slice should be non-empty").params["accuracy"],
        5.0
    );
    assert_eq!(
        mock.calls_to("Browser.grantPermissions")
            .last()
            .expect("slice should be non-empty")
            .params["browserContextId"],
        "CTX1",
        "a location set after launch needs the permission too"
    );
}

#[tokio::test]
async fn a_screenshot_is_saved_as_a_png_file() {
    let (browser, mock) = mocked();
    mock.reply("Page.captureScreenshot", json!({ "data": "UE5HREFUQQ==" }));
    let session = start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect("start session or service");
    let dir = tempfile::tempdir().expect("create temp directory");

    let path = session
        .screenshot_into(dir.path())
        .await
        .expect("capture screenshot");

    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("png"));
    assert!(path.starts_with(dir.path()));
    assert_eq!(std::fs::read(&path).expect("read file bytes"), b"PNGDATA");
}

#[tokio::test]
async fn the_endpoint_of_a_pure_cdp_session_is_the_browsers_own() {
    let (browser, _mock) = mocked();
    let session = Session::PureCdp(Box::new(
        start(&browser, &pure_cdp_profile(json!({})), None)
            .await
            .expect("start session or service"),
    ));

    let (port, address) = session.debug_endpoint().expect("an endpoint");

    assert_eq!(port, browser.debugging_port());
    assert_eq!(address, browser.websocket_url());
}

#[test]
fn launch_options_follow_the_profile_and_leave_the_proxy_to_the_context() {
    let profile = pure_cdp_profile(json!({
        "headless": true,
        "proxy": format!("http://alice:{FAKE_PROXY_PASSWORD}@proxy.example:8080"),
    }));

    let options = launch_options(
        &profile,
        &build_config(&profile).expect("build configuration"),
    )
    .expect("launch options should succeed");

    assert!(options.is_headless());
    assert!(
        options.proxy().is_none(),
        "the proxy belongs to the context, not the browser"
    );
}

#[test]
fn a_headed_profile_launches_headed() {
    let profile = pure_cdp_profile(json!({ "headless": false }));

    let options = launch_options(
        &profile,
        &build_config(&profile).expect("build configuration"),
    )
    .expect("launch options should succeed");

    assert!(!options.is_headless());
}

#[test]
fn cookie_conversion_maps_same_site_and_expiry() {
    let make = |same_site: &str, expires: Option<f64>| BrowserCookie {
        name: "n".into(),
        value: "v".into(),
        domain: "example.com".into(),
        path: "/".into(),
        expires,
        secure: true,
        http_only: false,
        same_site: same_site.into(),
    };

    assert_eq!(
        to_cdp_cookie(&make("Strict", None)).same_site,
        Some(SameSite::Strict)
    );
    assert_eq!(
        to_cdp_cookie(&make("lax", None)).same_site,
        Some(SameSite::Lax)
    );
    assert_eq!(
        to_cdp_cookie(&make("None", None)).same_site,
        Some(SameSite::None)
    );
    assert_eq!(to_cdp_cookie(&make("", None)).same_site, None);
    assert_eq!(to_cdp_cookie(&make("unspecified", None)).same_site, None);
    assert_eq!(to_cdp_cookie(&make("Lax", Some(5.0))).expires, Some(5.0));
    assert_eq!(to_cdp_cookie(&make("Lax", None)).expires, None);
}

#[test]
fn webdriver_cookie_params_leave_out_what_is_absent() {
    let cookie = BrowserCookie {
        name: "n".into(),
        value: "v".into(),
        domain: "example.com".into(),
        path: "/".into(),
        expires: None,
        secure: false,
        http_only: true,
        same_site: String::new(),
    };

    let params = cookie_params(&cookie);

    assert!(params.get("sameSite").is_none());
    assert!(params.get("expires").is_none());
    assert_eq!(params["httpOnly"], true);
    assert_eq!(params["value"], "v");
}

#[test]
fn the_flat_location_fields_are_used_when_the_profile_has_no_external_one() {
    let profile = pure_cdp_profile(json!({
        "latitude": 10.0,
        "longitude": 20.0,
        "accuracy": 7.0,
    }));

    assert_eq!(geolocation(&profile), Some((10.0, 20.0, 7.0)));
}

#[test]
fn half_a_location_is_no_location() {
    assert_eq!(
        geolocation(&pure_cdp_profile(json!({ "latitude": 10.0 }))),
        None
    );
    assert_eq!(geolocation(&pure_cdp_profile(json!({}))), None);
}

#[test]
fn the_location_defaults_to_100_metres_of_accuracy() {
    let profile = pure_cdp_profile(json!({ "latitude": 1.0, "longitude": 2.0 }));

    assert_eq!(geolocation(&profile), Some((1.0, 2.0, 100.0)));
}

#[test]
fn launch_options_apply_user_data_dir_and_referrer_rules_compile() {
    let profile = pure_cdp_profile(json!({
        "user_data_dir": "/tmp/sbrs-profile-persistent",
        "referrer_rules": [
            {
                "url_match": "https://shop.example/*",
                "replace_with": "https://shop.example/",
                "policy": "strict-origin-when-cross-origin"
            },
            {
                "url_match": "https://tracker.example/*",
                "replace_with": null
            }
        ]
    }));
    let config = build_config(&profile).expect("build configuration");
    let options = launch_options(&profile, &config).expect("launch options should succeed");
    let dbg = format!("{options:?}");
    assert!(
        dbg.contains("/tmp/sbrs-profile-persistent"),
        "expected user_data_dir in LaunchOptions: {dbg}"
    );
    let compiled = compile_referrer_rules(&profile.referrer_rules);
    assert_eq!(compiled.len(), 2);
}

#[test]
fn launch_options_uses_selected_chromium_browser_and_explicit_executable_path() {
    for (browser_name, expected_fragment) in [
        ("Edge", "Kind(Edge)"),
        ("Brave", "Kind(Brave)"),
        ("Opera", "Kind(Opera)"),
        ("Vivaldi", "Kind(Vivaldi)"),
        ("Chromium", "Chromium"),
    ] {
        let profile = pure_cdp_profile(json!({ "browser": browser_name }));
        let config = build_config(&profile).expect("build BrowserConfig");
        let options = launch_options(&profile, &config).expect("build LaunchOptions");
        let dbg = format!("{options:?}");
        assert!(
            dbg.contains(expected_fragment),
            "expected {expected_fragment} for {browser_name} in LaunchOptions: {dbg}"
        );
    }

    let dir = tempfile::tempdir().expect("create tempdir");
    let custom_bin = dir.path().join("custom-brave");
    let custom_profile = pure_cdp_profile(json!({
        "browser": "Brave",
        "executable_path": custom_bin.to_string_lossy(),
    }));
    let custom_config = build_config(&custom_profile).expect("build custom BrowserConfig");
    let custom_options =
        launch_options(&custom_profile, &custom_config).expect("build custom LaunchOptions");
    let custom_dbg = format!("{custom_options:?}");
    assert!(
        custom_dbg.contains(&custom_bin.to_string_lossy().to_string()),
        "expected explicit executable_path in LaunchOptions: {custom_dbg}"
    );

    for non_chromium in ["Firefox", "Safari"] {
        let profile = pure_cdp_profile(json!({ "browser": non_chromium }));
        let config = build_config(&profile).expect("build non-Chromium config");
        let err = launch_options(&profile, &config)
            .expect_err("Pure CDP must reject non-Chromium browsers");
        assert!(
            err.to_string().contains("Chromium"),
            "expected Chromium message for {non_chromium}: {err}"
        );
    }
}

#[tokio::test]
async fn resolve_profile_executable_prefers_explicit_path_over_core_id() {
    let root = tempfile::tempdir().expect("create tempdir");
    let cores_dir = root.path().join("cores");
    let bin = root.path().join("mock-opera");
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write mock binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&bin)
            .expect("read metadata")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).expect("chmod mock binary");
    }
    let registered =
        crate::browser_cores::register_local_core(&cores_dir, &[], "opera-managed", None, &bin)
            .await
            .expect("register managed opera core");

    let from_core = pure_cdp_profile(json!({
        "browser": "Opera",
        "browser_core_id": "opera-managed",
    }));
    let resolved = resolve_profile_executable(&from_core, Some(&cores_dir))
        .await
        .expect("resolve managed core executable");
    assert_eq!(resolved.as_deref(), Some(registered.path.as_path()));

    let explicit_bin = root.path().join("override-bin");
    let with_both = pure_cdp_profile(json!({
        "browser": "Opera",
        "browser_core_id": "opera-managed",
        "executable_path": explicit_bin.to_string_lossy(),
    }));
    let resolved_both = resolve_profile_executable(&with_both, Some(&cores_dir))
        .await
        .expect("explicit executable_path should win");
    assert_eq!(resolved_both.as_deref(), Some(explicit_bin.as_path()));

    let missing_core = pure_cdp_profile(json!({ "browser_core_id": "unknown-core" }));
    let err = resolve_profile_executable(&missing_core, Some(&cores_dir))
        .await
        .expect_err("unknown browser_core_id should fail");
    assert_eq!(err.stage(), Stage::Launch);
}

#[test]
fn referrer_rules_and_firefox_bidi_policy_carry_profile_overrides() {
    assert!(referrer_rules_init_script(&[]).is_none());
    assert!(global_referrer_headers(&[]).is_none());

    let specific = vec![ReferrerRule {
        url_match: "https://shop.example/*".to_owned(),
        replace_with: Some("https://shop.example/".to_owned()),
        policy: Some("strict-origin-when-cross-origin".to_owned()),
    }];
    let script = referrer_rules_init_script(&specific).expect("init script for referrer rules");
    assert!(script.contains("https://shop.example/*"));
    assert!(script.contains("strict-origin-when-cross-origin"));
    assert!(
        global_referrer_headers(&specific).is_none(),
        "URL-scoped rules must not become global extra headers"
    );

    let wildcard = vec![ReferrerRule {
        url_match: "*".to_owned(),
        replace_with: Some("https://origin.example/".to_owned()),
        policy: Some("no-referrer".to_owned()),
    }];
    let headers = global_referrer_headers(&wildcard).expect("wildcard rule yields headers");
    assert_eq!(headers["Referer"], "https://origin.example/");
    assert_eq!(headers["Referrer-Policy"], "no-referrer");

    let mut profile = pure_cdp_profile(json!({
        "engine": "WebDriver",
        "container_url": "http://localhost:4444",
        "browser": "Firefox",
        "referrer_rules": [{
            "url_match": "https://shop.example/*",
            "replace_with": "https://shop.example/",
            "policy": "origin",
        }],
    }));
    profile.local_storage.insert(
        "https://shop.example".to_owned(),
        BTreeMap::from([("theme".to_owned(), "dark".to_owned())]),
    );
    let fp = Fingerprint::randomized(OsType::Linux, 42);
    let policy = build_firefox_bidi_policy(&profile, Some(&fp));
    assert_eq!(policy.init_scripts.len(), 3);
    assert_eq!(policy.intercept_rules.len(), 1);
}

#[tokio::test]
async fn snapshot_state_captures_cookies_and_local_storage_and_restores_on_next_launch() {
    let (browser, mock) = mocked();
    mock.reply(
        "Network.getAllCookies",
        json!({
            "cookies": [{
                "name": "sid",
                "value": FAKE_COOKIE,
                "domain": "example.com",
                "path": "/",
                "httpOnly": true,
                "secure": true,
                "sameSite": "Lax"
            }]
        }),
    );
    mock.on("Runtime.evaluate", |params| {
        let expr = params["expression"].as_str().unwrap_or_default();
        if expr.contains("window.location.href") {
            Ok(json!({ "result": { "value": "https://example.com/dashboard" } }))
        } else if expr.contains("Object.fromEntries") {
            Ok(json!({ "result": { "value": { "theme": "dark" } } }))
        } else {
            Ok(json!({ "result": { "value": null } }))
        }
    });

    let session = start(&browser, &pure_cdp_profile(json!({})), None)
        .await
        .expect("start session or service");
    let snapshot = session
        .snapshot_state()
        .await
        .expect("snapshot state should succeed");
    assert_eq!(snapshot.cookies.len(), 1);
    assert_eq!(snapshot.cookies[0].name, "sid");
    assert_eq!(snapshot.cookies[0].value, FAKE_COOKIE);
    assert_eq!(
        snapshot
            .local_storage
            .get("https://example.com")
            .and_then(|m| m.get("theme"))
            .map(String::as_str),
        Some("dark")
    );

    let (browser2, mock2) = mocked();
    let mut restored = pure_cdp_profile(json!({}));
    restored.cookies = snapshot.cookies;
    restored.local_storage = snapshot.local_storage;

    start(&browser2, &restored, Some("https://example.com/dashboard"))
        .await
        .expect("start session or service");

    let set_cookies = mock2.calls_to("Network.setCookies");
    assert_eq!(set_cookies.len(), 1);
    assert_eq!(set_cookies[0].params["cookies"][0]["name"], "sid");
    assert!(
        mock2
            .calls_to("Page.addScriptToEvaluateOnNewDocument")
            .iter()
            .any(|c| c.params["source"]
                .as_str()
                .is_some_and(|s| s.contains("https://example.com") && s.contains("theme")))
    );
}

#[tokio::test]
async fn multi_tab_propagation_applies_identity_to_new_tabs_in_same_context_only() {
    let (browser, mock) = mocked();
    mock.on("Target.attachToTarget", |params| {
        let target_id = params["targetId"].as_str().unwrap_or("unknown");
        Ok(json!({ "sessionId": format!("S_{target_id}") }))
    });
    let fingerprint = Fingerprint::randomized(OsType::Macos, 11);
    let profile = pure_cdp_profile(json!({
        "fingerprint": serde_json::to_value(&fingerprint).expect("serialize fingerprint"),
    }));

    let _session = start(&browser, &profile, None)
        .await
        .expect("start Pure CDP session");
    assert_eq!(mock.calls_to("Network.setUserAgentOverride").len(), 1);

    mock.emit(
        "Target.targetCreated",
        json!({
            "targetInfo": {
                "targetId": "T_OTHER",
                "type": "page",
                "browserContextId": "CTX_OTHER"
            }
        }),
        None,
    );
    mock.emit(
        "Target.targetCreated",
        json!({
            "targetInfo": {
                "targetId": "T_NEW",
                "type": "page",
                "browserContextId": "CTX1"
            }
        }),
        None,
    );

    for _ in 0..100 {
        if mock.calls_to("Network.setUserAgentOverride").len() >= 2 {
            break;
        }
        tokio::task::yield_now().await;
    }

    assert_eq!(mock.calls_to("Network.setUserAgentOverride").len(), 2);
    let attaches = mock.calls_to("Target.attachToTarget");
    assert!(
        attaches.iter().any(|c| c.params["targetId"] == "T_NEW"),
        "expected new tab in CTX1 to be attached"
    );
    assert!(
        attaches.iter().all(|c| c.params["targetId"] != "T_OTHER"),
        "tabs in other contexts must not receive this profile's overrides"
    );
    let script = session_script(&fingerprint);
    let script_sessions: Vec<String> = mock
        .calls_to("Page.addScriptToEvaluateOnNewDocument")
        .into_iter()
        .filter(|c| c.params["source"] == script.as_str())
        .map(|c| {
            c.session_id
                .expect("init script must target a page session")
        })
        .collect();
    let unique_sessions: std::collections::HashSet<&str> =
        script_sessions.iter().map(String::as_str).collect();
    assert_eq!(
        script_sessions.len(),
        2,
        "initial tab and new CTX1 tab should each receive the init script once via browser.add_init_script"
    );
    assert_eq!(
        unique_sessions.len(),
        2,
        "no tab may receive duplicate init script injections"
    );
}

/// Needs Google Chrome or Chromium installed, so it only runs on request:
/// `cargo test -- --ignored real_chrome`.
#[tokio::test]
#[ignore = "launches a real browser"]
async fn real_chrome_end_to_end() {
    let profile = pure_cdp_profile(json!({
        "latitude": 48.85,
        "longitude": 2.35,
        "locale": "fr-FR",
        "cookies": [{
            "name": "session",
            "value": FAKE_COOKIE,
            "domain": "example.com",
            "path": "/",
        }],
    }));
    let url = "data:text/html,<title>hello</title><body>hi</body>";

    let mut session = Session::launch_with_cores_dir(&profile, Some(url), None)
        .await
        .expect("Chrome should launch");
    let title = session
        .execute_script("document.title")
        .await
        .expect("execute script");
    let language = session
        .execute_script("navigator.language")
        .await
        .expect("execute script");
    let intl = session
        .execute_script("Intl.DateTimeFormat().resolvedOptions().locale")
        .await
        .expect("execute script");
    let user_agent = session
        .execute_script("navigator.userAgent")
        .await
        .expect("execute script");
    let (port, address) = session.debug_endpoint().expect("an endpoint");
    let dir = tempfile::tempdir().expect("create temp directory");
    let shot = match &session {
        Session::PureCdp(cdp_session) => cdp_session
            .screenshot_into(dir.path())
            .await
            .expect("capture screenshot"),
        Session::WebDriver(_) => unreachable!(),
    };
    let size = std::fs::metadata(&shot).expect("read file metadata").len();
    session.quit().await.expect("quit session");

    assert_eq!(title, "\"hello\"");
    assert_eq!(language, "\"fr-FR\"");
    assert_eq!(intl, "\"fr-FR\"");
    assert!(!user_agent.contains("Headless"), "{user_agent}");
    assert!(port > 0 && address.starts_with("ws://"), "{port} {address}");
    assert!(size > 100, "the screenshot is empty");
}
