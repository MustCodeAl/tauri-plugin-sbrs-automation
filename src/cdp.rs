//! Chromium DevTools (CDP) for an app that ships its own Chromium: CEF, or
//! WebView2 on Windows. The launch settings, `CdpStealthConfig`, are the
//! feature `cdp`; the discovery route `GET /<token>/cdp` is always there.
//! This does not add Chromium to a system WebKit runtime (macOS, Linux).
//!
//! # The debugging socket has no authentication
//!
//! Chromium's DevTools socket accepts every process that can reach it, and on
//! a shared machine every user: whoever connects can run script in each page
//! of the app, read what the app stores and drive its windows. Only the
//! discovery route is protected (the secret token in the URL, loopback only,
//! no request from a web page); the socket it names is not. So the launch
//! settings produce the debugging switches only when the plugin's automation
//! gate is on (a debug build, or `SBRS_AUTOMATION` set to `1`, `true` or
//! `on`), bind them to `127.0.0.1`, and a release build of an app must not
//! turn the gate on.
//!
//! # Which port
//!
//! Without `SBRS_CDP_PORT` the launch settings pick a free loopback port, the
//! same one for the life of the process. A port that is asked for and in use
//! enables nothing. The plugin reads the port the launch settings enabled
//! once, when it starts, and never from the environment of a parent process.
//! `GET /<token>/cdp` advertises the port only while `GET /json/version`
//! answers there like Chromium (`cdpState` is `ready`; `unreachable` before
//! Chromium has started or when something else holds the port). That confirms
//! a Chromium debugger listens on the port, not that the browser is the app's
//! own: another browser that took the port in the instant between the choice
//! and the start of Chromium would pass.
//!
//! # Setup
//!
//! Pass `CdpStealthConfig::chromium_args` to CEF (its `command_line_arg`
//! takes the switch name without the leading `--`, and a value), or call
//! `CdpStealthConfig::webview2_args` on WebView2 to obtain merged
//! `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` without mutating process environment
//! variables.
//! The Tauri CEF guide documents `Cef::command_line_arg` and
//! `Cef::remote_debugging`, which is off by default and, as a port, reachable
//! by every process on the machine.

use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

/// The debugging port the launch settings turned on in this process (0: none).
/// Only [`CdpStealthConfig::port`], [`CdpStealthConfig::chromium_args`], and
/// [`CdpStealthConfig::webview2_args`] (plus [`CdpStealthConfig::webview2_args_with_existing`])
/// write it, and only with automation on, so the environment of a parent
/// process can never put a port here.
static ENABLED_PORT: AtomicU16 = AtomicU16::new(0);

/// What `GET /<token>/cdp` answers for the debugging port the plugin was told
/// of (`None`: CDP is off).
pub(crate) fn discovery(port: Option<u16>) -> serde_json::Value {
    discovery_with(port, PROBE_TIMEOUT)
}

/// How long the discovery route waits for the debugger to answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// [`discovery`] with a given wait for the debugger.
fn discovery_with(port: Option<u16>, timeout: Duration) -> serde_json::Value {
    let (state, port) = match port {
        None => ("disabled", None),
        Some(port) if devtools_answers(port, timeout) => ("ready", Some(port)),
        Some(_) => ("unreachable", None),
    };
    serde_json::json!({
        "cdpEnabled": port.is_some(),
        "cdpPort": port,
        "cdpUrl": port.map(|port| format!("http://127.0.0.1:{port}")),
        "cdpState": state,
    })
}

/// How much of an answer the probe reads: `/json/version` is a few hundred
/// bytes, and what listens there may not be Chromium.
const PROBE_LIMIT: usize = 16 * 1024;

/// Whether a Chromium DevTools endpoint answers `GET /json/version` on
/// `127.0.0.1:port` within `timeout`: a `200` whose JSON names a `Browser` and
/// a `webSocketDebuggerUrl` on that same port. It does not prove that the
/// browser is the app's own, only that what answers on the port the launch
/// settings chose is a Chromium debugger and not some other listener. A second
/// browser that took the port in the instant between the check for a free port
/// and the start of Chromium would pass; a port chosen free makes that unlikely.
fn devtools_answers(port: u16, timeout: Duration) -> bool {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::time::Instant;

    let deadline = Instant::now() + timeout;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, timeout) else {
        return false;
    };
    // Disable Nagle's algorithm so the small loopback probe flushes immediately.
    let _ = stream.set_nodelay(true);
    let request = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.set_write_timeout(Some(timeout)).is_err()
        || stream.write_all(request.as_bytes()).is_err()
    {
        return false;
    }
    let mut reply = Vec::new();
    let mut chunk = [0u8; 2048];
    let mut header_end: Option<usize> = None;
    let mut expected_len: Option<usize> = None;
    while reply.len() < PROBE_LIMIT && !expected_len.is_some_and(|total| reply.len() >= total) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        let prev_len = reply.len();
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => reply.extend_from_slice(&chunk[..read]),
            Err(_) => return false,
        }
        if header_end.is_none() {
            let search_from = prev_len.saturating_sub(HTTP_HEADER_DELIMITER.len() - 1);
            if let Some(rel_start) = body_start(&reply[search_from..]) {
                let start = search_from + rel_start;
                header_end = Some(start);
                expected_len = parse_content_length(&reply[..start])
                    .and_then(|length| start.checked_add(length));
            }
        }
    }
    let Some(start) = header_end else {
        return false;
    };
    is_devtools_version(&reply, start, port)
}

/// Standard HTTP header/body boundary (`CRLF CRLF`).
const HTTP_HEADER_DELIMITER: &[u8] = b"\r\n\r\n";

/// Where the head of an HTTP answer ends and its body begins.
fn body_start(reply: &[u8]) -> Option<usize> {
    reply
        .windows(HTTP_HEADER_DELIMITER.len())
        .position(|window| window == HTTP_HEADER_DELIMITER)
        .map(|end| end + HTTP_HEADER_DELIMITER.len())
}

/// Extracts the `Content-Length` byte count from raw HTTP headers without
/// allocating a `String`.
fn parse_content_length(head: &[u8]) -> Option<usize> {
    head.split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let colon = line.iter().position(|&byte| byte == b':')?;
            let (name, rest) = line.split_at(colon);
            Some((name.trim_ascii(), &rest[1..]))
        })
        .find(|(name, _)| name.eq_ignore_ascii_case(b"content-length"))
        .and_then(|(_, value)| std::str::from_utf8(value.trim_ascii()).ok()?.parse().ok())
}

/// Whether `reply` is the `200` answer of a Chromium DevTools endpoint that
/// listens on `port`.
fn is_devtools_version(reply: &[u8], start: usize, port: u16) -> bool {
    let succeeded = reply.starts_with(b"HTTP/1.1 200") || reply.starts_with(b"HTTP/1.0 200");
    let Ok(version) = serde_json::from_slice::<serde_json::Value>(&reply[start..]) else {
        return false;
    };
    succeeded
        && version["Browser"].is_string()
        && version["webSocketDebuggerUrl"]
            .as_str()
            .is_some_and(|url| url.starts_with(&format!("ws://127.0.0.1:{port}/devtools/")))
}

/// The debugging port that the launch settings (`CdpStealthConfig`, feature
/// `cdp`) turned on in this process, if any. The plugin reads it once, when it
/// starts, and reports it on `GET /<token>/cdp`.
#[must_use]
pub fn enabled_port() -> Option<u16> {
    match ENABLED_PORT.load(Ordering::Relaxed) {
        0 => None,
        port => Some(port),
    }
}

/// Alias for [`enabled_port`]: returns the DevTools debugging port enabled in
/// this process, if any.
#[must_use]
pub fn devtools_port() -> Option<u16> {
    enabled_port()
}

/// Chromium launch settings for CEF or WebView2 (feature `cdp`).
///
/// ```
/// # #[cfg(feature = "cdp")] {
/// use tauri_plugin_sbrs_automation::cdp::CdpStealthConfig;
/// let config = CdpStealthConfig::builder().debugging_port(9333).build();
/// // Nothing at all when automation is off (a release build without
/// // `SBRS_AUTOMATION=1`).
/// let args = config.chromium_args();
/// assert!(args.is_empty() || args.contains(&"--remote-debugging-port=9333".into()));
/// # }
/// ```
#[cfg(feature = "cdp")]
#[derive(Debug, Clone)]
pub struct CdpStealthConfig {
    /// The port to listen on: `SBRS_CDP_PORT` when it holds a valid non-zero
    /// port, else `None`, which picks a free loopback port (the same one for
    /// the life of the process). A port that is already in use enables
    /// nothing, so a client cannot end up at another browser; the discovery
    /// route reports the port that was chosen.
    pub debugging_port: Option<u16>,
    /// Include the few engine stealth arguments (default false: opt in). They
    /// hide `navigator.webdriver` and stop background throttling; none of them
    /// turns off a protection of the app's browser. Site isolation, the popup
    /// blocker and the encryption of stored data stay on.
    pub stealth_args: bool,
    /// Additional trusted arguments. The switches of the debugging endpoint
    /// (`--remote-debugging-*`, `--remote-allow-origins`) and WebView2's
    /// `--edge-webview-switches` are reserved, in any case and with any prefix
    /// (`--`, `-`, `/`): an argument that mentions one is dropped.
    pub extra_args: Vec<String>,
}

#[cfg(feature = "cdp")]
impl Default for CdpStealthConfig {
    fn default() -> Self {
        Self {
            debugging_port: std::env::var("SBRS_CDP_PORT")
                .ok()
                .and_then(|port| port.parse().ok())
                .filter(|port| *port != 0),
            stealth_args: false,
            extra_args: Vec::new(),
        }
    }
}

/// Builds [`CdpStealthConfig`].
///
/// [`CdpStealthConfig::builder`] starts from [`Default`] (it reads
/// `SBRS_CDP_PORT`). [`CdpStealthConfig::into_builder`] starts from an existing
/// value. `build` cannot fail: port `0` means "pick a free port", and that is
/// applied by [`debugging_port`](Self::debugging_port).
#[cfg(feature = "cdp")]
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until `build` is called"]
pub struct CdpStealthConfigBuilder {
    debugging_port: Option<u16>,
    stealth_args: bool,
    extra_args: Vec<String>,
}

#[cfg(feature = "cdp")]
impl CdpStealthConfigBuilder {
    /// Selects a fixed local debugging port; zero asks for a free one, as
    /// `None` does. The port must be free when the arguments are built.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn debugging_port(mut self, port: u16) -> Self {
        self.debugging_port = Some(port).filter(|port| *port != 0);
        self
    }

    /// Opts in to (or out of) the stealth arguments. Off by default.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn stealth_args(mut self, enabled: bool) -> Self {
        self.stealth_args = enabled;
        self
    }

    /// Adds a trusted Chromium argument.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.extra_args.push(arg.into());
        self
    }

    /// The launch settings these choices describe.
    #[must_use]
    pub fn build(self) -> CdpStealthConfig {
        CdpStealthConfig {
            debugging_port: self.debugging_port,
            stealth_args: self.stealth_args,
            extra_args: self.extra_args,
        }
    }
}

#[cfg(feature = "cdp")]
impl CdpStealthConfig {
    /// A builder that starts from [`Default`], which reads `SBRS_CDP_PORT`.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn builder() -> CdpStealthConfigBuilder {
        Self::default().into_builder()
    }

    /// A builder holding these settings.
    #[must_use = "a builder does nothing until `build` is called"]
    pub fn into_builder(self) -> CdpStealthConfigBuilder {
        CdpStealthConfigBuilder {
            debugging_port: self.debugging_port,
            stealth_args: self.stealth_args,
            extra_args: self.extra_args,
        }
    }

    /// Returns the loopback debugging switches, the opt-in stealth flags and
    /// the extra arguments, or nothing at all when the plugin's automation
    /// gate is off (a release build without `SBRS_AUTOMATION=1`): an app that
    /// passes the result to CEF cannot open a debugging port in a release
    /// build, whatever it calls. Add the app's own permanent arguments
    /// yourself rather than through [`extra_args`](Self::extra_args), which
    /// are dropped with the rest.
    /// Reserved debugging switches in `extra_args` are dropped, so they cannot
    /// override the local endpoint.
    #[must_use]
    pub fn chromium_args(&self) -> Vec<String> {
        self.args_for(self.port())
    }

    /// The debugging port the launch settings use, for an app that turns on
    /// remote debugging itself (CEF's `remote_debugging`, say) instead of
    /// passing [`chromium_args`](Self::chromium_args): the port asked for when
    /// it is free, else a free one. `None` when the plugin's automation gate
    /// is off or the port asked for is in use. Like `chromium_args`, it makes
    /// the plugin report the port on `GET /<token>/cdp`, once a Chromium
    /// debugger answers there.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        let port = self.resolve(crate::Settings::automation_enabled());
        if let Some(port) = port {
            // Store once because the plugin only reads this process-local atomic at startup.
            ENABLED_PORT.store(port, Ordering::Relaxed);
        }
        port
    }

    /// Alias for [`port`](Self::port): resolves and records the realized DevTools port.
    #[must_use]
    pub fn devtools_port(&self) -> Option<u16> {
        self.port()
    }

    /// The port the debugger listens on, when the automation gate is on.
    fn resolve(&self, automation: bool) -> Option<u16> {
        if !automation {
            return None;
        }
        match self.debugging_port {
            None => {
                let port = automatic_port();
                if port.is_none() {
                    eprintln!(
                        "tauri-plugin-sbrs-automation: no CDP endpoint, no free loopback port was found"
                    );
                }
                port
            }
            // Accept a previously recorded port because it belongs to this process's own Chromium.
            Some(port) if enabled_port() == Some(port) || port_is_free(port) => Some(port),
            Some(port) => {
                eprintln!(
                    "tauri-plugin-sbrs-automation: no CDP endpoint, port {port} is already in use (leave SBRS_CDP_PORT unset to pick a free port)"
                );
                None
            }
        }
    }

    /// [`chromium_args`](Self::chromium_args) for a given state of the
    /// automation gate: nothing at all when it is off. It records no port.
    #[cfg(test)]
    fn args_with(&self, automation: bool) -> Vec<String> {
        self.args_for(self.resolve(automation))
    }

    /// The switches for `port`; nothing when there is none.
    fn args_for(&self, port: Option<u16>) -> Vec<String> {
        let Some(port) = port else {
            return Vec::new();
        };
        let mut args = vec![
            format!("--remote-debugging-port={port}"),
            "--remote-debugging-address=127.0.0.1".to_owned(),
        ];
        if self.stealth_args {
            args.extend(STEALTH_ARGS.iter().map(|arg| (*arg).to_owned()));
        }
        args.extend(
            self.extra_args
                .iter()
                .filter(|arg| !is_reserved(arg))
                .cloned(),
        );
        args
    }

    /// Computes merged WebView2 browser arguments against the current process's
    /// [`WEBVIEW2_ARGS_ENV`] value without mutating the process environment,
    /// and records the debugging port for the plugin to report.
    ///
    /// Returns `None` when the plugin's automation gate is off, when no
    /// debugging port could be activated, or when [`WEBVIEW2_ARGS_ENV`] holds
    /// non-Unicode bytes or a reserved debugging switch
    /// (`--remote-debugging-*`, `--remote-allow-origins`, or
    /// `--edge-webview-switches` in any case or prefix).
    ///
    /// Pass [`WebView2Args::env_value`] to Tauri's
    /// `WebviewWindowBuilder::additional_browser_args` or to a child process
    /// via `Command::env(args.env_name(), args.env_value())`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "cdp")] {
    /// use tauri_plugin_sbrs_automation::cdp::CdpStealthConfig;
    /// let config = CdpStealthConfig::builder().debugging_port(9333).build();
    /// if let Some(webview2) = config.webview2_args_with_existing(Some("--lang=en-US")) {
    ///     assert!(webview2.env_value().starts_with("--lang=en-US "));
    ///     assert!(
    ///         webview2
    ///             .args()
    ///             .iter()
    ///             .any(|arg| arg == "--remote-debugging-port=9333")
    ///     );
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn webview2_args(&self) -> Option<WebView2Args> {
        let existing = match std::env::var(WEBVIEW2_ARGS_ENV) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            // Bail out because non-Unicode values cannot be inspected or extended losslessly.
            Err(std::env::VarError::NotUnicode(_)) => return None,
        };
        self.webview2_args_with_existing(existing.as_deref())
    }

    /// Computes merged WebView2 browser arguments against an explicit
    /// `existing` [`WEBVIEW2_ARGS_ENV`] value without reading or mutating
    /// process environment variables, and records the debugging port for the
    /// plugin to report.
    ///
    /// Returns `None` when the plugin's automation gate is off, when `existing`
    /// holds a reserved debugging switch, or when no debugging port could be
    /// activated.
    #[must_use]
    pub fn webview2_args_with_existing(&self, existing: Option<&str>) -> Option<WebView2Args> {
        if !crate::Settings::automation_enabled() {
            return None;
        }
        let existing = existing.unwrap_or("");
        // Bail out because reserved switches could hijack or bypass our loopback endpoint.
        if is_reserved(existing) {
            return None;
        }
        merge_webview2_args(self.chromium_args(), Some(existing))
    }
}

/// Environment variable read by Microsoft WebView2 when creating its browser environment.
#[cfg(feature = "cdp")]
pub const WEBVIEW2_ARGS_ENV: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";

/// Merged WebView2 browser arguments computed without mutating process environment variables (feature `cdp`).
///
/// Pass [`env_value`](Self::env_value) to Tauri's
/// `WebviewWindowBuilder::additional_browser_args` or to a child process via
/// `Command::env(args.env_name(), args.env_value())`, or inspect individual
/// switches with [`args`](Self::args).
#[cfg(feature = "cdp")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebView2Args {
    env_value: String,
    args: Vec<String>,
}

#[cfg(feature = "cdp")]
impl WebView2Args {
    /// Returns the WebView2 environment variable name ([`WEBVIEW2_ARGS_ENV`]).
    #[must_use]
    pub const fn env_name(&self) -> &'static str {
        WEBVIEW2_ARGS_ENV
    }

    /// Returns the merged Windows-quoted argument string ready for WebView2.
    #[must_use]
    pub fn env_value(&self) -> &str {
        &self.env_value
    }

    /// Returns the individual Chromium arguments produced by [`CdpStealthConfig`].
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// Consumes `self` and returns the owned Chromium arguments.
    #[must_use]
    pub fn into_args(self) -> Vec<String> {
        self.args
    }
}

/// Merges resolved Chromium `args` with an optional existing [`WEBVIEW2_ARGS_ENV`] string.
#[cfg(feature = "cdp")]
fn merge_webview2_args(args: Vec<String>, existing: Option<&str>) -> Option<WebView2Args> {
    if args.is_empty() {
        return None;
    }
    let existing = existing.unwrap_or("");
    if is_reserved(existing) {
        return None;
    }
    let additional = args
        .iter()
        .map(|arg| webview2_argument(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let env_value = if existing.is_empty() {
        additional
    } else {
        format!("{existing} {additional}")
    };
    Some(WebView2Args { env_value, args })
}

/// Opt-in launch flags that reduce automation signals and background throttling,
/// taken from `engine_spoofing_args()` in seleniumbase-rs (`src/stealth/patcher.rs`),
/// minus every flag that weakens the browser an app ships. Left out on purpose:
/// `--disable-features=IsolateOrigins,site-per-process,...` (site isolation, and
/// the mDNS hiding of local addresses in WebRTC), `--disable-popup-blocking`,
/// `--disable-client-side-phishing-detection`, `--disable-background-networking`
/// (updates of component and revocation data), `--password-store=basic` and
/// `--use-mock-keychain` (the key that encrypts stored cookies and passwords),
/// and `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` (breaks
/// WebRTC). The other flags of that list only matter to a stand-alone browser.
///
/// Why each remaining flag is safe inside an app:
#[cfg(feature = "cdp")]
const STEALTH_ARGS: [&str; 5] = [
    // Safe because Blink only stops reporting `navigator.webdriver`.
    "--disable-blink-features=AutomationControlled",
    // Safe because these only disable background scheduling throttling in occluded test windows.
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    // Safe because it only suppresses form-resubmission prompts that scripts cannot dismiss.
    "--disable-prompt-on-repost",
];

/// A loopback port that nothing listens on at this moment.
#[cfg(feature = "cdp")]
fn free_loopback_port() -> Option<u16> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).ok()?;
    listener.local_addr().ok().map(|address| address.port())
}

/// Whether nothing listens on `127.0.0.1:port` at this moment.
#[cfg(feature = "cdp")]
fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// The port this process uses when none was asked for: a free one, found the
/// first time and the same afterwards, so that every call that builds the
/// arguments agrees. There is a moment between finding it and Chromium
/// binding it in which another process could take it; the discovery route
/// does not advertise a port where no Chromium debugger answers.
#[cfg(feature = "cdp")]
fn automatic_port() -> Option<u16> {
    static PORT: std::sync::OnceLock<Option<u16>> = std::sync::OnceLock::new();
    *PORT.get_or_init(free_loopback_port)
}

/// Whether `text` names a switch this module reserves (in any spelling), or
/// holds a NUL byte, which no command line can carry.
#[cfg(feature = "cdp")]
fn is_reserved(text: &str) -> bool {
    // Chromium reads switch names without regard to case on Windows, takes
    // `/` and `-` as well as `--` as the prefix there, and drops quotes when
    // it splits the command line. So the text is lowered and unquoted, and the
    // names are searched anywhere in it rather than at its start.
    const RESERVED: [&str; 3] = [
        "remote-debugging-",
        "remote-allow-origins",
        "edge-webview-switches",
    ];
    if text.contains('\0') {
        return true;
    }
    let plain = text.replace('"', "").to_ascii_lowercase();
    RESERVED.iter().any(|name| plain.contains(name))
}

/// Quotes one argument using the Windows command-line backslash/quote rules.
#[cfg(feature = "cdp")]
fn webview2_argument(arg: &str) -> String {
    if !arg.contains(|c: char| c.is_whitespace() || c == '"') {
        return arg.to_owned();
    }
    let mut result = String::from("\"");
    let mut slashes = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        result.extend(std::iter::repeat_n(
            '\\',
            if ch == '"' { slashes * 2 + 1 } else { slashes },
        ));
        result.push(ch);
        slashes = 0;
    }
    result.extend(std::iter::repeat_n('\\', slashes * 2));
    result.push('"');
    result
}

/// A fake DevTools endpoint for the tests below, shared with `tests/`.
#[cfg(test)]
#[path = "../tests/support/devtools.rs"]
mod devtools;

#[cfg(test)]
mod discovery_tests {
    use super::{devtools, discovery_with, parse_content_length};
    use serde_json::{Value, json};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(2);

    fn answer(state: &str, port: Option<u16>) -> Value {
        json!({
            "cdpEnabled": port.is_some(),
            "cdpPort": port,
            "cdpUrl": port.map(|port| format!("http://127.0.0.1:{port}")),
            "cdpState": state,
        })
    }

    /// Serves `/json/version` on a free port while keeping every accepted socket open.
    fn serve_devtools_keeping_the_connection() -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("bind keep-open mock devtools listener");
        let port = listener
            .local_addr()
            .expect("read keep-open listener address")
            .port();
        thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut head = Vec::new();
                let mut chunk = [0u8; 512];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => head.extend_from_slice(&chunk[..read]),
                    }
                }
                let reply = devtools::http("HTTP/1.1 200 OK", &devtools::version_body(port));
                if let Err(error) = stream.write_all(reply.as_bytes()) {
                    eprintln!("mock devtools server write failed: {error}");
                }
                held.push(stream);
            }
        });
        port
    }

    /// Accepts loopback connections and never writes a response.
    fn serve_silence() -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .expect("bind silent mock devtools listener");
        let port = listener
            .local_addr()
            .expect("read silent listener address")
            .port();
        thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming().flatten() {
                held.push(stream);
            }
        });
        port
    }

    /// Runs `discovery_with` on a worker thread and bounds completion with `recv_timeout`.
    fn discovery_within_budget(port: u16, probe_timeout: Duration, budget: Duration) -> Value {
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let result = discovery_with(Some(port), probe_timeout);
            if sender.try_send(result).is_err() {
                // The test receiver already timed out.
            }
        });
        receiver
            .recv_timeout(budget)
            .expect("discovery probe should finish within the test budget")
    }

    #[test]
    fn without_a_port_the_answer_is_disabled() {
        assert_eq!(discovery_with(None, WAIT), answer("disabled", None));
    }

    #[test]
    fn a_port_where_devtools_answers_is_advertised() {
        let port = devtools::serve_devtools_on(0);
        assert_eq!(
            discovery_with(Some(port), WAIT),
            answer("ready", Some(port))
        );
    }

    #[test]
    fn a_port_where_nothing_listens_is_not_advertised() {
        let port = devtools::free_port();
        assert_eq!(
            discovery_with(Some(port), WAIT),
            answer("unreachable", None)
        );
    }

    #[test]
    fn a_listener_that_is_not_devtools_is_not_advertised() {
        let others = [
            devtools::serve_on(0, |_| {
                devtools::http("HTTP/1.1 200 OK", r#"{"hello":"world"}"#)
            }),
            devtools::serve_on(0, |port| {
                devtools::http("HTTP/1.1 404 Not Found", &devtools::version_body(port))
            }),
            devtools::serve_on(0, |_| devtools::http("HTTP/1.1 200 OK", "<html></html>")),
            devtools::serve_on(0, |_| "SSH-2.0-OpenSSH_9.0\r\n".to_owned()),
            devtools::serve_on(0, |port| {
                devtools::http(
                    "HTTP/1.1 200 OK",
                    &devtools::version_body(port).replace(
                        &format!("127.0.0.1:{port}"),
                        &format!("127.0.0.1:{}", port.wrapping_add(1)),
                    ),
                )
            }),
        ];
        for port in others {
            assert_eq!(
                discovery_with(Some(port), WAIT),
                answer("unreachable", None),
                "port {port}"
            );
        }
    }

    #[test]
    fn a_listener_that_never_answers_is_given_up_on() {
        let port = serve_silence();
        assert_eq!(
            discovery_within_budget(port, Duration::from_millis(300), Duration::from_secs(5)),
            answer("unreachable", None)
        );
    }

    #[test]
    fn an_answer_with_its_length_needs_no_closed_connection() {
        let port = serve_devtools_keeping_the_connection();
        assert_eq!(
            discovery_within_budget(port, Duration::from_secs(10), Duration::from_secs(5)),
            answer("ready", Some(port))
        );
    }

    #[test]
    fn content_length_is_parsed_case_insensitively_without_utf8_alloc() {
        assert_eq!(
            parse_content_length(b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n"),
            Some(42)
        );
        assert_eq!(
            parse_content_length(b"HTTP/1.1 200 OK\r\ncontent-length:  128 \r\n\r\n"),
            Some(128)
        );
        assert_eq!(parse_content_length(b"HTTP/1.1 200 OK\r\n\r\n"), None);
        assert_eq!(
            parse_content_length(b"HTTP/1.1 200 OK\r\nContent-Length: bogus\r\n\r\n"),
            None
        );
    }
}

#[cfg(all(test, feature = "cdp"))]
mod tests {
    use super::devtools;
    use super::*;
    use std::net::{Ipv4Addr, TcpListener};

    /// A config that asks for no port, whatever `SBRS_CDP_PORT` holds.
    fn unset() -> CdpStealthConfig {
        CdpStealthConfig {
            debugging_port: None,
            ..CdpStealthConfig::default()
        }
    }

    #[test]
    fn an_unset_port_is_a_free_loopback_port_that_stays_the_same() {
        let port = unset()
            .resolve(true)
            .expect("unset debugging port should resolve to a free port");
        assert_ne!(port, 0);
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
        assert_eq!(unset().resolve(true), Some(port));
        assert_eq!(unset().resolve(false), None);
        assert!(
            unset()
                .args_with(true)
                .contains(&format!("--remote-debugging-port={port}"))
        );
    }

    #[test]
    fn a_free_port_that_was_asked_for_is_kept() {
        let port = devtools::free_port();
        assert_eq!(
            CdpStealthConfig::builder()
                .debugging_port(port)
                .build()
                .resolve(true),
            Some(port)
        );
    }

    #[test]
    fn a_port_that_is_taken_enables_nothing() {
        let taken =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind occupied loopback port");
        let port = taken
            .local_addr()
            .expect("read occupied loopback port address")
            .port();
        let config = CdpStealthConfig::builder()
            .debugging_port(port)
            .stealth_args(true)
            .build();
        assert_eq!(config.resolve(true), None);
        assert!(config.args_with(true).is_empty());
    }

    #[test]
    fn port_zero_asks_for_a_free_port_like_none() {
        assert_eq!(
            CdpStealthConfig::builder()
                .debugging_port(0)
                .build()
                .debugging_port,
            None
        );
        assert_eq!(
            CdpStealthConfig::builder()
                .debugging_port(9333)
                .build()
                .debugging_port,
            Some(9333)
        );
        assert_eq!(devtools_port(), enabled_port());
    }

    #[test]
    fn nothing_is_produced_when_automation_is_off() {
        // A release build must not open a debugging port, whatever the app
        // asked for: not the port, not the stealth flags, not the extras.
        let port = devtools::free_port();
        let config = CdpStealthConfig::builder()
            .debugging_port(port)
            .stealth_args(true)
            .arg("--lang=en-US")
            .build();
        assert!(config.args_with(false).is_empty());
        assert_eq!(config.resolve(false), None);
        let on = config.args_with(true);
        assert!(on.contains(&format!("--remote-debugging-port={port}")));
        assert!(on.contains(&"--remote-debugging-address=127.0.0.1".to_owned()));
    }

    #[test]
    fn stealth_arguments_are_off_by_default() {
        let config = CdpStealthConfig::default();
        assert!(!config.stealth_args);
        let args = config.args_with(true);
        assert_eq!(args.len(), 2, "{args:?}");
        assert!(args[0].starts_with("--remote-debugging-port="), "{args:?}");
        assert_eq!(args[1], "--remote-debugging-address=127.0.0.1");
    }

    #[test]
    fn the_stealth_list_is_exactly_the_vetted_one() {
        assert_eq!(
            STEALTH_ARGS.to_vec(),
            [
                "--disable-blink-features=AutomationControlled",
                "--disable-background-timer-throttling",
                "--disable-backgrounding-occluded-windows",
                "--disable-renderer-backgrounding",
                "--disable-prompt-on-repost",
            ]
        );
    }

    #[test]
    fn stealth_never_weakens_the_apps_own_browser() {
        let args = CdpStealthConfig::builder()
            .stealth_args(true)
            .build()
            .args_with(true)
            .join(" ");
        for weakening in [
            "--disable-features",
            "site-per-process",
            "IsolateOrigins",
            "WebRtcHideLocalIpsWithMdns",
            "--disable-popup-blocking",
            "--disable-client-side-phishing-detection",
            "--disable-background-networking",
            "--password-store",
            "--use-mock-keychain",
            "--force-webrtc-ip-handling-policy",
            "--no-sandbox",
            "--disable-web-security",
        ] {
            assert!(!args.contains(weakening), "{weakening} in {args}");
        }
    }

    #[test]
    fn opt_in_stealth_adds_exactly_the_vetted_arguments() {
        let port = devtools::free_port();
        let config = CdpStealthConfig::builder()
            .debugging_port(port)
            .stealth_args(true)
            .arg("--lang=en-US")
            .build();
        let args = config.args_with(true);
        assert_eq!(
            &args[..2],
            [
                format!("--remote-debugging-port={port}"),
                "--remote-debugging-address=127.0.0.1".to_owned()
            ]
        );
        assert_eq!(&args[2..args.len() - 1], STEALTH_ARGS);
        assert_eq!(
            args.last().expect("extra argument should be appended"),
            "--lang=en-US"
        );
    }

    #[test]
    fn stealth_can_be_disabled_without_disabling_loopback_debugging() {
        let port = devtools::free_port();
        let args = CdpStealthConfig::builder()
            .debugging_port(port)
            .stealth_args(false)
            .build()
            .args_with(true);
        assert_eq!(
            args,
            [
                format!("--remote-debugging-port={port}"),
                "--remote-debugging-address=127.0.0.1".to_owned()
            ]
        );
    }

    #[test]
    fn extra_arguments_cannot_redirect_or_replace_the_debugger() {
        for arg in [
            "--remote-debugging-address=0.0.0.0",
            "--remote-debugging-port=9999",
            "--remote-debugging-pipe",
            "--REMOTE-DEBUGGING-PORT=9999",
            "--Remote-Debugging-Address=0.0.0.0",
            "/remote-debugging-port=9999",
            "-remote-debugging-pipe",
            "--remote-allow-origins=*",
            "--REMOTE-ALLOW-ORIGINS=http://evil.example",
            "--remote-debugging-\"port\"=9999",
            "--EDGE-WEBVIEW-SWITCHES=x",
        ] {
            let args = CdpStealthConfig::builder().arg(arg).build().args_with(true);
            assert!(!args.contains(&arg.to_owned()), "{arg} reached {args:?}");
        }
    }

    #[test]
    fn ordinary_arguments_are_kept() {
        let args = CdpStealthConfig::builder()
            .arg("--lang=en-US")
            .arg("--user-agent=Tests/1.0")
            .build()
            .args_with(true);
        assert!(args.contains(&"--lang=en-US".to_owned()));
        assert!(args.contains(&"--user-agent=Tests/1.0".to_owned()));
    }

    #[test]
    fn reserved_switches_are_found_in_any_spelling() {
        for text in [
            "--remote-debugging-port=1",
            "--REMOTE-DEBUGGING-PORT=1",
            "/remote-debugging-address=0.0.0.0",
            "-remote-debugging-pipe",
            "--lang=fr --Remote-Allow-Origins=*",
            "--remote-debugging-\"port\"=1",
            "--edge-webview-switches=x",
            "--lang=en\0",
        ] {
            assert!(is_reserved(text), "{text:?}");
        }
        for text in [
            "",
            "--lang=en-US",
            "--disable-gpu",
            "--user-agent=Tests/1.0",
        ] {
            assert!(!is_reserved(text), "{text:?}");
        }
    }

    #[test]
    fn webview2_args_merges_and_quotes_without_mutating_env() {
        let port = devtools::free_port();
        let config = CdpStealthConfig::builder()
            .debugging_port(port)
            .arg("--user-agent=My \"App\" 1.0")
            .build();
        let expected = config.args_with(true);
        let merged = merge_webview2_args(expected.clone(), Some("--lang=fr-FR"))
            .expect("valid existing args should merge with generated arguments");
        assert_eq!(merged.env_name(), WEBVIEW2_ARGS_ENV);
        assert_eq!(merged.args(), expected.as_slice());
        assert!(merged.env_value().starts_with("--lang=fr-FR "));
        assert!(
            merged
                .env_value()
                .contains(&format!("--remote-debugging-port={port}"))
        );
        assert!(
            merged
                .env_value()
                .contains("\"--user-agent=My \\\"App\\\" 1.0\"")
        );
        assert_eq!(merged.into_args(), expected);

        let fresh = merge_webview2_args(config.args_with(true), None)
            .expect("empty existing value should still produce WebView2 args");
        assert!(
            fresh
                .env_value()
                .starts_with(&format!("--remote-debugging-port={port}"))
        );
        assert!(
            merge_webview2_args(config.args_with(true), Some("--remote-debugging-port=9999"))
                .is_none()
        );
        assert!(merge_webview2_args(Vec::new(), Some("--lang=fr-FR")).is_none());
    }
}
