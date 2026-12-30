//! The W3C WebDriver commands the plugin answers, independent of Tauri.
//!
//! [`Driver`] turns an HTTP request into one or more [`Bridge`] operations,
//! which the injected script (`bridge.js`) runs in the webview, and the result
//! into a WebDriver response. Only part of WebDriver is served; anything else
//! answers `unknown command` or `unsupported operation`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

mod actions;
mod protocol;
#[cfg(test)]
mod tests;

pub(crate) use protocol::W3C_UNHANDLED_ERROR_CODE;
#[cfg(test)]
use protocol::constant_time_eq;
pub use protocol::{
    Bridge, ELEMENT_KEY, Response, ViewportRect, WebDriverError, WindowCommand, WindowRect,
};
use protocol::{
    HTTP_FORBIDDEN, HTTP_OK, Timeouts, frame_target, invalid, milliseconds, percent_decode_segment,
    set_rect, strip_token, text, unknown, unsupported, viewport_rect,
};

/// How long an operation other than a script may take in the page.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_TIMEOUT: Duration = Duration::from_secs(2);
/// Adaptive retry delays for polling loops (`find` implicit wait and page load wait).
const RETRY_BACKOFF: [Duration; 4] = [
    Duration::from_millis(5),
    Duration::from_millis(10),
    Duration::from_millis(25),
    Duration::from_millis(50),
];

/// Returns the retry pause for `attempt`, clamped so polling does not oversleep
/// past `remaining`.
fn retry_pause(attempt: usize, remaining: Duration) -> Duration {
    let index = attempt.min(RETRY_BACKOFF.len() - 1);
    RETRY_BACKOFF[index].min(remaining)
}

/// Whether a lookup returns only the first matching element or all matches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FindScope {
    One,
    All,
}

/// Lifecycle state of the single active WebDriver session slot.
#[derive(Debug, Default)]
enum SessionState {
    #[default]
    Idle,
    Creating,
    Active(String),
}

/// Resets a [`SessionState::Creating`] reservation back to [`SessionState::Idle`]
/// if session startup fails or unwinds before committing.
struct SessionCreationGuard<'a> {
    slot: &'a Mutex<SessionState>,
    committed: bool,
}

impl<'a> SessionCreationGuard<'a> {
    fn new(slot: &'a Mutex<SessionState>) -> Self {
        Self {
            slot,
            committed: false,
        }
    }

    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for SessionCreationGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut slot = crate::lock_unpoisoned(self.slot);
            if matches!(*slot, SessionState::Creating) {
                *slot = SessionState::Idle;
            }
        }
    }
}

/// Answers WebDriver requests for one app.
pub struct Driver<B> {
    bridge: B,
    token: String,
    /// The debugging port of the app's own Chromium, when the app's launch
    /// settings turned one on in this process. Read once, when the plugin
    /// starts; `GET /<token>/cdp` reports it and nothing else.
    cdp_port: Option<u16>,

    session: Mutex<SessionState>,
    sessions: AtomicU64,
    timeouts: Mutex<Timeouts>,
}

impl<B: std::fmt::Debug> std::fmt::Debug for Driver<B> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Omit `token` so the shared secret is never leaked in logs or debug output.
        formatter
            .debug_struct("Driver")
            .field("bridge", &self.bridge)
            .field("cdp_port", &self.cdp_port)
            .field("session", &self.session)
            .field("sessions", &self.sessions)
            .field("timeouts", &self.timeouts)
            .finish_non_exhaustive()
    }
}

/// Builds a [`Driver`]. The token is not shown by [`Debug`](std::fmt::Debug).
#[must_use = "a builder does nothing until `build` is called"]
pub struct DriverBuilder<B> {
    bridge: B,
    token: String,
    cdp_port: Option<u16>,
}

impl<B: std::fmt::Debug> std::fmt::Debug for DriverBuilder<B> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DriverBuilder")
            .field("bridge", &self.bridge)
            .field("cdp_port", &self.cdp_port)
            .finish_non_exhaustive()
    }
}

impl<B> DriverBuilder<B> {
    /// Sets the port `GET /<token>/cdp` reports for this app's Chromium.
    /// The plugin passes the port read at start-up from the launch settings
    /// ([`crate::cdp::enabled_port`]). Without `cdp_port`, that route says CDP
    /// is off, whatever the environment holds.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn cdp_port(mut self, port: u16) -> Self {
        self.cdp_port = Some(port);
        self
    }

    /// The driver. Nothing to validate.
    #[must_use]
    pub fn build(self) -> Driver<B> {
        Driver {
            bridge: self.bridge,
            token: self.token,
            cdp_port: self.cdp_port,
            session: Mutex::new(SessionState::Idle),
            sessions: AtomicU64::new(0),
            timeouts: Mutex::new(Timeouts::default()),
        }
    }
}

impl<B: Bridge> Driver<B> {
    /// A driver whose URLs start with `/<token>`.
    pub fn new(bridge: B, token: impl Into<String>) -> Self {
        Self::builder(bridge, token).build()
    }

    /// A builder for a driver whose URLs start with `/<token>`.
    /// [`DriverBuilder::cdp_port`] sets the debugging port before
    /// [`DriverBuilder::build`]. [`Driver::new`] leaves that port unset.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn builder(bridge: B, token: impl Into<String>) -> DriverBuilder<B> {
        DriverBuilder {
            bridge,
            token: token.into(),
            cdp_port: None,
        }
    }

    /// Answers one request. `origin` is the request's `Origin` header: browsers
    /// send one and WebDriver clients do not, so a request that has one is
    /// refused (a web page must not drive the app).
    pub fn handle(&self, method: &str, url: &str, origin: Option<&str>, body: &[u8]) -> Response {
        let result = if origin.is_some() {
            Err(WebDriverError::new(
                W3C_UNHANDLED_ERROR_CODE,
                "requests from web pages are refused",
            ))
        } else {
            self.route(method, url, body)
        };
        match result {
            Ok(value) => Response {
                status: HTTP_OK,
                body: json!({ "value": value }),
            },
            Err(error) => Response {
                status: if origin.is_some() {
                    HTTP_FORBIDDEN
                } else {
                    error.status()
                },
                body: json!({ "value": { "error": error.error, "message": error.message, "stacktrace": "" } }),
            },
        }
    }

    fn route(&self, method: &str, url: &str, body: &[u8]) -> Result<Value, WebDriverError> {
        let path = url.split('?').next().unwrap_or_default();
        let rest = strip_token(path, &self.token)
            .filter(|rest| rest.is_empty() || rest.starts_with('/'))
            .ok_or_else(|| {
                WebDriverError::new("unknown command", "the URL does not start with the token")
            })?;
        let decoded_segments: Vec<String> = rest
            .split('/')
            .filter(|part| !part.is_empty())
            .map(percent_decode_segment)
            .collect::<Result<_, _>>()?;
        let segments: Vec<&str> = decoded_segments.iter().map(String::as_str).collect();
        let body: Value = if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(body).map_err(|error| {
                WebDriverError::with_source("invalid argument", "the body is not JSON", error)
            })?
        };
        match (method, segments.as_slice()) {
            ("GET", ["status"]) => {
                let ready = matches!(*crate::lock_unpoisoned(&self.session), SessionState::Idle);
                let message = if ready {
                    "tauri-plugin-sbrs-automation is ready"
                } else {
                    "a session is already active"
                };
                Ok(json!({ "ready": ready, "message": message }))
            }
            // Only expose the port behind the token route because the debugging socket itself has no auth.
            ("GET", ["cdp"]) => Ok(crate::cdp::discovery(self.cdp_port)),
            ("POST", ["session"]) => self.new_session(),
            ("DELETE", ["session", id]) => {
                let mut current = crate::lock_unpoisoned(&self.session);
                if matches!(&*current, SessionState::Active(active) if active.as_str() == *id) {
                    *current = SessionState::Idle;
                    drop(current);
                    self.bridge.reset_window();
                    Ok(Value::Null)
                } else {
                    Err(WebDriverError::new(
                        "invalid session id",
                        format!("no session `{id}`"),
                    ))
                }
            }
            (_, ["session", id, command @ ..]) => {
                self.check_session(id)?;
                self.command(method, command, &body)
            }
            _ => Err(unknown(method, rest)),
        }
    }

    /// Starts a session once the app's window has loaded its page. The plugin
    /// serves before the app has opened its window, and a session needs a page
    /// to drive, as a browser driver's does.
    fn new_session(&self) -> Result<Value, WebDriverError> {
        {
            let mut slot = crate::lock_unpoisoned(&self.session);
            if !matches!(*slot, SessionState::Idle) {
                return Err(WebDriverError::new(
                    "session not created",
                    "a session is already active",
                ));
            }
            *slot = SessionState::Creating;
        }
        let guard = SessionCreationGuard::new(&self.session);
        self.bridge.reset_window();
        let timeouts = Timeouts::default();
        self.wait_until_loaded(timeouts.page_load())
            .map_err(|error| {
                WebDriverError::with_source(
                    "session not created",
                    "the app's window did not load its page in time",
                    error,
                )
            })?;
        // Reset page state so frame focus, dialog stubs, and held keys never leak across sessions.
        self.call("reset", json!({})).map_err(|error| {
            WebDriverError::new(
                "session not created",
                format!("the page could not be reset: {}", error.message),
            )
        })?;
        let number = self.sessions.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("sbrs-automation-{number}");
        *crate::lock_unpoisoned(&self.session) = SessionState::Active(id.clone());
        guard.commit();
        *self.timeouts_mut() = timeouts;
        Ok(json!({
            "sessionId": id,
            "capabilities": {
                "browserName": "tauri",
                "platformName": std::env::consts::OS,
                "acceptInsecureCerts": false,
                "setWindowRect": true,
                "timeouts": timeouts.to_json(),
            },
        }))
    }

    fn check_session(&self, id: &str) -> Result<(), WebDriverError> {
        let current = crate::lock_unpoisoned(&self.session);
        if matches!(&*current, SessionState::Active(active) if active.as_str() == id) {
            Ok(())
        } else {
            Err(WebDriverError::new(
                "invalid session id",
                format!("no session `{id}`"),
            ))
        }
    }

    fn call(&self, op: &str, args: Value) -> Result<Value, WebDriverError> {
        self.bridge.call(op, args, CALL_TIMEOUT)
    }

    fn timeouts_mut(&self) -> std::sync::MutexGuard<'_, Timeouts> {
        crate::lock_unpoisoned(&self.timeouts)
    }

    fn timeouts(&self) -> Timeouts {
        *self.timeouts_mut()
    }

    fn command(
        &self,
        method: &str,
        command: &[&str],
        body: &Value,
    ) -> Result<Value, WebDriverError> {
        match (method, command) {
            ("GET", ["timeouts"]) => Ok(self.timeouts().to_json()),
            ("POST", ["timeouts"]) => {
                let mut timeouts = self.timeouts_mut();
                *timeouts = timeouts.updated(body)?;
                Ok(Value::Null)
            }
            ("POST", ["url"]) => {
                let url = text(body, "url")?;
                self.call("go", json!({ "url": url }))?;
                self.wait_until_loaded(self.timeouts().page_load())
            }
            ("GET", [what @ ("url" | "title" | "source")]) => {
                self.call("info", json!({ "what": what }))
            }
            ("POST", [action @ ("back" | "forward" | "refresh")]) => {
                self.call("history", json!({ "action": action }))?;
                self.wait_until_loaded(self.timeouts().page_load())
            }
            ("GET", ["window"]) => self.bridge.current_window().map(Value::from),
            ("GET", ["window", "handles"]) => {
                let mut handles = self.bridge.window_handles();
                handles.sort();
                Ok(json!(handles))
            }
            ("POST", ["window"]) => {
                let handle = text(body, "handle")?;
                self.bridge.switch_window(handle)?;
                Ok(Value::Null)
            }
            ("GET", ["window", "rect"]) => self.window(WindowCommand::Rect),
            ("POST", ["window", "rect"]) => self.window(set_rect(body)?),
            ("POST", ["window", "maximize"]) => self.window(WindowCommand::Maximize),
            ("POST", ["window", "minimize"]) => self.window(WindowCommand::Minimize),
            ("POST", ["window", "fullscreen"]) => self.window(WindowCommand::Fullscreen),
            ("POST", ["element"]) => self.find(None, body, FindScope::One),
            ("POST", ["elements"]) => self.find(None, body, FindScope::All),
            ("GET", ["element", "active"]) => self.call("active", json!({})),
            ("POST", ["element", id, "element"]) => self.find(Some(id), body, FindScope::One),
            ("POST", ["element", id, "elements"]) => self.find(Some(id), body, FindScope::All),
            ("POST", ["element", id, op @ ("click" | "clear")]) => {
                self.call(op, json!({ "id": id }))
            }
            ("POST", ["element", id, "value"]) => {
                let typed = match body.get("text").and_then(Value::as_str) {
                    Some(text) => text.to_owned(),
                    None => body
                        .get("value")
                        .and_then(Value::as_array)
                        .map(|keys| keys.iter().filter_map(Value::as_str).collect())
                        .ok_or_else(|| {
                            WebDriverError::new("invalid argument", "`text` is missing")
                        })?,
                };
                self.call("keys", json!({ "id": id, "text": typed }))
            }
            (
                "GET",
                [
                    "element",
                    id,
                    what @ ("text" | "name" | "rect" | "enabled" | "selected" | "displayed"),
                ],
            ) => self.call("prop", json!({ "id": id, "what": what })),
            (
                "GET",
                [
                    "element",
                    id,
                    what @ ("attribute" | "property" | "css"),
                    name,
                ],
            ) => self.call("prop", json!({ "id": id, "what": what, "name": name })),
            ("POST", ["execute", kind @ ("sync" | "async")]) => self.script(json!({
                "script": text(body, "script")?,
                "args": body.get("args").cloned().unwrap_or_else(|| json!([])),
                "isAsync": *kind == "async",
            })),
            ("GET", ["alert", "text"]) => self.call("dialog", json!({ "action": "text" })),
            ("POST", ["alert", action @ ("accept" | "dismiss")]) => {
                self.call("dialog", json!({ "action": action }))
            }
            ("POST", ["alert", "text"]) => self.call(
                "dialog",
                json!({ "action": "type", "text": text(body, "text")? }),
            ),
            ("POST", ["frame"]) => self.call("frame", frame_target(body)?),
            ("POST", ["frame", "parent"]) => self.call("frame", json!({ "parent": true })),
            ("POST", ["actions"]) => self.perform(body),
            ("DELETE", ["actions"]) => self.call("release", json!({})),
            ("GET", ["screenshot"]) => self.bridge.screenshot(None).map(Value::from),
            ("GET", ["element", id, "screenshot"]) => {
                let area = self.call("prop", json!({ "id": id, "what": "viewrect" }))?;
                self.bridge
                    .screenshot(Some(viewport_rect(&area)?))
                    .map(Value::from)
            }
            _ => Err(unknown(method, &command.join("/"))),
        }
    }

    fn window(&self, command: WindowCommand) -> Result<Value, WebDriverError> {
        let rect = self.bridge.window(command)?;
        // Round to i64 because W3C WebDriver and clients like thirtyfour require whole-pixel integers.
        let whole = |value: f64| value.round() as i64;
        Ok(json!({
            "x": whole(rect.x),
            "y": whole(rect.y),
            "width": whole(rect.width),
            "height": whole(rect.height),
        }))
    }

    /// Performs W3C actions tick by tick: the page dispatches a tick's input
    /// at once, and the tick then lasts as long as its longest pause or move.
    /// The whole sequence is checked before anything runs.
    fn perform(&self, body: &Value) -> Result<Value, WebDriverError> {
        for tick in actions::ticks(body)? {
            if !tick.inputs.is_empty() {
                self.call("input", json!({ "actions": tick.inputs }))?;
            }
            if !tick.duration.is_zero() {
                self.bridge.sleep(tick.duration);
            }
        }
        Ok(Value::Null)
    }

    /// Runs a script for as long as the session's script timeout allows.
    fn script(&self, args: Value) -> Result<Value, WebDriverError> {
        let limit = self.timeouts().script_limit();
        self.bridge.call("script", args, limit).map_err(|error| {
            if error.error == "timeout" {
                WebDriverError::new("script timeout", error.message)
            } else {
                error
            }
        })
    }

    /// Finds elements, looking again until something matches or the
    /// session's implicit wait is over.
    fn find(
        &self,
        root: Option<&str>,
        body: &Value,
        scope: FindScope,
    ) -> Result<Value, WebDriverError> {
        let all = scope == FindScope::All;
        let args = json!({ "using": text(body, "using")?, "value": text(body, "value")?, "root": root, "all": all });
        let started = Instant::now();
        let wait = Duration::from_millis(self.timeouts().implicit);
        let mut attempt = 0usize;
        loop {
            let found = self.call("find", args.clone());
            let nothing = match &found {
                Err(error) => error.error == "no such element",
                Ok(Value::Array(list)) => list.is_empty(),
                Ok(_) => false,
            };
            let remaining = wait.saturating_sub(started.elapsed());
            if !nothing || remaining.is_zero() {
                return found;
            }
            self.bridge.sleep(retry_pause(attempt, remaining));
            attempt = attempt.saturating_add(1);
        }
    }

    /// Waits up to `limit` until the page that a navigation started has
    /// loaded. The script answers `leaving` until the old page is gone, so an
    /// old page's `complete` is never taken for the new one.
    fn wait_until_loaded(&self, limit: Duration) -> Result<Value, WebDriverError> {
        let started = Instant::now();
        let mut attempt = 0usize;
        while started.elapsed() < limit {
            // Use a short poll timeout because calls can be dropped while a page unloads.
            if let Ok(state) = self
                .bridge
                .call("info", json!({ "what": "ready" }), POLL_TIMEOUT)
                && state == "complete"
            {
                return Ok(Value::Null);
            }
            let remaining = limit.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            self.bridge.sleep(retry_pause(attempt, remaining));
            attempt = attempt.saturating_add(1);
        }
        Err(WebDriverError::new(
            "timeout",
            "the page did not finish loading",
        ))
    }
}
