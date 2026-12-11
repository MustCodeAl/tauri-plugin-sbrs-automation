//! Environment mutation is tested only in fresh, single-threaded child processes.

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::net::{Ipv4Addr, TcpListener};
use std::process::Command;
use std::time::Duration;
use tauri_plugin_sbrs_automation::cdp::{CdpStealthConfig, enabled_port};
use tauri_plugin_sbrs_automation::webdriver::{Bridge, Driver, WebDriverError};

#[path = "support/devtools.rs"]
mod devtools;

struct Null;
impl Bridge for Null {
    fn call(&self, _op: &str, _args: Value, _timeout: Duration) -> Result<Value, WebDriverError> {
        Ok(Value::Null)
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("probe") {
        probe();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let run = |gate: Option<&str>, port: Option<&str>, webview2: &OsStr, expect: &str| {
        let mut command = Command::new(&exe);
        command
            .arg("probe")
            .env("SBRS_CDP_TEST_EXPECT", expect)
            .env("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", webview2)
            .env_remove("SBRS_AUTOMATION")
            .env_remove("SBRS_CDP_PORT")
            .env_remove("SBRS_CDP_TEST_PORT");
        if let Some(gate) = gate {
            command.env("SBRS_AUTOMATION", gate);
        }
        if let Some(port) = port {
            command
                .env("SBRS_CDP_PORT", port)
                .env("SBRS_CDP_TEST_PORT", port);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "gate {gate:?}, port {port:?}, WebView2 {webview2:?}, expecting {expect}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let fr = OsStr::new("--lang=fr-FR");
    let free = || devtools::free_port().to_string();
    run(Some("1"), Some(&free()), fr, "on");
    run(Some("true"), Some(&free()), fr, "on");
    for port in ["invalid", "0"] {
        run(Some("1"), Some(port), fr, "auto");
    }
    run(Some("1"), None, fr, "auto");
    let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let taken_port = taken.local_addr().unwrap().port().to_string();
    run(Some("1"), Some(&taken_port), fr, "taken");
    drop(taken);
    run(Some("1"), Some("9333"), fr, "inherited");
    run(
        None,
        None,
        fr,
        if cfg!(debug_assertions) {
            "auto"
        } else {
            "gated"
        },
    );
    for gate in ["0", "off", "ture", "yes", ""] {
        run(Some(gate), Some(&free()), fr, "gated");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let existing = OsStr::from_bytes(b"--remote-debugging-port=1234 \xff");
        run(Some("1"), None, existing, "refused");
    }
    for existing in [
        "--remote-debugging-port=1234",
        "--REMOTE-DEBUGGING-PIPE",
        "/remote-debugging-address=0.0.0.0",
        "--remote-allow-origins=*",
        "--lang=fr-FR --Remote-Allow-Origins=*",
        "--remote-debugging-\"port\"=1234",
        "--edge-webview-switches=--remote-debugging-port=1",
    ] {
        run(Some("1"), None, OsStr::new(existing), "refused");
    }
}

fn probe() {
    let expect = std::env::var("SBRS_CDP_TEST_EXPECT").unwrap();
    let exported = std::env::var("SBRS_CDP_PORT").ok();
    let initial = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    let config = CdpStealthConfig::default();
    let args = if expect == "inherited" {
        Vec::new()
    } else {
        // SAFETY: this harness-free child has started no threads or runtime;
        // nothing else can be accessing the process environment.
        unsafe { config.apply_env() }
    };
    let port = enabled_port();
    let driver = match port {
        Some(port) => Driver::builder(Null, "env-test").cdp_port(port).build(),
        None => Driver::new(Null, "env-test"),
    };
    let ask = || driver.handle("GET", "/env-test/cdp", None, b"").body;
    assert_eq!(std::env::var("SBRS_CDP_PORT").ok(), exported);
    let direct = if expect == "inherited" {
        Vec::new()
    } else {
        config.chromium_args()
    };
    let own = if expect == "inherited" {
        None
    } else {
        config.port()
    };

    if !matches!(expect.as_str(), "on" | "auto") {
        // `gated`: automation is off, so no switch is produced at all.
        // `taken`: the port asked for is in use, so nothing is enabled.
        // `refused`: the environment already holds a reserved switch, so
        // `apply_env` leaves it alone, though the arguments could be built.
        // `inherited`: SBRS_CDP_PORT is set, but nothing here enabled a port.
        assert_eq!(direct.is_empty(), expect != "refused", "{direct:?}");
        assert!(args.is_empty(), "{args:?}");
        assert_eq!(port, None);
        assert_eq!(own.is_some(), expect == "refused", "{own:?}");

        assert_eq!(
            std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default(),
            initial
        );
        assert_eq!(
            ask(),
            json!({ "value": {
                "cdpEnabled": false, "cdpPort": null, "cdpUrl": null, "cdpState": "disabled"
            } })
        );
        return;
    }
    let chosen = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--remote-debugging-port="))
        .and_then(|port| port.parse::<u16>().ok())
        .unwrap();
    assert_ne!(chosen, 0);
    if expect == "on" {
        let asked: u16 = std::env::var("SBRS_CDP_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(chosen, asked);
    }
    for args in [&direct, &args] {
        assert!(args.contains(&format!("--remote-debugging-port={chosen}")));
        assert!(args.contains(&"--remote-debugging-address=127.0.0.1".to_owned()));
    }
    assert_eq!(port, Some(chosen));
    assert_eq!(own, Some(chosen));

    let appended = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap();
    assert!(appended.starts_with(&initial));
    assert!(appended.contains("--remote-debugging-address=127.0.0.1"));
    assert_eq!(
        ask(),
        json!({ "value": {
            "cdpEnabled": false, "cdpPort": null, "cdpUrl": null, "cdpState": "unreachable"
        } })
    );
    devtools::serve_devtools_on(chosen);
    assert_eq!(
        ask(),
        json!({ "value": {
            "cdpEnabled": true, "cdpPort": chosen,
            "cdpUrl": format!("http://127.0.0.1:{chosen}"), "cdpState": "ready"
        } })
    );
}
