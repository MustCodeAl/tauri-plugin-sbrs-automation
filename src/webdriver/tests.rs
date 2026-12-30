use super::*;
use std::collections::VecDeque;

#[test]
fn the_token_comparison_looks_at_every_byte() {
    assert!(constant_time_eq(b"t0k3n", b"t0k3n"));
    assert!(constant_time_eq(b"", b""));
    for other in [&b"X0k3n"[..], b"t0X3n", b"t0k3X", b"t0k3", b"t0k3nn", b""] {
        assert!(!constant_time_eq(b"t0k3n", other), "{other:?}");
    }
}

#[test]
fn only_the_whole_token_is_stripped_from_the_start_of_the_path() {
    assert_eq!(strip_token("/t0k/status", "t0k"), Some("/status"));
    assert_eq!(strip_token("/t0k", "t0k"), Some(""));
    assert_eq!(strip_token("/t0kX/status", "t0k"), Some("X/status"));
    assert_eq!(strip_token("/t\u{f6}k/a", "t\u{f6}k"), Some("/a"));
    for path in [
        "",
        "/",
        "t0k/status",
        "//t0k/status",
        "/t0",
        "/T0K/status",
        "/t0\u{e9}x",
        "/\u{e9}\u{e9}\u{e9}",
    ] {
        assert_eq!(strip_token(path, "t0k"), None, "{path:?}");
    }
}

#[test]
fn a_path_that_cuts_a_character_in_two_is_refused_not_a_panic() {
    let driver = Driver::new(Fake::default(), "t0k");
    for path in ["/t0\u{e9}", "/t\u{e9}k/status", "/\u{1f600}/status"] {
        assert_eq!(driver.handle("GET", path, None, b"").status, 404, "{path}");
    }
}

/// Records each operation. The page's load state (`info` `ready`) comes
/// from `states` (`complete` when empty), `reset` answers `null`, and
/// every other answer comes from `answers` (`null` when empty).
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(String, Value)>>,
    answers: Mutex<VecDeque<Result<Value, WebDriverError>>>,
    states: Mutex<VecDeque<Result<Value, WebDriverError>>>,
    windows: Mutex<Vec<WindowCommand>>,
    /// How long each call was allowed to take.
    waits: Mutex<Vec<Duration>>,
    /// The area of each screenshot taken (`None` for the whole view).
    shots: Mutex<Vec<Option<ViewportRect>>>,
    /// Open window handles; `None` defaults to `["main"]`.
    handles: Mutex<Option<Vec<String>>>,
    /// Currently switched-to window label.
    active_window: Mutex<Option<String>>,
    /// Recorded sleep durations passed to `Bridge::sleep`.
    sleeps: Mutex<Vec<Duration>>,
}

/// What the fake bridge answers for a screenshot.
const PNG: &str = "iVBORw0KGgo=";

/// A bridge that only runs operations: it has no window and takes no
/// screenshots.
struct Bare;

impl Bridge for Bare {
    fn call(&self, op: &str, _args: Value, _timeout: Duration) -> Result<Value, WebDriverError> {
        Ok(if op == "info" {
            json!("complete")
        } else {
            Value::Null
        })
    }
}

impl Fake {
    fn answering(answers: Vec<Result<Value, WebDriverError>>) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
            ..Self::default()
        }
    }

    fn loading(states: Vec<Result<Value, WebDriverError>>) -> Self {
        Self {
            states: Mutex::new(states.into()),
            ..Self::default()
        }
    }

    fn with_windows(handles: Vec<String>) -> Self {
        Self {
            handles: Mutex::new(Some(handles)),
            ..Self::default()
        }
    }
}

impl Bridge for Fake {
    fn call(&self, op: &str, args: Value, timeout: Duration) -> Result<Value, WebDriverError> {
        let state = op == "info" && args["what"] == "ready";
        self.calls
            .lock()
            .expect("acquire mutex lock")
            .push((op.to_owned(), args));
        self.waits.lock().expect("acquire mutex lock").push(timeout);
        if state {
            self.states
                .lock()
                .expect("acquire mutex lock")
                .pop_front()
                .unwrap_or_else(|| Ok(json!("complete")))
        } else if op == "reset" {
            Ok(Value::Null)
        } else {
            self.answers
                .lock()
                .expect("acquire mutex lock")
                .pop_front()
                .unwrap_or(Ok(Value::Null))
        }
    }

    fn window_handles(&self) -> Vec<String> {
        self.handles
            .lock()
            .expect("acquire mutex lock")
            .clone()
            .unwrap_or_else(|| vec!["main".to_owned()])
    }

    fn current_window(&self) -> Result<String, WebDriverError> {
        let mut handles = self.window_handles();
        handles.sort();
        let active = self
            .active_window
            .lock()
            .expect("acquire mutex lock")
            .clone();
        if let Some(label) = active {
            return if handles.iter().any(|open| open.as_str() == label.as_str()) {
                Ok(label)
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
                .into_iter()
                .next()
                .ok_or_else(|| WebDriverError::new("no such window", "the app has no window"))
        }
    }

    fn switch_window(&self, handle: &str) -> Result<(), WebDriverError> {
        if self
            .window_handles()
            .iter()
            .any(|open| open.as_str() == handle)
        {
            *self.active_window.lock().expect("acquire mutex lock") = Some(handle.to_owned());
            Ok(())
        } else {
            Err(WebDriverError::new(
                "no such window",
                format!("no window `{handle}`"),
            ))
        }
    }

    fn reset_window(&self) {
        *self.active_window.lock().expect("acquire mutex lock") = None;
    }

    fn sleep(&self, duration: Duration) {
        self.sleeps
            .lock()
            .expect("acquire mutex lock")
            .push(duration);
    }

    fn screenshot(&self, area: Option<ViewportRect>) -> Result<String, WebDriverError> {
        self.shots.lock().expect("acquire mutex lock").push(area);
        Ok(PNG.to_owned())
    }

    fn window(&self, command: WindowCommand) -> Result<WindowRect, WebDriverError> {
        self.windows
            .lock()
            .expect("acquire mutex lock")
            .push(command);
        // Return fractional pixels so tests verify rounding under non-integer display scaling (e.g. 1.5x).
        Ok(WindowRect {
            x: 10.4,
            y: 20.6,
            width: 800.0,
            height: 600.5,
        })
    }
}

/// Starts a session and forgets the calls that took.
fn session(driver: &Driver<Fake>) -> String {
    let response = driver.handle("POST", "/t0k/session", None, b"{}");
    driver
        .bridge
        .calls
        .lock()
        .expect("acquire mutex lock")
        .clear();
    driver
        .bridge
        .sleeps
        .lock()
        .expect("acquire mutex lock")
        .clear();
    response.body["value"]["sessionId"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned()
}

#[test]
fn elements_are_named_with_the_w3c_web_element_identifier() {
    assert_eq!(ELEMENT_KEY, "element-6066-11e4-a52e-4f735466cecf");
    let script = include_str!("../bridge.ts");
    assert!(
        script.contains(&format!("const KEY = '{ELEMENT_KEY}';")),
        "bridge.ts names elements with another key"
    );
}

#[test]
fn the_page_script_serves_every_operation_the_driver_asks_for() {
    let script = include_str!("../bridge.ts");
    for op in [
        "info", "go", "history", "find", "active", "prop", "click", "clear", "keys", "script",
        "dialog", "frame", "input", "release", "reset",
    ] {
        assert!(
            script.contains(&format!("\n    {op}: ")),
            "bridge.ts has no `{op}` operation"
        );
    }
}

#[test]
fn status_needs_the_token_and_web_pages_are_refused() {
    let driver = Driver::new(Fake::default(), "t0k");
    assert_eq!(driver.handle("GET", "/t0k/status", None, b"").status, 200);
    assert_eq!(driver.handle("GET", "/status", None, b"").status, 404);
    assert_eq!(driver.handle("GET", "/t0kX/status", None, b"").status, 404);
    let from_page = driver.handle("GET", "/t0k/status", Some("https://evil.example"), b"");
    assert_eq!(from_page.status, 403);
}

#[test]
fn a_session_is_needed_and_its_id_checked() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    assert_eq!(
        driver
            .handle("GET", &format!("/t0k/session/{id}/window"), None, b"")
            .body["value"],
        "main"
    );
    let wrong = driver.handle("GET", "/t0k/session/nope/window", None, b"");
    assert_eq!(
        (wrong.status, wrong.body["value"]["error"].as_str()),
        (404, Some("invalid session id"))
    );
    assert_eq!(
        driver
            .handle("DELETE", &format!("/t0k/session/{id}"), None, b"")
            .status,
        200
    );
    assert_eq!(
        driver
            .handle("GET", &format!("/t0k/session/{id}/window"), None, b"")
            .status,
        404
    );
}

#[test]
fn finding_an_element_asks_the_page_and_passes_errors_on() {
    let reference = json!({ ELEMENT_KEY: "e1" });
    let driver = Driver::new(
        Fake::answering(vec![
            Ok(reference.clone()),
            Err(WebDriverError::new("no such element", "no #missing")),
        ]),
        "t0k",
    );
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/element");
    let found = driver.handle(
        "POST",
        &url,
        None,
        br##"{"using":"css selector","value":"#save"}"##,
    );
    assert_eq!(found.body["value"], reference);
    let missing = driver.handle(
        "POST",
        &url,
        None,
        br##"{"using":"css selector","value":"#missing"}"##,
    );
    assert_eq!(
        (missing.status, missing.body["value"]["error"].as_str()),
        (404, Some("no such element"))
    );
    let calls = driver.bridge.calls.lock().expect("acquire mutex lock");
    assert_eq!(
        calls[0],
        (
            "find".to_owned(),
            json!({ "using": "css selector", "value": "#save", "root": null, "all": false })
        )
    );
}

#[test]
fn typing_accepts_text_or_the_old_value_array() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/element/e1/value");
    driver.handle("POST", &url, None, br#"{"text":"hi"}"#);
    driver.handle("POST", &url, None, br#"{"value":["h","o"]}"#);
    let calls = driver.bridge.calls.lock().expect("acquire mutex lock");
    assert_eq!(calls[0].1, json!({ "id": "e1", "text": "hi" }));
    assert_eq!(calls[1].1, json!({ "id": "e1", "text": "ho" }));
}

#[test]
fn a_new_session_waits_for_the_window_and_its_page() {
    // The plugin serves before the app has opened its window, so a client
    // that starts a session at once must not get one that has no page yet.
    let driver = Driver::new(
        Fake::loading(vec![
            Err(WebDriverError::new(
                "no such window",
                "the app has no window",
            )),
            Ok(json!("loading")),
            Ok(json!("complete")),
        ]),
        "t0k",
    );
    let response = driver.handle("POST", "/t0k/session", None, b"{}");
    assert_eq!(response.status, 200);
    assert!(response.body["value"]["sessionId"].is_string());
    let calls = driver.bridge.calls.lock().expect("acquire mutex lock");
    assert_eq!(calls.len(), 4);
    assert!(
        calls[..3]
            .iter()
            .all(|(op, args)| op == "info" && args == &json!({ "what": "ready" }))
    );
    assert_eq!(calls[3], ("reset".to_owned(), json!({})));
}

#[test]
fn navigation_waits_for_the_new_page() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    driver
        .bridge
        .states
        .lock()
        .expect("acquire mutex lock")
        .extend([
            Ok(json!("leaving")),
            Err(WebDriverError::new("timeout", "lost while unloading")),
            Ok(json!("loading")),
            Ok(json!("complete")),
        ]);
    let response = driver.handle(
        "POST",
        &format!("/t0k/session/{id}/url"),
        None,
        br#"{"url":"https://example.com"}"#,
    );
    assert_eq!(response.status, 200);
    assert_eq!(
        driver
            .bridge
            .calls
            .lock()
            .expect("acquire mutex lock")
            .len(),
        5
    );
}

#[test]
fn the_window_rect_comes_from_the_native_window() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let url = |command: &str| format!("/t0k/session/{id}/window/{command}");
    let rect = driver.handle("GET", &url("rect"), None, b"");
    assert_eq!(
        rect.body["value"],
        json!({ "x": 10, "y": 21, "width": 800, "height": 601 })
    );
    let set = driver.handle(
        "POST",
        &url("rect"),
        None,
        br#"{"x":5,"y":6,"width":640,"height":null}"#,
    );
    assert_eq!(set.status, 200);
    for command in ["maximize", "minimize", "fullscreen"] {
        assert_eq!(
            driver.handle("POST", &url(command), None, b"{}").status,
            200
        );
    }
    assert_eq!(
        *driver.bridge.windows.lock().expect("acquire mutex lock"),
        vec![
            WindowCommand::Rect,
            WindowCommand::SetRect {
                x: Some(5.0),
                y: Some(6.0),
                width: Some(640.0),
                height: None,
            },
            WindowCommand::Maximize,
            WindowCommand::Minimize,
            WindowCommand::Fullscreen,
        ]
    );
    assert!(
        driver
            .bridge
            .calls
            .lock()
            .expect("acquire mutex lock")
            .is_empty()
    );
}

#[test]
fn a_window_rect_that_is_not_one_is_refused() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/window/rect");
    for body in [
        &br#"{"width":-1}"#[..],
        br#"{"x":"left"}"#,
        br#"{"height":1e300}"#,
    ] {
        let refused = driver.handle("POST", &url, None, body);
        assert_eq!(
            (refused.status, refused.body["value"]["error"].as_str()),
            (400, Some("invalid argument")),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
    assert!(
        driver
            .bridge
            .windows
            .lock()
            .expect("acquire mutex lock")
            .is_empty()
    );
}

#[test]
fn timeouts_are_kept_reported_and_reset_by_a_new_session() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/timeouts");
    let set = driver.handle(
        "POST",
        &url,
        None,
        br#"{"script":null,"pageLoad":7000,"implicit":250}"#,
    );
    assert_eq!(set.status, 200);
    assert_eq!(
        driver.handle("GET", &url, None, b"").body["value"],
        json!({ "script": null, "pageLoad": 7000, "implicit": 250 })
    );
    driver.handle("POST", &url, None, br#"{"script":5000}"#);
    assert_eq!(
        driver.handle("GET", &url, None, b"").body["value"],
        json!({ "script": 5000, "pageLoad": 7000, "implicit": 250 })
    );
    assert_eq!(
        driver
            .handle("DELETE", &format!("/t0k/session/{id}"), None, b"")
            .status,
        200
    );
    let id = session(&driver);
    assert_eq!(
        driver
            .handle("GET", &format!("/t0k/session/{id}/timeouts"), None, b"")
            .body["value"],
        json!({ "script": 30_000, "pageLoad": 60_000, "implicit": 0 })
    );
}

#[test]
fn timeouts_that_are_not_ones_are_refused() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/timeouts");
    for body in [
        &br#"{"implicit":-1}"#[..],
        br#"{"implicit":1.5}"#,
        br#"{"pageLoad":null}"#,
        br#"{"script":"soon"}"#,
    ] {
        let refused = driver.handle("POST", &url, None, body);
        assert_eq!(
            (refused.status, refused.body["value"]["error"].as_str()),
            (400, Some("invalid argument")),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
}

#[test]
fn a_script_may_run_as_long_as_the_script_timeout() {
    let driver = Driver::new(
        Fake::answering(vec![
            Ok(json!(1)),
            Err(WebDriverError::new("timeout", "no answer")),
        ]),
        "t0k",
    );
    let id = session(&driver);
    driver.handle(
        "POST",
        &format!("/t0k/session/{id}/timeouts"),
        None,
        br#"{"script":45000}"#,
    );
    driver
        .bridge
        .waits
        .lock()
        .expect("acquire mutex lock")
        .clear();
    let url = format!("/t0k/session/{id}/execute/async");
    let body = br#"{"script":"arguments[0](1)","args":[]}"#;
    assert_eq!(driver.handle("POST", &url, None, body).status, 200);
    assert_eq!(
        driver.bridge.waits.lock().expect("acquire mutex lock")[0],
        Duration::from_secs(45)
    );
    // A script that runs out of time says so with the W3C code.
    let late = driver.handle("POST", &url, None, body);
    assert_eq!(
        (late.status, late.body["value"]["error"].as_str()),
        (500, Some("script timeout"))
    );
}

#[test]
fn the_implicit_wait_looks_again_until_something_matches() {
    let reference = json!({ ELEMENT_KEY: "e1" });
    let driver = Driver::new(
        Fake::answering(vec![
            Err(WebDriverError::new("no such element", "not yet")),
            Ok(reference.clone()),
            Ok(json!([])),
            Ok(json!([reference.clone()])),
        ]),
        "t0k",
    );
    let id = session(&driver);
    driver.handle(
        "POST",
        &format!("/t0k/session/{id}/timeouts"),
        None,
        br#"{"implicit":5000}"#,
    );
    let find = |what: &str| {
        driver.handle(
            "POST",
            &format!("/t0k/session/{id}/{what}"),
            None,
            br##"{"using":"css selector","value":"#late"}"##,
        )
    };
    assert_eq!(find("element").body["value"], reference);
    assert_eq!(find("elements").body["value"], json!([reference]));
    let calls = driver.bridge.calls.lock().expect("acquire mutex lock");
    assert_eq!(calls.iter().filter(|(op, _)| op == "find").count(), 4);
}

#[test]
fn unsupported_and_unknown_commands_say_so() {
    // A bridge that cannot take screenshots (the default) says so.
    let driver = Driver::new(Bare, "t0k");
    let started = driver.handle("POST", "/t0k/session", None, b"{}");
    let id = started.body["value"]["sessionId"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned();
    let shot = driver.handle("GET", &format!("/t0k/session/{id}/screenshot"), None, b"");
    assert_eq!(
        (shot.status, shot.body["value"]["error"].as_str()),
        (500, Some("unsupported operation"))
    );
    let cookies = driver.handle("GET", &format!("/t0k/session/{id}/cookie"), None, b"");
    assert_eq!(
        (cookies.status, cookies.body["value"]["error"].as_str()),
        (404, Some("unknown command"))
    );
}

#[test]
fn user_prompts_are_answered_by_the_page() {
    let driver = Driver::new(
        Fake::answering(vec![
            Ok(json!("Delete it?")),
            Err(WebDriverError::new("no such alert", "no dialog is open")),
        ]),
        "t0k",
    );
    let id = session(&driver);
    let url = |path: &str| format!("/t0k/session/{id}/alert/{path}");
    let open = driver.handle("GET", &url("text"), None, b"");
    assert_eq!(open.body["value"], "Delete it?");
    let none = driver.handle("GET", &url("text"), None, b"");
    assert_eq!(
        (none.status, none.body["value"]["error"].as_str()),
        (404, Some("no such alert"))
    );
    for (path, body) in [
        ("accept", &b"{}"[..]),
        ("dismiss", b"{}"),
        ("text", br#"{"text":"Bob"}"#),
    ] {
        assert_eq!(driver.handle("POST", &url(path), None, body).status, 200);
    }
    let no_text = driver.handle("POST", &url("text"), None, b"{}");
    assert_eq!(
        (no_text.status, no_text.body["value"]["error"].as_str()),
        (400, Some("invalid argument"))
    );
    let dialog = |args: Value| ("dialog".to_owned(), args);
    assert_eq!(
        *driver.bridge.calls.lock().expect("acquire mutex lock"),
        vec![
            dialog(json!({ "action": "text" })),
            dialog(json!({ "action": "text" })),
            dialog(json!({ "action": "accept" })),
            dialog(json!({ "action": "dismiss" })),
            dialog(json!({ "action": "type", "text": "Bob" })),
        ]
    );
}

#[test]
fn frames_are_entered_by_index_or_element_and_left_for_the_parent_or_top() {
    let driver = Driver::new(
        Fake::answering(vec![
            Ok(Value::Null),
            Ok(Value::Null),
            Ok(Value::Null),
            Ok(Value::Null),
            Err(WebDriverError::new("no such frame", "cross-origin")),
        ]),
        "t0k",
    );
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/frame");
    let element = serde_json::to_vec(&json!({ "id": { ELEMENT_KEY: "e7" } }))
        .expect("serialize JSON to bytes");
    for body in [&br#"{"id":2}"#[..], &element, br#"{"id":null}"#] {
        assert_eq!(driver.handle("POST", &url, None, body).status, 200);
    }
    let parent = driver.handle("POST", &format!("{url}/parent"), None, b"{}");
    assert_eq!(parent.status, 200);
    let foreign = driver.handle("POST", &url, None, br#"{"id":0}"#);
    assert_eq!(
        (foreign.status, foreign.body["value"]["error"].as_str()),
        (404, Some("no such frame"))
    );
    let frame = |args: Value| ("frame".to_owned(), args);
    assert_eq!(
        *driver.bridge.calls.lock().expect("acquire mutex lock"),
        vec![
            frame(json!({ "index": 2 })),
            frame(json!({ "element": "e7" })),
            frame(json!({ "top": true })),
            frame(json!({ "parent": true })),
            frame(json!({ "index": 0 })),
        ]
    );
}

#[test]
fn a_frame_that_is_not_one_is_refused() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let url = format!("/t0k/session/{id}/frame");
    for body in [
        &b"{}"[..],
        br#"{"id":-1}"#,
        br#"{"id":65536}"#,
        br#"{"id":1.5}"#,
        br#"{"id":"main"}"#,
        br#"{"id":{"not-an-element":"e1"}}"#,
    ] {
        let refused = driver.handle("POST", &url, None, body);
        assert_eq!(
            (refused.status, refused.body["value"]["error"].as_str()),
            (400, Some("invalid argument")),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
    assert!(
        driver
            .bridge
            .calls
            .lock()
            .expect("acquire mutex lock")
            .is_empty()
    );
}

/// The body thirtyfour 0.37 sends for `double_click_element`: the key
/// source only pauses, the mouse moves onto the element and clicks twice.
fn double_click(move_ms: u64) -> Vec<u8> {
    let pause = json!({ "type": "pause", "duration": 0 });
    let down = json!({ "type": "pointerDown", "button": 0, "duration": 0 });
    let up = json!({ "type": "pointerUp", "button": 0, "duration": 0 });
    let onto = json!({ "type": "pointerMove", "duration": move_ms, "origin": { ELEMENT_KEY: "e1" }, "x": 0, "y": 0 });
    serde_json::to_vec(&json!({ "actions": [
        { "id": "key", "type": "key", "actions": [pause, pause, pause, pause, pause] },
        {
            "id": "pointer",
            "type": "pointer",
            "parameters": { "pointerType": "mouse" },
            "actions": [onto, down, up, down, up],
        },
    ] }))
    .expect("serialize JSON to bytes")
}

#[test]
fn actions_run_tick_by_tick_and_each_tick_lasts_its_longest_move_or_pause() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let done = driver.handle(
        "POST",
        &format!("/t0k/session/{id}/actions"),
        None,
        &double_click(120),
    );
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(
        *driver.bridge.sleeps.lock().expect("acquire mutex lock"),
        vec![Duration::from_millis(120)]
    );
    let input = |action: Value| ("input".to_owned(), json!({ "actions": [action] }));
    let down = json!({ "source": "pointer", "type": "pointerDown", "button": 0 });
    let up = json!({ "source": "pointer", "type": "pointerUp", "button": 0 });
    assert_eq!(
        *driver.bridge.calls.lock().expect("acquire mutex lock"),
        vec![
            input(json!({
                "source": "pointer",
                "type": "pointerMove",
                "origin": { "element": "e1" },
                "x": 0,
                "y": 0,
            })),
            input(down.clone()),
            input(up.clone()),
            input(down),
            input(up),
        ]
    );
}

#[test]
fn key_actions_go_to_the_page_and_a_pause_alone_does_not() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let body = json!({ "actions": [
        { "id": "keyboard", "type": "key", "actions": [
            { "type": "keyDown", "value": "a" },
            { "type": "keyUp", "value": "a" },
            { "type": "pause", "duration": 60 },
            { "type": "keyDown", "value": "\u{E007}" },
            { "type": "keyUp", "value": "\u{E007}" },
        ] },
        { "id": "idle", "type": "none", "actions": [{ "type": "pause" }] },
    ] });
    let done = driver.handle(
        "POST",
        &format!("/t0k/session/{id}/actions"),
        None,
        &serde_json::to_vec(&body).expect("serialize JSON to bytes"),
    );
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(
        *driver.bridge.sleeps.lock().expect("acquire mutex lock"),
        vec![Duration::from_millis(60)]
    );
    let key = |kind: &str, value: &str| {
        (
            "input".to_owned(),
            json!({ "actions": [{ "source": "keyboard", "type": kind, "value": value }] }),
        )
    };
    assert_eq!(
        *driver.bridge.calls.lock().expect("acquire mutex lock"),
        vec![
            key("keyDown", "a"),
            key("keyUp", "a"),
            key("keyDown", "\u{E007}"),
            key("keyUp", "\u{E007}"),
        ]
    );
}

#[test]
fn actions_that_are_not_simulated_are_unsupported_and_nothing_runs() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    for source in [
        json!({ "id": "wheel", "type": "wheel", "actions": [
            { "type": "scroll", "x": 0, "y": 0, "deltaX": 0, "deltaY": 50 },
        ] }),
        json!({ "id": "finger", "type": "pointer", "parameters": { "pointerType": "touch" },
            "actions": [{ "type": "pointerDown", "button": 0 }] }),
        json!({ "id": "mouse", "type": "pointer", "actions": [{ "type": "pointerCancel" }] }),
    ] {
        // Include a valid source first so the test verifies validation aborts the entire sequence.
        let body = json!({ "actions": [
            { "id": "keyboard", "type": "key", "actions": [{ "type": "keyDown", "value": "a" }] },
            source,
        ] });
        let refused = driver.handle(
            "POST",
            &format!("/t0k/session/{id}/actions"),
            None,
            &serde_json::to_vec(&body).expect("serialize JSON to bytes"),
        );
        assert_eq!(
            (refused.status, refused.body["value"]["error"].as_str()),
            (500, Some("unsupported operation")),
            "{body}"
        );
    }
    assert!(
        driver
            .bridge
            .calls
            .lock()
            .expect("acquire mutex lock")
            .is_empty()
    );
}

#[test]
fn actions_that_are_not_ones_are_refused() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let sequence = |source: Value| json!({ "actions": [source] });
    for body in [
        json!({}),
        sequence(json!({ "type": "key", "actions": [] })),
        sequence(json!({ "id": "x", "type": "joystick", "actions": [] })),
        sequence(json!({ "id": "k", "type": "key" })),
        sequence(
            json!({ "id": "k", "type": "key", "actions": [{ "type": "keyDown", "value": "" }] }),
        ),
        sequence(
            json!({ "id": "k", "type": "key", "actions": [{ "type": "pointerDown", "button": 0 }] }),
        ),
        sequence(
            json!({ "id": "p", "type": "pointer", "actions": [{ "type": "pointerDown", "button": "left" }] }),
        ),
        sequence(
            json!({ "id": "p", "type": "pointer", "actions": [{ "type": "pointerMove", "origin": "elsewhere" }] }),
        ),
        sequence(
            json!({ "id": "p", "type": "pointer", "actions": [{ "type": "pointerMove", "x": "left" }] }),
        ),
        sequence(
            json!({ "id": "n", "type": "none", "actions": [{ "type": "pause", "duration": -1 }] }),
        ),
    ] {
        let refused = driver.handle(
            "POST",
            &format!("/t0k/session/{id}/actions"),
            None,
            &serde_json::to_vec(&body).expect("serialize JSON to bytes"),
        );
        assert_eq!(
            (refused.status, refused.body["value"]["error"].as_str()),
            (400, Some("invalid argument")),
            "{body}"
        );
    }
    assert!(
        driver
            .bridge
            .calls
            .lock()
            .expect("acquire mutex lock")
            .is_empty()
    );
}

#[test]
fn releasing_the_actions_lets_go_of_keys_and_buttons() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);
    let released = driver.handle("DELETE", &format!("/t0k/session/{id}/actions"), None, b"");
    assert_eq!(released.status, 200);
    assert_eq!(
        *driver.bridge.calls.lock().expect("acquire mutex lock"),
        vec![("release".to_owned(), json!({}))]
    );
}

#[test]
fn screenshots_come_from_the_bridge_and_an_element_is_cut_out_of_one() {
    let driver = Driver::new(
        Fake::answering(vec![Ok(
            json!({ "x": 10.5, "y": 20.0, "width": 30.0, "height": 40.0 }),
        )]),
        "t0k",
    );
    let id = session(&driver);
    let page = driver.handle("GET", &format!("/t0k/session/{id}/screenshot"), None, b"");
    assert_eq!((page.status, &page.body["value"]), (200, &json!(PNG)));
    let element = driver.handle(
        "GET",
        &format!("/t0k/session/{id}/element/e1/screenshot"),
        None,
        b"",
    );
    assert_eq!((element.status, &element.body["value"]), (200, &json!(PNG)));
    assert_eq!(
        *driver.bridge.shots.lock().expect("acquire mutex lock"),
        vec![
            None,
            Some(ViewportRect {
                x: 10.5,
                y: 20.0,
                width: 30.0,
                height: 40.0,
            }),
        ]
    );
    assert_eq!(
        *driver.bridge.calls.lock().expect("acquire mutex lock"),
        vec![("prop".to_owned(), json!({ "id": "e1", "what": "viewrect" }))]
    );
}

#[test]
fn retry_pause_backs_off_and_clamps_to_remaining_budget() {
    let generous = Duration::from_secs(1);
    assert_eq!(retry_pause(0, generous), Duration::from_millis(5));
    assert_eq!(retry_pause(1, generous), Duration::from_millis(10));
    assert_eq!(retry_pause(2, generous), Duration::from_millis(25));
    assert_eq!(retry_pause(3, generous), Duration::from_millis(50));
    assert_eq!(retry_pause(9, generous), Duration::from_millis(50));
    assert_eq!(
        retry_pause(3, Duration::from_millis(7)),
        Duration::from_millis(7)
    );
}

#[test]
fn status_tracks_session_readiness_and_rejects_concurrent_sessions() {
    let driver = Driver::new(Fake::default(), "t0k");
    let idle = driver.handle("GET", "/t0k/status", None, b"");
    assert_eq!(idle.status, 200);
    assert_eq!(idle.body["value"]["ready"], true);

    let id = session(&driver);
    let busy = driver.handle("GET", "/t0k/status", None, b"");
    assert_eq!(busy.status, 200);
    assert_eq!(busy.body["value"]["ready"], false);

    let duplicate = driver.handle("POST", "/t0k/session", None, b"{}");
    assert_eq!(
        (duplicate.status, duplicate.body["value"]["error"].as_str()),
        (500, Some("session not created"))
    );

    assert_eq!(
        driver
            .handle("GET", &format!("/t0k/session/{id}/window"), None, b"")
            .status,
        200
    );
    assert_eq!(
        driver
            .handle("DELETE", &format!("/t0k/session/{id}"), None, b"")
            .status,
        200
    );

    let ready_again = driver.handle("GET", "/t0k/status", None, b"");
    assert_eq!(ready_again.body["value"]["ready"], true);
    let next_id = session(&driver);
    assert_ne!(next_id, id);
}

#[test]
fn failed_new_session_releases_the_session_slot() {
    struct FailingReset;

    impl Bridge for FailingReset {
        fn call(
            &self,
            op: &str,
            _args: Value,
            _timeout: Duration,
        ) -> Result<Value, WebDriverError> {
            if op == "info" {
                Ok(json!("complete"))
            } else {
                Err(WebDriverError::new("no such window", "bridge not ready"))
            }
        }
    }

    let driver = Driver::new(FailingReset, "t0k");
    let failed = driver.handle("POST", "/t0k/session", None, b"{}");
    assert_eq!(
        (failed.status, failed.body["value"]["error"].as_str()),
        (500, Some("session not created"))
    );
    assert_eq!(
        driver.handle("GET", "/t0k/status", None, b"").body["value"]["ready"],
        true
    );
}

#[test]
fn window_handles_are_sorted_active_window_is_tracked_and_empty_windows_error() {
    let driver = Driver::new(
        Fake::with_windows(vec![
            "zeta".to_owned(),
            "alpha".to_owned(),
            "main".to_owned(),
        ]),
        "t0k",
    );
    let id = session(&driver);
    let handles = driver.handle(
        "GET",
        &format!("/t0k/session/{id}/window/handles"),
        None,
        b"",
    );
    assert_eq!(handles.status, 200);
    assert_eq!(handles.body["value"], json!(["alpha", "main", "zeta"]));
    assert_eq!(
        driver
            .handle("GET", &format!("/t0k/session/{id}/window"), None, b"")
            .body["value"],
        "main"
    );

    let switch = driver.handle(
        "POST",
        &format!("/t0k/session/{id}/window"),
        None,
        br#"{"handle":"zeta"}"#,
    );
    assert_eq!(switch.status, 200);
    assert_eq!(
        driver
            .handle("GET", &format!("/t0k/session/{id}/window"), None, b"")
            .body["value"],
        "zeta"
    );

    let missing = driver.handle(
        "POST",
        &format!("/t0k/session/{id}/window"),
        None,
        br#"{"handle":"ghost"}"#,
    );
    assert_eq!(
        (missing.status, missing.body["value"]["error"].as_str()),
        (404, Some("no such window"))
    );

    // Simulate closing all windows.
    *driver.bridge.handles.lock().expect("acquire mutex lock") = Some(Vec::new());
    let empty = driver.handle(
        "GET",
        &format!("/t0k/session/{id}/window/handles"),
        None,
        b"",
    );
    assert_eq!(empty.status, 200);
    assert_eq!(empty.body["value"], json!([]));
    let gone = driver.handle("GET", &format!("/t0k/session/{id}/window"), None, b"");
    assert_eq!(
        (gone.status, gone.body["value"]["error"].as_str()),
        (404, Some("no such window"))
    );
}

#[test]
fn url_path_segments_are_percent_decoded_after_splitting() {
    let driver = Driver::new(Fake::default(), "t0k");
    let id = session(&driver);

    let attr = driver.handle(
        "GET",
        &format!("/t0k/session/{id}/element/e1/attribute/data%2Fkey%20name+1%3A%C3%A9"),
        None,
        b"",
    );
    assert_eq!(attr.status, 200);
    let css = driver.handle(
        "GET",
        &format!("/t0k/session/{id}/element/e1/css/--theme%20color"),
        None,
        b"",
    );
    assert_eq!(css.status, 200);

    let calls = driver.bridge.calls.lock().expect("acquire mutex lock");
    assert_eq!(
        calls[0],
        (
            "prop".to_owned(),
            json!({ "id": "e1", "what": "attribute", "name": "data/key name+1:é" })
        )
    );
    assert_eq!(
        calls[1],
        (
            "prop".to_owned(),
            json!({ "id": "e1", "what": "css", "name": "--theme color" })
        )
    );

    for malformed in [
        format!("/t0k/session/{id}/element/e1/attribute/bad%2"),
        format!("/t0k/session/{id}/element/e1/attribute/bad%ZZ"),
        format!("/t0k/session/{id}/element/e1/attribute/bad%FF"),
    ] {
        let err = driver.handle("GET", &malformed, None, b"");
        assert_eq!(
            (err.status, err.body["value"]["error"].as_str()),
            (400, Some("invalid argument")),
            "{malformed}"
        );
    }
}
