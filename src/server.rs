//! Embedded web server: JSON API plus the static web UI.

use std::net::TcpListener as StdTcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex, Notify, RwLock};

use crate::config::Config;
use crate::paths::MedusaHome;
use crate::project::STATUSES;
use crate::service;
use crate::store::{ProjectInput, Store, StoreError};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");
const FAVICON: &str = include_str!("../web/favicon.svg");

pub struct AppState {
    home: MedusaHome,
    config: RwLock<Config>,
    /// Serializes all writes (files and configuration).
    write_lock: Mutex<()>,
    port: AtomicU16,
    restart: Notify,
    quit: AtomicBool,
}

type Shared = Arc<AppState>;

/// Runs the server until SIGINT/SIGTERM. Rebinds when the port changes.
pub async fn run(home: MedusaHome) -> Result<()> {
    let config = Config::load(&home)?;
    let state = Arc::new(AppState {
        home,
        port: AtomicU16::new(config.port),
        config: RwLock::new(config),
        write_lock: Mutex::new(()),
        restart: Notify::new(),
        quit: AtomicBool::new(false),
    });

    let signals = state.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        signals.quit.store(true, Ordering::SeqCst);
        signals.restart.notify_one();
    });

    while !state.quit.load(Ordering::SeqCst) {
        let port = state.config.read().await.port;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| format!("binding 127.0.0.1:{port}"))?;
        state.port.store(port, Ordering::SeqCst);
        eprintln!("Medusa {VERSION} listening on http://localhost:{port}");
        let waiter = state.clone();
        axum::serve(listener, router(state.clone()))
            .with_graceful_shutdown(async move { waiter.restart.notified().await })
            .await
            .context("serving HTTP")?;
    }
    eprintln!("Medusa stopped");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("installing SIGTERM handler");
    tokio::select! {
        _ = ctrl_c => {}
        _ = term.recv() => {}
    }
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { asset("text/html; charset=utf-8", INDEX_HTML) }),
        )
        .route(
            "/app.js",
            get(|| async { asset("text/javascript; charset=utf-8", APP_JS) }),
        )
        .route(
            "/app.css",
            get(|| async { asset("text/css; charset=utf-8", APP_CSS) }),
        )
        .route(
            "/favicon.svg",
            get(|| async { asset("image/svg+xml", FAVICON) }),
        )
        .route("/api/status", get(status))
        .route("/api/projects", get(list_projects).post(create_project))
        .route("/api/project", get(get_project).put(update_project))
        .route("/api/project/archive", post(archive_project))
        .route("/api/project/unarchive", post(unarchive_project))
        .route("/api/groups", post(create_group))
        .route("/api/groups/rename", post(rename_group))
        .route("/api/groups/delete", post(delete_group))
        .route("/api/settings", get(get_settings).put(put_settings))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

fn asset(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

/// Protects the unauthenticated local API against DNS rebinding and CSRF:
/// the Host header must be a loopback name, and state-changing requests must
/// be same-origin JSON requests.
async fn guard(State(state): State<Shared>, req: Request, next: Next) -> Response {
    let port = state.port.load(Ordering::SeqCst);
    let allowed_hosts = [
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}"),
        format!("[::1]:{port}"),
    ];
    let headers = req.headers();
    let host_ok =
        header_str(headers, header::HOST).is_some_and(|h| allowed_hosts.iter().any(|a| a == h));
    if !host_ok {
        return error(StatusCode::FORBIDDEN, "invalid Host header");
    }
    if req.method() != Method::GET && req.method() != Method::HEAD {
        let origin_ok = match header_str(headers, header::ORIGIN) {
            None => true,
            Some(origin) => allowed_hosts
                .iter()
                .any(|h| origin == format!("http://{h}")),
        };
        let json_ok = header_str(headers, header::CONTENT_TYPE)
            .is_some_and(|ct| ct.starts_with("application/json"));
        if !origin_ok || !json_ok {
            return error(
                StatusCode::FORBIDDEN,
                "cross-origin or non-JSON request rejected",
            );
        }
    }
    let mut response = next.run(req).await;
    let h = response.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'",
        ),
    );
    response
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

/// Wraps `anyhow::Error` so handlers can use `?`.
struct ApiError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        Self(e.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0.downcast_ref::<StoreError>() {
            Some(StoreError::NotFound(_)) => StatusCode::NOT_FOUND,
            Some(StoreError::Invalid(_)) => StatusCode::BAD_REQUEST,
            Some(StoreError::Conflict(_)) => StatusCode::CONFLICT,
            None => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            eprintln!("error: {:#}", self.0);
        }
        error(status, format!("{:#}", self.0))
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

async fn store(state: &AppState) -> Result<Store, ApiError> {
    Store::from_config(&*state.config.read().await).ok_or_else(|| {
        ApiError(StoreError::Conflict("the root folder is not configured yet".into()).into())
    })
}

#[derive(Serialize)]
struct Status {
    version: &'static str,
    configured: bool,
    root: String,
    port: u16,
    autostart_supported: bool,
    roles: Vec<String>,
    date_labels: Vec<String>,
    statuses: &'static [&'static str],
}

async fn status(State(state): State<Shared>) -> Json<Status> {
    let config = state.config.read().await;
    Json(Status {
        version: VERSION,
        configured: config.root_path().is_some(),
        root: config
            .root_path()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        port: state.port.load(Ordering::SeqCst),
        autostart_supported: service::manager() != service::Manager::None,
        roles: config.roles.available.clone(),
        date_labels: config.dates.labels.clone(),
        statuses: STATUSES,
    })
}

async fn list_projects(State(state): State<Shared>) -> ApiResult<crate::store::Scan> {
    let store = store(&state).await?;
    Ok(Json(
        tokio::task::spawn_blocking(move || store.scan()).await??,
    ))
}

#[derive(Deserialize)]
struct IdQuery {
    id: String,
}

async fn get_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
) -> ApiResult<crate::store::Project> {
    Ok(Json(store(&state).await?.load(&q.id)?))
}

async fn create_project(
    State(state): State<Shared>,
    Json(input): Json<ProjectInput>,
) -> ApiResult<crate::store::Project> {
    let _guard = state.write_lock.lock().await;
    Ok(Json(store(&state).await?.create(input)?))
}

async fn update_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
    Json(input): Json<ProjectInput>,
) -> ApiResult<crate::store::Project> {
    let _guard = state.write_lock.lock().await;
    Ok(Json(store(&state).await?.update(&q.id, input)?))
}

async fn archive_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
) -> ApiResult<crate::store::Project> {
    let _guard = state.write_lock.lock().await;
    Ok(Json(store(&state).await?.archive(&q.id)?))
}

async fn unarchive_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
) -> ApiResult<crate::store::Project> {
    let _guard = state.write_lock.lock().await;
    Ok(Json(store(&state).await?.unarchive(&q.id)?))
}

#[derive(Deserialize)]
struct GroupInput {
    path: String,
}

async fn create_group(
    State(state): State<Shared>,
    Json(input): Json<GroupInput>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    store(&state).await?.create_group(&input.path)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct RenameGroupInput {
    from: String,
    to: String,
}

async fn rename_group(
    State(state): State<Shared>,
    Json(input): Json<RenameGroupInput>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    store(&state).await?.rename_group(&input.from, &input.to)?;
    Ok(Json(json!({ "ok": true })))
}

async fn delete_group(
    State(state): State<Shared>,
    Json(input): Json<GroupInput>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    store(&state).await?.delete_group(&input.path)?;
    Ok(Json(json!({ "ok": true })))
}

async fn get_settings(State(state): State<Shared>) -> Json<Config> {
    Json(state.config.read().await.clone())
}

#[derive(Serialize)]
struct SettingsResult {
    config: Config,
    /// Set when the server moves to a new port; the UI should navigate there.
    new_port: Option<u16>,
}

async fn put_settings(
    State(state): State<Shared>,
    Json(mut new): Json<Config>,
) -> ApiResult<SettingsResult> {
    let _guard = state.write_lock.lock().await;
    new.storage.root = new.storage.root.trim().to_string();
    new.storage.archive_folder = new.storage.archive_folder.trim().to_string();
    new.storage.ignore = clean_list(new.storage.ignore);
    new.roles.available = clean_list(new.roles.available);
    new.dates.labels = clean_list(new.dates.labels);
    new.validate()
        .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;

    let old = state.config.read().await.clone();
    let port_changed = new.port != old.port;
    if port_changed {
        // Fail early instead of losing the server on rebind.
        StdTcpListener::bind(("127.0.0.1", new.port))
            .map_err(|e| StoreError::Invalid(format!("port {} is not available: {e}", new.port)))?;
    }
    if new.autostart != old.autostart {
        let home = state.home.clone();
        let enabled = new.autostart;
        tokio::task::spawn_blocking(move || service::set_autostart(&home, enabled))
            .await?
            .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;
    }
    new.save(&state.home)?;
    *state.config.write().await = new.clone();

    if port_changed {
        let restart = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            restart.restart.notify_one();
        });
    }
    Ok(Json(SettingsResult {
        config: new,
        new_port: port_changed.then_some(state.config.read().await.port),
    }))
}

fn clean_list(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|o| o == item) {
            out.push(item.to_string());
        }
    }
    out
}

/// Fails if another server is already serving on the configured port.
pub fn ensure_port_free(port: u16) -> Result<()> {
    if StdTcpListener::bind(("127.0.0.1", port)).is_err() {
        bail!("port {port} is already in use");
    }
    Ok(())
}
