//! W3C WebDriver protocol types, bridge contract, and request parsing helpers.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

/// The key WebDriver uses for an element reference (the W3C "web element
/// identifier").
pub const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";

/// W3C WebDriver protocol error code for unexpected failures (HTTP 500).
pub(crate) const W3C_UNHANDLED_ERROR_CODE: &str = "unknown error";

pub(super) const HTTP_OK: u16 = 200;
const HTTP_BAD_REQUEST: u16 = 400;
pub(super) const HTTP_FORBIDDEN: u16 = 403;
const HTTP_NOT_FOUND: u16 = 404;
const HTTP_METHOD_NOT_ALLOWED: u16 = 405;
const HTTP_INTERNAL_ERROR: u16 = 500;

/// W3C default script execution timeout in milliseconds.
const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 30_000;
/// W3C default page load timeout in milliseconds.
const DEFAULT_PAGE_LOAD_TIMEOUT_MS: u64 = 60_000;

/// Runs one operation of the injected script in the webview, or asks the
/// app's window.
pub trait Bridge: Send + Sync {
    /// Runs `op` with `args` and returns its value, waiting at most `timeout`.
    ///
    /// # Errors
    ///
    /// The WebDriver error the script reported, or `timeout`.
    fn call(&self, op: &str, args: Value, timeout: Duration) -> Result<Value, WebDriverError>;

    /// Applies `command` to the app's window and returns the window's
    /// rectangle afterwards. The page cannot answer this: WKWebView reports
    /// `outerWidth` and `outerHeight` as 0.
    ///
    /// # Errors
    ///
    /// `no such window`, or what the window reported. The default answers
    /// `unsupported operation`.
    fn window(&self, command: WindowCommand) -> Result<WindowRect, WebDriverError> {
        let _ = command;
        Err(WebDriverError::new(
            "unsupported operation",
            "this bridge has no window",
        ))
    }

    /// Returns the currently open window handles in deterministic sorted order.
    ///
    /// Returns an empty list when no windows exist. The default reports a single
    /// `"main"` window for bridges that do not track multiple windows.
    fn window_handles(&self) -> Vec<String> {
        vec!["main".to_owned()]
    }

    /// Returns the currently active window handle, or `no such window` when no
    /// window is available.
    ///
    /// # Errors
    ///
    /// `no such window` when no open window exists or the active window closed.
    fn current_window(&self) -> Result<String, WebDriverError> {
        let mut handles = self.window_handles();
        handles.sort();
        if handles.iter().any(|handle| handle.as_str() == "main") {
            Ok("main".to_owned())
        } else {
            handles
                .into_iter()
                .next()
                .ok_or_else(|| WebDriverError::new("no such window", "the app has no window"))
        }
    }

    /// Switches the active window to `handle`.
    ///
    /// # Errors
    ///
    /// `no such window` when no window with label `handle` is open.
    fn switch_window(&self, handle: &str) -> Result<(), WebDriverError> {
        if self
            .window_handles()
            .iter()
            .any(|open| open.as_str() == handle)
        {
            Ok(())
        } else {
            Err(WebDriverError::new(
                "no such window",
                format!("no window `{handle}`"),
            ))
        }
    }

    /// Resets any per-session active window selection back to the bridge default.
    fn reset_window(&self) {}

    /// Waits for `duration` between W3C action ticks or polling retries.
    ///
    /// Defaults to [`std::thread::sleep`]; test bridges can override this to
    /// record delays deterministically without wall-clock sleeps.
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    /// Takes a screenshot of the webview, of `area` of it when given, and
    /// returns it as a base64-encoded PNG.
    ///
    /// # Errors
    ///
    /// What the webview reported. The default answers `unsupported
    /// operation`.
    fn screenshot(&self, area: Option<ViewportRect>) -> Result<String, WebDriverError> {
        let _ = area;
        Err(WebDriverError::new(
            "unsupported operation",
            "this bridge takes no screenshots",
        ))
    }
}

/// A rectangle of the webview in CSS pixels, from the top left corner of its
/// viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportRect {
    /// The left edge.
    pub x: f64,
    /// The top edge.
    pub y: f64,
    /// Width of the rectangle in CSS pixels.
    pub width: f64,
    /// Height of the rectangle in CSS pixels.
    pub height: f64,
}

/// What a window command asks of the app's window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowCommand {
    /// Only report the rectangle.
    Rect,
    /// Move and resize the window, in CSS pixels; `None` keeps that value.
    SetRect {
        /// The left edge of the window.
        x: Option<f64>,
        /// The top edge of the window.
        y: Option<f64>,
        /// The outer width of the window.
        width: Option<f64>,
        /// The outer height of the window.
        height: Option<f64>,
    },
    /// Maximize the window.
    Maximize,
    /// Minimize the window.
    Minimize,
    /// Make the window full screen.
    Fullscreen,
}

/// The app window's outer rectangle in CSS pixels, as WebDriver reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowRect {
    /// The left edge.
    pub x: f64,
    /// The top edge.
    pub y: f64,
    /// The outer width.
    pub width: f64,
    /// The outer height.
    pub height: f64,
}

/// A WebDriver error: its code (such as `no such element`) and a message.
#[derive(Clone)]
pub struct WebDriverError {
    /// The W3C error code.
    pub error: String,
    /// What went wrong.
    pub message: String,
    source: Option<Arc<dyn std::error::Error + Send + Sync>>,
}

impl PartialEq for WebDriverError {
    fn eq(&self, other: &Self) -> bool {
        self.error == other.error && self.message == other.message
    }
}

impl Eq for WebDriverError {}

impl fmt::Debug for WebDriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebDriverError")
            .field("error", &self.error)
            .field("message", &self.message)
            .field("source", &self.source)
            .finish()
    }
}

impl fmt::Display for WebDriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.error, self.message)
    }
}

impl std::error::Error for WebDriverError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

impl WebDriverError {
    /// An error with the W3C code `error`.
    pub fn new(error: &str, message: impl Into<String>) -> Self {
        Self {
            error: error.to_owned(),
            message: message.into(),
            source: None,
        }
    }

    /// An error with the W3C code `error`, a `context` description, and its underlying `source`.
    pub fn with_source(
        error: &str,
        context: impl Into<String>,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        let context = context.into();
        Self {
            error: error.to_owned(),
            message: format!("{context}: {source}"),
            source: Some(Arc::new(source)),
        }
    }

    /// The HTTP status the W3C specification gives this error.
    pub(super) fn status(&self) -> u16 {
        match self.error.as_str() {
            "invalid argument"
            | "invalid selector"
            | "element not interactable"
            | "element click intercepted"
            | "invalid element state" => HTTP_BAD_REQUEST,
            "no such element"
            | "no such window"
            | "no such frame"
            | "no such alert"
            | "stale element reference"
            | "invalid session id"
            | "unknown command" => HTTP_NOT_FOUND,
            "unknown method" => HTTP_METHOD_NOT_ALLOWED,
            _ => HTTP_INTERNAL_ERROR,
        }
    }
}

/// The answer to one HTTP request.
#[derive(Debug, PartialEq)]
pub struct Response {
    /// The HTTP status.
    pub status: u16,
    /// The JSON body.
    pub body: Value,
}

/// A session's timeouts in milliseconds (the W3C `timeouts` object).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Timeouts {
    /// How long a script may run; `None` for no limit.
    script: Option<u64>,
    /// How long a navigation may take to load its page.
    page_load: u64,
    /// How long finding elements keeps looking.
    pub(super) implicit: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            script: Some(DEFAULT_SCRIPT_TIMEOUT_MS),
            page_load: DEFAULT_PAGE_LOAD_TIMEOUT_MS,
            implicit: 0,
        }
    }
}

impl Timeouts {
    pub(super) fn script_limit(self) -> Duration {
        self.script.map_or(Duration::MAX, Duration::from_millis)
    }

    pub(super) fn page_load(self) -> Duration {
        Duration::from_millis(self.page_load)
    }

    pub(super) fn to_json(self) -> Value {
        json!({ "script": self.script, "pageLoad": self.page_load, "implicit": self.implicit })
    }

    /// These timeouts with the ones `body` sets (W3C Set Timeouts): a key
    /// left out keeps its value, and only `script` may be `null`.
    pub(super) fn updated(mut self, body: &Value) -> Result<Self, WebDriverError> {
        if let Some(value) = body.get("script") {
            self.script = if value.is_null() {
                None
            } else {
                Some(milliseconds("script", value)?)
            };
        }
        if let Some(value) = body.get("pageLoad") {
            self.page_load = milliseconds("pageLoad", value)?;
        }
        if let Some(value) = body.get("implicit") {
            self.implicit = milliseconds("implicit", value)?;
        }
        Ok(self)
    }
}

/// The Set Window Rect body: each of `x`, `y`, `width` and `height` is
/// missing, `null` or an integer in the range W3C WebDriver allows.
pub(super) fn set_rect(body: &Value) -> Result<WindowCommand, WebDriverError> {
    const LIMIT: f64 = 2_147_483_647.0;
    let field = |key: &str, min: f64| -> Result<Option<f64>, WebDriverError> {
        match body.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_f64()
                .filter(|number| (min..=LIMIT).contains(number))
                .map(Some)
                .ok_or_else(|| {
                    WebDriverError::new(
                        "invalid argument",
                        format!("`{key}` must be null or a number from {min} to {LIMIT}"),
                    )
                }),
        }
    };
    Ok(WindowCommand::SetRect {
        x: field("x", -LIMIT - 1.0)?,
        y: field("y", -LIMIT - 1.0)?,
        width: field("width", 0.0)?,
        height: field("height", 0.0)?,
    })
}

/// The frame Switch To Frame names, for the page: `null` for the top page,
/// an index into the current frame's frames, or a frame element.
pub(super) fn frame_target(body: &Value) -> Result<Value, WebDriverError> {
    match body.get("id") {
        Some(Value::Null) => Ok(json!({ "top": true })),
        Some(Value::Number(number)) => number
            .as_u64()
            .filter(|index| *index <= u64::from(u16::MAX))
            .map(|index| json!({ "index": index }))
            .ok_or_else(|| invalid("a frame index is a whole number from 0 to 65535")),
        Some(Value::Object(reference)) => reference
            .get(ELEMENT_KEY)
            .and_then(Value::as_str)
            .map(|id| json!({ "element": id }))
            .ok_or_else(|| invalid("`id` is an object but not an element reference")),
        _ => Err(invalid(
            "`id` must be null, a frame index or a frame element",
        )),
    }
}

/// The rectangle the page gave for an element screenshot.
pub(super) fn viewport_rect(value: &Value) -> Result<ViewportRect, WebDriverError> {
    let field = |key: &str| {
        value.get(key).and_then(Value::as_f64).ok_or_else(|| {
            WebDriverError::new(
                W3C_UNHANDLED_ERROR_CODE,
                "the page gave no rectangle for the element",
            )
        })
    };
    Ok(ViewportRect {
        x: field("x")?,
        y: field("y")?,
        width: field("width")?,
        height: field("height")?,
    })
}

/// A timeout: a whole number of milliseconds up to 2^53 - 1.
pub(super) fn milliseconds(key: &str, value: &Value) -> Result<u64, WebDriverError> {
    const MAX: u64 = (1 << 53) - 1;
    value.as_u64().filter(|ms| *ms <= MAX).ok_or_else(|| {
        WebDriverError::new(
            "invalid argument",
            format!("`{key}` must be a whole number of milliseconds from 0 to {MAX}"),
        )
    })
}

pub(super) fn text<'a>(body: &'a Value, key: &str) -> Result<&'a str, WebDriverError> {
    body.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| WebDriverError::new("invalid argument", format!("`{key}` is missing")))
}

pub(super) fn invalid(message: impl Into<String>) -> WebDriverError {
    WebDriverError::new("invalid argument", message)
}

pub(super) fn unsupported(message: impl Into<String>) -> WebDriverError {
    WebDriverError::new("unsupported operation", message)
}

/// The rest of `path` after `/` and `token`, when it starts with them. The
/// token is compared in full, byte for byte, with [`constant_time_eq`]: a
/// request must not learn how many leading bytes of a guess were right from
/// how long the answer took. Only the length of the token can show.
pub(super) fn strip_token<'a>(path: &'a str, token: &str) -> Option<&'a str> {
    let after_slash = path.strip_prefix('/')?;
    let candidate = after_slash.as_bytes().get(..token.len())?;
    if !constant_time_eq(candidate, token.as_bytes()) {
        return None;
    }
    // The bytes equal the token's, valid UTF-8, so this is a character boundary.
    after_slash.get(token.len()..)
}

/// Whether `left` and `right` hold the same bytes, looking at every byte whenever
/// the lengths agree: the differences are or-ed together instead of stopping
/// at the first one. `black_box` keeps the compiler from turning the loop
/// back into an early exit.
pub(super) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let difference = left
        .iter()
        .zip(right)
        .fold(0u8, |sum, (left_byte, right_byte)| {
            sum | (left_byte ^ right_byte)
        });
    std::hint::black_box(difference) == 0
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes a single URL path segment per RFC 3986 (without treating `+` as space).
pub(super) fn percent_decode_segment(raw: &str) -> Result<String, WebDriverError> {
    if !raw.contains('%') {
        return Ok(raw.to_owned());
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let (Some(&hi), Some(&lo)) = (bytes.get(index + 1), bytes.get(index + 2)) else {
                return Err(invalid(format!(
                    "incomplete percent-encoding in path segment `{raw}`"
                )));
            };
            let (Some(hi_val), Some(lo_val)) = (hex_value(hi), hex_value(lo)) else {
                return Err(invalid(format!(
                    "invalid percent-encoding in path segment `{raw}`"
                )));
            };
            out.push((hi_val << 4) | lo_val);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|error| {
        WebDriverError::with_source(
            "invalid argument",
            format!("path segment `{raw}` is not valid UTF-8"),
            error,
        )
    })
}

pub(super) fn unknown(method: &str, path: &str) -> WebDriverError {
    WebDriverError::new(
        "unknown command",
        format!("{method} {path} is not supported"),
    )
}
