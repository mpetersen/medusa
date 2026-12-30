//! Embedded web server: JSON API plus the static web UI.

use std::collections::{BTreeMap, HashMap};
use std::net::TcpListener as StdTcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex, Notify, RwLock};

use crate::atlassian;
use crate::config::Config;
use crate::jira;
use crate::paths::{MedusaHome, write_secret};
use crate::people;
use crate::project::STATUSES;
use crate::service;
use crate::slack;
use crate::store::{ImportResult, LinkMeta, Project, ProjectInput, Store, StoreError, today};
use crate::update;
use crate::wiki;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");

/// Identifies the web UI built into this binary (a hash of its files), sent
/// with every answer: a page from an earlier build (e.g. still open while
/// Medusa was updated) notices and asks to be reloaded.
fn build_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in [INDEX_HTML, APP_JS, APP_CSS].concat().bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    })
}
const FAVICON: &str = include_str!("../web/favicon.svg");

pub struct AppState {
    home: MedusaHome,
    config: RwLock<Config>,
    /// Serializes all writes (files and configuration).
    write_lock: Mutex<()>,
    port: AtomicU16,
    restart: Notify,
    quit: AtomicBool,
    /// Cached JIRA issue data (persisted to `~/.medusa/index/jira.json`).
    jira_cache: RwLock<jira::Cache>,
    /// Cached wiki page data (persisted to `~/.medusa/index/wiki.json`).
    wiki_cache: RwLock<wiki::Cache>,
    /// Slack thread data and handled messages (`~/.medusa/slack.json`).
    slack_state: RwLock<slack::State>,
    /// JIRA status todos already added (`~/.medusa/jira_todos.json`).
    jira_todos: RwLock<jira::TodoState>,
    /// Result of the last check for a newer version.
    update: RwLock<update::Info>,
    /// AI summaries being written (and recently written).
    summary_jobs: SummaryJobs,
}

type Shared = Arc<AppState>;

/// Runs the server until SIGINT/SIGTERM. Rebinds when the port changes.
pub async fn run(home: MedusaHome) -> Result<()> {
    let config = Config::load(&home)?;
    let jira_cache = jira::Cache::load(&home.jira_cache_file());
    let wiki_cache = wiki::Cache::load(&home.wiki_cache_file());
    let slack_state = slack::State::load(&home.slack_state_file());
    let jira_todos = jira::TodoState::load(&home.jira_todos_file());
    let state = Arc::new(AppState {
        slack_state: RwLock::new(slack_state),
        jira_todos: RwLock::new(jira_todos),
        update: RwLock::new(update::Info::default()),
        summary_jobs: Default::default(),
        jira_cache: RwLock::new(jira_cache),
        wiki_cache: RwLock::new(wiki_cache),
        home,
        port: AtomicU16::new(config.port),
        config: RwLock::new(config),
        write_lock: Mutex::new(()),
        restart: Notify::new(),
        quit: AtomicBool::new(false),
    });

    tokio::spawn(link_refresh_loop(state.clone()));
    tokio::spawn(update_check_loop(state.clone()));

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
        crate::log::info(
            "server",
            &format!("Medusa {VERSION} listening on http://localhost:{port}"),
        );
        let waiter = state.clone();
        axum::serve(listener, router(state.clone()))
            .with_graceful_shutdown(async move { waiter.restart.notified().await })
            .await
            .context("serving HTTP")?;
    }
    crate::log::info("server", "Medusa stopped");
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
        .route("/api/project/move", post(move_project))
        .route("/api/project/todo", post(update_todo))
        .route(
            "/api/project/summary",
            get(get_summary).post(create_summary),
        )
        .route("/api/project/summary/jobs", get(summary_jobs))
        .route("/api/ai/test", post(test_ai))
        .route("/api/secrets/ai_api_key", axum::routing::put(put_ai_key))
        .route("/api/project/delete", post(delete_project))
        .route(
            "/api/project/meetings",
            post(import_meetings).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route(
            "/api/project/meetings/attach",
            post(attach_files).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route("/api/project/meetings/attachment", get(meeting_attachment))
        .route("/api/groups", post(create_group))
        .route("/api/groups/rename", post(rename_group))
        .route("/api/groups/delete", post(delete_group))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/wiki/test", post(test_wiki))
        .route("/api/slack/workspaces", get(slack_workspaces))
        .route("/api/slack/tokens", post(add_slack_token))
        .route("/api/slack/tokens/remove", post(remove_slack_token))
        .route("/api/links/refresh", post(refresh_link))
        .route(
            "/api/secrets/wiki_token",
            axum::routing::put(put_wiki_token),
        )
        .route(
            "/api/secrets/jira_token",
            axum::routing::put(put_jira_token),
        )
        .route("/api/jira/test", post(test_jira))
        .route("/api/people", get(list_people))
        .route("/api/update/check", post(check_update))
        .route("/api/update", post(start_update))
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
    if let Ok(build) = HeaderValue::from_str(build_id()) {
        h.insert("x-medusa-build", build);
    }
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
            crate::log::error("api", &format!("{:#}", self.0));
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
    /// Show "Open in Obsidian" on project pages.
    open_in_obsidian: bool,
    /// Your email addresses (marked in meeting participants).
    my_emails: Vec<String>,
    /// Where errors (e.g. of Slack) are logged.
    log_file: String,
    /// Done todos are hidden this many days after they were done (0: never).
    hide_done_after_days: u32,
    /// Slack todos from @-mentions are hidden when older (0: never).
    hide_mentions_after_days: u32,
    statuses: &'static [&'static str],
    jira: JiraStatus,
    wiki: WikiStatus,
    slack: SlackStatus,
    ai: AiStatus,
    update: update::Info,
}

#[derive(Serialize)]
struct AiStatus {
    ready: bool,
    /// e.g. `Ollama · llama3.2`.
    label: String,
    problem: Option<String>,
    /// An API key is stored in `~/.medusa/secrets/ai_api_key`.
    key_stored: bool,
}

#[derive(Serialize)]
struct SlackStatus {
    /// Tokens stored in `~/.medusa/secrets/slack_tokens`.
    tokens_stored: usize,
    ready: bool,
    problem: Option<String>,
}

#[derive(Serialize)]
struct WikiStatus {
    base_url: String,
    /// A token is stored in `~/.medusa/secrets/wiki_token`.
    token_stored: bool,
    /// `own`, `jira` (same host as JIRA, no own token) or empty.
    credentials: &'static str,
    ready: bool,
    problem: Option<String>,
}

#[derive(Serialize)]
struct JiraStatus {
    base_url: String,
    /// A token is available from the configured source.
    token_set: bool,
    /// A token is stored in `~/.medusa/secrets/jira_token`.
    token_stored: bool,
    /// Base URL and token are configured.
    ready: bool,
    /// What is missing, if not ready (and JIRA is set up at all).
    problem: Option<String>,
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
        open_in_obsidian: config.storage.open_in_obsidian,
        my_emails: config.my_emails(),
        hide_done_after_days: config.todos.hide_done_after_days,
        hide_mentions_after_days: config.slack.hide_mentions_after_days,
        log_file: crate::log::path()
            .unwrap_or_else(|| state.home.log_file())
            .display()
            .to_string(),
        statuses: STATUSES,
        jira: {
            let problem = jira::setup_problem(&state.home, &config.jira);
            let untouched =
                config.jira.base_url.trim().is_empty() && config.jira.token_env.trim().is_empty();
            JiraStatus {
                base_url: config.jira.base_url.trim().to_string(),
                token_set: jira::token(&state.home, &config.jira).is_some(),
                token_stored: state.home.secret_file("jira_token").is_file(),
                ready: problem.is_none(),
                problem: problem.filter(|_| !untouched),
            }
        },
        wiki: {
            let problem = wiki::setup_problem(&state.home, &config.wiki, &config.jira);
            let untouched =
                config.wiki.base_url.trim().is_empty() && config.wiki.token_env.trim().is_empty();
            WikiStatus {
                base_url: config.wiki.base_url.trim().to_string(),
                token_stored: state.home.secret_file("wiki_token").is_file(),
                credentials: wiki::credential_source(&state.home, &config.wiki, &config.jira),
                ready: problem.is_none(),
                problem: problem.filter(|_| !untouched),
            }
        },
        update: state.update.read().await.clone(),
        ai: {
            let problem = crate::ai::setup_problem(&state.home, &config.ai);
            AiStatus {
                ready: problem.is_none(),
                label: crate::ai::label(&config.ai),
                problem: problem.filter(|_| !config.ai.backend.is_empty()),
                key_stored: state.home.secret_file("ai_api_key").is_file(),
            }
        },
        slack: {
            let problem = slack::setup_problem(&state.home, &config.slack);
            let stored = slack::stored_tokens(&state.home).len();
            let untouched = config.slack.token_env.trim().is_empty() && stored == 0;
            SlackStatus {
                tokens_stored: stored,
                ready: problem.is_none(),
                problem: problem.filter(|_| !untouched),
            }
        },
    })
}

async fn list_projects(State(state): State<Shared>) -> ApiResult<crate::store::Scan> {
    let store = store(&state).await?;
    let mut scan = tokio::task::spawn_blocking(move || store.scan()).await??;
    let slack_state = state.slack_state.read().await;
    for project in &mut scan.projects {
        mark_slack_todo_sources(&mut project.links, &slack_state);
    }
    Ok(Json(scan))
}

/// Sets `via` (mention or reaction) for Slack todos written before the
/// attribute existed, from the Slack state (which knows the reaction todos).
fn mark_slack_todo_sources(links: &mut [crate::store::LinkDto], slack_state: &slack::State) {
    for link in links.iter_mut().filter(|l| l.kind == "slack") {
        let reacted = slack_state.by_reaction.get(&link.url);
        for todo in link
            .todos
            .iter_mut()
            .filter(|t| !t.slack.is_empty() && t.via.is_empty())
        {
            todo.via = if reacted.is_some_and(|r| r.contains(&todo.slack)) {
                "reaction".into()
            } else {
                "mention".into()
            };
        }
    }
}

#[derive(Deserialize)]
struct IdQuery {
    id: String,
}

/// Adds cached JIRA and wiki data to the project's links.
async fn annotate(state: &AppState, mut project: Project) -> Json<Project> {
    let config = state.config.read().await.clone();
    let jira_cache = state.jira_cache.read().await;
    let wiki_cache = state.wiki_cache.read().await;
    let slack_state = state.slack_state.read().await;
    project.loaded_at = now_millis();
    for link in &mut project.links {
        link.summarizing = state.job(&project.id, &link.url).is_some_and(|j| !j.done);
    }
    mark_slack_todo_sources(&mut project.links, &slack_state);
    for link in &mut project.links {
        if link.kind == "slack" {
            link.slack = slack_state.threads.get(&link.url).cloned();
        }
        // Only links on the configured servers: the JIRA cache is keyed by issue key.
        if link.kind == "jira" && jira::is_configured_host(&config.jira, &link.url) {
            link.jira =
                jira::issue_key(&link.url).and_then(|key| jira_cache.issues.get(&key).cloned());
        }
        if link.kind == "wiki" && wiki::is_configured_host(&config.wiki, &link.url) {
            link.wiki = wiki_cache.pages.get(&link.url).cloned();
        }
    }
    Json(project)
}

/// Fetched title and authors for a link, from the caches: the JIRA summary
/// and reporter, or the wiki page's title and authors.
struct Caches<'a> {
    jira: &'a jira::Cache,
    wiki: &'a wiki::Cache,
    slack: &'a slack::State,
}

fn link_meta(config: &Config, caches: &Caches<'_>, url: &str, kind: &str) -> Option<LinkMeta> {
    let (jira_cache, wiki_cache) = (caches.jira, caches.wiki);
    match kind {
        "slack" => {
            let thread = caches.slack.threads.get(url)?;
            Some(LinkMeta {
                title: slack::title_of(thread),
                authors: slack::authors_of(thread),
                replaceable_titles: slack::replaceable_titles(thread),
            })
        }
        "jira" if jira::is_configured_host(&config.jira, url) => {
            let issue = jira_cache.issues.get(&jira::issue_key(url)?)?;
            // Only the title: JIRA's author (reporter) is not used.
            Some(LinkMeta {
                title: issue.summary.clone(),
                ..Default::default()
            })
        }
        "wiki" if wiki::is_configured_host(&config.wiki, url) => {
            let page = wiki_cache.pages.get(url)?;
            Some(LinkMeta {
                title: page.title.clone(),
                authors: page
                    .authors
                    .iter()
                    .map(|a| a.name.clone())
                    .filter(|n| !n.is_empty())
                    .collect(),
                ..Default::default()
            })
        }
        _ => None,
    }
}

/// Runs `f` with read access to all caches.
async fn with_caches<R>(state: &AppState, f: impl FnOnce(&Caches<'_>) -> R) -> R {
    let jira = state.jira_cache.read().await;
    let wiki = state.wiki_cache.read().await;
    let slack = state.slack_state.read().await;
    f(&Caches {
        jira: &jira,
        wiki: &wiki,
        slack: &slack,
    })
}

/// Fills empty link titles and authors of a project from the caches (writes
/// the file if anything changed). Callers hold the write lock.
async fn fill_project_links(state: &AppState, store: &Store, id: &str) -> Result<bool> {
    let config = state.config.read().await.clone();
    with_caches(state, |caches| {
        store.fill_link_metadata(id, &|url, kind| link_meta(&config, caches, url, kind))
    })
    .await
}

/// The kind of a link on the configured JIRA or wiki (for "auto-detect"),
/// which may not be recognizable from the URL alone (e.g. a company JIRA at
/// `issues.example.com`).
fn configured_kind(config: &Config, url: &str) -> Option<&'static str> {
    if jira::is_configured_host(&config.jira, url) && jira::issue_key(url).is_some() {
        return Some("jira");
    }
    let wiki_base = config
        .wiki
        .base_url
        .trim()
        .trim_end_matches('/')
        .to_ascii_lowercase();
    (!wiki_base.is_empty() && url.trim().to_ascii_lowercase().starts_with(&wiki_base))
        .then_some("wiki")
}

/// Fills empty link titles and authors in input from the UI before it is
/// saved, turns bare JIRA issue keys (`AUTH-123`) into links to the
/// configured JIRA, and sets the kind of auto-detected links on the
/// configured servers.
async fn fill_input(state: &AppState, input: &mut ProjectInput) {
    let config = state.config.read().await.clone();
    for link in &mut input.links {
        if let Some(url) = jira::key_url(&config.jira, &link.url) {
            link.url = url;
        }
        if matches!(link.kind.trim(), "" | "auto")
            && let Some(kind) = configured_kind(&config, &link.url)
        {
            link.kind = kind.to_string();
        }
    }
    with_caches(state, |caches| {
        crate::store::fill_input_links(&mut input.links, &|url, kind| {
            link_meta(&config, caches, url, kind)
        });
    })
    .await;
}

/// Todos added from Slack after the UI loaded the project are not known to
/// the UI; they are kept instead of being dropped by its save.
async fn keep_new_slack_todos(
    state: &AppState,
    store: &Store,
    id: &str,
    input: &mut ProjectInput,
) -> Result<()> {
    if input.loaded_at == 0 {
        return Ok(());
    }
    let current = store.load(id)?;
    let slack_state = state.slack_state.read().await;
    for link in &current.links {
        let Some(target) = input.links.iter_mut().find(|l| l.url.trim() == link.url) else {
            continue;
        };
        for todo in &link.todos {
            let added = slack_state.added_at(&link.url, &todo.slack).unwrap_or(0);
            if !todo.slack.is_empty()
                && added > input.loaded_at
                && !target.todos.iter().any(|t| t.slack == todo.slack)
            {
                target.todos.push(todo.clone());
            }
        }
    }
    Ok(())
}

/// Whether a save removes a Slack link from the project.
fn input_removes_slack_links(store: &Store, id: &str, input: &ProjectInput) -> bool {
    store.load(id).is_ok_and(|current| {
        current
            .links
            .iter()
            .any(|l| l.kind == "slack" && !input.links.iter().any(|i| i.url.trim() == l.url))
    })
}

/// Forgets the Slack state of links that are in no project anymore (also
/// archived ones count), so that a link added again starts fresh: its
/// messages become todos again, and conversations are checked from the
/// beginning (last week) again. Best effort.
async fn forget_removed_slack_links(state: &AppState, store: &Store) {
    let store = store.clone();
    let Ok(Ok(scan)) = tokio::task::spawn_blocking(move || store.scan()).await else {
        return;
    };
    let existing: std::collections::HashSet<&str> = scan
        .projects
        .iter()
        .flat_map(|p| &p.links)
        .filter(|l| l.kind == "slack")
        .map(|l| l.url.as_str())
        .collect();
    let mut slack_state = state.slack_state.write().await;
    if slack_state.forget_except(&existing)
        && let Err(e) = slack_state.save(&state.home.slack_state_file())
    {
        crate::log::warn("slack", &format!("saving the Slack state: {e:#}"));
    }
}

/// Adds the project's people to the people directory. Best effort: the
/// project is already saved. Callers hold the write lock.
fn remember_people(home: &MedusaHome, project: &Project) {
    let path = home.people_file();
    let result = people::Directory::load(&path).and_then(|mut dir| {
        let today = today();
        let mut changed = false;
        for p in &project.people {
            changed |= dir.upsert(people::Person {
                name: p.name.clone(),
                email: p.email.clone(),
                sources: vec!["project".into()],
                last_seen: today.clone(),
                ..Default::default()
            });
        }
        if changed { dir.save(&path) } else { Ok(()) }
    });
    if let Err(e) = result {
        crate::log::warn("people", &format!("updating the people directory: {e:#}"));
    }
}

async fn get_project(State(state): State<Shared>, Query(q): Query<IdQuery>) -> ApiResult<Project> {
    let project = store(&state).await?.load(&q.id)?;
    Ok(annotate(&state, project).await)
}

async fn create_project(
    State(state): State<Shared>,
    Json(mut input): Json<ProjectInput>,
) -> ApiResult<Project> {
    fill_input(&state, &mut input).await;
    let _guard = state.write_lock.lock().await;
    let store = store(&state).await?;
    let project = store.create(input)?;
    let project = sync_jira_dates(&state, &store, project).await;
    remember_people(&state.home, &project);
    Ok(annotate(&state, project).await)
}

async fn update_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
    Json(mut input): Json<ProjectInput>,
) -> ApiResult<Project> {
    fill_input(&state, &mut input).await;
    let _guard = state.write_lock.lock().await;
    let store = store(&state).await?;
    keep_new_slack_todos(&state, &store, &q.id, &mut input).await?;
    let removed_slack = input_removes_slack_links(&store, &q.id, &input);
    let project = store.update(&q.id, input)?;
    let project = sync_jira_dates(&state, &store, project).await;
    if removed_slack {
        forget_removed_slack_links(&state, &store).await;
    }
    remember_people(&state.home, &project);
    Ok(annotate(&state, project).await)
}

/// The dates a project should have from its JIRA links (see
/// `JiraConfig::date_fields`), and the keys of the linked issues. Issues
/// not fetched yet, or whose last refresh failed, are left out (their dates
/// stay as they are).
fn jira_dates_of(
    config: &Config,
    cache: &jira::Cache,
    project: &Project,
) -> (Vec<jira::ProjectDate>, Vec<String>) {
    let mut wanted: Vec<jira::ProjectDate> = Vec::new();
    let mut linked: Vec<String> = Vec::new();
    for link in &project.links {
        if link.kind != "jira" || !jira::is_configured_host(&config.jira, &link.url) {
            continue;
        }
        let Some(key) = jira::issue_key(&link.url) else {
            continue;
        };
        if linked.contains(&key) {
            continue;
        }
        if let Some(issue) = cache.issues.get(&key).filter(|i| i.error.is_empty()) {
            wanted.extend(jira::project_dates(&config.jira.date_fields, issue));
        }
        linked.push(key);
    }
    (wanted, linked)
}

/// Updates the dates a project takes from its JIRA issues (writes the file
/// if anything changed) and returns the project as it is now. Callers hold
/// the write lock. Errors are logged.
async fn sync_jira_dates(state: &AppState, store: &Store, project: Project) -> Project {
    let config = state.config.read().await.clone();
    if project.archived
        || config.jira.date_fields.is_empty()
        || config.jira.base_url.trim().is_empty()
    {
        return project;
    }
    let (wanted, linked) = {
        let cache = state.jira_cache.read().await;
        jira_dates_of(&config, &cache, &project)
    };
    // The issue key is the first word of the source (`REL-12 Release Date`).
    let forget = |source: &str| {
        let key = source.split_whitespace().next().unwrap_or("");
        !linked.iter().any(|k| k.eq_ignore_ascii_case(key))
    };
    // Checked on the loaded dates first, so unchanged projects are not read again.
    let mut dates: Vec<crate::dates::DateEntry> = project
        .dates
        .iter()
        .map(|d| {
            let mut entry = crate::dates::DateEntry {
                label: d.label.clone(),
                date: d.date.clone(),
                extra: Vec::new(),
            };
            if !d.jira.is_empty() {
                entry.set_jira(&d.jira);
            }
            entry
        })
        .collect();
    if !crate::dates::sync_jira(&mut dates, &wanted, &forget) {
        return project;
    }
    let result = store
        .sync_jira_dates(&project.id, &wanted, &forget)
        .and_then(|_| store.load(&project.id));
    match result {
        Ok(updated) => updated,
        Err(e) => {
            crate::log::warn(
                "jira",
                &format!("updating the dates of {} from JIRA: {e:#}", project.id),
            );
            project
        }
    }
}

/// Dropped files are sent base64-encoded in JSON (the API only accepts JSON).
const MAX_UPLOAD_BYTES: usize = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct UploadedFile {
    name: String,
    /// Base64.
    data: String,
}

#[derive(Deserialize)]
struct MeetingFiles {
    files: Vec<UploadedFile>,
    /// Only report what would happen.
    #[serde(default)]
    dry_run: bool,
    /// For meetings that exist already: `all` (default) or `schedule`
    /// (date and time only).
    #[serde(default)]
    update: String,
}

fn decode_files(files: Vec<UploadedFile>) -> Result<Vec<(String, Vec<u8>)>, ApiError> {
    files
        .into_iter()
        .map(|file| {
            let data = crate::ical::decode_base64(&file.data).ok_or_else(|| {
                StoreError::Invalid(format!("{}: the file was not sent correctly", file.name))
            })?;
            Ok((file.name, data))
        })
        .collect()
}

#[derive(Serialize)]
struct ImportResponse {
    project: Project,
    results: Vec<ImportResult>,
}

/// Creates or updates meetings from dropped `.ics` / `.eml` files.
async fn import_meetings(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
    Json(body): Json<MeetingFiles>,
) -> Result<Json<ImportResponse>, ApiError> {
    let update = match body.update.as_str() {
        "" | "all" => crate::meetings::Update::All,
        "schedule" => crate::meetings::Update::Schedule,
        other => return Err(StoreError::Invalid(format!("unknown update {other:?}")).into()),
    };
    let dry_run = body.dry_run;
    let files = decode_files(body.files)?;
    let me = state.config.read().await.my_emails();
    let _guard = state.write_lock.lock().await;
    let store = store(&state).await?;
    let id = q.id.clone();
    let (project, results) = tokio::task::spawn_blocking(move || {
        store.import_meetings(
            &id,
            &files,
            &me,
            &jiff::tz::TimeZone::system(),
            update,
            dry_run,
        )
    })
    .await??;
    remember_people(&state.home, &project);
    let project = annotate(&state, project).await.0;
    Ok(Json(ImportResponse { project, results }))
}

#[derive(Deserialize)]
struct AttachQuery {
    id: String,
    key: String,
}

/// Attaches files to a meeting.
async fn attach_files(
    State(state): State<Shared>,
    Query(q): Query<AttachQuery>,
    Json(body): Json<MeetingFiles>,
) -> ApiResult<Project> {
    let files = decode_files(body.files)?;
    let _guard = state.write_lock.lock().await;
    let store = store(&state).await?;
    let project =
        tokio::task::spawn_blocking(move || store.attach_files(&q.id, &q.key, &files)).await??;
    Ok(annotate(&state, project).await)
}

#[derive(Deserialize)]
struct AttachmentQuery {
    id: String,
    name: String,
}

/// Serves a file attached to a meeting. Only PDFs and pictures are shown in
/// the browser; everything else (e.g. HTML) is downloaded.
async fn meeting_attachment(
    State(state): State<Shared>,
    Query(q): Query<AttachmentQuery>,
) -> Result<Response, ApiError> {
    let path = store(&state).await?.meeting_attachment(&q.id, &q.name)?;
    let data = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let ext = q
        .name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let (content_type, inline) = match ext.as_str() {
        "pdf" => ("application/pdf", true),
        "png" => ("image/png", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "gif" => ("image/gif", true),
        "webp" => ("image/webp", true),
        _ => ("application/octet-stream", false),
    };
    let encoded: String = q
        .name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let disposition = format!(
        "{}; filename*=UTF-8''{encoded}",
        if inline { "inline" } else { "attachment" }
    );
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        data,
    )
        .into_response())
}

async fn archive_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
) -> ApiResult<Project> {
    let _guard = state.write_lock.lock().await;
    let project = store(&state).await?.archive(&q.id)?;
    Ok(annotate(&state, project).await)
}

// --- AI summaries of links ------------------------------------------------------
//
// A summary is written by a background job (closing the popup or leaving
// the page does not stop it). Its progress — the current step, the model's
// thinking and the answer so far — is kept in memory and polled by the UI.

/// A summary being written, or written recently (kept for a while so that
/// the UI can show the result or the error).
#[derive(Debug, Clone, Default, Serialize)]
pub struct SummaryJob {
    url: String,
    title: String,
    /// What the job does now, e.g. "Fetching the issue".
    step: String,
    /// The model's reasoning so far (if it shows it).
    thinking: String,
    /// The answer so far.
    answer: String,
    done: bool,
    /// Why it failed (when done).
    error: String,
    /// Unix seconds.
    started_at: u64,
    finished_at: u64,
}

/// Jobs by project id and link URL.
type SummaryJobs = std::sync::Mutex<HashMap<(String, String), SummaryJob>>;

/// Finished jobs are forgotten after this many seconds.
const KEEP_FINISHED_JOBS: u64 = 600;

impl AppState {
    fn jobs(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), SummaryJob>> {
        let mut jobs = self.summary_jobs.lock().unwrap_or_else(|e| e.into_inner());
        let now = now_secs();
        jobs.retain(|_, j| !j.done || now.saturating_sub(j.finished_at) < KEEP_FINISHED_JOBS);
        jobs
    }

    fn job(&self, id: &str, url: &str) -> Option<SummaryJob> {
        self.jobs().get(&(id.to_string(), url.to_string())).cloned()
    }

    fn update_job(&self, id: &str, url: &str, f: impl FnOnce(&mut SummaryJob)) {
        if let Some(job) = self.jobs().get_mut(&(id.to_string(), url.to_string())) {
            f(job);
        }
    }
}

#[derive(Deserialize)]
struct SummaryQuery {
    id: String,
    #[serde(default)]
    url: String,
}

#[derive(Serialize)]
struct SummaryState {
    /// The stored summary, if any.
    summary: Option<SummaryResult>,
    /// The job writing a (new) summary, if one runs or ran recently.
    job: Option<SummaryJob>,
}

#[derive(Serialize)]
struct SummaryResult {
    #[serde(flatten)]
    summary: crate::summaries::Summary,
    /// Where it is stored, for display.
    path: String,
}

fn summary_result(dir: &std::path::Path, summary: crate::summaries::Summary) -> SummaryResult {
    SummaryResult {
        path: dir
            .join(crate::summaries::SUMMARIES_DIR)
            .join(&summary.file)
            .display()
            .to_string(),
        summary,
    }
}

/// The stored summary of a link and the job writing one, if any.
async fn get_summary(
    State(state): State<Shared>,
    Query(q): Query<SummaryQuery>,
) -> ApiResult<SummaryState> {
    let dir = store(&state).await?.project_dir(&q.id)?;
    Ok(Json(SummaryState {
        summary: crate::summaries::find(&dir, &q.url).map(|s| summary_result(&dir, s)),
        job: state.job(&q.id, &q.url),
    }))
}

#[derive(Serialize)]
struct JobInfo {
    url: String,
    done: bool,
    error: String,
}

/// The summary jobs of a project (running and recently finished), for the
/// project page.
async fn summary_jobs(State(state): State<Shared>, Query(q): Query<IdQuery>) -> Json<Vec<JobInfo>> {
    Json(
        state
            .jobs()
            .iter()
            .filter(|((id, _), _)| *id == q.id)
            .map(|(_, j)| JobInfo {
                url: j.url.clone(),
                done: j.done,
                error: j.error.clone(),
            })
            .collect(),
    )
}

#[derive(Deserialize)]
struct SummaryInput {
    url: String,
    #[serde(default)]
    kind: String,
    /// The link's title as shown (used if the source has none).
    #[serde(default)]
    title: String,
    /// Write a new summary even if there is one.
    #[serde(default)]
    refresh: bool,
}

/// Starts writing a summary of a link in the background, unless there is
/// one already (and no refresh was asked for) or a job runs for it. Returns
/// the same as `GET`.
async fn create_summary(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
    Json(input): Json<SummaryInput>,
) -> ApiResult<SummaryState> {
    let store = store(&state).await?;
    let project = store.load(&q.id)?;
    let dir = store.project_dir(&q.id)?;
    let url = input.url.trim().to_string();
    let stored = crate::summaries::find(&dir, &url);
    let running = state.job(&q.id, &url).filter(|j| !j.done);
    if running.is_some() || (stored.is_some() && !input.refresh) {
        return Ok(Json(SummaryState {
            summary: stored.map(|s| summary_result(&dir, s)),
            job: running,
        }));
    }
    if project.archived {
        return Err(StoreError::Invalid("archived projects are read-only".into()).into());
    }
    let config = state.config.read().await.clone();
    if let Some(problem) = crate::ai::setup_problem(&state.home, &config.ai) {
        return Err(StoreError::Conflict(problem).into());
    }
    let job = SummaryJob {
        url: url.clone(),
        title: input.title.trim().to_string(),
        step: "Starting".into(),
        started_at: now_secs(),
        ..Default::default()
    };
    state
        .jobs()
        .insert((q.id.clone(), url.clone()), job.clone());
    let worker = state.clone();
    let id = q.id.clone();
    let job_dir = dir.clone();
    tokio::spawn(async move {
        let result = summarize(&worker, &id, &job_dir, &input, &config).await;
        if let Err(e) = &result {
            crate::log::warn("ai", &format!("summarizing {}: {e:#}", input.url));
        }
        worker.update_job(&id, input.url.trim(), |job| {
            job.done = true;
            job.finished_at = now_secs();
            match result {
                Ok(_) => job.step = "Done".into(),
                Err(e) => {
                    job.step = "Failed".into();
                    job.error = format!("{e:#}");
                }
            }
        });
    });
    Ok(Json(SummaryState {
        summary: stored.map(|s| summary_result(&dir, s)),
        job: Some(job),
    }))
}

/// The job: fetches the link's content, asks the AI (reporting its progress
/// into the job) and stores the summary.
async fn summarize(
    state: &Shared,
    id: &str,
    dir: &std::path::Path,
    input: &SummaryInput,
    config: &Config,
) -> Result<crate::summaries::Summary> {
    let home = state.home.clone();
    let url = input.url.trim().to_string();
    let kind = input.kind.clone();
    let fallback_title = input.title.trim().to_string();
    let config = config.clone();
    let worker = state.clone();
    let job_id = id.to_string();
    let label = crate::ai::label(&config.ai);
    let model = label.clone();
    let (title, text) = tokio::task::spawn_blocking(move || -> Result<(String, String)> {
        let step = |s: &str| worker.update_job(&job_id, &url, |j| j.step = s.to_string());
        step(match kind.as_str() {
            "jira" => "Fetching the issue from JIRA",
            "wiki" => "Fetching the page from the wiki",
            "slack" => "Fetching the messages from Slack",
            _ => "Fetching the content",
        });
        let (title, content) = match kind.as_str() {
            "jira" => {
                let key = jira::issue_key(&url)
                    .filter(|_| jira::is_configured_host(&config.jira, &url))
                    .ok_or_else(|| {
                        anyhow::anyhow!("only issues on the configured JIRA can be summarized")
                    })?;
                let client = jira::client(&home, &config.jira).ok_or_else(|| {
                    anyhow::anyhow!(
                        "JIRA is not set up: {}",
                        jira::setup_problem(&home, &config.jira).unwrap_or_default()
                    )
                })?;
                jira::issue_text(&client, &key)?
            }
            "wiki" => {
                let page = wiki::page_ref(&url)
                    .filter(|_| wiki::is_configured_host(&config.wiki, &url))
                    .ok_or_else(|| {
                        anyhow::anyhow!("only pages on the configured wiki can be summarized")
                    })?;
                let client = wiki::client(&home, &config.wiki, &config.jira).ok_or_else(|| {
                    anyhow::anyhow!(
                        "the wiki is not set up: {}",
                        wiki::setup_problem(&home, &config.wiki, &config.jira).unwrap_or_default()
                    )
                })?;
                wiki::page_text(&client, &page)?
            }
            "slack" => {
                let (workspaces, problems) = slack::connect(&home, &config.slack);
                if workspaces.is_empty() && !problems.is_empty() {
                    bail!("{}", problems.join("; "));
                }
                slack::conversation_text(&workspaces, &url, now_secs())?
            }
            other => bail!("{other} links cannot be summarized"),
        };
        let title = if fallback_title.is_empty() || kind == "jira" {
            title
        } else {
            fallback_title
        };
        worker.update_job(&job_id, &url, |j| {
            j.title = title.clone();
            j.step = format!(
                "Asking {label} ({} characters of content)",
                content.chars().count()
            );
        });
        let (system, task) = crate::summaries::prompt(&kind, &title, &url, &content);
        let report = |p: &crate::ai::Progress| {
            worker.update_job(&job_id, &url, |j| {
                j.thinking = p.thinking.clone();
                j.answer = p.answer.clone();
                j.step = if p.answer.is_empty() {
                    format!("{label} is thinking")
                } else {
                    format!("{label} is writing")
                };
            });
        };
        let text = crate::ai::complete(&home, &config.ai, &system, &task, &report)?;
        step("Saving");
        Ok((title, text))
    })
    .await??;
    let summary = crate::summaries::Summary {
        url: input.url.trim().to_string(),
        title,
        kind: input.kind.clone(),
        created: now_local(),
        model,
        text,
        ..Default::default()
    };
    let _guard = state.write_lock.lock().await;
    let saved = crate::summaries::save(dir, summary)?;
    crate::log::info(
        "ai",
        &format!("summarized {} with {}", saved.url, saved.model),
    );
    Ok(saved)
}

/// Local time, `YYYY-MM-DD HH:MM`.
fn now_local() -> String {
    let dt = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .datetime();
    format!("{} {:02}:{:02}", dt.date(), dt.hour(), dt.minute())
}

/// AI settings as entered in the settings form (not saved), and a typed key.
#[derive(Deserialize)]
struct AiTestInput {
    #[serde(flatten)]
    ai: crate::config::AiConfig,
    #[serde(default)]
    api_key: String,
}

/// Asks the AI from the settings form for a short answer.
async fn test_ai(
    State(state): State<Shared>,
    Json(input): Json<AiTestInput>,
) -> ApiResult<serde_json::Value> {
    let home = state.home.clone();
    let mut ai = input.ai;
    let typed = input.api_key.trim().to_string();
    let answer = tokio::task::spawn_blocking(move || {
        // A typed key (not saved yet) wins; else the configured source.
        if !typed.is_empty() {
            ai.api_key_env.clear();
        }
        let key = if typed.is_empty() {
            crate::ai::api_key(&home, &ai)
        } else {
            Some(typed)
        };
        crate::ai::complete_with_key(
            key.as_deref(),
            &ai,
            "You are a connection test. Answer with one short sentence.",
            "Say hello and name the model you are.",
            &|_| {},
        )
    })
    .await?
    .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;
    Ok(Json(json!({ "answer": answer })))
}

/// Stores (or, if empty, removes) the AI API key in `~/.medusa/secrets`.
async fn put_ai_key(
    State(state): State<Shared>,
    Json(input): Json<SecretInput>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    write_secret(&state.home.secret_file("ai_api_key"), input.value.trim())?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct MoveBody {
    #[serde(default)]
    group: String,
}

/// Moves a project to another group (drag and drop on the overview).
async fn move_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
    Json(body): Json<MoveBody>,
) -> ApiResult<Project> {
    let _guard = state.write_lock.lock().await;
    let project = store(&state).await?.move_to_group(&q.id, &body.group)?;
    Ok(annotate(&state, project).await)
}

#[derive(Deserialize)]
struct TodoBody {
    #[serde(default)]
    owner: crate::store::TodoOwner,
    #[serde(default)]
    index: usize,
    todo: crate::store::TodoDto,
    change: crate::store::TodoChange,
}

/// Changes a single todo (the view of all todos), leaving everything else in
/// the project as it is in the file.
async fn update_todo(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
    Json(body): Json<TodoBody>,
) -> ApiResult<Project> {
    let _guard = state.write_lock.lock().await;
    let store = store(&state).await?;
    let project = store.update_todo(&q.id, &body.owner, body.index, &body.todo, &body.change)?;
    Ok(annotate(&state, project).await)
}

#[derive(Serialize)]
struct Deleted {
    /// Where the project folder is now (in the trash); empty when it was
    /// deleted permanently.
    trashed_to: String,
}

#[derive(Deserialize)]
struct DeleteQuery {
    id: String,
    /// Delete the folder instead of moving it to the trash (e.g. when the
    /// trash refuses folders of a cloud drive).
    #[serde(default)]
    permanent: bool,
}

/// Deletes an archived project: moves its folder to the system trash, or
/// deletes it permanently.
async fn delete_project(
    State(state): State<Shared>,
    Query(q): Query<DeleteQuery>,
) -> Result<Json<Deleted>, ApiError> {
    let _guard = state.write_lock.lock().await;
    let store = store(&state).await?;
    let id = q.id.clone();
    let worker = store.clone();
    let permanent = q.permanent;
    let moved = tokio::task::spawn_blocking(move || {
        if permanent {
            worker.delete_project(&id, |dir| {
                std::fs::remove_dir_all(dir)
                    .with_context(|| format!("deleting {}", dir.display()))?;
                Ok(std::path::PathBuf::new())
            })
        } else {
            worker.delete_project(&id, crate::trash::move_to_trash)
        }
    })
    .await?
    .map_err(|e| {
        crate::log::warn("store", &format!("deleting {}: {e:#}", q.id));
        // Shown in the UI, which then offers to delete permanently.
        StoreError::Conflict(format!("{e:#}"))
    })?;
    crate::log::info(
        "store",
        &if permanent {
            format!("deleted {} permanently", q.id)
        } else {
            format!("deleted {}: moved to {}", q.id, moved.display())
        },
    );
    // Its Slack links start fresh if they are added again.
    forget_removed_slack_links(&state, &store).await;
    Ok(Json(Deleted {
        trashed_to: moved.display().to_string(),
    }))
}

async fn unarchive_project(
    State(state): State<Shared>,
    Query(q): Query<IdQuery>,
) -> ApiResult<Project> {
    let _guard = state.write_lock.lock().await;
    let project = store(&state).await?.unarchive(&q.id)?;
    Ok(annotate(&state, project).await)
}

// --- JIRA and people ----------------------------------------------------------

/// Milliseconds: `loaded_at` and the time Slack todos were added are
/// compared, and both can happen within the same second.
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn jira_client(state: &AppState) -> Result<jira::Client, ApiError> {
    let config = state.config.read().await.jira.clone();
    jira::client(&state.home, &config).ok_or_else(|| {
        let problem = jira::setup_problem(&state.home, &config).unwrap_or_default();
        ApiError(StoreError::Conflict(format!("JIRA is not set up: {problem}")).into())
    })
}

/// Fetches issues (blocking HTTP off the async runtime) and stores the results
/// in the cache and the people directory.
async fn refresh_issues(
    state: &AppState,
    client: jira::Client,
    keys: Vec<String>,
) -> Result<Vec<jira::Issue>> {
    let cached: Vec<Option<jira::Issue>> = {
        let cache = state.jira_cache.read().await;
        keys.iter().map(|k| cache.issues.get(k).cloned()).collect()
    };
    let (people, dates, status_rules) = {
        let config = state.config.read().await;
        (
            config.jira.people_fields.clone(),
            config.jira.date_field_names(),
            config.jira.status_todos.clone(),
        )
    };
    let (issues, myself) = tokio::task::spawn_blocking(move || {
        // Field names are resolved once per round (one request).
        let fields = jira::configured_fields(&client, &people, &dates)
            .map(|(people, dates)| {
                let unknown: Vec<String> =
                    people.unknown.into_iter().chain(dates.unknown).collect();
                if !unknown.is_empty() {
                    crate::log::warn(
                        "jira",
                        &format!("fields not found in JIRA: {}", unknown.join(", ")),
                    );
                }
                jira::Fields {
                    people: people.found,
                    dates: dates.found,
                }
            })
            .unwrap_or_else(|e| {
                crate::log::warn("jira", &format!("looking up JIRA fields: {e:#}"));
                jira::Fields::default()
            });
        let now = now_secs();
        let issues = keys
            .iter()
            .zip(&cached)
            .map(|(key, old)| {
                let mut issue = jira::refresh(&client, &fields, old.as_ref(), key, now);
                jira::track_status(&client, &status_rules, old.as_ref(), &mut issue, now);
                issue
            })
            .collect::<Vec<_>>();
        // Who you are, for status todos of issues assigned to you.
        let myself = if status_rules.iter().any(|r| r.assigned_to_me) {
            jira::myself(&client)
                .inspect_err(|e| {
                    crate::log::warn("jira", &format!("looking up the JIRA user: {e:#}"))
                })
                .ok()
        } else {
            None
        };
        (issues, myself)
    })
    .await?;

    let _guard = state.write_lock.lock().await;
    {
        let mut cache = state.jira_cache.write().await;
        for issue in &issues {
            cache.issues.insert(issue.key.clone(), issue.clone());
        }
        if myself.is_some() {
            cache.myself = myself;
        }
        cache.save(&state.home.jira_cache_file())?;
    }
    let path = state.home.people_file();
    let mut dir = people::Directory::load(&path)?;
    let today = today();
    let mut changed = false;
    for issue in issues.iter().filter(|i| i.error.is_empty()) {
        for person in jira::people_of(issue, &today) {
            changed |= dir.upsert(person);
        }
    }
    if changed {
        dir.save(&path)?;
    }
    Ok(issues)
}

#[derive(Deserialize)]
struct RefreshInput {
    url: String,
    kind: String,
    /// The project of the link: its empty title and authors are filled in.
    #[serde(default)]
    id: Option<String>,
}

#[derive(Serialize)]
struct RefreshResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    jira: Option<jira::Issue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wiki: Option<wiki::Page>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slack: Option<slack::Thread>,
    /// Todos added to the project (monitored Slack links, JIRA status todos).
    todos_added: usize,
    /// Messages found that should be todos (new or already handled).
    todos_found: usize,
    /// Fetched title and authors (used for empty fields only).
    title: String,
    authors: Vec<String>,
    /// The project's dates were updated from JIRA.
    dates_changed: bool,
}

fn not_configured(what: &str, base_url: &str) -> ApiError {
    StoreError::Invalid(format!(
        "the link is not on the configured {what} ({})",
        if base_url.trim().is_empty() {
            "none set"
        } else {
            base_url.trim()
        }
    ))
    .into()
}

/// Fetches the data of one link now (its refresh button, or a new link).
async fn refresh_link(
    State(state): State<Shared>,
    Json(input): Json<RefreshInput>,
) -> ApiResult<RefreshResult> {
    let config = state.config.read().await.clone();
    let mut result = RefreshResult {
        jira: None,
        wiki: None,
        slack: None,
        todos_added: 0,
        todos_found: 0,
        title: String::new(),
        authors: Vec::new(),
        dates_changed: false,
    };
    match input.kind.as_str() {
        "jira" => {
            let key = jira::issue_key(&input.url).ok_or_else(|| {
                StoreError::Invalid("the link does not contain a JIRA issue key".into())
            })?;
            if !jira::is_configured_host(&config.jira, &input.url) {
                return Err(not_configured("JIRA", &config.jira.base_url));
            }
            let client = jira_client(&state).await?;
            result.jira = refresh_issues(&state, client, vec![key])
                .await?
                .into_iter()
                .next();
        }
        "wiki" => {
            if !wiki::is_configured_host(&config.wiki, &input.url) {
                return Err(not_configured("wiki", &config.wiki.base_url));
            }
            let client =
                wiki::client(&state.home, &config.wiki, &config.jira).ok_or_else(|| {
                    let problem = wiki::setup_problem(&state.home, &config.wiki, &config.jira)
                        .unwrap_or_default();
                    ApiError(
                        StoreError::Conflict(format!("the wiki is not set up: {problem}")).into(),
                    )
                })?;
            result.wiki = refresh_pages(&state, client, vec![input.url.clone()])
                .await?
                .into_iter()
                .next();
        }
        "slack" => {
            if let Some(problem) = slack::setup_problem(&state.home, &config.slack) {
                return Err(StoreError::Conflict(format!("Slack is not set up: {problem}")).into());
            }
            let store = store(&state).await?;
            // Todos are added if the link is monitored in this project.
            let monitored: Vec<String> = match input.id.as_deref().filter(|id| !id.is_empty()) {
                Some(id) => {
                    let project = store.load(id)?;
                    if project
                        .links
                        .iter()
                        .any(|l| l.url == input.url && l.monitor)
                    {
                        vec![id.to_string()]
                    } else {
                        Vec::new()
                    }
                }
                None => Vec::new(),
            };
            let mut targets = BTreeMap::new();
            targets.insert(input.url.clone(), monitored);
            let (threads, added, found) = refresh_threads(&state, &store, targets).await?;
            result.slack = threads.into_iter().next();
            result.todos_added = added;
            result.todos_found = found;
        }
        other => {
            return Err(StoreError::Invalid(format!("{other} links cannot be refreshed")).into());
        }
    }
    if let Some(meta) = with_caches(&state, |caches| {
        link_meta(&config, caches, &input.url, &input.kind)
    })
    .await
    {
        result.title = meta.title;
        result.authors = meta.authors;
    }
    if let Some(id) = input.id.filter(|id| !id.is_empty()) {
        let store = store(&state).await?;
        let _guard = state.write_lock.lock().await;
        fill_project_links(&state, &store, &id).await?;
        if input.kind == "jira" {
            let project = store.load(&id)?;
            let before = project.dates.clone();
            let project = sync_jira_dates(&state, &store, project).await;
            result.dates_changed = project.dates != before;
            result.todos_added = apply_jira_todos(&state, &store, &[project]).await;
        }
    }
    Ok(Json(result))
}

/// Fetches Slack threads (blocking HTTP off the async runtime): updates the
/// thread data and the people directory, and adds todos for new mentions and
/// reactions to the projects in which the link is monitored. `targets` maps
/// link URLs to those project ids. Returns the threads (in order) and the
/// number of todos added.
async fn refresh_threads(
    state: &AppState,
    store: &Store,
    targets: BTreeMap<String, Vec<String>>,
) -> Result<(Vec<slack::Thread>, usize, usize)> {
    let config = state.config.read().await.slack.clone();
    let home = state.home.clone();
    // Monitored links are checked for todos; conversations from where the
    // last check ended.
    let jobs: Vec<(String, bool, String, bool)> = {
        let slack_state = state.slack_state.read().await;
        targets
            .iter()
            .map(|(url, projects)| {
                let old = slack_state.threads.get(url);
                let checked = old.map(|t| t.checked_until.clone()).unwrap_or_default();
                (
                    url.clone(),
                    !projects.is_empty(),
                    checked,
                    first_slack_check(&slack_state, url),
                )
            })
            .collect()
    };
    let fetched = tokio::task::spawn_blocking(move || {
        let (workspaces, problems) = slack::connect(&home, &config);
        let since = slack_lookback_start(&config, now_secs());
        jobs.into_iter()
            .map(|(url, monitor, checked, first)| {
                let result = if workspaces.is_empty() && !problems.is_empty() {
                    Err(anyhow::anyhow!("{}", problems.join("; ")))
                } else {
                    slack::fetch(
                        &workspaces,
                        &url,
                        &config.todo_reactions,
                        monitor,
                        &checked,
                        first,
                        since,
                    )
                };
                (url, result)
            })
            .collect::<Vec<_>>()
    })
    .await?;

    let now = now_secs();
    let today = today();
    let _guard = state.write_lock.lock().await;
    let mut slack_state = state.slack_state.write().await;
    let mut threads = Vec::new();
    let mut added_total = 0;
    let mut found_total = 0;
    let mut seen_people = Vec::new();
    for (url, result) in fetched {
        let thread = match result {
            Ok(fetched) => {
                let mut thread = fetched.thread.clone();
                thread.fetched_at = now;
                let projects = targets.get(&url).cloned().unwrap_or_default();
                if !projects.is_empty() {
                    added_total +=
                        apply_slack_todos(&mut slack_state, store, &url, &projects, &fetched);
                    found_total += fetched.todo_messages.len();
                }
                seen_people.extend(fetched.people);
                thread
            }
            Err(e) => {
                let projects = targets.get(&url).cloned().unwrap_or_default();
                crate::log::warn(
                    "slack",
                    &format!(
                        "{url}{}: {e:#}",
                        if projects.is_empty() {
                            String::new()
                        } else {
                            format!(" (in {})", projects.join(", "))
                        }
                    ),
                );
                let mut thread = slack_state.threads.get(&url).cloned().unwrap_or_default();
                thread.fetched_at = now;
                thread.error = format!("{e:#}");
                thread
            }
        };
        slack_state.threads.insert(url, thread.clone());
        threads.push(thread);
    }
    slack_state.save(&state.home.slack_state_file())?;
    drop(slack_state);

    let path = state.home.people_file();
    let mut dir = people::Directory::load(&path)?;
    let mut changed = false;
    for person in slack::people_of(&seen_people, &today) {
        changed |= dir.upsert(person);
    }
    if changed {
        dir.save(&path)?;
    }
    Ok((threads, added_total, found_total))
}

/// How far back the first check of a monitored Slack link looks for todos
/// (Unix seconds; 0: no limit): as far as todos from mentions are shown
/// (Settings → Slack, "hide mention todos after … days").
fn slack_lookback_start(config: &crate::config::SlackConfig, now: u64) -> u64 {
    match config.hide_mentions_after_days {
        0 => 0,
        days => now.saturating_sub(u64::from(days) * 86_400),
    }
}

/// Whether the next monitored check of a Slack link is its first one: it
/// was not monitored at its last check, and (from versions before
/// `monitored` was recorded) no conversation check ended anywhere and no
/// todo came from it.
fn first_slack_check(slack_state: &slack::State, url: &str) -> bool {
    let old = slack_state.threads.get(url);
    let monitored_before = old.is_some_and(|t| t.monitored)
        || (old.is_some_and(|t| t.fetched_at > 0 && !t.checked_until.is_empty()))
        || slack_state
            .handled_by_link
            .get(url)
            .is_some_and(|h| !h.is_empty());
    !monitored_before
}

/// Adds todos for Slack messages that were not handled yet to the link in
/// the given projects, and marks them handled. Also fixes the created dates
/// of the link's existing Slack todos. Callers hold the write lock. Returns
/// the number of todos added.
fn apply_slack_todos(
    slack_state: &mut slack::State,
    store: &Store,
    url: &str,
    projects: &[String],
    fetched: &slack::Fetched,
) -> usize {
    let messages = &fetched.todo_messages;
    // A reaction removed since the last check: reacting again makes a new todo.
    // Only known if all your reactions could be read: a reaction that is
    // merely missing from the list would make its todo come back.
    if fetched.reactions_complete {
        slack_state.forget_removed_reactions(url, &fetched.reacted);
    }
    let today = today();
    let new: Vec<&slack::TodoMessage> = messages
        .iter()
        .filter(|m| !slack_state.is_handled(url, &m.ts))
        .collect();
    let todos: Vec<crate::todos::Todo> = new
        .iter()
        .map(|m| crate::todos::Todo {
            text: format!("{} [↗]({})", m.text, m.permalink),
            // The day of the message, not the day it was found.
            created: crate::store::slack_date(&m.ts).unwrap_or_else(|| today.clone()),
            extra: vec![
                ("slack".into(), m.ts.clone()),
                (
                    "via".into(),
                    if fetched.reacted.contains(&m.ts) {
                        "reaction"
                    } else {
                        "mention"
                    }
                    .into(),
                ),
            ],
            notes: if m.context.is_empty() {
                Vec::new()
            } else {
                vec![format!("> Thread: {}", m.context)]
            },
            ..Default::default()
        })
        .collect();
    let mut added = 0;
    for id in projects {
        match store.add_link_todos(id, url, &todos) {
            Ok(n) => added += n,
            Err(e) => crate::log::warn("slack", &format!("adding Slack todos to {id}: {e:#}")),
        }
    }
    let added_at = now_millis();
    let too_old = fetched
        .too_old
        .iter()
        .filter(|ts| !slack_state.is_handled(url, ts))
        .cloned()
        .collect::<Vec<_>>();
    for ts in new.iter().map(|m| &m.ts).chain(&too_old) {
        slack_state.mark_handled(url, ts, added_at);
        // Removing the reaction and adding it again makes a todo.
        if fetched.reacted.contains(ts) {
            slack_state.mark_reacted(url, ts);
        }
    }
    added
}

/// Fetches wiki pages (blocking HTTP off the async runtime) and stores the
/// results in the cache and the people directory.
async fn refresh_pages(
    state: &AppState,
    client: wiki::Client,
    urls: Vec<String>,
) -> Result<Vec<wiki::Page>> {
    let cached: Vec<Option<wiki::Page>> = {
        let cache = state.wiki_cache.read().await;
        urls.iter().map(|u| cache.pages.get(u).cloned()).collect()
    };
    let pages = tokio::task::spawn_blocking(move || {
        let now = now_secs();
        urls.iter()
            .zip(&cached)
            .map(|(url, old)| (url.clone(), wiki::refresh(&client, old.as_ref(), url, now)))
            .collect::<Vec<_>>()
    })
    .await?;

    let _guard = state.write_lock.lock().await;
    {
        let mut cache = state.wiki_cache.write().await;
        for (url, page) in &pages {
            cache.pages.insert(url.clone(), page.clone());
        }
        cache.save(&state.home.wiki_cache_file())?;
    }
    let path = state.home.people_file();
    let mut dir = people::Directory::load(&path)?;
    let today = today();
    let mut changed = false;
    for (_, page) in pages.iter().filter(|(_, p)| p.error.is_empty()) {
        for person in wiki::people_of(page, &today) {
            changed |= dir.upsert(person);
        }
    }
    if changed {
        dir.save(&path)?;
    }
    Ok(pages.into_iter().map(|(_, p)| p).collect())
}

/// JIRA settings as currently entered in the settings form (not saved).
#[derive(Default, Deserialize)]
#[serde(default)]
struct JiraTestInput {
    base_url: String,
    email: String,
    token_env: String,
    /// A token typed into the form; empty means "the configured one".
    token: String,
    people_fields: Vec<String>,
    #[serde(default)]
    date_fields: Vec<String>,
}

#[derive(Serialize)]
struct JiraTestResult {
    #[serde(flatten)]
    user: jira::User,
    people_fields: jira::PeopleFields,
    date_fields: jira::PeopleFields,
}

/// Connection test for the settings page, using the values in the form.
async fn test_jira(
    State(state): State<Shared>,
    Json(input): Json<JiraTestInput>,
) -> ApiResult<JiraTestResult> {
    let config = crate::config::JiraConfig {
        base_url: input.base_url,
        email: input.email,
        token_env: input.token_env,
        ..Default::default()
    };
    let typed = input.token.trim();
    let client = if !typed.is_empty() && config.token_env.trim().is_empty() {
        jira::client_with_token(&config, typed)
    } else {
        jira::client(&state.home, &config)
    };
    let client = match client {
        Some(client) if jira::setup_problem_url(&config).is_none() => client,
        _ => {
            let problem = jira::setup_problem_url(&config)
                .or_else(|| jira::setup_problem(&state.home, &config))
                .unwrap_or_default();
            return Err(StoreError::Invalid(problem).into());
        }
    };
    let (people_fields, date_fields) = (input.people_fields, input.date_fields);
    let result = tokio::task::spawn_blocking(move || {
        let user = jira::myself(&client)?;
        let (people_fields, date_fields) =
            jira::configured_fields(&client, &people_fields, &date_fields)?;
        anyhow::Ok(JiraTestResult {
            user,
            people_fields,
            date_fields,
        })
    })
    .await?
    .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct SecretInput {
    value: String,
}

/// Stores (or, if empty, removes) the JIRA token in `~/.medusa/secrets`.
async fn put_jira_token(
    State(state): State<Shared>,
    Json(input): Json<SecretInput>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    write_secret(&state.home.secret_file("jira_token"), input.value.trim())?;
    Ok(Json(json!({ "ok": true })))
}

/// Stores (or, if empty, removes) the wiki token in `~/.medusa/secrets`.
async fn put_wiki_token(
    State(state): State<Shared>,
    Json(input): Json<SecretInput>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    write_secret(&state.home.secret_file("wiki_token"), input.value.trim())?;
    Ok(Json(json!({ "ok": true })))
}

/// Wiki settings as currently entered in the settings form (not saved).
#[derive(Default, Deserialize)]
#[serde(default)]
struct WikiTestInput {
    base_url: String,
    email: String,
    token_env: String,
    /// A token typed into the form; empty means "the configured one".
    token: String,
}

/// Connection test for the settings page, using the values in the form (and
/// the saved JIRA settings for the same-host fallback).
async fn test_wiki(
    State(state): State<Shared>,
    Json(input): Json<WikiTestInput>,
) -> ApiResult<atlassian::User> {
    let jira = state.config.read().await.jira.clone();
    let config = crate::config::WikiConfig {
        base_url: input.base_url,
        email: input.email,
        token_env: input.token_env,
    };
    let typed = input.token.trim();
    let client = if !typed.is_empty() && config.token_env.trim().is_empty() {
        wiki::client_with_token(&config, typed)
    } else {
        wiki::client(&state.home, &config, &jira)
    };
    let Some(client) = client else {
        let problem = wiki::setup_problem(&state.home, &config, &jira).unwrap_or_default();
        return Err(StoreError::Invalid(problem).into());
    };
    let user = tokio::task::spawn_blocking(move || wiki::myself(&client))
        .await?
        .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;
    Ok(Json(user))
}

/// A configured Slack token, by workspace (never the token itself).
#[derive(Serialize)]
struct SlackWorkspace {
    source: slack::Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    identity: Option<slack::Identity>,
    error: String,
}

/// The configured tokens and the workspaces they belong to (`auth.test`).
async fn slack_workspaces(State(state): State<Shared>) -> ApiResult<Vec<SlackWorkspace>> {
    let config = state.config.read().await.slack.clone();
    let tokens = slack::tokens(&state.home, &config);
    let list = tokio::task::spawn_blocking(move || {
        tokens
            .into_iter()
            .map(
                |(source, token)| match token.as_deref().and_then(slack::Client::new) {
                    None => SlackWorkspace {
                        source,
                        identity: None,
                        error: "not set".into(),
                    },
                    Some(client) => match client.identity() {
                        Ok(identity) => SlackWorkspace {
                            source,
                            identity: Some(identity),
                            error: String::new(),
                        },
                        Err(e) => SlackWorkspace {
                            source,
                            identity: None,
                            error: format!("{e:#}"),
                        },
                    },
                },
            )
            .collect::<Vec<_>>()
    })
    .await?;
    Ok(Json(list))
}

#[derive(Deserialize)]
struct SlackTokenInput {
    token: String,
}

/// Tests a token and, if it works, stores it (one per workspace).
async fn add_slack_token(
    State(state): State<Shared>,
    Json(input): Json<SlackTokenInput>,
) -> ApiResult<slack::Identity> {
    let token = input.token.trim().to_string();
    let client = slack::Client::new(&token)
        .ok_or_else(|| StoreError::Invalid("enter a Slack user token (xoxp-…)".into()))?;
    let identity = tokio::task::spawn_blocking(move || client.identity())
        .await?
        .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;
    let _guard = state.write_lock.lock().await;
    slack::add_token(&state.home, &token)?;
    Ok(Json(identity))
}

#[derive(Deserialize)]
struct SlackTokenIndex {
    index: usize,
}

async fn remove_slack_token(
    State(state): State<Shared>,
    Json(input): Json<SlackTokenIndex>,
) -> ApiResult<serde_json::Value> {
    let _guard = state.write_lock.lock().await;
    slack::remove_token(&state.home, input.index)?;
    Ok(Json(json!({ "ok": true })))
}

/// Checks GitHub for a newer version now.
async fn check_update(State(state): State<Shared>) -> ApiResult<update::Info> {
    let info = tokio::task::spawn_blocking(|| update::check(VERSION, now_secs())).await?;
    Ok(Json(store_update_info(&state, info).await))
}

/// Stores the result of a check. A failed check keeps the last known
/// release (and its "update available"), with the error added.
async fn store_update_info(state: &AppState, mut info: update::Info) -> update::Info {
    let mut current = state.update.write().await;
    if !info.error.is_empty() && !current.latest.is_empty() {
        info.latest = current.latest.clone();
        info.url = current.url.clone();
        info.available = update::is_newer(&info.latest, VERSION);
    }
    *current = info.clone();
    info
}

/// Starts the installer in the background; it replaces the binary and
/// restarts Medusa (the UI waits for the new version).
async fn start_update(State(state): State<Shared>) -> ApiResult<serde_json::Value> {
    let home = state.home.clone();
    tokio::task::spawn_blocking(move || update::start_detached(&home))
        .await?
        .map_err(|e| StoreError::Invalid(format!("{e:#}")))?;
    Ok(Json(
        json!({ "ok": true, "log": state.home.logs_dir().join("update.log") }),
    ))
}

/// Checks for a newer version shortly after the start, then twice a day.
async fn update_check_loop(state: Shared) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        if let Ok(info) = tokio::task::spawn_blocking(|| update::check(VERSION, now_secs())).await {
            store_update_info(&state, info).await;
        }
        tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
    }
}

async fn list_people(State(state): State<Shared>) -> ApiResult<Vec<people::Person>> {
    Ok(Json(
        people::Directory::load(&state.home.people_file())?.people,
    ))
}

/// Every minute: refreshes JIRA issues older than the configured interval,
/// fetches wiki pages of links that still lack a title or authors, and fills
/// those from the fetched data into the projects.
async fn link_refresh_loop(state: Shared) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    loop {
        if let Err(e) = refresh_links(&state).await {
            crate::log::warn("links", &format!("refreshing link data: {e:#}"));
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

async fn refresh_links(state: &AppState) -> Result<()> {
    let config = state.config.read().await.clone();
    let Some(store) = Store::from_config(&config) else {
        return Ok(());
    };
    let scan = {
        let store = store.clone();
        tokio::task::spawn_blocking(move || store.scan()).await??
    };
    if let Err(e) = refresh_stale_issues(state, &config, &scan).await {
        crate::log::warn("jira", &format!("refreshing JIRA issues: {e:#}"));
    }
    if let Err(e) = fetch_missing_pages(state, &config, &scan).await {
        crate::log::warn("wiki", &format!("fetching wiki pages: {e:#}"));
    }
    {
        // Links removed (e.g. in Obsidian) are forgotten before checking.
        let _guard = state.write_lock.lock().await;
        forget_removed_slack_links(state, &store).await;
    }
    if let Err(e) = refresh_slack(state, &config, &store, &scan).await {
        crate::log::warn("slack", &format!("refreshing Slack threads: {e:#}"));
    }
    // Fill empty titles and authors from what was fetched.
    for project in scan.projects.iter().filter(|p| !p.archived) {
        let needs = project.links.iter().any(|l| {
            matches!(l.kind.as_str(), "jira" | "wiki" | "slack")
                && (l.title.is_empty() || l.authors.is_empty())
        });
        if needs {
            let _guard = state.write_lock.lock().await;
            if let Err(e) = fill_project_links(state, &store, &project.id).await {
                crate::log::warn("links", &format!("updating links of {}: {e:#}", project.id));
            }
        }
    }
    // Dates from JIRA issues.
    if !config.jira.date_fields.is_empty() {
        for project in scan.projects.iter().filter(|p| !p.archived).cloned() {
            // The file is read again before it is changed.
            let _guard = state.write_lock.lock().await;
            sync_jira_dates(state, &store, project).await;
        }
    }
    // Todos from the status of JIRA issues.
    {
        let _guard = state.write_lock.lock().await;
        apply_jira_todos(state, &store, &scan.projects).await;
        forget_unlinked_jira_todos(state, &config, &scan.projects).await;
    }
    Ok(())
}

/// The JIRA issue keys of a project's links to the configured JIRA server,
/// with the link URLs (the first link of each issue).
fn jira_links(config: &Config, project: &Project) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for link in &project.links {
        if link.kind != "jira" || !jira::is_configured_host(&config.jira, &link.url) {
            continue;
        }
        if let Some(key) = jira::issue_key(&link.url)
            && !out.iter().any(|(k, _)| *k == key)
        {
            out.push((key, link.url.clone()));
        }
    }
    out
}

/// Adds the JIRA status todos that are due (see `JiraConfig::status_todos`)
/// to the JIRA links of the (active) projects, each once. Callers hold the
/// write lock. Returns the number of todos added; errors are logged.
async fn apply_jira_todos(state: &AppState, store: &Store, projects: &[Project]) -> usize {
    let config = state.config.read().await.clone();
    if config.jira.status_todos.is_empty() || config.jira.base_url.trim().is_empty() {
        return 0;
    }
    let now = now_secs();
    let today = today();
    let cache = state.jira_cache.read().await;
    let mut todo_state = state.jira_todos.write().await;
    let mut added = 0;
    let mut changed = false;
    for project in projects.iter().filter(|p| !p.archived) {
        for (key, url) in jira_links(&config, project) {
            let Some(issue) = cache.issues.get(&key) else {
                continue;
            };
            let due: Vec<jira::StatusTodo> =
                jira::status_todos(&config.jira.status_todos, issue, cache.myself.as_ref(), now)
                    .into_iter()
                    .filter(|t| !todo_state.is_handled(&project.id, &key, t))
                    .collect();
            if due.is_empty() {
                continue;
            }
            let todos: Vec<crate::todos::Todo> = due
                .iter()
                .map(|t| crate::todos::Todo {
                    text: t.text.clone(),
                    created: today.clone(),
                    extra: vec![("jira".into(), key.clone())],
                    ..Default::default()
                })
                .collect();
            match store.add_link_todos(&project.id, &url, &todos) {
                Ok(n) => {
                    added += n;
                    for t in &due {
                        todo_state.mark_handled(&project.id, &key, t, now);
                    }
                    changed = true;
                }
                Err(e) => crate::log::warn(
                    "jira",
                    &format!("adding status todos of {key} to {}: {e:#}", project.id),
                ),
            }
        }
    }
    if changed && let Err(e) = todo_state.save(&state.home.jira_todos_file()) {
        crate::log::warn("jira", &format!("saving the JIRA todo state: {e:#}"));
    }
    added
}

/// Forgets the status todos of issues that projects no longer link (a link
/// added again gets its todos again). Callers hold the write lock.
async fn forget_unlinked_jira_todos(state: &AppState, config: &Config, projects: &[Project]) {
    // Without a JIRA server, no link counts as one: keep everything.
    if config.jira.base_url.trim().is_empty() {
        return;
    }
    let linked: Vec<(String, Vec<String>)> = projects
        .iter()
        .map(|p| {
            let keys = jira_links(config, p).into_iter().map(|(k, _)| k).collect();
            (p.id.clone(), keys)
        })
        .collect();
    let mut todo_state = state.jira_todos.write().await;
    let is_linked = |project: &str, key: &str| {
        linked
            .iter()
            .any(|(id, keys)| id == project && keys.iter().any(|k| k == key))
    };
    if todo_state.forget_except(&is_linked)
        && let Err(e) = todo_state.save(&state.home.jira_todos_file())
    {
        crate::log::warn("jira", &format!("saving the JIRA todo state: {e:#}"));
    }
}

/// Slack threads: monitored ones every polling interval (new todos), others
/// only while they lack a title or authors.
async fn refresh_slack(
    state: &AppState,
    config: &Config,
    store: &Store,
    scan: &crate::store::Scan,
) -> Result<()> {
    if slack::setup_problem(&state.home, &config.slack).is_some() {
        return Ok(());
    }
    let max_age = u64::from(config.slack.poll_minutes) * 60;
    let now = now_secs();
    let mut targets: BTreeMap<String, Vec<String>> = BTreeMap::new();
    {
        let slack_state = state.slack_state.read().await;
        for project in scan.projects.iter().filter(|p| !p.archived) {
            for link in project.links.iter().filter(|l| l.kind == "slack") {
                let incomplete = link.title.is_empty() || link.authors.is_empty();
                if !link.monitor && !incomplete {
                    continue;
                }
                let due = slack_state
                    .threads
                    .get(&link.url)
                    .is_none_or(|t| now.saturating_sub(t.fetched_at) >= max_age);
                if !due {
                    continue;
                }
                let entry = targets.entry(link.url.clone()).or_default();
                if link.monitor && !entry.contains(&project.id) {
                    entry.push(project.id.clone());
                }
            }
        }
    }
    if !targets.is_empty() {
        refresh_threads(state, store, targets).await?;
    }
    Ok(())
}

/// Wiki pages are fetched for links without a title or authors (once per
/// refresh interval, so failing pages are not hammered).
async fn fetch_missing_pages(
    state: &AppState,
    config: &Config,
    scan: &crate::store::Scan,
) -> Result<()> {
    let Some(client) = wiki::client(&state.home, &config.wiki, &config.jira) else {
        return Ok(());
    };
    let max_age = u64::from(config.jira.refresh_minutes) * 60;
    let now = now_secs();
    let mut urls: Vec<String> = Vec::new();
    {
        let cache = state.wiki_cache.read().await;
        for link in scan
            .projects
            .iter()
            .filter(|p| !p.archived)
            .flat_map(|p| &p.links)
        {
            let incomplete = link.title.is_empty() || link.authors.is_empty();
            if link.kind != "wiki"
                || !incomplete
                || !wiki::is_configured_host(&config.wiki, &link.url)
            {
                continue;
            }
            let due = cache
                .pages
                .get(&link.url)
                .is_none_or(|p| now.saturating_sub(p.fetched_at) >= max_age);
            if due && !urls.contains(&link.url) {
                urls.push(link.url.clone());
            }
        }
    }
    if !urls.is_empty() {
        refresh_pages(state, client, urls).await?;
    }
    Ok(())
}

async fn refresh_stale_issues(
    state: &AppState,
    config: &Config,
    scan: &crate::store::Scan,
) -> Result<()> {
    let Some(client) = jira::client(&state.home, &config.jira) else {
        return Ok(());
    };
    let max_age = u64::from(config.jira.refresh_minutes) * 60;
    let now = now_secs();
    let mut keys: Vec<String> = Vec::new();
    {
        let cache = state.jira_cache.read().await;
        for link in scan
            .projects
            .iter()
            .filter(|p| !p.archived)
            .flat_map(|p| &p.links)
        {
            if link.kind != "jira" || !jira::is_configured_host(&config.jira, &link.url) {
                continue;
            }
            let Some(key) = jira::issue_key(&link.url) else {
                continue;
            };
            let stale = cache
                .issues
                .get(&key)
                .is_none_or(|i| now.saturating_sub(i.fetched_at) >= max_age);
            if stale && !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    if !keys.is_empty() {
        refresh_issues(state, client, keys).await?;
    }
    Ok(())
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
    new.jira.people_fields = clean_list(new.jira.people_fields);
    for rule in &mut new.jira.date_fields {
        rule.project = rule.project.trim().to_ascii_uppercase();
        rule.field = rule.field.trim().to_string();
        rule.label = rule.label.trim().to_string();
    }
    new.jira
        .date_fields
        .retain(|r| !r.project.is_empty() || !r.field.is_empty());
    for rule in &mut new.jira.status_todos {
        rule.project = rule.project.trim().to_ascii_uppercase();
        rule.status = rule.status.trim().to_string();
        rule.text = rule.text.trim().to_string();
    }
    new.jira
        .status_todos
        .retain(|r| !r.project.is_empty() || !r.status.is_empty() || !r.text.is_empty());
    new.slack.todo_reactions = clean_list(
        new.slack
            .todo_reactions
            .iter()
            .map(|r| r.trim().trim_matches(':').to_string())
            .collect(),
    );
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
    // Other fields to fetch: cached issues are refreshed in the next round
    // (within a minute) instead of after the refresh interval.
    if new.jira.date_field_names() != old.jira.date_field_names()
        || new.jira.people_fields != old.jira.people_fields
        || new.jira.status_todos != old.jira.status_todos
    {
        let mut cache = state.jira_cache.write().await;
        for issue in cache.issues.values_mut() {
            issue.fetched_at = 0;
        }
        if let Err(e) = cache.save(&state.home.jira_cache_file()) {
            crate::log::warn("jira", &format!("saving the JIRA cache: {e:#}"));
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slack_first_checks_and_old_reactions() {
        let url = "https://acme.slack.com/archives/C1";
        // The first check looks back as far as mention todos are shown.
        let mut config = crate::config::SlackConfig::default();
        assert_eq!(slack_lookback_start(&config, 100 * 86_400), 86 * 86_400);
        config.hide_mentions_after_days = 0;
        assert_eq!(slack_lookback_start(&config, 100 * 86_400), 0);

        let mut slack_state = slack::State::default();
        assert!(first_slack_check(&slack_state, url));
        slack_state.threads.insert(
            url.into(),
            slack::Thread {
                fetched_at: 1,
                ..Default::default()
            },
        );
        // Fetched, but not monitored.
        assert!(first_slack_check(&slack_state, url));
        slack_state.threads.get_mut(url).unwrap().monitored = true;
        assert!(!first_slack_check(&slack_state, url));
        // Earlier versions: a conversation check ended, or todos were added.
        let mut old = slack::State::default();
        old.threads.insert(
            url.into(),
            slack::Thread {
                fetched_at: 1,
                checked_until: "1.1".into(),
                ..Default::default()
            },
        );
        assert!(!first_slack_check(&old, url));
        let mut old = slack::State::default();
        old.mark_handled(url, "1.1", 1);
        assert!(!first_slack_check(&old, url));

        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().to_path_buf(), Vec::new(), "_Archive".into());
        store
            .create(crate::store::ProjectInput {
                title: "X".into(),
                links: vec![crate::store::LinkDto {
                    url: url.into(),
                    kind: "slack".into(),
                    monitor: true,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let message = |ts: &str| slack::TodoMessage {
            ts: ts.into(),
            text: format!("message {ts}"),
            permalink: format!("{url}/p{ts}"),
            context: String::new(),
        };
        let fetched =
            |todos: Vec<slack::TodoMessage>, reacted: &[&str], complete: bool| slack::Fetched {
                thread: Default::default(),
                todo_messages: todos,
                people: Vec::new(),
                reacted: reacted.iter().map(|s| s.to_string()).collect(),
                reactions_complete: complete,
                too_old: vec!["1.1".into()],
            };
        let mut slack_state = slack::State::default();
        let projects = vec!["X".to_string()];
        // First check: the old reaction is handled without a todo.
        let first = fetched(vec![message("9.1")], &["1.1", "9.1"], true);
        assert_eq!(
            apply_slack_todos(&mut slack_state, &store, url, &projects, &first),
            1
        );
        assert!(slack_state.is_handled(url, "1.1"));
        let todos = &store.load("X").unwrap().links[0].todos;
        assert_eq!(todos.len(), 1);
        // Reactions missing from an incomplete list are not forgotten (their
        // todos would come back).
        let later = fetched(vec![message("9.1")], &[], false);
        assert_eq!(
            apply_slack_todos(&mut slack_state, &store, url, &projects, &later),
            0
        );
        assert!(slack_state.is_handled(url, "1.1"));
        assert!(slack_state.is_handled(url, "9.1"));
        // From a complete list they are: the reactions were removed.
        let later = slack::Fetched {
            too_old: Vec::new(),
            ..fetched(Vec::new(), &[], true)
        };
        apply_slack_todos(&mut slack_state, &store, url, &projects, &later);
        assert!(!slack_state.is_handled(url, "1.1"));
        assert!(!slack_state.is_handled(url, "9.1"));
    }

    #[test]
    fn kinds_of_configured_servers() {
        let mut config = Config::default();
        config.jira.base_url = "https://issues.example.com".into();
        config.wiki.base_url = "https://acme.atlassian.net/wiki/".into();
        let kind = |url: &str| configured_kind(&config, url);
        assert_eq!(kind("https://issues.example.com/browse/AB-1"), Some("jira"));
        assert_eq!(
            kind("https://issues.example.com/secure/Dashboard.jspa"),
            None
        );
        assert_eq!(
            kind("https://acme.atlassian.net/wiki/spaces/X/pages/1/T"),
            Some("wiki")
        );
        assert_eq!(kind("https://acme.atlassian.net/browse/AB-1"), None);
        assert_eq!(kind("https://example.com"), None);
    }
}
