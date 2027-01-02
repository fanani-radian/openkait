use crate::{
    folders::{self, Paths},
    server::{ApiError, App, Chat, provider},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response, Sse, sse::Event},
};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

const TOOL: &str = "organize_pdfs";
const MAX_TOOL_ROUNDS: u8 = 3;
type Events = mpsc::Sender<Result<Event, Infallible>>;
type AgentError = &'static str;

#[derive(Clone, Default)]
pub(crate) struct PendingRuns(Arc<Mutex<HashMap<Uuid, Proposal>>>);

struct Run {
    endpoint: reqwest::Url,
    model: String,
    messages: Vec<Value>,
    rounds: u8,
}

struct Proposal {
    run: Run,
    call_id: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
pub(crate) struct Decision {
    api_key: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Decline,
    Sample,
    Organize { paths: Paths, revision: String },
}

pub(crate) async fn start(
    State(app): State<App>,
    Json(mut chat): Json<Chat>,
) -> Result<Response, ApiError> {
    chat.apply_rule(&app).await?;
    let key = chat.api_key.clone();
    let (endpoint, model, messages) = chat.into_request()?;
    let run = Run {
        endpoint,
        model,
        messages,
        rounds: 0,
    };
    let upstream = request(&app, &run, &key).await?;
    let (sender, receiver) = mpsc::channel(16);
    tokio::spawn(async move {
        if let Err(error) = stream_turn(&app, run, upstream, &sender).await {
            emit(&sender, json!({"error": error})).await;
        }
    });
    Ok(response(receiver))
}

pub(crate) async fn decide(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(decision): Json<Decision>,
) -> Result<Response, ApiError> {
    let preview = if let Action::Organize { paths, revision } = &decision.action {
        if *paths != app.folders.paths() || paths.source.is_none() || paths.output.is_none() {
            return Err((
                StatusCode::CONFLICT,
                "Folder selection changed. Review the folders again.",
            ));
        }
        let paths = paths.clone();
        let plan = tokio::task::spawn_blocking(move || crate::server::selected_preview(paths))
            .await
            .map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not load the folder preview.",
                )
            })??;
        crate::server::verify_preview(&plan, revision)?;
        Some(plan)
    } else {
        None
    };
    let proposal = app
        .pending
        .0
        .lock()
        .expect("pending tool requests")
        .remove(&id)
        .filter(|item| item.expires_at > Instant::now())
        .ok_or((
            StatusCode::GONE,
            "This tool request has expired or already ran.",
        ))?;
    let (sender, receiver) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut run = proposal.run;
        let observation = execute(&app, decision.action, preview, &sender).await;
        run.messages.push(json!({
            "role": "tool", "tool_call_id": proposal.call_id, "content": observation.to_string()
        }));
        run.rounds += 1;
        let result = match request(&app, &run, &decision.api_key).await {
            Ok(upstream) => stream_turn(&app, run, upstream, &sender).await,
            Err((_, message)) => Err(message),
        };
        if let Err(error) = result {
            emit(&sender, json!({"error": error})).await;
        }
    });
    Ok(response(receiver))
}

fn response(receiver: mpsc::Receiver<Result<Event, Infallible>>) -> Response {
    Sse::new(ReceiverStream::new(receiver)).into_response()
}

async fn emit(sender: &Events, value: Value) -> bool {
    sender
        .send(Ok(Event::default().data(value.to_string())))
        .await
        .is_ok()
}

async fn request(app: &App, run: &Run, key: &str) -> Result<reqwest::Response, ApiError> {
    let mut body = json!({
        "model": run.model, "messages": run.messages, "stream": true
    });
    if run.rounds < MAX_TOOL_ROUNDS {
        body["tools"] = json!([{"type":"function", "function":{
            "name": TOOL,
            "description": "Request permission to copy PDFs into folders grouped by modification month. Use when asked to organize PDFs. The user selects source, destination or sample files locally.",
            "parameters": {"type":"object", "properties":{}, "additionalProperties":false}
        }}]);
    }
    provider(&app.client, run.endpoint.clone(), key, body).await
}

#[derive(Default)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

async fn stream_turn(
    app: &App,
    mut run: Run,
    upstream: reqwest::Response,
    sender: &Events,
) -> Result<(), AgentError> {
    let mut stream = upstream.bytes_stream().eventsource();
    let mut content = String::new();
    let mut call = ToolCall::default();
    let mut completed = false;
    while let Some(frame) = stream.next().await {
        let frame = frame.map_err(|_| "The provider stream was interrupted.")?;
        if frame.data == "[DONE]" {
            completed = true;
            break;
        }
        let value: Value = serde_json::from_str(&frame.data)
            .map_err(|_| "The provider returned invalid stream data.")?;
        if value.get("error").is_some() {
            return Err("The provider returned an error during generation.");
        }
        let delta = &value["choices"][0]["delta"];
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            content.push_str(text);
            if content.len() > 1024 * 1024 {
                return Err("The model reply exceeded the size limit.");
            }
            if !emit(sender, json!({"text": text})).await {
                return Ok(());
            }
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for fragment in calls {
                if fragment["index"].as_u64().unwrap_or(0) != 0 {
                    return Err(
                        "The model requested more than one tool at once. Ask it to run one step at a time.",
                    );
                }
                call.id
                    .push_str(fragment["id"].as_str().unwrap_or_default());
                call.name
                    .push_str(fragment["function"]["name"].as_str().unwrap_or_default());
                call.arguments.push_str(
                    fragment["function"]["arguments"]
                        .as_str()
                        .unwrap_or_default(),
                );
                if call.id.len() + call.name.len() + call.arguments.len() > 8192 {
                    return Err("The model returned an oversized tool request.");
                }
            }
        }
    }
    if !completed {
        return Err("The stream ended before the provider finished.");
    }
    if call.id.is_empty() && call.name.is_empty() {
        emit(sender, json!({"done": true})).await;
        return Ok(());
    }
    if run.rounds >= MAX_TOOL_ROUNDS || call.name != TOOL || call.id.is_empty() {
        return Err("The model requested an unavailable tool.");
    }
    if !serde_json::from_str::<Value>(&call.arguments)
        .ok()
        .and_then(|value| value.as_object().map(|object| object.is_empty()))
        .unwrap_or(false)
    {
        return Err("The model included unsupported parameters for the PDF organizer.");
    }
    run.messages.push(json!({
        "role": "assistant", "content": if content.is_empty() { Value::Null } else { json!(content) },
        "tool_calls": [{"id":call.id,"type":"function","function":{"name": TOOL,"arguments":"{}"}}]
    }));
    let id = Uuid::new_v4();
    {
        let mut pending = app.pending.0.lock().expect("pending tool requests");
        let now = Instant::now();
        pending.retain(|_, proposal| proposal.expires_at > now);
        if pending.len() >= 16 {
            return Err("Too many tool requests are awaiting a decision.");
        }
        pending.insert(
            id,
            Proposal {
                run,
                call_id: call.id,
                expires_at: now + Duration::from_secs(600),
            },
        );
    }
    if !emit(sender, json!({"approval": id})).await {
        app.pending
            .0
            .lock()
            .expect("pending tool requests")
            .remove(&id);
    }
    Ok(())
}

async fn execute(
    app: &App,
    action: Action,
    preview: Option<folders::Preview>,
    sender: &Events,
) -> Value {
    if matches!(action, Action::Decline) {
        emit(sender, json!({"receipt":"PDF organizer declined."})).await;
        return json!({"status":"declined"});
    }
    let demo = app.demo_dir.clone();
    let db = app.db.clone();
    let report = tokio::task::spawn_blocking(move || {
        let mut report = match action {
            Action::Sample => folders::sample(&demo),
            Action::Organize { .. } => {
                folders::organize_preview(preview.expect("verified preview"))
            }
            Action::Decline => unreachable!("decline handled above"),
        }?;
        if let Ok(db) = db.lock() {
            crate::receipts::remember(&db, &mut report);
        }
        Ok::<_, std::io::Error>(report)
    })
    .await;
    match report {
        Ok(Ok(report)) => {
            let result = json!({"status":"completed", "copied":report.copied, "skipped":report.skipped, "failed":report.failed});
            emit(
                sender,
                json!({"report":report, "output_id": report.output_id}),
            )
            .await;
            result
        }
        _ => {
            emit(
                sender,
                json!({"receipt":"PDF organizer could not read or write the selected folders."}),
            )
            .await;
            json!({"status":"failed"})
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{Router, http::header, routing::post};

    use super::*;

    fn events(frames: &[Value]) -> String {
        let mut output: String = frames
            .iter()
            .map(|frame| format!("data: {frame}\n\n"))
            .collect();
        output.push_str("data: [DONE]\n\n");
        output
    }

    #[tokio::test]
    async fn approval_runs_once_and_the_provider_receives_only_the_result_counts() {
        let upstream = Router::new().route(
            "/v1/chat/completions",
            post(|Json(body): Json<Value>| async move {
                let instructions = body["messages"][0]["content"].as_str().unwrap();
                assert!(instructions.contains("Use short replies."));
                assert!(instructions.contains("Name the destination."));
                let frames = if body["messages"].as_array().unwrap().last().unwrap()["role"] == "tool" {
                    let turn = body["messages"].as_array().unwrap();
                    let result = turn.last().unwrap();
                    assert_eq!(result["tool_call_id"], "call_1");
                    let observation: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
                    assert_eq!(observation, json!({"status":"completed","copied":3,"skipped":0,"failed":0}));
                    vec![json!({"choices":[{"delta":{"content":"Done."}}]})]
                } else {
                    assert_eq!(body["tools"][0]["function"]["name"], TOOL);
                    vec![
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"organize_","arguments":"{"}}]}}]}),
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"pdfs","arguments":"}"}}]}}]}),
                    ]
                };
                ([(header::CONTENT_TYPE, "text/event-stream")], events(&frames))
            }),
        );
        let provider_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_url = format!("http://{}/v1", provider_listener.local_addr().unwrap());
        let provider =
            tokio::spawn(async move { axum::serve(provider_listener, upstream).await.unwrap() });
        let data = tempfile::tempdir().unwrap();
        let (listener, router, url) =
            crate::server::start(data.path().join("workspace.sqlite3"), Default::default())
                .await
                .unwrap();
        let app = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (origin, token) = url.split_once('#').unwrap();
        let client = reqwest::Client::new();
        client.put(format!("{origin}api/workspace"))
            .header("x-openkait-session", token)
            .json(&json!({"revision":0,"active":"sales","profiles":[{"id":"sales","name":"Sales","instruction":"Help","messages":[]}]}))
            .send().await.unwrap().error_for_status().unwrap();
        for (scope, rule) in [
            ("agents/sales", "Use short replies."),
            ("jobs/pdfs", "Name the destination."),
        ] {
            client
                .put(format!("{origin}api/{scope}/rule"))
                .header("x-openkait-session", token)
                .json(&json!({"rule":rule}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        }
        let start = client
            .post(format!("{origin}api/agent"))
            .header("x-openkait-session", token)
            .json(&json!({
                "model":"mock","base_url":provider_url,"api_key":"","instruction":"Help","profile_id":"sales","job_id":"pdfs",
                "messages":[{"role":"user","content":"Organize my PDFs"}]
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        let proposal: Value = serde_json::from_str(
            start
                .lines()
                .find_map(|line| line.strip_prefix("data: "))
                .unwrap(),
        )
        .unwrap();
        let id = proposal["approval"].as_str().unwrap();
        let action = || {
            client
                .post(format!("{origin}api/agent/{id}"))
                .header("x-openkait-session", token)
        };
        assert!(!data.path().join("Folder Demo").exists());
        assert_eq!(action().json(&json!({"api_key":"","action":"organize","revision":"","paths":{"source":"unselected","output":"unselected"}})).send().await.unwrap().status(), StatusCode::CONFLICT);
        let approved = action().json(&json!({"api_key":"","action":"sample"}));
        let completed = approved
            .try_clone()
            .unwrap()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(completed.contains("\"copied\":3"));
        assert!(completed.contains("Done."));
        let receipt = completed
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| event.get("report").is_some())
            .unwrap();
        let output_id: Uuid = serde_json::from_value(receipt["output_id"].clone()).unwrap();
        let db = rusqlite::Connection::open(data.path().join("workspace.sqlite3")).unwrap();
        let output = crate::server::receipt_output(&db, output_id).unwrap();
        assert!(output.is_dir());
        assert!(output.starts_with(data.path().join("Folder Demo")));
        assert!(crate::server::receipt_output(&db, Uuid::new_v4()).is_none());

        assert_eq!(approved.send().await.unwrap().status(), StatusCode::GONE);
        assert_eq!(
            std::fs::read_dir(data.path().join("Folder Demo"))
                .unwrap()
                .count(),
            1
        );
        app.abort();
        provider.abort();
    }
}
