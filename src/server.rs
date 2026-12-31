//! The loopback HTTP server that carries WebDriver requests to the [`Driver`].

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::thread;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::IntoResponse;

use crate::webdriver::{Bridge, Driver};

/// Bodies larger than this are cut (WebDriver bodies are small).
const MAX_BODY: usize = 16 * 1024 * 1024;

/// The server URL to give a WebDriver client. It ends with `/`: clients join
/// each command path (`session`, ...) to it as a relative URL, which would
/// replace a last segment, the token, that has no slash after it.
pub fn endpoint_url(local: SocketAddr, token: &str) -> String {
    format!("http://{local}/{token}/")
}

/// Serves `driver` on `addr` (see [`spawn`]) and says on stderr where, or why
/// not. A port that cannot be bound leaves the app running without the
/// endpoint: the plugin is on in every debug build, so a second instance of
/// the app, or a Selenium container on the same port, must not stop the app.
pub fn start<B: Bridge + 'static>(
    addr: SocketAddr,
    driver: Driver<B>,
    token: &str,
) -> Option<SocketAddr> {
    match spawn(addr, driver) {
        Ok(local) => {
            eprintln!(
                "tauri-plugin-sbrs-automation: WebDriver at {}",
                endpoint_url(local, token)
            );
            Some(local)
        }
        Err(error) => {
            eprintln!(
                "tauri-plugin-sbrs-automation: no WebDriver endpoint, cannot listen on {addr}: {error} (set SBRS_AUTOMATION_PORT to another port)"
            );
            None
        }
    }
}

async fn handle_webdriver<B: Bridge + 'static>(
    State(driver): State<Arc<Driver<B>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let method_str = method.as_str().to_owned();
    let path_and_query = uri
        .path_and_query()
        .map_or_else(|| "/".to_owned(), |pq| pq.as_str().to_owned());
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body_bytes = body.to_vec();

    let response = tokio::task::spawn_blocking(move || {
        driver.handle(&method_str, &path_and_query, origin.as_deref(), &body_bytes)
    })
    .await;

    let (status, data) = match response {
        Ok(reply) => {
            let status =
                StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let data = serde_json::to_vec(&reply.body).unwrap_or_default();
            (status, data)
        }
        Err(error) => {
            let payload = serde_json::json!({
                "value": {
                    "error": "unknown error",
                    "message": format!("driver worker failed: {error}"),
                    "stacktrace": "",
                }
            });
            let data = serde_json::to_vec(&payload).unwrap_or_default();
            (StatusCode::INTERNAL_SERVER_ERROR, data)
        }
    };

    (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        data,
    )
}

/// Serves `driver` on `addr` over Axum HTTP/1.1, reusing an active Tokio runtime
/// when available (such as Tauri's async runtime) or spawning a dedicated
/// single-threaded runtime otherwise, and returns the bound address.
///
/// # Errors
///
/// When the address cannot be bound or the server thread cannot start.
pub fn spawn<B: Bridge + 'static>(
    addr: SocketAddr,
    driver: Driver<B>,
) -> std::io::Result<SocketAddr> {
    let std_listener = TcpListener::bind(addr)?;
    let local = std_listener.local_addr()?;
    std_listener.set_nonblocking(true)?;

    let app = Router::new()
        .fallback(handle_webdriver::<B>)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(Arc::new(driver));

    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let listener = tokio::net::TcpListener::from_std(std_listener)?;
        handle.spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                eprintln!("tauri-plugin-sbrs-automation: WebDriver server stopped: {error}");
            }
        });
        return Ok(local);
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let listener = {
        let _enter = runtime.enter();
        tokio::net::TcpListener::from_std(std_listener)?
    };
    thread::Builder::new()
        .name("sbrs-automation".to_owned())
        .spawn(move || {
            runtime.block_on(async move {
                if let Err(error) = axum::serve(listener, app).await {
                    eprintln!("tauri-plugin-sbrs-automation: WebDriver server stopped: {error}");
                }
            });
        })?;
    Ok(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webdriver::WebDriverError;
    use serde_json::Value;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    struct Null;

    impl Bridge for Null {
        fn call(
            &self,
            _op: &str,
            _args: Value,
            _timeout: Duration,
        ) -> Result<Value, WebDriverError> {
            Ok(Value::Null)
        }
    }

    fn get(addr: SocketAddr, path: &str, extra: &str) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect test TCP stream");
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{extra}\r\n"
        )
        .expect("write formatted output");
        let mut answer = String::new();
        stream
            .read_to_string(&mut answer)
            .expect("read file to string");
        answer
    }

    #[test]
    fn a_port_in_use_leaves_the_app_without_an_endpoint_but_running() {
        // The plugin is on in every debug build, so a second instance of the
        // app, or a Selenium container on the same port, must not stop it.
        let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test TCP listener");
        let addr = taken.local_addr().expect("read local socket address");
        assert_eq!(start(addr, Driver::new(Null, "abc"), "abc"), None);
    }

    #[test]
    fn a_free_port_serves_and_says_where() {
        let local = start(
            "127.0.0.1:0".parse().expect("parse value"),
            Driver::new(Null, "abc"),
            "abc",
        )
        .expect("start session or service");
        let ok = get(local, "/abc/status", "");
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    }

    #[test]
    fn the_endpoint_url_ends_with_a_slash() {
        // Trailing slash is required because WebDriver clients join command paths as relative URLs.
        let url = endpoint_url("127.0.0.1:4445".parse().expect("parse value"), "abc");
        assert_eq!(url, "http://127.0.0.1:4445/abc/");
    }

    #[test]
    fn the_server_answers_on_loopback_and_refuses_web_pages() {
        let addr = spawn(
            "127.0.0.1:0".parse().expect("parse value"),
            Driver::new(Null, "abc"),
        )
        .expect("spawn task or process");
        let ok = get(addr, "/abc/status", "");
        assert!(
            ok.starts_with("HTTP/1.1 200") && ok.contains("\"ready\":true"),
            "{ok}"
        );
        let page = get(addr, "/abc/status", "Origin: https://evil.example\r\n");
        assert!(page.starts_with("HTTP/1.1 403"), "{page}");
        let cdp = get(addr, "/abc/cdp", "");
        assert!(
            cdp.starts_with("HTTP/1.1 200") && cdp.contains("\"cdpEnabled\""),
            "{cdp}"
        );
        let page = get(addr, "/abc/cdp", "Origin: null\r\n");
        assert!(page.starts_with("HTTP/1.1 403"), "{page}");
        assert!(get(addr, "/abcX/cdp", "").starts_with("HTTP/1.1 404"));
    }
}
