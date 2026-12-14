use crate::{
    engine::BurnMode,
    history,
    process::{self, FileLock},
    session::{MAX_SECONDS, Manager},
};
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, RwLock},
    time::Duration,
};
use subtle::ConstantTimeEq;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
#[derive(Clone)]
pub struct AppState {
    pub manager: Manager,
    pub token: String,
    pub port: u16,
    pub health: Arc<RwLock<(bool, String)>>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    since: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    seconds: u64,
    mode: Option<BurnMode>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    id: String,
}
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}
type ApiResult = std::result::Result<Json<Value>, ApiError>;

async fn security(State(state): State<AppState>, request: Request<Body>, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let allowed = host == format!("127.0.0.1:{}", state.port)
        || host == format!("localhost:{}", state.port)
        || (state.port == 80 && matches!(host, "127.0.0.1" | "localhost"));
    if !allowed {
        return ApiError(StatusCode::FORBIDDEN, "Invalid Host header".into()).into_response();
    }
    if request.method() != axum::http::Method::GET && request.method() != axum::http::Method::HEAD {
        let token = request
            .headers()
            .get("X-Session-Token")
            .map_or(&b""[..], HeaderValue::as_bytes);
        let good =
            token.len() == state.token.len() && bool::from(token.ct_eq(state.token.as_bytes()));
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if !good || origin.is_some_and(|o| o != format!("http://{host}")) {
            return ApiError(
                StatusCode::FORBIDDEN,
                "Request rejected; refresh the dashboard".into(),
            )
            .into_response();
        }
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
fn validate_range(range: &Range) -> std::result::Result<(), ApiError> {
    if let Some(since) = &range.since {
        history::parse_since(since)
            .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    }
    Ok(())
}
async fn snapshot(state: AppState, range: Range) -> ApiResult {
    validate_range(&range)?;
    let health = state
        .health
        .read()
        .map_err(|_| anyhow::anyhow!("Health lock poisoned"))?
        .clone();
    let token = state.token.clone();
    let demo = state.manager.defaults.simulate;
    let mut value = tokio::task::spawn_blocking(move || -> Result<Value> {
        state.manager.recover()?;
        Ok(serde_json::to_value(
            state.manager.store.snapshot(range.since.as_deref())?,
        )?)
    })
    .await
    .context("Status task failed")??;
    value["available"] = json!(health.0);
    value["detail"] = json!(health.1);
    value["token"] = json!(token);
    value["demo"] = json!(demo);
    Ok(Json(value))
}
async fn status(State(state): State<AppState>, Query(range): Query<Range>) -> ApiResult {
    snapshot(state, range).await
}
async fn start(
    State(state): State<AppState>,
    Query(range): Query<Range>,
    Json(request): Json<Start>,
) -> ApiResult {
    validate_range(&range)?;
    if !(1..=MAX_SECONDS).contains(&request.seconds) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Duration must be 1 second to 720 hours".into(),
        ));
    }
    let health = state
        .health
        .read()
        .map_err(|_| anyhow::anyhow!("Health lock poisoned"))?
        .clone();
    if !health.0 {
        return Err(ApiError(StatusCode::CONFLICT, health.1));
    }
    let manager = state.manager.clone();
    tokio::task::spawn_blocking(move || manager.start(request.seconds, request.mode))
        .await
        .context("Start task failed")?
        .map_err(|e| ApiError(StatusCode::CONFLICT, format!("{e:#}")))?;
    snapshot(state, range).await
}
async fn stop(
    State(state): State<AppState>,
    Query(range): Query<Range>,
    Json(request): Json<Stop>,
) -> ApiResult {
    validate_range(&range)?;
    let manager = state.manager.clone();
    let stopped = tokio::task::spawn_blocking(move || manager.stop(&request.id))
        .await
        .context("Stop task failed")??;
    if !stopped {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Session already ended or its ID changed".into(),
        ));
    }
    snapshot(state, range).await
}
fn file_response(contents: Vec<u8>, mime: &'static str, name: &'static str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static(name));
    (headers, contents).into_response()
}
async fn total(
    State(state): State<AppState>,
    Query(range): Query<Range>,
) -> std::result::Result<Response, ApiError> {
    validate_range(&range)?;
    let text = tokio::task::spawn_blocking(move || {
        state.manager.recover()?;
        state.manager.store.total_text(range.since.as_deref())
    })
    .await
    .context("Export task failed")??;
    Ok(file_response(
        text.into_bytes(),
        "text/plain; charset=utf-8",
        "attachment; filename=total.txt",
    ))
}
async fn csv(State(state): State<AppState>) -> std::result::Result<Response, ApiError> {
    let content = tokio::task::spawn_blocking(move || {
        state.manager.recover()?;
        state.manager.store.csv()
    })
    .await
    .context("Export task failed")??;
    Ok(file_response(
        content,
        "text/csv; charset=utf-8",
        "attachment; filename=history.csv",
    ))
}
async fn history_json(State(state): State<AppState>) -> ApiResult {
    let rows = tokio::task::spawn_blocking(move || state.manager.store.list(500, 0))
        .await
        .context("History task failed")??;
    Ok(Json(json!({"sessions":rows})))
}
fn assets(body: &'static str, mime: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime)], body).into_response()
}
pub fn router(state: AppState) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async {
                assets(
                    include_str!("../web/index.html"),
                    "text/html; charset=utf-8",
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                assets(
                    include_str!("../web/app.js"),
                    "application/javascript; charset=utf-8",
                )
            }),
        )
        .route(
            "/style.css",
            get(|| async { assets(include_str!("../web/style.css"), "text/css; charset=utf-8") }),
        )
        .route("/favicon.ico", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/status", get(status))
        .route("/api/start", post(start))
        .route("/api/stop", post(stop))
        .route("/api/history", get(history_json))
        .route("/total.txt", get(total))
        .route("/history.csv", get(csv))
        .fallback(|| async { (StatusCode::NOT_FOUND, Json(json!({"error":"Not found"}))) })
        .layer(DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn_with_state(state.clone(), security))
        .with_state(state)
}
pub async fn serve(manager: Manager, port: u16, open: bool) -> Result<()> {
    let Some(_server) = FileLock::try_exclusive(&manager.data_dir.join("server.lock"))? else {
        anyhow::bail!("A dashboard service is already running for this data directory");
    };
    manager.recover()?;
    manager.store.refresh_exports();
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port)))
        .await
        .context("Could not bind localhost; choose another --port")?;
    let port = listener.local_addr()?.port();
    let health = Arc::new(RwLock::new(if manager.defaults.simulate {
        (true, "Simulation; no GPU work".into())
    } else {
        (false, "Checking CUDA driver availability…".into())
    }));
    if !manager.defaults.simulate {
        let probe_health = health.clone();
        std::thread::spawn(move || {
            let result = crate::session::probe_devices(Duration::from_secs(20));
            if let Ok(mut health) = probe_health.write() {
                *health = match result {
                    Ok(devices) if !devices.is_empty() => (true, String::new()),
                    Ok(_) => (false, "No NVIDIA CUDA devices detected".into()),
                    Err(e) => (false, format!("{e:#}")),
                };
            }
        });
    }
    let state = AppState {
        manager: manager.clone(),
        token: format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ),
        port,
        health,
    };
    let url = format!("http://127.0.0.1:{port}/");
    println!(
        "Sessions: {url}\nRecords: {}\nCtrl+C closes this service; active sessions continue under their supervisor.",
        manager.data_dir.display()
    );
    if open {
        if let Err(e) = process::browser(&url) {
            eprintln!("Browser: {e:#}. Open {url} manually.");
        }
    }
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
