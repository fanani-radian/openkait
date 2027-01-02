use crate::{
    folders::{self, Paths},
    jagaapps::{self, Outlet, Tool},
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
    jaga_outlet: Option<Outlet>,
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
    Organize { paths: Paths },
}

pub(crate) async fn start(
    State(app): State<App>,
    Json(chat): Json<Chat>,
) -> Result<Response, ApiError> {
    let key = chat.api_key.clone();
    let (endpoint, model, messages) = chat.into_request()?;
    let run = Run {
        endpoint,
        model,
        messages,
        rounds: 0,
        jaga_outlet: None,
    };
    run_agent(app, run, key).await
}

#[derive(Deserialize)]
pub(crate) struct JagaChat {
    outlet: String,
    #[serde(flatten)]
    chat: Chat,
}

pub(crate) async fn start_jaga(
    State(app): State<App>,
    Json(request): Json<JagaChat>,
) -> Result<Response, ApiError> {
    let outlet = app.jagaapps.outlet(&request.outlet)?.clone();
    let key = request.chat.api_key.clone();
    let (endpoint, model, messages) = request.chat.into_request()?;
    let run = Run {
        endpoint,
        model,
        messages,
        rounds: 0,
        jaga_outlet: Some(outlet),
    };
    run_agent(app, run, key).await
}

async fn run_agent(app: App, run: Run, key: String) -> Result<Response, ApiError> {
    let upstream = request(&app, &run, &key).await?;
    let (sender, receiver) = mpsc::channel(16);
    tokio::spawn(async move {
        let result = if run.jaga_outlet.is_some() {
            stream_jaga(&app, run, upstream, &key, &sender).await
        } else {
            stream_turn(&app, run, upstream, &sender).await
        };
        if let Err(error) = result {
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
    if let Action::Organize { paths } = &decision.action
        && (*paths != app.folders.paths() || paths.source.is_none() || paths.output.is_none())
    {
        return Err((
            StatusCode::CONFLICT,
            "Folder selection changed. Review the folders again.",
        ));
    }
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
        let observation = execute(&app, decision.action, &sender).await;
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
    if run.rounds < MAX_TOOL_ROUNDS && run.jaga_outlet.is_some() {
        body["tools"] = json!(jagaapps::definitions());
    } else if run.rounds < MAX_TOOL_ROUNDS {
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

async fn read_turn(
    upstream: reqwest::Response,
    sender: &Events,
) -> Result<Option<(String, ToolCall)>, AgentError> {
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
                return Ok(None);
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
    Ok(Some((content, call)))
}

async fn stream_jaga(
    app: &App,
    mut run: Run,
    mut upstream: reqwest::Response,
    key: &str,
    sender: &Events,
) -> Result<(), AgentError> {
    let outlet = run.jaga_outlet.clone().expect("JagaApps outlet");
    while let Some((content, call)) = read_turn(upstream, sender).await? {
        if call.id.is_empty() && call.name.is_empty() {
            emit(sender, json!({"done": true})).await;
            return Ok(());
        }
        let tool = Tool::named(&call.name)
            .filter(|_| !call.id.is_empty() && run.rounds < MAX_TOOL_ROUNDS)
            .ok_or("Model meminta tindakan JagaApps yang tidak tersedia.")?;
        let arguments = serde_json::from_str(&call.arguments)
            .map_err(|_| "Isian tindakan JagaApps dari model belum lengkap.")?;
        let card = outlet
            .call(&app.client, tool, arguments, Uuid::new_v4())
            .await
            .map_err(|(_, message)| message)?;
        if !emit(sender, json!({"jaga_result": card})).await {
            return Ok(());
        }
        // The server owns approval. End the turn so the model cannot act on it or
        // repeat a write while the owner reviews the request.
        if card.approval.is_some() || tool.is_write() {
            emit(sender, json!({"done": true})).await;
            return Ok(());
        }
        run.messages.push(json!({
            "role": "assistant", "content": if content.is_empty() { Value::Null } else { json!(content) },
            "tool_calls": [{"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}]
        }));
        let mut observation = card.data.to_string();
        if observation.len() > 24_000 {
            observation =
                json!({"message":"Hasil terlalu banyak. Persempit pencarian."}).to_string();
        }
        run.messages
            .push(json!({"role":"tool","tool_call_id":call.id,"content":observation}));
        run.rounds += 1;
        upstream = request(app, &run, key)
            .await
            .map_err(|(_, message)| message)?;
    }
    Ok(())
}

async fn stream_turn(
    app: &App,
    mut run: Run,
    upstream: reqwest::Response,
    sender: &Events,
) -> Result<(), AgentError> {
    let Some((content, call)) = read_turn(upstream, sender).await? else {
        return Ok(());
    };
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

async fn execute(app: &App, action: Action, sender: &Events) -> Value {
    if matches!(action, Action::Decline) {
        emit(sender, json!({"receipt":"PDF organizer declined."})).await;
        return json!({"status":"declined"});
    }
    let demo = app.demo_dir.clone();
    let db = app.db.clone();
    let report = tokio::task::spawn_blocking(move || {
        let report = match action {
            Action::Sample => folders::sample(&demo),
            Action::Organize {
                paths:
                    Paths {
                        source: Some(source),
                        output: Some(output),
                    },
            } => folders::organize(&source, &output),
            _ => unreachable!("validated folder selection"),
        }?;
        let output_id = report.paths.output.as_deref().and_then(|path| {
            let connection = db.lock().ok()?;
            crate::server::remember_output(&connection, path)
        });
        Ok::<_, std::io::Error>((report, output_id))
    })
    .await;
    match report {
        Ok(Ok((report, output_id))) => {
            let result = json!({"status":"completed", "copied":report.copied, "skipped":report.skipped, "failed":report.failed});
            emit(sender, json!({"report":report, "output_id": output_id})).await;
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
        let start = client
            .post(format!("{origin}api/agent"))
            .header("x-openkait-session", token)
            .json(&json!({
                "model":"mock","base_url":provider_url,"api_key":"","instruction":"Help",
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
        assert_eq!(action().json(&json!({"api_key":"","action":"organize","paths":{"source":"unselected","output":"unselected"}})).send().await.unwrap().status(), StatusCode::CONFLICT);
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
