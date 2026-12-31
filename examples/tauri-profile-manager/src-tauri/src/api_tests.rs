use std::net::Ipv4Addr;

use axum::body::Body;
use axum::http::Request as HttpRequest;
use serde_json::json;
use tower::ServiceExt as _;

use crate::models::{Engine, NewProfile, Profile};
use crate::session::LaunchError;

use super::*;

fn test_state() -> Arc<AppState> {
    Arc::new(AppState::new())
}

async fn send(router: &Router, req: HttpRequest<Body>) -> Response {
    router
        .clone()
        .oneshot(req)
        .await
        .expect("infallible router service")
}

async fn read_body_json(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read response body");
    serde_json::from_slice(&bytes).expect("parse response JSON")
}

fn get_req(uri: &str) -> HttpRequest<Body> {
    HttpRequest::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("build GET request")
}

fn post_req(uri: &str) -> HttpRequest<Body> {
    HttpRequest::builder()
        .method(Method::POST)
        .uri(uri)
        .body(Body::empty())
        .expect("build POST request")
}

fn delete_req(uri: &str) -> HttpRequest<Body> {
    HttpRequest::builder()
        .method(Method::DELETE)
        .uri(uri)
        .body(Body::empty())
        .expect("build DELETE request")
}

fn json_post(uri: &str, payload: &str) -> HttpRequest<Body> {
    HttpRequest::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_owned()))
        .expect("build JSON POST request")
}

#[tokio::test]
async fn tokens_match_rejects_wrong_and_short_tokens() {
    assert!(tokens_match("abc123", "abc123"));
    assert!(!tokens_match("abc124", "abc123"));
    assert!(!tokens_match("abc", "abc123"));
    assert!(!tokens_match("", "abc123"));
    assert!(!tokens_match("abc1234", "abc123"));
}

#[tokio::test]
async fn api_tokens_are_unique_per_run() {
    let first_token = AppState::new().api_token;
    let second_token = AppState::new().api_token;
    assert_ne!(
        first_token, second_token,
        "each run must mint its own token"
    );
    assert_eq!(first_token.len(), 64, "expected a 256-bit token as hex");
    assert!(first_token.chars().all(|c| c.is_ascii_hexdigit()));
}

#[tokio::test]
async fn cors_allows_only_the_app_window_origins() {
    // A page on an ordinary site must not be in the allow-list, or it
    // could read profile cookies straight out of the API.
    assert!(!ALLOWED_ORIGINS.contains(&"https://evil.example"));
    assert!(!ALLOWED_ORIGINS.contains(&"http://127.0.0.1:45001"));
    assert!(ALLOWED_ORIGINS.contains(&"tauri://localhost"));
}

#[tokio::test]
async fn request_without_a_token_is_rejected() {
    let state = test_state();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn request_with_a_wrong_token_is_rejected() {
    let state = test_state();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::AUTHORIZATION, "Bearer not-the-token")
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn request_with_the_right_token_is_allowed() {
    let state = test_state();
    let token = state.api_token.clone();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn rebound_host_header_is_rejected_even_with_a_valid_token() {
    let state = test_state();
    let token = state.api_token.clone();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles")
        .header(header::HOST, "attacker.example")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn preflight_from_the_app_window_is_answered_without_a_token() {
    // The browser sends this before every authenticated call and omits the
    // Authorization header, so the token check must not see it.
    let state = test_state();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::OPTIONS)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::ORIGIN, "tauri://localhost")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization")
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert!(
        res.status().is_success(),
        "preflight was refused with {}",
        res.status()
    );
    assert_eq!(
        res.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("tauri://localhost")
    );
}

#[tokio::test]
async fn preflight_from_another_origin_is_refused() {
    let state = test_state();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::OPTIONS)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert!(
        !res.status().is_success(),
        "a foreign origin's preflight was accepted"
    );
    assert!(
        res.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
}

#[tokio::test]
async fn authenticated_response_to_the_app_window_carries_cors_headers() {
    let state = test_state();
    let token = state.api_token.clone();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::ORIGIN, "tauri://localhost")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("tauri://localhost")
    );
}

#[tokio::test]
async fn foreign_origin_is_blocked_even_with_the_right_token() {
    // Defence in depth so even a leaked bearer token cannot let a foreign origin read responses.
    let state = test_state();
    let token = state.api_token.clone();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert!(
        !res.status().is_success(),
        "a foreign origin was served profile data"
    );
}

#[tokio::test]
async fn session_start_needs_a_token_too() {
    // This endpoint drives a logged-in browser to a caller-supplied URL,
    // and it is a plain GET, so an unauthenticated one would be reachable
    // from a page with nothing more than an image tag.
    let state = test_state();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::GET)
        .uri("/api/v1/profiles/any-id/start?url=https://evil.example")
        .header(header::HOST, "127.0.0.1:45001")
        .body(Body::empty())
        .expect("build HTTP request");
    let res = send(&router, req).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn server_starts_on_tokio_and_shuts_down_gracefully() {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind ephemeral loopback listener");
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(serve_listener_with_shutdown(
        listener,
        test_state(),
        async move {
            let _ = shutdown_rx.await;
        },
    ));
    tokio::task::yield_now().await;
    let _ = shutdown_tx.send(());
    let served = handle.await.expect("server task should join cleanly");
    assert!(
        served.is_ok(),
        "server should shut down cleanly: {served:?}"
    );
}

#[tokio::test]
async fn version_endpoint() {
    let router = routes(test_state());
    let res = send(&router, get_req("/api/v1/version")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = read_body_json(res).await;
    assert_eq!(body["status"]["error_code"].as_str(), Some(""));
}

#[tokio::test]
async fn profile_crud() {
    let router = routes(test_state());

    let create_res = send(
        &router,
        json_post(
            "/api/v1/profiles",
            r#"{"name":"Test","container_url":"http://localhost:4444","tags":["tag1"]}"#,
        ),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::OK);
    let body = read_body_json(create_res).await;
    let id = body["data"]["id"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned();

    let list_res = send(&router, get_req("/api/v1/profiles")).await;
    let list_body = read_body_json(list_res).await;
    assert_eq!(
        list_body["data"]
            .as_array()
            .expect("JSON value should be an array")
            .len(),
        1
    );

    assert_eq!(
        send(&router, get_req(&format!("/api/v1/profiles/{id}")))
            .await
            .status(),
        StatusCode::OK
    );

    assert_eq!(
        send(
            &router,
            json_post(&format!("/api/v1/profiles/{id}"), r#"{"name":"Updated"}"#)
        )
        .await
        .status(),
        StatusCode::OK
    );

    assert_eq!(
        send(&router, delete_req(&format!("/api/v1/profiles/{id}")))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn tags_and_folders() {
    let router = routes(test_state());

    assert_eq!(
        send(
            &router,
            json_post("/api/v1/tags", r##"{"name":"Work","color":"#ff0000"}"##)
        )
        .await
        .status(),
        StatusCode::OK
    );

    assert_eq!(
        send(
            &router,
            json_post("/api/v1/folders", r#"{"name":"Clients"}"#)
        )
        .await
        .status(),
        StatusCode::OK
    );

    let list_res = send(&router, get_req("/api/v1/tags")).await;
    let body = read_body_json(list_res).await;
    assert!(
        !body["data"]
            .as_array()
            .expect("JSON value should be an array")
            .is_empty()
    );
}

const FAKE_PASSPHRASE: &str = "fake-passphrase-for-tests";
const FAKE_COOKIE: &str = "fake-cookie-value-123";

/// State backed by a real vault in `dir`.
async fn vault_state(dir: &std::path::Path) -> Arc<AppState> {
    let keychain = crate::passphrase::memory::MemorySecretStore::empty();
    let opened = crate::storage::open_storage(dir, Some(FAKE_PASSPHRASE), &keychain).await;
    assert!(
        matches!(opened.state, crate::storage::StorageState::Ready { .. }),
        "the vault did not open: {:?}",
        opened.state
    );
    Arc::new(AppState::from_opened(opened))
}

#[tokio::test]
async fn changes_made_through_the_api_survive_a_restart() {
    let dir = tempfile::tempdir().expect("create temp directory");
    let state = vault_state(dir.path()).await;
    let router = routes(Arc::clone(&state));

    let created = send(
        &router,
        json_post(
            "/api/v1/profiles",
            r#"{"name":"Persisted","container_url":"http://localhost:4444"}"#,
        ),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let body = read_body_json(created).await;
    let id = body["data"]["id"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned();

    let cookies = format!(
        r#"{{"profile_id":"{id}","cookies":[{{"name":"session","value":"{FAKE_COOKIE}","domain":".example.com","path":"/"}}]}}"#
    );
    let imported = send(&router, json_post("/api/v1/cookie_import", &cookies)).await;
    assert_eq!(imported.status(), StatusCode::OK);

    let renamed = send(
        &router,
        json_post(&format!("/api/v1/profiles/{id}"), r#"{"name":"Renamed"}"#),
    )
    .await;
    assert_eq!(renamed.status(), StatusCode::OK);
    let cloned = send(
        &router,
        json_post(&format!("/api/v1/profiles/{id}/clone"), "{}"),
    )
    .await;
    assert_eq!(cloned.status(), StatusCode::OK);
    let tag = send(&router, json_post("/api/v1/tags", r#"{"name":"Work"}"#)).await;
    assert_eq!(tag.status(), StatusCode::OK);
    let folder = send(
        &router,
        json_post("/api/v1/folders", r#"{"name":"Clients"}"#),
    )
    .await;
    assert_eq!(folder.status(), StatusCode::OK);
    let deleted = send(&router, delete_req("/api/v1/profiles/profile-a")).await;
    assert_eq!(deleted.status(), StatusCode::OK);

    drop(router);
    drop(state);
    let restarted = vault_state(dir.path()).await;

    let profiles = restarted.profiles.lock().await;
    let names: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"Renamed"), "{names:?}");
    assert!(names.contains(&"Renamed (clone)"), "{names:?}");
    assert!(names.contains(&"Container B (London)"), "{names:?}");
    assert!(
        !names.contains(&"Container A (NYC)"),
        "a deleted profile came back: {names:?}"
    );
    let renamed = profiles
        .iter()
        .find(|p| p.name == "Renamed")
        .expect("matching item should exist");
    assert_eq!(renamed.cookies.len(), 1);
    assert_eq!(renamed.cookies[0].value, FAKE_COOKIE);
    assert!(restarted.tags.lock().await.iter().any(|t| t.name == "Work"));
    assert!(
        restarted
            .folders
            .lock()
            .await
            .iter()
            .any(|f| f.name == "Clients")
    );
}

#[tokio::test]
async fn a_locked_vault_answers_503_instead_of_an_empty_list() {
    let message = "the profile vault could not be opened: test";
    let state = Arc::new(AppState::from_opened(crate::storage::Opened {
        state: crate::storage::StorageState::Unavailable {
            message: message.to_owned(),
        },
        data: crate::storage::LoadedData::default(),
    }));
    let router = routes(Arc::clone(&state));

    let requests = [
        get_req("/api/v1/profiles"),
        get_req("/api/v1/tags"),
        get_req("/api/v1/folders"),
        json_post(
            "/api/v1/profiles",
            r#"{"name":"Nope","container_url":"http://localhost:4444"}"#,
        ),
        json_post("/api/v1/tags", r#"{"name":"Nope"}"#),
    ];
    for request in requests {
        let response = send(&router, request).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = read_body_json(response).await;
        assert_eq!(body["status"]["error_code"], "STORAGE_UNAVAILABLE");
        assert_eq!(body["status"]["message"], message);
    }
    assert!(state.profiles.lock().await.is_empty());
    assert!(state.tags.lock().await.is_empty());
}

#[tokio::test]
async fn a_profile_the_vault_refuses_is_not_kept_in_memory() {
    let dir = tempfile::tempdir().expect("create temp directory");
    let state = vault_state(dir.path()).await;
    let before = state.profiles.lock().await.len();
    let router = routes(Arc::clone(&state));
    // The vault caps ids at 256 bytes, so this write fails.
    let payload = format!(
        r#"{{"id":"{}","name":"Too long","container_url":"http://localhost:4444"}}"#,
        "x".repeat(300)
    );

    let response = send(&router, json_post("/api/v1/profiles/import", &payload)).await;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = read_body_json(response).await;
    assert_eq!(body["status"]["error_code"], "STORAGE_FAILED");
    assert_eq!(
        state.profiles.lock().await.len(),
        before,
        "memory must not hold a profile the vault does not"
    );
}

#[tokio::test]
async fn importing_a_profile_is_routed_to_import_not_to_an_update() {
    let state = test_state();
    let router = routes(Arc::clone(&state));
    let payload =
        r#"{"id":"imported-1","name":"Imported","container_url":"http://localhost:4444"}"#;

    let response = send(&router, json_post("/api/v1/profiles/import", payload)).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        state
            .profiles
            .lock()
            .await
            .iter()
            .any(|p| p.id == "imported-1")
    );
}

#[tokio::test]
async fn importing_the_same_profile_twice_keeps_two_profiles_with_different_ids() {
    let state = test_state();
    let router = routes(Arc::clone(&state));
    let payload = r#"{"id":"same","name":"Imported","container_url":"http://localhost:4444"}"#;

    for _ in 0..2 {
        let response = send(&router, json_post("/api/v1/profiles/import", payload)).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    let profiles = state.profiles.lock().await;
    assert_eq!(profiles.len(), 2);
    assert_ne!(profiles[0].id, profiles[1].id);
}

#[tokio::test]
async fn a_pure_cdp_profile_is_created_without_a_webdriver_url() {
    let state = test_state();
    let router = routes(Arc::clone(&state));

    let response = send(
        &router,
        json_post(
            "/api/v1/profiles",
            r#"{"name":"Direct","engine":"PureCdp","headless":true}"#,
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = read_body_json(response).await;
    assert_eq!(body["data"]["engine"], "PureCdp");
    assert_eq!(body["data"]["container_url"], "");
}

#[tokio::test]
async fn a_webdriver_profile_without_a_url_is_a_bad_request() {
    let router = routes(test_state());

    let response = send(
        &router,
        json_post("/api/v1/profiles", r#"{"name":"Needs a server"}"#),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_engine_can_be_changed_but_not_to_something_unknown() {
    let state = test_state();
    let router = routes(Arc::clone(&state));
    let created = send(
        &router,
        json_post(
            "/api/v1/profiles",
            r#"{"name":"Switch","container_url":"http://localhost:4444"}"#,
        ),
    )
    .await;
    let body = read_body_json(created).await;
    let id = body["data"]["id"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned();
    let uri = format!("/api/v1/profiles/{id}");

    let switched = send(&router, json_post(&uri, r#"{"engine":"pure_cdp"}"#)).await;
    assert_eq!(switched.status(), StatusCode::OK);
    let body = read_body_json(switched).await;
    assert_eq!(body["data"]["engine"], "PureCdp");

    let unknown = send(&router, json_post(&uri, r#"{"engine":"Telnet"}"#)).await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.profiles.lock().await[0].engine, Engine::PureCdp);
}

#[tokio::test]
async fn a_webdriver_profile_cannot_have_its_url_removed() {
    let state = test_state();
    let router = routes(Arc::clone(&state));
    let created = send(
        &router,
        json_post(
            "/api/v1/profiles",
            r#"{"name":"Keep","container_url":"http://localhost:4444"}"#,
        ),
    )
    .await;
    let body = read_body_json(created).await;
    let id = body["data"]["id"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned();

    let response = send(
        &router,
        json_post(&format!("/api/v1/profiles/{id}"), r#"{"container_url":""}"#),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        state.profiles.lock().await[0].container_url,
        "http://localhost:4444"
    );
}

#[tokio::test]
async fn starting_an_unknown_profile_is_a_404() {
    let router = routes(test_state());

    let response = send(&router, get_req("/api/v1/profiles/nope/start")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stopping_a_profile_with_no_session_is_a_404() {
    let router = routes(test_state());

    let response = send(&router, get_req("/api/v1/profiles/nope/stop")).await;

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_launch_failure_reports_the_step_that_failed() {
    let failure = launch_failed(LaunchError::new(
        crate::session::Stage::Cookies,
        "no cookies today",
    ));

    assert_eq!(failure.inner.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(failure.inner.body.status.error_code, "COOKIE_FAILED");
    assert_eq!(failure.inner.body.status.message, "no cookies today");
}

#[tokio::test]
async fn the_webdriver_port_comes_from_the_url_or_defaults_to_4444() {
    assert_eq!(webdriver_port("http://localhost:4445"), 4445);
    assert_eq!(webdriver_port("http://localhost"), 4444);
    assert_eq!(webdriver_port(""), 4444);
}

/// A state holding one WebDriver profile, and that profile's id.
async fn state_with_a_profile() -> (Arc<AppState>, String) {
    let state = test_state();
    let new: NewProfile = serde_json::from_value(json!({
        "name": "Subject",
        "container_url": "http://localhost:4444",
    }))
    .expect("deserialize JSON value");
    let profile =
        Profile::from_new("subject".to_owned(), new).expect("construct profile from input");
    state
        .add_profile(profile)
        .await
        .expect("add profile to store");
    (state, "subject".to_owned())
}

#[tokio::test]
async fn randomizing_sets_a_reproducible_identity_that_the_profile_keeps() {
    let (state, id) = state_with_a_profile().await;
    let router = routes(state);

    let response = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}/randomize"),
            r#"{"os":"Macos","seed":7}"#,
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = read_body_json(response).await;
    assert_eq!(body["data"]["seed"], 7);
    assert_eq!(body["data"]["os"], "Macos");
    let user_agent = body["data"]["profile"]["fingerprint"]["user_agent"]
        .as_str()
        .expect("the profile has a user agent now");
    assert!(user_agent.contains("Macintosh"), "{user_agent}");

    let fetched = send(&router, get_req(&format!("/api/v1/profiles/{id}"))).await;
    let fetched = read_body_json(fetched).await;
    assert_eq!(
        fetched["data"]["fingerprint"],
        body["data"]["profile"]["fingerprint"]
    );
}

#[tokio::test]
async fn randomizing_with_no_body_picks_the_os_and_seed_itself() {
    let (state, id) = state_with_a_profile().await;
    let router = routes(state);

    let response = send(
        &router,
        post_req(&format!("/api/v1/profiles/{id}/randomize")),
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = read_body_json(response).await;
    assert!(
        body["data"]["seed"]
            .as_u64()
            .expect("JSON value should be u64")
            < 1 << 53
    );
    assert!(body["data"]["os"].is_string());
}

#[tokio::test]
async fn a_randomized_fingerprint_can_be_sent_back_whole() {
    // The window edits a profile by posting its fingerprint back, so the
    // generated identity has to survive that round trip unchanged.
    let (state, id) = state_with_a_profile().await;
    let router = routes(state);
    let randomized = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}/randomize"),
            r#"{"os":"Linux","seed":3}"#,
        ),
    )
    .await;
    let randomized = read_body_json(randomized).await;
    let fingerprint = randomized["data"]["profile"]["fingerprint"].clone();

    let saved = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}"),
            &json!({ "fingerprint": fingerprint }).to_string(),
        ),
    )
    .await;

    assert_eq!(saved.status(), StatusCode::OK);
    let saved = read_body_json(saved).await;
    assert_eq!(saved["data"]["fingerprint"], fingerprint);
}

#[tokio::test]
async fn a_bad_randomize_request_is_a_400_and_an_unknown_profile_a_404() {
    let (state, id) = state_with_a_profile().await;
    let router = routes(state);
    let uri = format!("/api/v1/profiles/{id}/randomize");

    for bad in [r#"{"os":"Plan9"}"#, r#"{"seed":-1}"#, "not json"] {
        let response = send(&router, json_post(&uri, bad)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    let missing = send(&router, json_post("/api/v1/profiles/ghost/randomize", "{}")).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn randomizing_needs_the_api_token_like_everything_else() {
    let state = test_state();
    let router = app(state);
    let req = HttpRequest::builder()
        .method(Method::POST)
        .uri("/api/v1/profiles/any/randomize")
        .header(header::HOST, "127.0.0.1:45001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .expect("build HTTP request");

    let res = send(&router, req).await;

    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_empty_profile_name_is_a_bad_request() {
    let router = routes(test_state());

    let response = send(
        &router,
        json_post(
            "/api/v1/profiles",
            r#"{"name":"  ","container_url":"http://localhost:4444"}"#,
        ),
    )
    .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn script_runner_stop_aborts_registered_task_and_reports_count() {
    let state = test_state();
    let router = routes(Arc::clone(&state));

    let empty_stop = send(&router, post_req("/api/v1/script_runner/stop")).await;
    assert_eq!(empty_stop.status(), StatusCode::OK);
    let empty_body = read_body_json(empty_stop).await;
    assert_eq!(empty_body["data"]["stopped"], false);
    assert_eq!(empty_body["data"]["cancelled_count"], 0);

    let (tx, mut rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(std::future::pending::<()>());
    state
        .register_script_task("run-42".into(), tx, task.abort_handle())
        .await;

    let stop_res = send(
        &router,
        json_post("/api/v1/script_runner/stop", r#"{"task_id":"run-42"}"#),
    )
    .await;
    assert_eq!(stop_res.status(), StatusCode::OK);
    let stop_body = read_body_json(stop_res).await;
    assert_eq!(stop_body["data"]["stopped"], true);
    assert_eq!(stop_body["data"]["cancelled_count"], 1);
    assert!(*rx.borrow_and_update());
    assert!(
        task.await
            .expect_err("task task should fail")
            .is_cancelled()
    );
}

#[tokio::test]
async fn browser_cores_register_list_reject_traversal_and_delete() {
    let dir = tempfile::tempdir().expect("create temp directory");
    let cores_dir = dir.path().join("browser_cores");
    let bin = dir.path().join("fake-chrome");
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write test file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&bin)
            .expect("read file metadata")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).expect("set file permissions");
    }

    let state = Arc::new(AppState::with_cores_dir(cores_dir.clone()));
    let router = routes(state);

    let load_res = send(
        &router,
        json_post(
            "/api/v1/load_browser_core",
            &json!({ "id": "local-chrome", "kind": "chrome", "path": bin }).to_string(),
        ),
    )
    .await;
    assert_eq!(load_res.status(), StatusCode::OK);
    let load_body = read_body_json(load_res).await;
    assert_eq!(load_body["data"]["core"]["id"], "local-chrome");
    assert_eq!(load_body["data"]["core"]["source"], "managed");

    let list_res = send(&router, get_req("/api/v1/browser_cores")).await;
    assert_eq!(list_res.status(), StatusCode::OK);
    let list_body = read_body_json(list_res).await;
    let cores = list_body["data"]["cores"]
        .as_array()
        .expect("JSON value should be an array");
    assert!(cores.iter().any(|c| c["id"] == "local-chrome"));

    let bad_delete = send(
        &router,
        HttpRequest::builder()
            .method(Method::DELETE)
            .uri("/api/v1/delete_browser_core")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"id":"../escape"}"#))
            .expect("build HTTP request"),
    )
    .await;
    assert_eq!(bad_delete.status(), StatusCode::BAD_REQUEST);

    let del_res = send(
        &router,
        delete_req("/api/v1/delete_browser_core?id=local-chrome"),
    )
    .await;
    assert_eq!(del_res.status(), StatusCode::OK);
    assert!(!cores_dir.join("local-chrome").exists());
}

#[tokio::test]
async fn bookmarks_import_and_export_round_trip() {
    let (state, profile_id) = state_with_a_profile().await;
    let router = routes(state);

    let import_res = send(
        &router,
        json_post(
            "/api/v1/bookmarks/import",
            &json!({
                "profile_id": profile_id,
                "bookmarks": [
                    { "title": "Home", "url": "https://example.com/" },
                    { "title": "Docs", "url": "https://example.com/docs", "folder": "Dev" }
                ]
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(import_res.status(), StatusCode::OK);
    let import_body = read_body_json(import_res).await;
    assert_eq!(import_body["data"]["imported"], 2);

    let export_res = send(
        &router,
        json_post(
            "/api/v1/bookmarks/export",
            &json!({ "profile_id": profile_id }).to_string(),
        ),
    )
    .await;
    assert_eq!(export_res.status(), StatusCode::OK);
    let export_body = read_body_json(export_res).await;
    assert_eq!(
        export_body["data"]["bookmarks"]
            .as_array()
            .expect("JSON value should be an array")
            .len(),
        2
    );
}

#[tokio::test]
async fn workspaces_returns_seeded_default_and_persists_new_workspaces() {
    let router = routes(test_state());

    let create_res = send(
        &router,
        json_post("/api/v1/workspaces", r#"{"name":"Staging"}"#),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::OK);

    let list_res = send(&router, get_req("/api/v1/workspaces")).await;
    assert_eq!(list_res.status(), StatusCode::OK);
    let body = read_body_json(list_res).await;
    let workspace_list = body["data"]["workspaces"]
        .as_array()
        .expect("JSON value should be an array");
    assert!(workspace_list.iter().any(|w| w["id"] == "default"));
    assert!(workspace_list.iter().any(|w| w["name"] == "Staging"));
}

#[tokio::test]
async fn auth_and_totp_endpoints_issue_real_tokens_and_verify_codes() {
    let router = routes(test_state());

    let signin_res = send(
        &router,
        json_post(
            "/api/v1/user/signin",
            r#"{"username":"alice","password":"hunter2-strong-password"}"#,
        ),
    )
    .await;
    assert_eq!(signin_res.status(), StatusCode::OK);
    let signin_body = read_body_json(signin_res).await;
    let token = signin_body["data"]["token"]
        .as_str()
        .expect("JSON value should be a string")
        .to_owned();
    assert_ne!(token, "dummy-token");
    assert!(token.contains('.'));

    let bad_pw = send(
        &router,
        json_post(
            "/api/v1/user/signin",
            r#"{"username":"alice","password":"wrong-password"}"#,
        ),
    )
    .await;
    assert_eq!(bad_pw.status(), StatusCode::UNAUTHORIZED);

    let refresh_res = send(
        &router,
        json_post(
            "/api/v1/user/refresh_token",
            &json!({ "token": token }).to_string(),
        ),
    )
    .await;
    assert_eq!(refresh_res.status(), StatusCode::OK);
    let refresh_body = read_body_json(refresh_res).await;
    let refreshed_token = refresh_body["data"]["token"]
        .as_str()
        .expect("JSON value should be a string");
    assert_ne!(refreshed_token, "dummy-token");

    let bad_refresh = send(
        &router,
        json_post("/api/v1/user/refresh_token", r#"{"token":"forged.token"}"#),
    )
    .await;
    assert_eq!(bad_refresh.status(), StatusCode::UNAUTHORIZED);

    let setup_res = send(&router, json_post("/api/v1/2fa/setup", "{}")).await;
    assert_eq!(setup_res.status(), StatusCode::OK);
    let setup_body = read_body_json(setup_res).await;
    let secret_b32 = setup_body["data"]["secret"]
        .as_str()
        .expect("JSON value should be a string");
    let otpauth_uri = setup_body["data"]["otpauth_uri"]
        .as_str()
        .expect("JSON value should be a string");
    assert_ne!(secret_b32, "DUMMYSECRET");
    assert!(otpauth_uri.starts_with("otpauth://totp/"));

    let wrong_enable = send(
        &router,
        json_post("/api/v1/2fa/enable", r#"{"code":"000000"}"#),
    )
    .await;
    assert_eq!(wrong_enable.status(), StatusCode::UNAUTHORIZED);

    let secret =
        crate::auth::decode_base32(secret_b32).expect("auth::decode_base32 should succeed");
    let code = crate::auth::generate_totp_at(
        &secret,
        crate::auth::current_unix_secs().expect("auth::current_unix_secs should succeed"),
        6,
    );
    let enable_res = send(
        &router,
        json_post("/api/v1/2fa/enable", &json!({ "code": code }).to_string()),
    )
    .await;
    assert_eq!(enable_res.status(), StatusCode::OK);
    let enable_body = read_body_json(enable_res).await;
    assert_eq!(enable_body["data"]["enabled"], true);

    let missing_totp_signin = send(
        &router,
        json_post(
            "/api/v1/user/signin",
            r#"{"username":"alice","password":"hunter2-strong-password"}"#,
        ),
    )
    .await;
    assert_eq!(missing_totp_signin.status(), StatusCode::UNAUTHORIZED);

    let valid_totp_signin = send(
        &router,
        json_post(
            "/api/v1/user/signin",
            &json!({
                "username": "alice",
                "password": "hunter2-strong-password",
                "totp_code": code,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(valid_totp_signin.status(), StatusCode::OK);
}

#[tokio::test]
async fn multi_login_endpoint_rejects_invalid_target_url_and_empty_accounts() {
    let router = routes(test_state());

    let bad_url = send(
        &router,
        json_post(
            "/api/v1/multi_login/run",
            r#"{"target_url":"ftp://example.com","accounts":[{"name":"Alice"}]}"#,
        ),
    )
    .await;
    assert_eq!(bad_url.status(), StatusCode::BAD_REQUEST);

    let no_accounts = send(
        &router,
        json_post(
            "/api/v1/multi_login/run",
            r#"{"target_url":"https://example.com/login","accounts":[]}"#,
        ),
    )
    .await;
    assert_eq!(no_accounts.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn profile_update_and_clone_accept_user_data_dir_referrer_rules_and_name() {
    let (state, id) = state_with_a_profile().await;
    let router = routes(state);

    let updated = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}"),
            &json!({
                "user_data_dir": "/tmp/sbrs-test-profile",
                "referrer_rules": [
                    { "url_match": "https://example.com/*", "replace_with": "https://example.com/", "policy": "no-referrer" }
                ]
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_body = read_body_json(updated).await;
    assert_eq!(
        updated_body["data"]["user_data_dir"],
        "/tmp/sbrs-test-profile"
    );
    assert_eq!(
        updated_body["data"]["referrer_rules"]
            .as_array()
            .expect("JSON value should be an array")
            .len(),
        1
    );

    let cloned = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}/clone"),
            r#"{"name":"Custom Copy"}"#,
        ),
    )
    .await;
    assert_eq!(cloned.status(), StatusCode::OK);
    let clone_body = read_body_json(cloned).await;
    assert_eq!(clone_body["data"]["name"], "Custom Copy");
}

#[tokio::test]
async fn profile_api_persists_validates_and_clears_browser_core_id_executable_path_and_browsers() {
    let (state, id) = state_with_a_profile().await;
    let router = routes(state);

    let updated = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}"),
            &json!({
                "browser": "vivaldi",
                "browser_core_id": "managed-vivaldi",
                "executable_path": "/opt/vivaldi/vivaldi",
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let body = read_body_json(updated).await;
    assert_eq!(body["data"]["browser"], "Vivaldi");
    assert_eq!(body["data"]["browser_core_id"], "managed-vivaldi");
    assert_eq!(body["data"]["executable_path"], "/opt/vivaldi/vivaldi");

    let bad_core = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}"),
            r#"{"browser_core_id":"../escape"}"#,
        ),
    )
    .await;
    assert_eq!(bad_core.status(), StatusCode::BAD_REQUEST);

    let bad_browser = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}"),
            r#"{"browser":"unknown-browser"}"#,
        ),
    )
    .await;
    assert_eq!(bad_browser.status(), StatusCode::BAD_REQUEST);

    let cleared = send(
        &router,
        json_post(
            &format!("/api/v1/profiles/{id}"),
            r#"{"browser_core_id":null,"executable_path":null}"#,
        ),
    )
    .await;
    assert_eq!(cleared.status(), StatusCode::OK);
    let cleared_body = read_body_json(cleared).await;
    assert!(cleared_body["data"].get("browser_core_id").is_none());
    assert!(cleared_body["data"].get("executable_path").is_none());
}
