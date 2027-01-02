use crate::folders::{self, Folders};
use crate::{agent, jobs, receipts};
use axum::{
    Json, Router,
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    error::Error,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct App {
    session: String,
    pub(crate) folders: Folders,
    pub(crate) demo_dir: PathBuf,
    pub(crate) pending: agent::PendingRuns,
    pub(crate) db: Arc<Mutex<Connection>>,
    pub(crate) client: reqwest::Client,
}

#[derive(Deserialize, Serialize)]
struct Workspace {
    revision: i64,
    active: String,
    profiles: Vec<Profile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    threads: Vec<Thread>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_thread: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_connection: Option<ModelConnection>,
}

#[derive(Deserialize, Serialize)]
struct ModelConnection {
    base_url: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools: Option<bool>,
}

#[derive(Deserialize, Serialize)]
struct Profile {
    id: String,
    name: String,
    instruction: String,
    messages: Vec<Message>,
}

#[derive(Deserialize, Serialize)]
struct Thread {
    id: String,
    profile_id: String,
    messages: Vec<Message>,
}

#[derive(Deserialize, Serialize)]
struct Message {
    role: Role,
    content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<ToolReceipt>,
}

#[derive(Deserialize, Serialize)]
struct ToolReceipt {
    copied: usize,
    skipped: usize,
    failed: usize,
    files: Vec<String>,
    output_id: Option<Uuid>,
    #[serde(default)]
    can_undo: bool,
}

pub(crate) fn remember_output(db: &Connection, folder: &std::path::Path) -> Option<Uuid> {
    let id = Uuid::new_v4();
    let folder = std::path::absolute(folder).ok()?;
    let canonical = folder.canonicalize().ok()?;
    if !canonical.is_dir() {
        return None;
    }
    db.execute(
        "INSERT INTO receipt_folders (id, path, canonical_path) VALUES (?1, ?2, ?3)",
        rusqlite::params![id.to_string(), folder.to_str()?, canonical.to_str()?],
    )
    .ok()?;
    Some(id)
}

#[cfg(any(windows, test))]
pub(crate) fn receipt_output(db: &Connection, id: Uuid) -> Option<PathBuf> {
    let (path, canonical): (String, String) = db
        .query_row(
            "SELECT path, canonical_path FROM receipt_folders WHERE id = ?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    let path = PathBuf::from(path);
    let canonical = PathBuf::from(canonical);
    (canonical.is_dir() && path.canonicalize().ok()? == canonical).then_some(path)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    User,
    Assistant,
}

#[derive(Deserialize)]
pub(crate) struct Chat {
    profile_id: Option<String>,
    job_id: Option<String>,
    base_url: String,
    pub(crate) api_key: String,
    model: String,
    instruction: String,
    messages: Vec<Message>,
}

pub(crate) type ApiError = (StatusCode, &'static str);

pub async fn start(
    path: PathBuf,
    folders: Folders,
) -> Result<(TcpListener, Router, String), Box<dyn Error + Send + Sync>> {
    let mut db = Connection::open(&path)?;
    db.execute_batch(
        "PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS workspace (
           id INTEGER PRIMARY KEY CHECK (id = 1),
           revision INTEGER NOT NULL,
           data TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS receipt_folders (
           id TEXT PRIMARY KEY, path TEXT NOT NULL, canonical_path TEXT NOT NULL
         );",
    )?;
    jobs::migrate(&mut db)?;
    receipts::migrate(&db)?;
    let app = App {
        session: Uuid::new_v4().to_string(),
        folders,
        pending: Default::default(),
        demo_dir: path.with_file_name("Folder Demo"),
        db: Arc::new(Mutex::new(db)),
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(90))
            .build()?,
    };
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    jobs::start_scheduler(&app.db);
    let url = format!("http://{}/#{}", listener.local_addr()?, app.session);
    let api = Router::new()
        .route("/api/workspace", get(workspace).put(save_workspace))
        .route("/api/chat", post(chat))
        .route("/api/jobs", get(jobs::board))
        .route("/api/jobs/{id}", axum::routing::put(jobs::configure))
        .route("/api/jobs/{id}/try", post(jobs::try_once))
        .route("/api/job-runs/{id}/approve", post(jobs::approve))
        .route(
            "/api/receipts/{id}/undo",
            get(receipts::undo_status).post(receipts::undo),
        )
        .route(
            "/api/agents/{id}/rule",
            get(receipts::agent_rule).put(receipts::save_agent_rule),
        )
        .route(
            "/api/jobs/{id}/rule",
            axum::routing::put(receipts::save_job_rule),
        )
        .route("/api/folders/preview", get(preview_folders))
        .route("/api/agent", post(agent::start))
        .route("/api/agent/{id}", post(agent::decide))
        .route("/api/folders", get(folder_paths).post(organize_folders))
        .route("/api/folders/sample", post(sample_folders))
        .route_layer(middleware::from_fn_with_state(app.clone(), authorize));
    let router = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../ui/index.html")) }),
        )
        .route(
            "/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../ui/style.css"),
                )
            }),
        )
        .route(
            "/jobs.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../ui/jobs.js"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../ui/app.js"),
                )
            }),
        )
        .merge(api)
        .layer(middleware::from_fn(response_headers))
        .with_state(app);
    Ok((listener, router, url))
}

async fn response_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'".parse().unwrap(),
    );
    response
}

async fn authorize(State(app): State<App>, request: Request, next: Next) -> Response {
    if request
        .headers()
        .get("x-openkait-session")
        .and_then(|value| value.to_str().ok())
        != Some(app.session.as_str())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(request).await
}

fn database_error(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Workspace database: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not access the workspace.",
    )
}

async fn workspace(State(app): State<App>) -> Result<Json<Option<Workspace>>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let db = app.db.lock().map_err(database_error)?;
        let saved: Option<String> = db
            .query_row("SELECT data FROM workspace WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(database_error)?;
        saved
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map(Json)
            .map_err(database_error)
    })
    .await
    .map_err(database_error)?
}

async fn save_workspace(
    State(app): State<App>,
    Json(workspace): Json<Workspace>,
) -> Result<StatusCode, ApiError> {
    if !workspace
        .profiles
        .iter()
        .any(|profile| profile.id == workspace.active)
    {
        return Err((StatusCode::BAD_REQUEST, "Select a valid agent."));
    }
    if !workspace.threads.is_empty()
        && (!workspace.threads.iter().any(|thread| {
            Some(&thread.id) == workspace.active_thread.as_ref()
                && thread.profile_id == workspace.active
        }) || workspace.threads.iter().any(|thread| {
            !workspace
                .profiles
                .iter()
                .any(|profile| profile.id == thread.profile_id)
        }))
    {
        return Err((StatusCode::BAD_REQUEST, "Select a valid conversation."));
    }
    tokio::task::spawn_blocking(move || {
        let mut workspace = workspace;
        let revision = workspace.revision;
        workspace.revision = revision
            .checked_add(1)
            .filter(|next| *next > 0)
            .ok_or((StatusCode::BAD_REQUEST, "Invalid workspace revision."))?;
        let data = serde_json::to_string(&workspace).map_err(database_error)?;
        let db = app.db.lock().map_err(database_error)?;
        let changes = if revision == 0 {
            db.execute(
                "INSERT INTO workspace (id, revision, data) VALUES (1, 1, ?1)
                 ON CONFLICT(id) DO NOTHING",
                [data],
            )
        } else {
            db.execute(
                "UPDATE workspace SET data = ?1, revision = revision + 1
                 WHERE id = 1 AND revision = ?2",
                rusqlite::params![data, revision],
            )
        }
        .map_err(database_error)?;
        if changes == 0 {
            return Err((
                StatusCode::CONFLICT,
                "The workspace changed in another window. Reopen to load the latest version.",
            ));
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(database_error)?
}

async fn folder_paths(State(app): State<App>) -> Json<folders::Paths> {
    Json(app.folders.paths())
}

#[derive(Deserialize)]
pub(crate) struct FolderRevision {
    revision: String,
}

pub(crate) fn selected_preview(paths: folders::Paths) -> Result<folders::Preview, ApiError> {
    let (Some(source), Some(output)) = (paths.source, paths.output) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Choose an input and output folder.",
        ));
    };
    folders::preview(&source, &output).map_err(folder_error)
}

async fn preview_folders(
    State(app): State<App>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let plan = if query.get("sample").is_some_and(|sample| sample == "true") {
            folders::sample_preview()
        } else {
            selected_preview(app.folders.paths())?
        };
        Ok(Json(json!({"plan": plan, "revision": plan.revision()})))
    })
    .await
    .map_err(folder_error)?
}

pub(crate) fn verify_preview(plan: &folders::Preview, revision: &str) -> Result<(), ApiError> {
    if plan.revision() != revision {
        return Err((
            StatusCode::CONFLICT,
            "The folders changed. Review the updated preview first.",
        ));
    }
    Ok(())
}

async fn organize_folders(
    State(app): State<App>,
    Json(input): Json<FolderRevision>,
) -> Result<Json<folders::Report>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let plan = selected_preview(app.folders.paths())?;
        verify_preview(&plan, &input.revision)?;
        let mut report = folders::organize_preview(plan).map_err(folder_error)?;
        if let Ok(db) = app.db.lock() {
            receipts::remember(&db, &mut report);
        }
        Ok(Json(report))
    })
    .await
    .map_err(folder_error)?
}

async fn sample_folders(State(app): State<App>) -> Result<Json<folders::Report>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let mut report = folders::sample(&app.demo_dir).map_err(folder_error)?;
        if let Ok(db) = app.db.lock() {
            receipts::remember(&db, &mut report);
        }
        Ok(Json(report))
    })
    .await
    .map_err(folder_error)?
}

fn folder_error(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Folder organizer: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not read or write the folder. Check its permissions.",
    )
}

impl Chat {
    pub(crate) async fn apply_rule(&mut self, app: &App) -> Result<(), ApiError> {
        if let Some(id) = self.profile_id.take()
            && let Some(rule) = receipts::load_agent_rule(app.db.clone(), id).await?
        {
            self.instruction
                .push_str("\n\nSaved rule for this agent:\n");
            self.instruction.push_str(&rule);
        }
        if let Some(id) = self.job_id.take()
            && let Some(rule) = receipts::load_job_rule(app.db.clone(), id).await?
        {
            self.instruction.push_str("\n\nSaved rule for this job:\n");
            self.instruction.push_str(&rule);
        }
        Ok(())
    }

    pub(crate) fn into_request(
        self,
    ) -> Result<(reqwest::Url, String, Vec<serde_json::Value>), ApiError> {
        let bad_url = (
            StatusCode::BAD_REQUEST,
            "Use an HTTPS provider URL or local HTTP.",
        );
        let mut endpoint = reqwest::Url::parse(self.base_url.trim()).map_err(|_| bad_url)?;
        let loopback = matches!(
            endpoint.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        if !(endpoint.scheme() == "https" || endpoint.scheme() == "http" && loopback)
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(bad_url);
        }
        endpoint
            .path_segments_mut()
            .map_err(|_| bad_url)?
            .pop_if_empty()
            .extend(["chat", "completions"]);
        if self.model.trim().is_empty() || self.messages.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "Enter a model and a message."));
        }
        let mut messages = vec![json!({"role": "system", "content": self.instruction})];
        messages.extend(
            self.messages
                .into_iter()
                .filter(|message| message.local_only != Some(true))
                .map(|message| json!({"role":message.role, "content":message.content})),
        );
        Ok((endpoint, self.model.trim().to_owned(), messages))
    }
}

async fn chat(State(app): State<App>, Json(mut chat): Json<Chat>) -> Result<Response, ApiError> {
    chat.apply_rule(&app).await?;
    let api_key = chat.api_key.clone();
    let (endpoint, model, messages) = chat.into_request()?;
    let provider = provider(
        &app.client,
        endpoint,
        &api_key,
        json!({
            "model": model,
            "messages": messages,
            "stream": true
        }),
    )
    .await?;
    Ok((
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(provider.bytes_stream()),
    )
        .into_response())
}

pub(crate) async fn provider(
    client: &reqwest::Client,
    endpoint: reqwest::Url,
    api_key: &str,
    body: serde_json::Value,
) -> Result<reqwest::Response, ApiError> {
    let mut request = client.post(endpoint).json(&body);
    if !api_key.trim().is_empty() {
        request = request.bearer_auth(api_key.trim());
    }
    let provider = request.send().await.map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Could not reach the model provider.",
        )
    })?;
    match provider.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err((
                StatusCode::BAD_GATEWAY,
                "The provider rejected the API key.",
            ));
        }
        StatusCode::TOO_MANY_REQUESTS => {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "The provider is rate-limiting requests.",
            ));
        }
        _ => {
            return Err((
                StatusCode::BAD_GATEWAY,
                "The provider rejected the request. Check the URL and model.",
            ));
        }
    }
    if !provider
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"))
    {
        return Err((
            StatusCode::BAD_GATEWAY,
            "The provider did not return a chat stream.",
        ));
    }
    Ok(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn workspace_requires_a_session_and_rejects_stale_saves() {
        let (listener, router, url) = start(PathBuf::from(":memory:"), Folders::default())
            .await
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (origin, token) = url.split_once('#').unwrap();
        let endpoint = format!("{origin}api/workspace");
        let client = reqwest::Client::new();
        let request = || client.put(&endpoint).header("x-openkait-session", token);
        let data = json!({
            "revision": 0,
            "active": "sales",
            "profiles": [{
                "id": "sales", "name": "Sales", "instruction": "Draft a reply",
                "messages": [{"role": "user", "content": "Hello"}]
            }]
        });

        assert_eq!(
            client.get(&endpoint).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            request().json(&data).send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            request().json(&data).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
        let saved: serde_json::Value = client
            .get(&endpoint)
            .header("x-openkait-session", token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(saved["revision"], 1);
        assert_eq!(saved["profiles"], data["profiles"]);
        server.abort();
    }
}
