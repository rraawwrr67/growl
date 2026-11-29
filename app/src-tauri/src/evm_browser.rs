//! One-shot loopback transport for browser extensions unavailable in Tauri's
//! system WebView. The browser receives a SIWE challenge and returns only its
//! signature. AuthOutcome (including the session token) goes straight to the
//! Tauri command waiting in the application process.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use growl_auth::AuthOutcome;
use rand::{rngs::OsRng, RngCore};
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tokio::sync::oneshot;

use super::AppState;

const BRIDGE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_BODY_BYTES: usize = 16 * 1024;
const PAGE: &str = include_str!("evm_browser.html");

type BridgeResult = Result<AuthOutcome, String>;

#[derive(Clone)]
struct BridgeState {
    app: AppHandle,
    link_token: Option<String>,
    secret: String,
    host: String,
    origin: String,
    page_url: String,
    result: Arc<Mutex<Option<oneshot::Sender<BridgeResult>>>>,
    shutdown: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl BridgeState {
    fn authorize(&self, secret: &str, headers: &HeaderMap) -> Result<(), Response> {
        if request_allowed(headers, secret, &self.secret, &self.host, &self.origin) {
            Ok(())
        } else {
            Err(json_error(StatusCode::FORBIDDEN, "invalid local bridge origin"))
        }
    }

    fn finish(&self, result: BridgeResult) {
        if let Some(sender) = self.result.lock().ok().and_then(|mut value| value.take()) {
            let _ = sender.send(result);
        }
        if let Some(sender) = self.shutdown.lock().ok().and_then(|mut value| value.take()) {
            let _ = sender.send(());
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChallengeRequest {
    address: String,
    chain_id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifyRequest {
    challenge_id: String,
    message: String,
    signature: String,
}

#[derive(Deserialize)]
struct CancelRequest {
    message: String,
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    let mut response = (status, Json(serde_json::json!({ "error": message.into() }))).into_response();
    secure_headers(response.headers_mut(), false);
    response
}

fn secure_headers(headers: &mut axum::http::HeaderMap, html: bool) {
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    if html {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            header::HeaderValue::from_static(
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            ),
        );
    }
}

fn request_allowed(
    headers: &HeaderMap,
    supplied_secret: &str,
    expected_secret: &str,
    expected_host: &str,
    expected_origin: &str,
) -> bool {
    if supplied_secret != expected_secret
        || headers.get(header::HOST).and_then(|value| value.to_str().ok()) != Some(expected_host)
    {
        return false;
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|value| value.to_str().ok()) {
        if origin != expected_origin {
            return false;
        }
    }
    !matches!(
        headers.get("sec-fetch-site").and_then(|value| value.to_str().ok()),
        Some("cross-site" | "same-site")
    )
}

async fn index(
    State(state): State<BridgeState>,
    Path(secret): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = state.authorize(&secret, &headers) {
        return response;
    }
    let mut response = Html(PAGE.replace("__BRIDGE_SECRET__", &state.secret)).into_response();
    secure_headers(response.headers_mut(), true);
    response
}

async fn challenge(
    State(state): State<BridgeState>,
    Path(secret): Path<String>,
    headers: HeaderMap,
    Json(request): Json<ChallengeRequest>,
) -> Response {
    if let Err(response) = state.authorize(&secret, &headers) {
        return response;
    }
    let result = {
        let app_state = state.app.state::<AppState>();
        let auth = match app_state.auth.lock() {
            Ok(auth) => auth,
            Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        };
        auth.create_evm_challenge_with_origin(
            &request.address,
            request.chain_id,
            &state.host,
            &state.page_url,
        )
    };
    match result {
        Ok(challenge) => {
            let mut response = Json(challenge).into_response();
            secure_headers(response.headers_mut(), false);
            response
        }
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

async fn verify(
    State(state): State<BridgeState>,
    Path(secret): Path<String>,
    headers: HeaderMap,
    Json(request): Json<VerifyRequest>,
) -> Response {
    if let Err(response) = state.authorize(&secret, &headers) {
        return response;
    }
    match super::authenticate_evm(
        &state.app,
        request.challenge_id,
        request.message,
        request.signature,
        state.link_token.clone(),
    )
    .await
    {
        Ok(outcome) => {
            // Never serialize AuthOutcome into the browser response.
            let mut response = Json(serde_json::json!({ "ok": true })).into_response();
            secure_headers(response.headers_mut(), false);
            state.finish(Ok(outcome));
            response
        }
        Err(error) => {
            state.finish(Err(error.clone()));
            json_error(StatusCode::BAD_REQUEST, error)
        }
    }
}

async fn cancel(
    State(state): State<BridgeState>,
    Path(secret): Path<String>,
    headers: HeaderMap,
    Json(request): Json<CancelRequest>,
) -> Response {
    if let Err(response) = state.authorize(&secret, &headers) {
        return response;
    }
    let message: String = request.message.chars().take(1_000).collect();
    state.finish(Err(if message.trim().is_empty() {
        "Подключение отменено.".to_owned()
    } else {
        message
    }));
    let mut response = Json(serde_json::json!({ "ok": true })).into_response();
    secure_headers(response.headers_mut(), false);
    response
}

fn random_secret() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub async fn connect(app: AppHandle, link_token: Option<String>) -> BridgeResult {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|error| format!("could not bind the local EVM bridge: {error}"))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("could not inspect the local EVM bridge: {error}"))?;
    let host = format!("127.0.0.1:{}", address.port());
    let origin = format!("http://{host}");
    let secret = random_secret();
    let page_url = format!("{origin}/{secret}");
    let (result_sender, result_receiver) = oneshot::channel();
    let (shutdown_sender, shutdown_receiver) = oneshot::channel();
    let state = BridgeState {
        app,
        link_token,
        secret,
        host,
        origin,
        page_url: page_url.clone(),
        result: Arc::new(Mutex::new(Some(result_sender))),
        shutdown: Arc::new(Mutex::new(Some(shutdown_sender))),
    };
    let router = Router::new()
        .route("/{secret}", get(index))
        .route("/{secret}/challenge", post(challenge))
        .route("/{secret}/verify", post(verify))
        .route("/{secret}/cancel", post(cancel))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state);
    let server = tauri::async_runtime::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = shutdown_receiver.await;
            })
            .await;
    });

    if let Err(error) = tauri_plugin_opener::open_url(&page_url, None::<&str>) {
        server.abort();
        return Err(format!("could not open the system browser: {error}"));
    }

    match tokio::time::timeout(BRIDGE_TIMEOUT, result_receiver).await {
        Ok(Ok(result)) => {
            // Graceful shutdown lets the final browser response finish without
            // exposing the AuthOutcome or leaving a persistent local server.
            let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
            result
        }
        Ok(Err(_)) => {
            server.abort();
            Err("Локальное подключение EVM неожиданно завершилось.".to_owned())
        }
        Err(_) => {
            server.abort();
            Err("Время локального подключения EVM истекло.".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn bridge_requires_secret_loopback_host_and_same_origin() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:32123"));
        headers.insert(header::ORIGIN, HeaderValue::from_static("http://127.0.0.1:32123"));
        assert!(request_allowed(
            &headers,
            "secret",
            "secret",
            "127.0.0.1:32123",
            "http://127.0.0.1:32123"
        ));
        assert!(!request_allowed(
            &headers,
            "wrong",
            "secret",
            "127.0.0.1:32123",
            "http://127.0.0.1:32123"
        ));
        headers.insert(header::HOST, HeaderValue::from_static("attacker.example"));
        assert!(!request_allowed(
            &headers,
            "secret",
            "secret",
            "127.0.0.1:32123",
            "http://127.0.0.1:32123"
        ));
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:32123"));
        headers.insert(header::ORIGIN, HeaderValue::from_static("https://attacker.example"));
        assert!(!request_allowed(
            &headers,
            "secret",
            "secret",
            "127.0.0.1:32123",
            "http://127.0.0.1:32123"
        ));
    }

    #[test]
    fn bridge_secret_is_256_bits() {
        let first = random_secret();
        let second = random_secret();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }
}
