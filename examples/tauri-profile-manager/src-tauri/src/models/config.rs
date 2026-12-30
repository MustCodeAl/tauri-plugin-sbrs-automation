use std::path::Path;

use seleniumbase_rs::{Browser, BrowserConfig, DriverMode, SeleniumBaseError};
use seleniumbase_rs_stealth::identity::Fingerprint;
use seleniumbase_rs_stealth::identity::fingerprint::randomize::locale_of_timezone;
use seleniumbase_rs_stealth::identity::profile_payloads::ProfileParams;

use super::{DEFAULT_GEOLOCATION_ACCURACY_METERS, Engine, Profile};

/// The two sample profiles a new install starts with.
pub(crate) fn default_profiles() -> Vec<Profile> {
    let nyc = locale_of_timezone("America/New_York");
    let london = locale_of_timezone("Europe/London");
    vec![
        Profile {
            id: "profile-a".into(),
            name: "Container A (NYC)".into(),
            container_url: "http://localhost:4444".into(),
            engine: Engine::WebDriver,
            browser: Browser::Chrome,
            browser_core_id: None,
            executable_path: None,
            mode: DriverMode::WebDriver,
            user_agent: Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into()),
            proxy: None,
            locale: Some(nyc.map_or("en-US", |loc| loc.tag).into()),
            latitude: nyc.map(|loc| loc.latitude),
            longitude: nyc.map(|loc| loc.longitude),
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
            browser_core_id: None,
            executable_path: None,
            mode: DriverMode::WebDriver,
            user_agent: Some("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into()),
            proxy: None,
            locale: Some(london.map_or("en-GB", |loc| loc.tag).into()),
            latitude: london.map(|loc| loc.latitude),
            longitude: london.map(|loc| loc.longitude),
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

/// The latitude, longitude, and accuracy a profile asks to report: the
/// external profile's geolocation when it has one, else the flat fields.
pub(crate) fn profile_geolocation(profile: &Profile) -> Option<(f64, f64, f64)> {
    let external = profile
        .external_profile
        .as_ref()
        .and_then(|p| p.parameters.fingerprint.geolocation.as_ref())
        .map(|g| (g.latitude, g.longitude, g.accuracy));
    external.or_else(|| {
        let (latitude, longitude) = profile.latitude.zip(profile.longitude)?;
        Some((
            latitude,
            longitude,
            profile
                .accuracy
                .unwrap_or(DEFAULT_GEOLOCATION_ACCURACY_METERS),
        ))
    })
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
    build_config_with_executable(profile, None)
}

/// Like [`build_config`], applying an already-resolved `executable_path`
/// (for example from `profile.browser_core_id`) when `profile.executable_path`
/// is not explicitly set.
///
/// # Errors
///
/// [`SeleniumBaseError`] when the configuration is refused.
pub fn build_config_with_executable(
    profile: &Profile,
    resolved_executable: Option<&Path>,
) -> Result<BrowserConfig, SeleniumBaseError> {
    let mut builder = if let Some(params) = profile.external_profile.as_ref() {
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
    if let Some(dir) = &profile.user_data_dir {
        builder = builder.user_data_dir(dir.clone());
    }
    let effective_executable = profile
        .executable_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(Path::new)
        .or(resolved_executable);
    if let Some(exec_path) = effective_executable {
        builder = builder.browser_binary_path(exec_path);
    }
    let effective_browser = profile
        .external_profile
        .as_ref()
        .map_or(profile.browser, ProfileParams::browser);
    if effective_browser == Browser::Firefox {
        builder = builder.bidi(true);
        if let Some((latitude, longitude, accuracy)) = profile_geolocation(profile) {
            builder = builder.geolocation(latitude, longitude, Some(accuracy));
        }
        if let Some(fingerprint) = resolve_fingerprint(profile) {
            if let Some(timezone) = fingerprint.timezone().as_str() {
                builder = builder.timezone(timezone);
            }
            if profile.locale.is_none()
                && let Some(locale) = fingerprint.locale().as_str()
            {
                builder = builder.locale(locale);
            }
        }
    }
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
