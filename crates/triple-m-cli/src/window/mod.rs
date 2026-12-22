//! `triple-m window`: the agent in a browser window, for people who do not use a terminal.
//!
//! A small server on this computer only. The threats and the defences are written down in
//! docs/superpowers/specs/2026-12-22-proof-and-window-design.md; the tests at the end check them.

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use triple_m_core::actions::Mutation;
use triple_m_core::agent::{AgentConfig, AgentEvent, GOAL_LIMIT_BYTES, MAX_AGENT_STEPS};
use triple_m_core::proof::{find_check, run_proven, toggle, ProvenOutcome, Receipt};
use triple_m_core::secrets::strip_controls;
use triple_m_core::services::{service, ServiceClient, SERVICES};
use triple_m_core::{client_from_settings, snapshot, CoreError, ModelClient};

const PAGE: &str = include_str!("index.html");
const SCRIPT: &str = include_str!("app.js");
const STYLE: &str = include_str!("app.css");

/// Every request except the page itself must carry the key in this header.
const KEY_HEADER: &str = "x-triple-m-key";
/// Only this page's own script and style may run or load, and nobody may frame it.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const MAX_BODY_BYTES: usize = 16 * 1024;
/// The most lines of the conversation kept for the page.
const MAX_LINES: usize = 400;
const MAX_FOLDERS: usize = 500;
const STEPS: usize = 20;
/// It stops by itself when no page has asked for anything for this long.
const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);

/// Makes the model client. The argument is a Groq key saved in this window, if there is one.
type MakeClient = Box<
    dyn Fn(&HashMap<&'static str, String>) -> Result<Box<dyn ModelClient>, CoreError> + Send + Sync,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Look,
    Ask,
    Auto,
}

/// One line of the conversation, as the page shows it.
#[derive(Debug, Clone, Serialize)]
struct Line {
    n: u64,
    /// `you`, `agent`, `step`, `problem` or `note`.
    kind: &'static str,
    text: String,
}

/// A change waiting for a yes or a no.
#[derive(Debug, Clone, Serialize)]
struct Question {
    id: u64,
    title: String,
    detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Yes,
    No,
    All,
}

struct Inner {
    project: Option<PathBuf>,
    mode: Mode,
    running: bool,
    /// "Yes to everything" was pressed. It lasts for one job.
    allow_all: bool,
    lines: VecDeque<Line>,
    count: u64,
    question: Option<Question>,
    answer: Option<Answer>,
    receipt: Option<Receipt>,
    history: Vec<String>,
    /// The model chosen in this window, on top of the settings it started with.
    settings: HashMap<&'static str, String>,
    entry_code: Option<String>,
    last_seen: Instant,
}

struct App {
    key: String,
    port: u16,
    inner: Mutex<Inner>,
    answered: Condvar,
    stop: Arc<AtomicBool>,
    make_client: MakeClient,
    /// Where the last project and its receipt are kept, so Undo is still there tomorrow. It is in
    /// your settings folder, not in the project: a project you downloaded must not bring its own.
    memory: Option<PathBuf>,
}

/// What is kept between two starts of the window.
#[derive(Serialize, Deserialize)]
struct Memory {
    project: PathBuf,
    receipt: Option<Receipt>,
}

/// Marks a job as over even if it panics or the page goes away, so the window is never stuck.
struct Over(Shared);

impl Drop for Over {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.running = false;
        inner.question = None;
    }
}

type Shared = Arc<App>;

impl App {
    fn new(
        port: u16,
        project: Option<PathBuf>,
        memory: Option<PathBuf>,
        make_client: MakeClient,
    ) -> Result<Self> {
        let last: Option<Memory> = memory
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .filter(|last: &Memory| check_project(&last.project).is_ok());
        let project = project.or_else(|| last.as_ref().map(|l| l.project.clone()));
        let receipt = last
            .filter(|l| Some(&l.project) == project.as_ref())
            .and_then(|l| l.receipt);
        Ok(Self {
            key: random_text()?,
            port,
            inner: Mutex::new(Inner {
                project,
                mode: Mode::Ask,
                running: false,
                allow_all: false,
                lines: VecDeque::new(),
                count: 0,
                question: None,
                answer: None,
                receipt,
                history: Vec::new(),
                settings: HashMap::new(),
                entry_code: Some(random_text()?),
                last_seen: Instant::now(),
            }),
            answered: Condvar::new(),
            stop: Arc::new(AtomicBool::new(false)),
            make_client,
            memory,
        })
    }

    /// Keeps the project and its receipt for the next start. Without it only convenience is lost.
    fn remember(&self) {
        let last = {
            let inner = self.lock();
            let Some(project) = inner.project.clone() else {
                return;
            };
            Memory {
                project,
                receipt: inner.receipt.clone(),
            }
        };
        let (Some(path), Ok(text)) = (&self.memory, serde_json::to_string(&last)) else {
            return;
        };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        if let Err(e) = std::fs::write(path, text) {
            tracing::warn!("the last project was not remembered: {e}");
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn say(&self, kind: &'static str, text: impl AsRef<str>) {
        let text = strip_controls(text.as_ref());
        let mut inner = self.lock();
        inner.count += 1;
        let n = inner.count;
        inner.lines.push_back(Line { n, kind, text });
        while inner.lines.len() > MAX_LINES {
            inner.lines.pop_front();
        }
    }

    /// Shows a change on the page and waits for the answer. Stopping the run counts as no.
    fn ask(&self, mutation: &Mutation) -> bool {
        let mut inner = self.lock();
        if inner.mode == Mode::Auto || inner.allow_all {
            return true;
        }
        let is_check = matches!(mutation, Mutation::Run { command } if inner
            .project
            .as_deref()
            .and_then(find_check)
            .is_some_and(|check| check.commands.contains(command)));
        inner.count += 1;
        inner.question = Some(Question {
            id: inner.count,
            title: if is_check {
                "Run your project's own tests? This is how I know if something breaks.".to_string()
            } else {
                strip_controls(&title(mutation))
            },
            detail: mutation.describe(),
        });
        inner.answer = None;
        let answer = loop {
            if self.stop.load(Ordering::Relaxed) {
                break Answer::No;
            }
            if let Some(answer) = inner.answer.take() {
                break answer;
            }
            inner = self
                .answered
                .wait_timeout(inner, Duration::from_millis(500))
                .map(|(guard, _)| guard)
                .unwrap_or_else(|p| p.into_inner().0);
        };
        inner.question = None;
        if answer == Answer::All {
            inner.allow_all = true;
        }
        answer != Answer::No
    }
}

/// 256 random bits as text, for the key and the one-time code.
fn random_text() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compares without stopping at the first difference, so timing tells nothing.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn title(mutation: &Mutation) -> String {
    match mutation {
        Mutation::Write { path, .. } => format!("Write the file {path}?"),
        Mutation::Replace { path, .. } => format!("Change part of {path}?"),
        Mutation::Delete { path } => format!("Delete {path}?"),
        Mutation::Run { command } => format!("Run {}?", command.join(" ")),
    }
}

/// What a tool does, in words for someone who has never seen it.
fn step_text(tool: &str, input: &str) -> String {
    let what = match tool {
        "list_files" => "Looking at what is in the project",
        "read_file" => "Reading",
        "write_file" => "Writing",
        "replace_text" => "Changing",
        "delete_path" => "Deleting",
        "run_command" => "Running",
        "changed_files" | "read_diff" => "Looking at recent changes",
        "read_rules" | "rules_check" | "check_written_rules" => "Checking the project's rules",
        "dependency_check" => "Checking that packages are real",
        "review_change" => "Getting a second opinion on the change",
        "explain_change" => "Working out what the change does",
        other => return format!("Using {other} {input}").trim_end().to_string(),
    };
    match tool {
        "read_file" | "write_file" | "replace_text" | "delete_path" | "run_command" => {
            format!("{what} {input}").trim_end().to_string()
        }
        _ => what.to_string(),
    }
}

/// A folder that may be used as a project, or the reason it may not. The home folder and what is
/// above it are refused: a snapshot would copy everything you have.
fn check_project(path: &Path) -> Result<PathBuf, String> {
    let full = std::path::absolute(path).map_err(|e| format!("That folder cannot be used: {e}"))?;
    let real = full
        .canonicalize()
        .map_err(|_| "That folder does not exist.".to_string())?;
    if !real.is_dir() {
        return Err("That is not a folder.".to_string());
    }
    let home = home().and_then(|h| h.canonicalize().ok());
    if real.parent().is_none() || home.as_ref().is_some_and(|h| h.starts_with(&real)) {
        return Err("Choose the folder of one project, not your whole home folder or disk.".into());
    }
    let shared = [
        "Documents",
        "Desktop",
        "Downloads",
        "Pictures",
        "Music",
        "Movies",
        "Videos",
        "Library",
        "AppData",
        "OneDrive",
    ];
    if home.is_some_and(|h| shared.iter().any(|name| h.join(name) == real)) {
        return Err("This folder holds many different things. Open one folder inside it.".into());
    }
    Ok(full)
}

fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn router(app: Shared) -> Router {
    let private = Router::new()
        .route("/api/state", get(state))
        .route("/api/goal", post(goal))
        .route("/api/answer", post(answer))
        .route("/api/stop", post(stop))
        .route("/api/mode", post(mode))
        .route("/api/undo", post(undo))
        .route("/api/folders", post(folders))
        .route("/api/project", post(project))
        .route("/api/model", post(choose_model))
        .route_layer(middleware::from_fn_with_state(app.clone(), need_key));
    Router::new()
        .route("/", get(|| page("text/html; charset=utf-8", PAGE)))
        .route(
            "/app.js",
            get(|| page("text/javascript; charset=utf-8", SCRIPT)),
        )
        .route("/app.css", get(|| page("text/css; charset=utf-8", STYLE)))
        .route("/api/enter", post(enter))
        .merge(private)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(app.clone(), only_this_page))
        .with_state(app)
}

async fn page(kind: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// Runs before everything: refuses requests that were addressed to another name (DNS rebinding)
/// or sent by another website, and puts the safety headers on every answer.
async fn only_this_page(State(app): State<Shared>, request: Request, next: Next) -> Response {
    let mut response = if comes_from_here(request.headers(), request.method(), app.port) {
        next.run(request).await
    } else {
        read_to_end(request).await;
        refuse(
            StatusCode::FORBIDDEN,
            "This request did not come from the Triple M window.",
        )
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// Takes in the rest of a request that is about to be refused, up to the size limit. Without this
/// the connection is dropped and the page never sees the reason.
async fn read_to_end(request: Request) {
    let _ = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES).await;
}

fn comes_from_here(headers: &HeaderMap, method: &Method, port: u16) -> bool {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    let host = format!("127.0.0.1:{port}");
    if text(header::HOST) != Some(host.as_str()) {
        return false;
    }
    match text(header::ORIGIN) {
        Some(origin) => origin == format!("http://{host}"),
        // Browsers send Origin with every POST. A plain page load has none.
        None => !headers.contains_key(header::ORIGIN) && (method == Method::GET || cfg!(test)),
    }
}

async fn need_key(State(app): State<Shared>, request: Request, next: Next) -> Response {
    let given = request
        .headers()
        .get(KEY_HEADER)
        .and_then(|v| v.to_str().ok());
    if !given.is_some_and(|g| same(g, &app.key)) {
        read_to_end(request).await;
        return refuse(
            StatusCode::UNAUTHORIZED,
            "This page is no longer connected. Open Triple M again from its icon.",
        );
    }
    app.lock().last_seen = Instant::now();
    next.run(request).await
}

#[derive(Deserialize)]
struct Enter {
    code: String,
}

/// Swaps the one-time code from the link for the key. The code works once.
async fn enter(State(app): State<Shared>, Json(body): Json<Enter>) -> Response {
    let mut inner = app.lock();
    let good = inner
        .entry_code
        .as_deref()
        .is_some_and(|code| same(code, &body.code));
    if !good {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "Triple M is already open in another tab. If you closed it, open Triple M again from its icon.",
        );
    }
    inner.entry_code = None;
    inner.last_seen = Instant::now();
    Json(json!({ "key": app.key })).into_response()
}

async fn state(State(app): State<Shared>) -> Json<Value> {
    let inner = app.lock();
    let ready = (app.make_client)(&inner.settings);
    let model = ready.as_ref().ok().map(|c| c.provider().to_string());
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "project": inner.project.as_ref().map(|p| p.display().to_string()),
        "mode": inner.mode,
        "running": inner.running,
        "ready": ready.is_ok(),
        "model_name": ready.as_ref().ok().map(|c| c.model_name().to_string()),
        "model_label": model.as_deref().and_then(service).map(|s| s.label),
        "model": model,
        "services": SERVICES.iter().map(|s| json!({
            "name": s.name,
            "label": s.label,
            "notice": s.notice,
            "needs_key": s.key_setting.is_some(),
        })).collect::<Vec<_>>(),
        "why_not_ready": ready.err().map(|e| e.to_string()),
        "lines": inner.lines,
        "question": inner.question,
        "receipt": inner.receipt,
        "check": inner.project.as_deref().and_then(find_check).map(|c| c.label()),
    }))
}

#[derive(Deserialize)]
struct Goal {
    text: String,
    /// Only look, for this one job, whatever the setting says.
    #[serde(default)]
    look: bool,
}

async fn goal(State(app): State<Shared>, Json(body): Json<Goal>) -> Response {
    let text = body.text.trim().to_string();
    if text.is_empty() || text.len() > GOAL_LIMIT_BYTES {
        return refuse(
            StatusCode::BAD_REQUEST,
            &format!("Write what you want in up to {GOAL_LIMIT_BYTES} letters."),
        );
    }
    let (root, client) = {
        let mut inner = app.lock();
        if inner.running {
            return refuse(StatusCode::CONFLICT, "It is still working on the last one.");
        }
        let Some(root) = inner.project.clone() else {
            return refuse(StatusCode::BAD_REQUEST, "Choose a project folder first.");
        };
        let client = match (app.make_client)(&inner.settings) {
            Ok(client) => client,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, &e.to_string()),
        };
        inner.running = true;
        inner.allow_all = false;
        inner.receipt = None;
        (root, client)
    };
    app.stop.store(false, Ordering::Relaxed);
    app.say("you", &text);
    std::thread::spawn(move || {
        let over = Over(app);
        work(&over.0, &root, &text, body.look, client.as_ref());
        over.0.remember();
    });
    Json(json!({})).into_response()
}

/// Turns the network's own words into something a person can act on.
fn plain_reason(text: &str) -> String {
    let lower = text.to_lowercase();
    if [
        "failed to lookup",
        "dns",
        "network is unreachable",
        "could not reach",
    ]
    .iter()
    .any(|sign| lower.contains(sign))
    {
        "the AI model could not be reached. Check your internet connection, then try again."
            .to_string()
    } else {
        text.to_string()
    }
}

fn work(app: &App, root: &Path, goal: &str, look: bool, client: &dyn ModelClient) {
    let (mode, conversation) = {
        let inner = app.lock();
        let mode = if look { Mode::Look } else { inner.mode };
        (mode, inner.history.join("\n"))
    };
    let config = AgentConfig {
        max_steps: if mode == Mode::Look {
            MAX_AGENT_STEPS
        } else {
            STEPS
        },
        friendly: true,
        conversation,
        cancel: Some(app.stop.clone()),
        ..AgentConfig::default()
    };
    let mut approve = |mutation: &Mutation| {
        let allowed = app.ask(mutation);
        if !allowed {
            app.say("note", "You said no to that change.");
        }
        allowed
    };
    let mut show = |event: &AgentEvent| match event {
        AgentEvent::Decided { tool, input, .. } => app.say("step", step_text(tool, input)),
        AgentEvent::Observed {
            failed: true,
            reason,
            ..
        } => app.say("problem", format!("That did not work: {reason}")),
        AgentEvent::Waiting { seconds } => app.say(
            "note",
            format!("The free AI model needs a break. Trying again in {seconds} seconds."),
        ),
        AgentEvent::ProviderChanged { from, to } => app.say(
            "note",
            format!("Switched from {from} to {to}. From here your files go to {to}."),
        ),
        AgentEvent::Snapshotted { .. } => app.say("note", "Saved a copy of your files first."),
        _ => {}
    };
    let approver: Option<triple_m_core::agent::Approver<'_>> = match mode {
        Mode::Look => None,
        _ => Some(&mut approve),
    };
    let ProvenOutcome { outcome, receipt } =
        run_proven(root, goal, client, &config, &mut show, approver);
    if outcome.finished {
        app.say("agent", outcome.report.trim());
    } else {
        let why = plain_reason(outcome.note.as_deref().unwrap_or("it stopped early"));
        if !outcome.steps.is_empty() {
            app.say("agent", outcome.report.trim());
        }
        app.say("problem", format!("It did not finish: {why}"));
    }
    let short = |text: &str, limit: usize| text.chars().take(limit).collect::<String>();
    let measured = receipt
        .as_ref()
        .map(|r| format!("[{}] ", r.summary))
        .unwrap_or_default();
    let mut inner = app.lock();
    inner.history.push(format!(
        "Person: {}\nTriple M: {measured}{}",
        short(goal, 200),
        short(&outcome.report.replace('\n', " "), 300)
    ));
    if inner.history.len() > 3 {
        inner.history.remove(0);
    }
    inner.receipt = receipt;
}

#[derive(Deserialize)]
struct Reply {
    id: u64,
    answer: Answer,
}

async fn answer(State(app): State<Shared>, Json(body): Json<Reply>) -> Response {
    let mut inner = app.lock();
    // An answer counts only for the question it was given to.
    if inner.question.as_ref().map(|q| q.id) != Some(body.id) {
        return refuse(StatusCode::CONFLICT, "That question was already answered.");
    }
    inner.question = None;
    inner.answer = Some(body.answer);
    app.answered.notify_all();
    Json(json!({})).into_response()
}

async fn stop(State(app): State<Shared>) -> Json<Value> {
    app.stop.store(true, Ordering::Relaxed);
    app.answered.notify_all();
    Json(json!({}))
}

#[derive(Deserialize)]
struct SetMode {
    mode: Mode,
}

async fn mode(State(app): State<Shared>, Json(body): Json<SetMode>) -> Response {
    let mut inner = app.lock();
    if inner.running {
        return refuse(
            StatusCode::CONFLICT,
            "Wait until it is done, or stop it first.",
        );
    }
    inner.mode = body.mode;
    Json(json!({})).into_response()
}

/// Undoes the last run, or brings it back when it was undone. Files you changed since are left
/// alone, and the agent's version is kept, so neither can lose work.
async fn undo(State(app): State<Shared>) -> Response {
    let (root, mut receipt) = {
        let mut inner = app.lock();
        if inner.running {
            return refuse(
                StatusCode::CONFLICT,
                "Wait until it is done, or stop it first.",
            );
        }
        let (Some(root), Some(receipt)) = (inner.project.clone(), inner.receipt.clone()) else {
            return refuse(StatusCode::BAD_REQUEST, "There is nothing to undo.");
        };
        inner.running = true;
        (root, receipt)
    };
    // Everything that ends the job is inside it: the page may be reloaded while it runs.
    let over = Over(app);
    let done = tokio::task::spawn_blocking(move || {
        let app = &over.0;
        let left = toggle(&root, &mut receipt, snapshot::DEFAULT_LIMIT_BYTES)?;
        app.lock().receipt = Some(receipt);
        app.remember();
        if !left.is_empty() {
            app.say(
                "note",
                format!(
                    "Left alone, because they were changed since: {}.",
                    left.join(", ")
                ),
            );
        }
        Ok::<(), String>(())
    })
    .await;
    match done {
        Ok(Ok(())) => Json(json!({})).into_response(),
        Ok(Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &e),
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "That did not work."),
    }
}

#[derive(Deserialize)]
struct Folder {
    path: Option<String>,
}

/// The names of the folders inside a folder, for choosing a project. Never files.
async fn folders(Json(body): Json<Folder>) -> Response {
    let Some(start) = body.path.map(PathBuf::from).or_else(home) else {
        return refuse(StatusCode::BAD_REQUEST, "Your home folder was not found.");
    };
    let Ok(start) = std::path::absolute(&start) else {
        return refuse(StatusCode::BAD_REQUEST, "That folder cannot be opened.");
    };
    let Ok(entries) = std::fs::read_dir(&start) else {
        return refuse(StatusCode::BAD_REQUEST, "That folder cannot be opened.");
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.truncate(MAX_FOLDERS);
    let inside: Vec<Value> = names
        .iter()
        .map(|name| json!({ "name": name, "path": start.join(name).display().to_string() }))
        .collect();
    Json(json!({
        "path": start.display().to_string(),
        "parent": start.parent().map(|p| p.display().to_string()),
        "folders": inside,
        "usable": check_project(&start).is_ok(),
    }))
    .into_response()
}

async fn project(State(app): State<Shared>, Json(body): Json<Folder>) -> Response {
    let path = match check_project(Path::new(body.path.as_deref().unwrap_or(""))) {
        Ok(path) => path,
        Err(message) => return refuse(StatusCode::BAD_REQUEST, &message),
    };
    let mut inner = app.lock();
    if inner.running {
        return refuse(
            StatusCode::CONFLICT,
            "Wait until it is done, or stop it first.",
        );
    }
    // The receipt belongs to one project. Choosing the same one again keeps it.
    let same_project = inner.project.as_ref() == Some(&path);
    inner.project = Some(path);
    inner.lines.clear();
    inner.history.clear();
    if !same_project {
        inner.receipt = None;
    }
    drop(inner);
    app.remember();
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
struct NewModel {
    /// `groq`, or the name of a service.
    model: String,
    #[serde(default)]
    key: String,
    /// The person said they understand what this one costs or shares.
    #[serde(default)]
    understood: bool,
}

/// Checks a model and its key, and saves the choice in your own settings file. The key is never
/// sent back to the page.
async fn choose_model(State(app): State<Shared>, Json(body): Json<NewModel>) -> Response {
    let service = service(&body.model);
    if service.is_none() && body.model != "groq" {
        return refuse(StatusCode::BAD_REQUEST, "Choose a model from the list.");
    }
    if service.is_some() && !body.understood {
        return refuse(
            StatusCode::BAD_REQUEST,
            "Read the note, then tick the box to use this model.",
        );
    }
    let key = body.key.trim().to_string();
    let key_name = service.map_or(Some("GROQ_API_KEY"), |s| s.key_setting);
    if key_name.is_some() && !crate::setup::is_plain_key(&key) {
        return refuse(StatusCode::BAD_REQUEST, "That does not look like a key.");
    }
    if triple_m_core::model::local_only() && service.is_none_or(|s| s.name != "local") {
        return refuse(
            StatusCode::BAD_REQUEST,
            "Offline mode is on, so only a model on this computer can be used.",
        );
    }
    {
        let inner = app.lock();
        if inner.running {
            return refuse(
                StatusCode::CONFLICT,
                "Wait until it is done, or stop it first.",
            );
        }
    }
    let mut settings = vec![("TRIPLE_M_PROVIDER", service.map_or("auto", |s| s.name))];
    settings.extend(key_name.map(|name| (name, key.as_str())));
    let settings: Vec<(&'static str, String)> = settings
        .into_iter()
        .map(|(name, value)| (name, value.to_string()))
        .collect();
    let saved = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let get = |name: &str| {
            let new = settings.iter().find(|(n, _)| *n == name);
            new.map(|(_, value)| value.clone())
                .or_else(|| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
        };
        match service {
            Some(service) => ServiceClient::from_settings(service, &get)
                .and_then(|client| client.check())
                .map_err(|e| e.to_string())?,
            None => triple_m_core::model::check_groq_key(&key)?,
        }
        let path = crate::setup::config_path().ok_or("Your settings folder was not found.")?;
        let plain: Vec<(&str, &str)> = settings.iter().map(|(n, v)| (*n, v.as_str())).collect();
        crate::setup::save_settings(&path, &plain).map_err(|e| e.to_string())?;
        Ok(settings)
    })
    .await;
    match saved {
        Ok(Ok(settings)) => {
            app.lock().settings.extend(settings);
            Json(json!({})).into_response()
        }
        Ok(Err(message)) => refuse(StatusCode::BAD_REQUEST, &plain_reason(&message)),
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "That did not work."),
    }
}

/// Opens the page in the default browser. False when that could not be started.
fn open_browser(url: &str) -> bool {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    std::process::Command::new(program)
        .args(args)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// `triple-m window`: serves the page until it is stopped or left alone.
pub fn run(root: Option<PathBuf>, open: bool) -> Result<()> {
    let project = match root {
        Some(root) => match check_project(&root) {
            Ok(path) => Some(path),
            Err(message) => bail!("{}: {message}", root.display()),
        },
        None => None,
    };
    let make: MakeClient = Box::new(|chosen| {
        client_from_settings(|name| {
            let own = chosen.get(name).cloned();
            own.or_else(|| std::env::var(name).ok())
        })
    });
    let memory = crate::setup::config_path().map(|p| p.with_file_name("last-window.json"));
    serve(project, memory, make, |url| {
        println!("Triple M is open in your browser. Keep this window open while you use it.");
        if !open || !open_browser(url) {
            println!("Open this link yourself. It works once:\n  {url}");
        }
        println!("To stop it, press Ctrl+C or close this window.");
    })
}

fn serve(
    project: Option<PathBuf>,
    memory: Option<PathBuf>,
    make: MakeClient,
    ready: impl FnOnce(&str),
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let app = Arc::new(App::new(port, project, memory, make)?);
        let code = app.lock().entry_code.clone().unwrap_or_default();
        ready(&format!("http://127.0.0.1:{port}/#{code}"));
        let watched = app.clone();
        let idle = async move {
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                if watched.lock().last_seen.elapsed() < IDLE_LIMIT {
                    continue;
                }
                // Nobody is there to answer a question or to read the result.
                watched.stop.store(true, Ordering::Relaxed);
                if !watched.lock().running {
                    println!("No page has been open for a while, so Triple M stopped.");
                    break;
                }
            }
        };
        tokio::select! {
            result = async { axum::serve(listener, router(app)).await } => result?,
            () = idle => {}
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests;
