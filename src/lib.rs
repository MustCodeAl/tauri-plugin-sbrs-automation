//! Drive a Tauri app's webview from [seleniumbase-rs](https://github.com/MustCodeAl/seleniumbase-rs)
//! tests, on macOS, Windows and Linux.
//!
//! Tauri apps use the system webview. Windows (WebView2) and Linux (WebKitGTK)
//! have WebDriver drivers, but macOS (WKWebView) has none. This plugin runs a
//! small W3C WebDriver endpoint inside the app, so `BaseCase` and `sbrs` drive
//! the app's own window the same way everywhere.
//!
//! ```no_run
//! # fn main() {
//! tauri::Builder::default()
//!     .plugin(tauri_plugin_sbrs_automation::init())
//! #   ;
//! # }
//! ```
//!
//! The plugin also needs the `sbrs-automation:default` permission in the app's
//! capability file. It is on in debug builds only, unless `SBRS_AUTOMATION`
//! says otherwise: `1`, `true` or `on` turn it on, any other value (`0`, or a
//! typo) turns it off. It listens on `127.0.0.1` port
//! `SBRS_AUTOMATION_PORT` (default 4445), at a path that starts with a secret
//! token: `SBRS_AUTOMATION_TOKEN`, or a random one printed at start-up. With
//! `SBRS_AUTOMATION_TRACE_WINDOW` set, the window commands print the window's
//! state on stderr, for finding out why a resize did not stick.
//!
//! With the `stealth` feature, the `stealth` module gives the app's own
//! webviews seleniumbase-rs's fingerprint stealth for a shipped build: no
//! port, no listener and no automation gate.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use serde_json::Value;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Runtime, State, WebviewWindow};

pub mod cdp;
mod native;
#[cfg(target_os = "macos")]
mod screenshot;
mod server;
#[cfg(feature = "stealth")]
pub mod stealth;
mod trace;
pub mod webdriver;
mod window;

use native::Native;
use webdriver::{Bridge, Driver, ViewportRect, WebDriverError, WindowCommand, WindowRect};
use window::{RectRequest, SystemClock};

/// The default port of the WebDriver endpoint.
pub const DEFAULT_PORT: u16 = 4445;

/// Initializes the plugin. See the [crate] documentation for the settings.
#[must_use]
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    let settings = Settings::from_env();
    let mut builder = tauri::plugin::Builder::<R>::new("sbrs-automation")
        .invoke_handler(tauri::generate_handler![reply]);
    if !settings.enabled {
        return builder.build();
    }
    builder = builder
        .initialization_script(include_str!("bridge.js").to_owned())
        .setup(move |app, _api| {
            let pending = Arc::new(Pending::default());
            app.manage(Arc::clone(&pending));
            let bridge = TauriBridge {
                app: app.clone(),
                pending,
                active_window: Mutex::new(None),
            };
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, settings.port));
            // A port in use is reported, not fatal: the app keeps running.
            // The debugging port is read once, here, from the launch settings
            // of this process. The environment is never asked, so a variable
            // inherited from a parent cannot name a port.
            let driver = match cdp::enabled_port() {
                Some(port) => Driver::builder(bridge, settings.token.clone())
                    .cdp_port(port)
                    .build(),
                None => Driver::new(bridge, settings.token.clone()),
            };
            server::start(addr, driver, &settings.token);
            Ok(())
        });
    builder.build()
}

struct Settings {
    enabled: bool,
    port: u16,
    token: String,
}

/// Whether the crate was compiled with debug assertions enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildProfile {
    Debug,
    Release,
}

impl BuildProfile {
    const fn current() -> Self {
        if cfg!(debug_assertions) {
            Self::Debug
        } else {
            Self::Release
        }
    }
}

impl Settings {
    fn automation_enabled() -> bool {
        automation_gate(
            std::env::var_os("SBRS_AUTOMATION").as_deref(),
            BuildProfile::current(),
        )
    }

    fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        Self {
            enabled: Self::automation_enabled(),
            port: var("SBRS_AUTOMATION_PORT")
                .and_then(|port| port.parse().ok())
                .unwrap_or(DEFAULT_PORT),
            token: var("SBRS_AUTOMATION_TOKEN").unwrap_or_else(random_token),
        }
    }
}

/// Whether automation is on, given the value of `SBRS_AUTOMATION` (`None`
/// when unset) and the active [`BuildProfile`]. Unset follows the build
/// (on in debug builds only); `1`, `true` and `on` turn it on, in any case;
/// every other value turns it off.
fn automation_gate(value: Option<&std::ffi::OsStr>, profile: BuildProfile) -> bool {
    // Fail closed: a value that is set turns automation on only when it says
    // so. A typo (`ture`), an empty value or text that is not UTF-8 is off.
    value.map_or(profile == BuildProfile::Debug, |value| {
        value.to_str().is_some_and(|value| {
            ["1", "true", "on"]
                .iter()
                .any(|on| value.eq_ignore_ascii_case(on))
        })
    })
}

/// 128 bits from the standard library's randomly seeded hasher keys: enough
/// for a loopback endpoint of a debug build.
fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    (0..2u8)
        .map(|part| {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u8(part);
            hasher.write_u128(nanos);
            hasher.write_u32(std::process::id());
            format!("{:016x}", hasher.finish())
        })
        .collect()
}

/// Outcome reported by the injected page bridge for one pending call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplyOutcome {
    Ok,
    Err,
}

/// The operations waiting for the page's answer.
#[derive(Default)]
struct Pending {
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, mpsc::SyncSender<Result<Value, WebDriverError>>>>,
}

/// Locks `mutex`, recovering if a handler panicked so subsequent WebDriver calls keep working.
#[expect(
    clippy::disallowed_methods,
    reason = "centralized single-operation lock helper so a panicking handler cannot poison plugin state"
)]
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Pending {
    fn finish(&self, id: u64, outcome: ReplyOutcome, value: Value) {
        let sender = lock_unpoisoned(&self.waiting).remove(&id);
        if let Some(sender) = sender {
            let result = if outcome == ReplyOutcome::Ok {
                Ok(value)
            } else {
                let field = |key: &str| {
                    value
                        .get(key)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                let code = field("error");
                Err(WebDriverError::new(
                    if code.is_empty() {
                        "javascript error"
                    } else {
                        &code
                    },
                    field("message"),
                ))
            };
            if sender.send(result).is_err() {
                // The caller may have stopped waiting; then nobody needs the answer.
            }
        }
    }

    fn forget(&self, id: u64) {
        lock_unpoisoned(&self.waiting).remove(&id);
    }
}

/// The page's answer to one operation, sent by `bridge.js`.
#[tauri::command]
fn reply(pending: State<'_, Arc<Pending>>, id: u64, ok: Value, value: Value) {
    let outcome = if ok.as_bool().unwrap_or(false) {
        ReplyOutcome::Ok
    } else {
        ReplyOutcome::Err
    };
    pending.finish(id, outcome, value);
}

/// Builds the JavaScript snippet that invokes `window.__sbrs.run` or immediately
/// replies with a `no such window` error when the automation bridge is not ready.
fn eval_script(id: u64, op: &str, args: &Value) -> String {
    // Both values are JSON literals, so they are valid JavaScript as they are.
    let op_json = Value::from(op);
    format!(
        "if (window.__sbrs) {{ window.__sbrs.run({id}, {op_json}, {args}); }}          else if (window.__TAURI_INTERNALS__ && typeof window.__TAURI_INTERNALS__.invoke === 'function') {{              window.__TAURI_INTERNALS__.invoke('plugin:sbrs-automation|reply', {{                  id: {id},                  ok: false,                  value: {{ error: 'no such window', message: 'bridge not ready in webview' }}              }});          }}"
    )
}

/// Chooses the active window label from deterministic sorted `handles`.
fn select_window_handle(
    handles: &[String],
    active: Option<&str>,
) -> Result<String, WebDriverError> {
    if let Some(label) = active {
        return if handles.iter().any(|open| open.as_str() == label) {
            Ok(label.to_owned())
        } else {
            Err(WebDriverError::new(
                "no such window",
                format!("window `{label}` is no longer open"),
            ))
        };
    }
    if handles.iter().any(|open| open.as_str() == "main") {
        Ok("main".to_owned())
    } else {
        handles
            .first()
            .cloned()
            .ok_or_else(|| WebDriverError::new("no such window", "the app has no window"))
    }
}

/// Runs operations in the active window (defaulting to `main`, or the first
/// window in sorted label order).
struct TauriBridge<R: Runtime> {
    app: AppHandle<R>,
    pending: Arc<Pending>,
    active_window: Mutex<Option<String>>,
}

impl<R: Runtime> TauriBridge<R> {
    fn sorted_window_handles(&self) -> Vec<String> {
        let mut handles: Vec<String> = self.app.webview_windows().into_keys().collect();
        handles.sort();
        handles
    }

    /// The window the endpoint drives: the switched active window, or else
    /// `main`, or else the first open window in sorted label order.
    fn driven_window(&self) -> Result<WebviewWindow<R>, WebDriverError> {
        let active = lock_unpoisoned(&self.active_window).clone();
        if let Some(label) = active {
            return self.app.get_webview_window(&label).ok_or_else(|| {
                WebDriverError::new(
                    "no such window",
                    format!("window `{label}` is no longer open"),
                )
            });
        }
        if let Some(main) = self.app.get_webview_window("main") {
            return Ok(main);
        }
        let handles = self.sorted_window_handles();
        handles
            .into_iter()
            .find_map(|label| self.app.get_webview_window(&label))
            .ok_or_else(|| WebDriverError::new("no such window", "the app has no window"))
    }
}

impl<R: Runtime> Bridge for TauriBridge<R> {
    fn call(&self, op: &str, args: Value, timeout: Duration) -> Result<Value, WebDriverError> {
        let window = self.driven_window()?;
        let id = self.pending.next.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = mpsc::sync_channel(1);
        lock_unpoisoned(&self.pending.waiting).insert(id, sender);
        let script = eval_script(id, op, &args);
        if let Err(error) = window.eval(script.as_str()) {
            self.pending.forget(id);
            return Err(WebDriverError::with_source(
                webdriver::W3C_UNHANDLED_ERROR_CODE,
                "could not reach the webview",
                error,
            ));
        }
        let result = answer.recv_timeout(timeout);
        self.pending.forget(id);
        result.unwrap_or_else(|_| {
            Err(WebDriverError::new(
                "timeout",
                format!("the page did not answer `{op}` in time"),
            ))
        })
    }

    fn window_handles(&self) -> Vec<String> {
        self.sorted_window_handles()
    }

    fn current_window(&self) -> Result<String, WebDriverError> {
        let handles = self.sorted_window_handles();
        let active = lock_unpoisoned(&self.active_window).clone();
        select_window_handle(&handles, active.as_deref())
    }

    fn switch_window(&self, handle: &str) -> Result<(), WebDriverError> {
        if self.app.get_webview_window(handle).is_some() {
            *lock_unpoisoned(&self.active_window) = Some(handle.to_owned());
            Ok(())
        } else {
            Err(WebDriverError::new(
                "no such window",
                format!("no window `{handle}`"),
            ))
        }
    }

    fn reset_window(&self) {
        *lock_unpoisoned(&self.active_window) = None;
    }

    fn window(&self, command: WindowCommand) -> Result<WindowRect, WebDriverError> {
        let window = self.driven_window()?;
        let native = Native::new(&window);
        let clock = SystemClock::new();
        // Wait for the window to settle because Tauri only queues changes for the main thread.
        match command {
            WindowCommand::Rect => window::current_rect(&native),
            WindowCommand::SetRect {
                x,
                y,
                width,
                height,
            } => window::set_rect(
                &native,
                &clock,
                RectRequest {
                    x,
                    y,
                    width,
                    height,
                },
            ),
            WindowCommand::Maximize => window::maximize(&native, &clock),
            WindowCommand::Minimize => window::minimize(&native, &clock),
            WindowCommand::Fullscreen => window::fullscreen(&native, &clock),
        }
    }

    #[cfg(target_os = "macos")]
    fn screenshot(&self, area: Option<ViewportRect>) -> Result<String, WebDriverError> {
        screenshot::take(&self.driven_window()?, area)
    }

    #[cfg(not(target_os = "macos"))]
    fn screenshot(&self, area: Option<ViewportRect>) -> Result<String, WebDriverError> {
        let _ = area;
        Err(WebDriverError::new(
            "unsupported operation",
            "screenshots are taken on macOS only so far (WebView2 and WebKitGTK are not done)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{BuildProfile, automation_gate, eval_script, select_window_handle};
    use serde_json::json;
    use std::ffi::OsStr;

    fn gate(value: &str, profile: BuildProfile) -> bool {
        automation_gate(Some(OsStr::new(value)), profile)
    }

    #[test]
    fn unset_follows_the_build_profile() {
        assert!(automation_gate(None, BuildProfile::Debug));
        assert!(!automation_gate(None, BuildProfile::Release));
    }

    #[test]
    fn only_one_true_and_on_turn_it_on() {
        for value in ["1", "true", "on", "TRUE", "On"] {
            assert!(
                gate(value, BuildProfile::Release),
                "{value} in a release build"
            );
            assert!(gate(value, BuildProfile::Debug), "{value} in a debug build");
        }
    }

    #[test]
    fn anything_else_turns_it_off_even_in_a_debug_build() {
        for value in [
            "0", "false", "off", "OFF", "no", "yes", "enabled", "2", "maybe", "", " ", " 1", "1 ",
            "truee", "-1", "y",
        ] {
            assert!(
                !gate(value, BuildProfile::Debug),
                "{value:?} in a debug build"
            );
            assert!(
                !gate(value, BuildProfile::Release),
                "{value:?} in a release build"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_value_that_is_not_text_turns_it_off() {
        use std::os::unix::ffi::OsStrExt;
        let value = OsStr::from_bytes(&[0x31, 0xff]);
        assert!(!automation_gate(Some(value), BuildProfile::Debug));
    }

    #[test]
    fn eval_script_invokes_bridge_or_replies_fast_when_bridge_is_missing() {
        let snippet = eval_script(7, "info", &json!({ "what": "ready" }));
        assert!(snippet.contains("if (window.__sbrs)"));
        assert!(snippet.contains(r#"window.__sbrs.run(7, "info", {"what":"ready"})"#));
        assert!(snippet.contains("else if (window.__TAURI_INTERNALS__"));
        assert!(snippet.contains("plugin:sbrs-automation|reply"));
        assert!(snippet.contains("no such window"));
        assert!(snippet.contains("bridge not ready"));
    }

    #[test]
    fn select_window_handle_prefers_active_then_main_then_first_sorted_and_errors_when_empty() {
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            select_window_handle(&empty, None)
                .expect_err("select window handle should fail")
                .error,
            "no such window"
        );

        let with_main = vec!["alpha".to_owned(), "main".to_owned(), "zeta".to_owned()];
        assert_eq!(
            select_window_handle(&with_main, None).expect("select window handle"),
            "main"
        );
        assert_eq!(
            select_window_handle(&with_main, Some("zeta")).expect("select window handle"),
            "zeta"
        );
        assert_eq!(
            select_window_handle(&with_main, Some("closed"))
                .expect_err("select window handle should fail")
                .error,
            "no such window"
        );

        let without_main = vec!["alpha".to_owned(), "zeta".to_owned()];
        assert_eq!(
            select_window_handle(&without_main, None).expect("select window handle"),
            "alpha"
        );
    }
}
