# Changelog

## [0.5.0] - 2026-12-31

### Added

- **Profile Manager `design.md` & strict TypeScript frontend (`examples/tauri-profile-manager/`)**: Replaced plain JavaScript sources with modular strict TypeScript (`src/*.ts`) bundled into `public/` (`app.js`, `toolbar.js`), added `specta`-generated TypeScript bindings (`src/generated_types.ts`), and added `profile-manager-typecheck` / `profile-manager-build` mise tasks.

### Changed

- **Migrated WebDriver HTTP server from `tiny_http` to `axum 0.8` (`Cargo.toml`, `src/webdriver.rs`)**: Runs the loopback W3C WebDriver endpoint on Tokio/Hyper 1 without spawning a separate blocking HTTP stack, eliminating `tiny_http` and its extra crates.
- **Sync with `seleniumbase-rs` `v0.20.0` & `seleniumbase-rs-stealth` `v0.20.0`**: Updated dependency pins in both the plugin crate and the Profile Manager example, added Apache-2.0 alongside MIT (`LICENSE-MIT`, `LICENSE-APACHE`), and removed bare `.unwrap()` calls in tests.

## [0.4.0] - 2026-12-29

### Added

- **Multi-Browser Profile Manager & Runtime Overrides (`examples/tauri-profile-manager`)**:
  - Added multi-browser Pure CDP driving across Chromium engines plus Firefox WebDriver BiDi and Safari WebDriver launch/runtime overrides (`src-tauri/src/session/`, `src-tauri/src/multi_login.rs`, `src-tauri/src/models/`).
  - Expanded the Profile Manager UI (`src/index.html`, `src/main.js`) to support all 8 browsers (`Chrome`, `Edge`, `Brave`, `Opera`, `Vivaldi`, `Chromium`, `Firefox`, `Safari`) alongside per-profile `browser_core_id` and `executable_path` overrides.

### Fixed

- **Bridge serialization and stale element cleanup (`src/bridge.ts`, `src/bridge.js`, `tests/bridge.test.mjs`)**: Added `WeakSet`-based cycle detection in `wrap()` throwing W3C `javascript error` instead of overflowing the stack, honored `toJSON()` (including `Date` and custom objects), serialized `Map` and `Set` instances, and evicted stale/detached element keys in `get()`.
- **Fast-fail eval when bridge is absent (`src/lib.rs`)**: Added an `else if` branch in the `window.eval()` snippet that immediately replies via Tauri IPC with `no such window` (`bridge not ready in webview`) when `window.__sbrs` is missing instead of waiting 30 seconds for timeout.
- **Deterministic multi-window tracking (`src/lib.rs`, `src/webdriver.rs`, `src/webdriver/protocol.rs`)**: Sorted window handles deterministically, tracked the switched active window handle across `GET /window`, `GET /window/handles`, and `POST /window`, and returned `no such window` / `[]` when zero windows exist.
- **Single-session enforcement and readiness reporting (`src/webdriver.rs`)**: Rejected concurrent `POST /session` requests with `session not created` while a session is active or initializing, released the slot automatically if startup fails, and reported `"ready": false` from `GET /status` while busy.
- **URL path percent-decoding (`src/webdriver.rs`, `src/webdriver/protocol.rs`)**: Percent-decoded URL path segments per RFC 3986 after splitting on `/` (preserving literal `+` and rejecting malformed/non-UTF-8 escapes with `400 invalid argument`).
- **Cross-platform bridge build path (`scripts/bridge.mjs`)**: Resolved `src/bridge.ts` via `fileURLToPath(source)` from `node:url` instead of `source.pathname`.

- **Single-injection Pure CDP init scripts (`examples/tauri-profile-manager/src-tauri/src/session/pure_cdp.rs`)**: Registered profile stealth and `localStorage` init scripts once via `browser.add_init_script` (which covers both the initial tab and newly attached tabs) instead of injecting them both per-page and browser-wide.

### Changed

- **Ecosystem Duplicate-Stack Consolidation & Error Unification (`src/`, `examples/tauri-profile-manager`)**:
  - Consolidated browser binary discovery and path resolution in `src-tauri/src/browser_cores.rs` onto `seleniumbase_rs::browser::binaries`.
  - Replaced four ad-hoc error structs in `examples/tauri-profile-manager/src-tauri` with a unified `thiserror` `AppError` (`src-tauri/src/error.rs`) preserving underlying error sources.
  - Migrated `examples/tauri-profile-manager` HTTP server from `actix-web` to `axum` 0.8 + `tower-http` 0.6 + `reqwest` 0.13 and split monolithic `api`, `models`, `session`, and `storage` modules into focused submodules (`src-tauri/src/{api,models,session,storage}/`).
  - Deduplicated mutex poison recovery onto shared `lock_unpoisoned` helpers and resolved timezone-matched locale/coordinate defaults via `seleniumbase_rs_stealth::identity::fingerprint::randomize::locale_of_timezone`.
- **Pure, zero-`unsafe` WebView2 CDP configuration (`src/cdp.rs`, `tests/cdp_env.rs`, `README.md`)**: Replaced `unsafe fn CdpStealthConfig::apply_env` (which mutated process-global `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` via `std::env::set_var`) with pure, safe `CdpStealthConfig::webview2_args` and `CdpStealthConfig::webview2_args_with_existing` returning `Option<WebView2Args>` (`env_name()`, `env_value()`, `args()`, `into_args()`) plus `cdp::WEBVIEW2_ARGS_ENV` so callers can pass arguments directly to `WebviewWindowBuilder::additional_browser_args` or `Command::env` without process-global env mutation or `unsafe`.
- **Modularize WebDriver layer and enforce BeautifulRust hygiene (`src/webdriver.rs`, `src/webdriver/protocol.rs`, `src/webdriver/tests.rs`, `src/lib.rs`, `clippy.toml`)**: Extracted protocol types/helpers into `src/webdriver/protocol.rs` and unit tests into `src/webdriver/tests.rs`, added `Bridge::sleep` for deterministic non-wall-clock action tests, replaced raw `bool` parameters with semantic enums (`BuildProfile`, `ReplyOutcome`), switched pending reply channels to bounded `mpsc::sync_channel(1)`, and preserved source errors in `new_session`.
- **Release, Supply-Chain, and CI Alignment (`0.4.0` / `v0.19.1` & `v0.19.0`)**:
  - Bumped `tauri-plugin-sbrs-automation`, bridge `package.json`, and `examples/tauri-profile-manager` (`Cargo.toml`, `package.json`, `tauri.conf.json`) to `0.4.0`.
  - Pinned `seleniumbase-rs` to `version = "0.19.1"` (`tag = "v0.19.1"`) and `seleniumbase-rs-stealth` to `version = "0.19.0"` (`tag = "v0.19.0"`) across both plugin and example manifests.
  - Added `renovate.json` and `context7.json`, refreshed `deny.toml` licenses and `mise.toml` bridge tasks, and updated `.gitlab-ci.yml` to `mise` `v2026.12.21`, `mbx` `v2.6.1`, `mold` linker on Linux `mbx` jobs, and `unsloppy` `v0.10.1` (`unsloppy-cli`).

## [0.3.5] - 2026-12-24

### Added

- **Profile manager example (`examples/tauri-profile-manager`)**:
  - **Real Multi-Account Login (`src-tauri/src/multi_login.rs`, `src-tauri/src/api.rs`)**: Added `POST /api/v1/multi_login/run` backed by concurrent isolated Pure CDP `BrowserContext` sessions, reading `Network.getCookies`, computing SHA-256 partition digests and pairwise cookie-jar isolation reports, and disposing each context on completion or error.
  - **Pure CDP persistence and multi-tab fingerprint propagation (`src-tauri/src/session.rs`, `src-tauri/src/store.rs`, `src-tauri/src/lib.rs`)**: Snapshot live cookies (`Network.getAllCookies`) and accessible origin `localStorage` back into the encrypted vault on session close (`close_session`, `/stop`, `/api/v1/stop_all`) and restore them on next launch, while propagating fingerprints, referrer rules, and `localStorage` restore scripts to newly opened tabs in the same `BrowserContext` via CDP target events.
  - **Script runner cancellation (`src-tauri/src/store.rs`, `src-tauri/src/api.rs`)**: Tracked running script tasks and added `POST /api/v1/script_runner/stop` to cancel and abort matching or all in-flight script runs.
  - **Browser cores, workspaces, and bookmarks (`src-tauri/src/browser_cores.rs`, `src-tauri/src/storage.rs`, `src-tauri/src/store.rs`, `src-tauri/src/api.rs`)**: Replaced stub endpoints with local system and managed browser core discovery, registration, download, and deletion (`/api/v1/browser_cores`, `/api/v1/load_browser_core`, `/api/v1/delete_browser_core`), vault-backed workspaces (`/api/v1/workspaces`), and validated vault-backed bookmark import/export (`/api/v1/bookmarks/import`, `/api/v1/bookmarks/export`).
  - **Local PBKDF2, HMAC-SHA256, and TOTP authentication (`src-tauri/src/auth.rs`, `src-tauri/src/storage.rs`, `src-tauri/src/api.rs`)**: Replaced auth and 2FA stubs with salted PBKDF2-HMAC-SHA256 local credentials, per-run HMAC-SHA256 session tokens (`/api/v1/user/signin`, `/api/v1/user/refresh_token`), and RFC 6238 TOTP setup/verification (`/api/v1/2fa/setup`, `/api/v1/2fa/enable`) stored in the encrypted vault.

### Changed

- **Sync with `seleniumbase-rs` `0.18.0` and `seleniumbase-rs-stealth` `0.18.0` (`Cargo.toml`, `Cargo.lock`, `examples/tauri-profile-manager`)**: Bumped crate version to `0.3.5` and updated `seleniumbase-rs` and `seleniumbase-rs-stealth` dependencies and lockfiles to `0.18.0`.
- **Migrate static verification to `unsloppy` `v0.6.0` (`unsloppy.toml`, `mise.toml`, `.gitlab-ci.yml`, `.gitignore`)**: Replaced standalone `deslop` / `cargo-deslopfy` config (`deslopfy.toml`), mise tasks, and GitLab CI job with `unsloppy` `v0.6.0`.
- **Profile manager CSP and UI wiring (`examples/tauri-profile-manager/src-tauri/tauri.conf.json`, `src/index.html`, `src/main.js`, `README.md`)**: Replaced `"csp": null` with an explicit Content-Security-Policy (`default-src 'self'; script-src 'self'; ...`) and wired Stop All, Script Runner Stop, `user_data_dir` and `referrer_rules` profile controls, Multi-Login Orchestrator, Workspaces, Browser Cores, Bookmarks Import/Export, and local Sign-In / Token Refresh / 2FA controls into the UI.

## [0.3.4] - 2026-12-22

### Changed

- **Sync with `seleniumbase-rs` `0.17.7` and `seleniumbase-rs-stealth` `0.17.7` (`Cargo.toml`, `examples/tauri-profile-manager`)**: Updated `seleniumbase-rs` and `seleniumbase-rs-stealth` dependencies and lockfiles to `0.17.7`.
- **Static hygiene & CI (`clippy.toml`, `src/lib.rs`, `src/stealth.rs`, `src/webdriver.rs`, `src/bridge.ts`, `src/bridge.js`, `.gitlab-ci.yml`)**: Centralized mutex poison recovery via `lock_unpoisoned` backed by `clippy.toml` `disallowed-methods`, replaced unchecked TypeScript casts in `src/bridge.ts` with `Reflect.get` / documented safety invariants, rebuilt `src/bridge.js`, and added the cached `deslop` (`v0.5.0`) GitLab CI job.

## [0.3.2] - 2026-12-17

### Changed

- **Sync with `seleniumbase-rs` `0.17.2` and `seleniumbase-rs-stealth` `0.17.2` (`Cargo.toml`, `examples/tauri-profile-manager`)**: Updated `seleniumbase-rs` and `seleniumbase-rs-stealth` dependencies and lockfiles to `0.17.2`.

## [0.3.1] - 2026-12-15

### Changed

- **Performance optimizations (`src/bridge.ts`, `src/bridge.js`, `src/screenshot.rs`, `src/cdp.rs`, `src/lib.rs`, `src/stealth.rs`, `src/webdriver.rs`)**:
  - Replaced O(N) element registry scans in `bridge.ts` with a `WeakMap` + `WeakRef` index, added single-element fast paths for `#id` and first-match `find()`, and switched `hookFrames` tracking to `WeakSet`.
  - Moved macOS Retina PNG screenshot encoding in `src/screenshot.rs` off the AppKit main thread onto a worker thread.
  - Enabled `TCP_NODELAY` and O(1) `Content-Length` handling in `src/cdp.rs`, added a direct `get_webview_window("main")` fast path in `src/lib.rs`, serialized `src/stealth.rs` payloads directly via `serde_json::to_writer`, and ramped WebDriver wait polling in `src/webdriver.rs` from `5 ms` to `50 ms`.
- **Sync with `seleniumbase-rs` `0.17.1` and `seleniumbase-rs-stealth` `0.17.1` (`Cargo.toml`, `examples/tauri-profile-manager`, `.gitlab-ci.yml`)**: Updated `seleniumbase-rs` and `seleniumbase-rs-stealth` dependencies and lockfiles to `0.17.1`, bumped CI `mbx` to `v2.1.0`, and gave `gate` its own cache key so clippy uploads do not overwrite `test`'s codegen cache.

## [0.3.0] - 2026-12-15

### Changed

- **Sync with `seleniumbase-rs` `0.17.0` and `seleniumbase-rs-stealth` `0.17.0` (`Cargo.toml`, `examples/tauri-profile-manager`)**: Updated `seleniumbase-rs` and `seleniumbase-rs-stealth` dependencies from `0.16.5` to `0.17.0`, and updated macOS/dev dependencies (`base64` `0.23`, `sha2` `0.11`, `tokio` `1.54`).
- **Tooling & lints (`mise.toml`, `.gitlab-ci.yml`, `deslopfy.toml`)**: Added repeatable `mise` check tasks (`fmt`, `lint`, `test`, `deny`, `gate`), enabled opt-in `deslopfy` rules, and cleaned up stylistic lint findings across the crate and example.
- **Sync with `seleniumbase-rs` `0.13.0` `ErrorKind` API (`src/stealth.rs`, `examples/tauri-profile-manager/src-tauri/src/storage.rs`)**: Re-exported `ErrorKind` from `stealth`, updated `DevToolsChannel` `# Errors` doc links and closed-channel test assertion to `ErrorKind::{CdpDriver, BrowserDisconnected}`, updated `StorageError::from` and vault error tests in `examples/tauri-profile-manager` to match `error.kind()` against `ErrorKind::Authentication` and construct errors via `SeleniumBaseError::{authentication, database}`, and updated `README.md` (`BaseCase::alert_text`).

## [0.2.0] - 2026-11-29

### Added

- **DevTools port readback & referrer rules (`src/cdp.rs`, `src/stealth.rs`)**: Added `cdp::devtools_port()`, `CdpStealthConfig::devtools_port()`, and `DevToolsChannel::{intercept, apply_referrer_rules}` (re-exporting `Interception` and `Rule`).
- **Profile manager example (`examples/tauri-profile-manager`)**: Added `user_data_dir` and `referrer_rules` validation and launch/interception retention (`OpenWindows`).

- The `stealth` feature and the profile-manager example track seleniumbase-rs `main` (the lockfiles hold the commit, and `tests/manifest.rs` checks they are the same commit) instead of tag `v0.7.0`. `BrowserConfig` is built with `BrowserConfig::builder()` and read through `browser` and `session`.

- Breaking: `CdpStealthConfig::debugging_port`, `stealth_args` and `arg` are
  methods of `CdpStealthConfigBuilder` (`CdpStealthConfig::builder` or
  `into_builder`, then `build`). `Driver::with_cdp_port` is removed; use
  `Driver::builder(bridge, token).cdp_port(port).build()`. `Debug` for
  `Driver` omits the token. The example's commands `get_storage_status`,
  `get_api_base` and `get_api_token` are `storage_status`, `api_base` and
  `api_token`, and `DocStore::get_doc` is `doc`.

- The example's app window is a small browser: a toolbar webview above the
  page with Back, Forward, Reload/Stop and an address bar, which moves the page
  over its DevTools channel. `Open in app` on a profile with no fingerprint
  draws one for this machine's system and saves it, instead of refusing; a
  failed `Open in app` or `Launch` is now logged. The example turns on Tauri's
  `unstable` feature for the multi-webview window.

- The example's app window answers its proxy's password prompts: the address
  goes to CEF without the login, and the window answers `Fetch.authRequired`
  from the proxy over its DevTools channel (a website's prompt gets the
  browser's default). Before, the login stayed in the address, where CEF
  ignored it and the window's `Debug` output showed it.

- The Tauri profile manager example moves here from seleniumbase-rs, as
  `examples/tauri-profile-manager` (its own manifest and lock, not part of the
  plugin's build). It takes the plugin by path with the `stealth` feature and
  seleniumbase-rs at the plugin's `v0.7.0` tag (`tests/manifest.rs` checks the
  two tags agree). New in it: `Open in app` opens a profile in a new, incognito
  window of the app whose webview runs the profile's fingerprint script
  (`stealth::StealthScriptExt`); the protocol overrides are not applied there
  (WKWebView and WebKitGTK have no DevTools channel, and the WebView2 bridge is
  not wired up). Its `e2e` feature still registers `init()` for the
  end-to-end test. The example then moved to edition 2024 and the CEF runtime
  on every desktop (Tauri `3.0.0-alpha.5`, `tauri-runtime-cef`
  `3.0.0-alpha.6`): its app window now gets the plan's overrides over
  `stealth::cef::channel`, the profile's cookies and proxy, and a CEF profile
  of its own. The plugin's Tauri pin moved to `3.0.0-alpha.5`.

- Add the optional `stealth` feature: seleniumbase-rs's fingerprint stealth in
  the app's own webviews, for a shipped app. `stealth::StealthScriptExt`
  adds a `StealthPlan`'s init script to a `WebviewWindowBuilder` for every
  frame (all runtimes); a `stealth::DevToolsChannel` sends the plan's
  overrides in order through the webview's in-process DevTools channel
  (`apply`) and gives a seleniumbase-rs `Page` for the webview (`page`).
  `stealth::cef::channel` bridges CEF's `send_dev_tools_message` /
  `on_dev_tools_protocol` (request ids from the runtime's allocator) and
  `stealth::webview2::channel` bridges WebView2's
  `CallDevToolsProtocolMethod` and event receivers; the app joins them to its
  runtime (README). No port, no listener, no automation gate. The feature
  depends on seleniumbase-rs from git (the `v0.7.0` tag) and needs Rust 1.99;
  a default build and the `cdp` feature are unchanged. Tested against fake
  channels only; not run in a real CEF or WebView2 app.

- The `stealth` feature's seleniumbase-rs dependency moves from a commit to the
  `v0.7.0` tag (`tests/manifest.rs` now asks for a release tag). Nothing in the
  plugin needed to change: it uses `sb_cdp` and the root re-exports only, not
  the `stealth` module that 0.7.0 renamed `evasion`. The README's test example
  imports Tokio from `seleniumbase_rs::tokio`, so a test crate needs no `tokio`
  line, and its `assert_text` takes the text first.

- Add the optional `cdp` feature: launch settings (`cdp::CdpStealthConfig`)
  for an app-owned CEF or WebView2 that open Chromium's debugging port on
  `127.0.0.1`. It has no dependencies and does not raise the minimum Rust
  version. `chromium_args()` and `apply_env()` produce nothing unless the
  automation gate is on, so a release build opens no port; `apply_env` is
  `unsafe` and must run before any thread, and refuses an environment that
  already holds a `--remote-debugging-*`, `--remote-allow-origins` or
  `--edge-webview-switches` switch in any spelling.
- **Security:** the debugging socket has **no authentication**. Any process on
  the machine can connect and run script in the app's webviews, so it must be
  off in release builds. Only the discovery route is token protected.
- Add `GET /<token>/cdp` discovery, guarded like the other routes (secret
  token, loopback, no request with an `Origin`). It answers `cdpEnabled`,
  `cdpPort`, `cdpUrl` and `cdpState` (`disabled`, `unreachable`, `ready`) and
  names the port only while `GET /json/version` there answers like Chromium.
  That does not prove the browser is the app's own. The WebDriver routes,
  status response and page bridge are unchanged.
- Without `SBRS_CDP_PORT` the launch settings pick a free loopback port
  instead of a fixed 9222; a port that is asked for and in use enables
  nothing. `CdpStealthConfig::debugging_port` is an `Option<u16>`, and
  `CdpStealthConfig::port()` returns the port for an app that configures CEF's
  remote debugging itself.
- The plugin reads the debugging port once, at start, from the launch settings
  (`cdp::enabled_port`, `Driver::with_cdp_port`), not from the environment, and
  `apply_env` no longer exports `SBRS_CDP_PORT`. It still sets
  `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`, which WebView2 needs, so child
  processes inherit the switches (documented).
- Stealth arguments are opt-in (`stealth_args(true)`) and keep five flags that
  change scheduling, a dialog and `navigator.webdriver` only. seleniumbase-rs's
  longer list turned off site isolation, the popup blocker, phishing
  detection, component updates and the encryption of stored data in the app's
  own browser, and is not used.
- `SBRS_AUTOMATION` fails closed: only `1`, `true` and `on` (any case) turn the
  plugin on; any other value, a typo included, turns it off. Unset still
  follows the build profile.
- The URL token is compared in constant time.
