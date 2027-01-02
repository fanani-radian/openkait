use super::{
    Decision, JagaApps, Tool,
    client::{append_path, decode},
};
use crate::server::ApiError;
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header::AUTHORIZATION},
    routing::{any, post},
};
use reqwest::{Client, Url};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;
use uuid::Uuid;

const INVALID: ApiError = (StatusCode::BAD_REQUEST, "Isian demo tidak valid.");
const MISSING: ApiError = (StatusCode::NOT_FOUND, "Data contoh tidak ditemukan.");

struct Store {
    customers: BTreeMap<u64, Value>,
    orders: BTreeMap<u64, Value>,
    next_customer: u64,
    next_order: u64,
    approvals: HashMap<Uuid, Pending>,
    seen: HashMap<String, Replay>,
    audit: Vec<Value>,
}

struct Pending {
    order: u64,
    status: &'static str,
}

struct Replay {
    path: String,
    method: Method,
    body: Value,
    response: Value,
}

impl Store {
    fn seeded() -> Self {
        Self {
            customers: BTreeMap::from([(1, json!({"id":1,"name":"Budi"}))]),
            orders: BTreeMap::from([(
                1,
                json!({"id":1,"order_no":"JL-001","customer_name":"Budi","status":"antri","total_price":14000}),
            )]),
            next_customer: 2,
            next_order: 2,
            approvals: HashMap::new(),
            seen: HashMap::new(),
            audit: Vec::new(),
        }
    }

    fn log(&mut self, tool: &str, status: &str) {
        let at = time::OffsetDateTime::now_utc().unix_timestamp();
        self.audit
            .push(json!({"tool":tool,"status":status,"at":at * 1000}));
    }
}

#[derive(Clone)]
struct Mock {
    store: Arc<Mutex<Store>>,
    agent_auth: String,
    owner_auth: String,
}

#[derive(Clone)]
pub(super) struct Owner {
    base: Url,
    token: String,
}

impl Owner {
    pub(super) async fn decide(
        &self,
        client: &Client,
        id: Uuid,
        decision: Decision,
    ) -> Result<Value, ApiError> {
        let response = client
            .post(append_path(
                &self.base,
                ["owner", "approvals", &id.to_string()],
            ))
            .bearer_auth(&self.token)
            .json(&json!(matches!(decision, Decision::Approve)))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|_| {
                (
                    StatusCode::BAD_GATEWAY,
                    "Server demo tidak dapat dihubungi.",
                )
            })?;
        decode(response).await
    }
}

pub(crate) async fn start() -> io::Result<JagaApps> {
    let (base, agent, owner, router) = listen().await?;
    tokio::spawn(async move {
        let (listener, router) = router;
        let _ = axum::serve(listener, router).await;
    });
    Ok(JagaApps::for_demo(base, &agent, owner))
}

async fn listen() -> io::Result<(Url, String, Owner, (TcpListener, Router))> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let base = Url::parse(&format!("http://{}", listener.local_addr()?)).expect("loopback URL");
    let agent = Uuid::new_v4().to_string();
    let owner = Owner {
        base: base.clone(),
        token: Uuid::new_v4().to_string(),
    };
    let mock = Mock {
        store: Arc::new(Mutex::new(Store::seeded())),
        agent_auth: format!("Bearer {agent}"),
        owner_auth: format!("Bearer {}", owner.token),
    };
    let router = Router::new()
        .route("/api/agent/v1/{*path}", any(agent_route))
        .route("/owner/approvals/{id}", post(owner_route))
        .with_state(mock);
    Ok((base, agent, owner, (listener, router)))
}

fn authorized(headers: &HeaderMap, expected: &str) -> Result<(), ApiError> {
    if headers
        .get(AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        != Some(expected)
    {
        return Err((StatusCode::UNAUTHORIZED, "Token demo ditolak."));
    }
    Ok(())
}

async fn agent_route(
    State(mock): State<Mock>,
    Path(path): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let (parts, body) = request.into_parts();
    authorized(&parts.headers, &mock.agent_auth)?;
    let key = if parts.method == Method::GET {
        None
    } else {
        Some(
            parts
                .headers
                .get("idempotency-key")
                .and_then(|key| key.to_str().ok())
                .filter(|key| Uuid::parse_str(key).is_ok())
                .ok_or(INVALID)?
                .to_owned(),
        )
    };
    let payload = if key.is_some() {
        let bytes = to_bytes(body, 16 * 1024).await.map_err(|_| INVALID)?;
        serde_json::from_slice(&bytes).map_err(|_| INVALID)?
    } else {
        Value::Null
    };
    let mut store = mock.store.lock().expect("demo store");
    if let Some(replay) = key.as_ref().and_then(|key| store.seen.get(key)) {
        return if replay.path == path && replay.method == parts.method && replay.body == payload {
            Ok(Json(replay.response.clone()))
        } else {
            Err((
                StatusCode::CONFLICT,
                "Kunci yang sama dipakai untuk perubahan berbeda.",
            ))
        };
    }
    let response = mock_operation(&mut store, &parts.method, &path, &query, &payload)?;
    if let Some(key) = key {
        store.seen.insert(
            key,
            Replay {
                path,
                method: parts.method,
                body: payload,
                response: response.clone(),
            },
        );
    }
    Ok(Json(response))
}

fn mock_operation(
    store: &mut Store,
    method: &Method,
    path: &str,
    query: &HashMap<String, String>,
    body: &Value,
) -> Result<Value, ApiError> {
    let parts: Vec<_> = path.split('/').collect();
    let (tool, response) = match (method, parts.as_slice()) {
        (&Method::GET, ["audit"]) => {
            let items: Vec<_> = store.audit.iter().rev().take(50).collect();
            return Ok(json!({"items":items}));
        }
        (&Method::GET, ["daily-summary"]) => {
            let active: Vec<_> = store
                .orders
                .values()
                .filter(|order| order["status"] != "dibatalkan")
                .collect();
            let total: u64 = active
                .iter()
                .filter_map(|order| order["total_price"].as_u64())
                .sum();
            (
                Tool::DailySummary,
                json!({"orders":active.len(),"total_price":total,"message":format!("Hari ini ada {} order aktif. Total nilai order Rp{total}.", active.len())}),
            )
        }
        (&Method::GET, ["customers" | "orders"]) => {
            let customers = path == "customers";
            let rows = if customers {
                &store.customers
            } else {
                &store.orders
            };
            let q = query.get("q").map(|s| s.to_lowercase()).unwrap_or_default();
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(20);
            let fields = if customers {
                ["name", "phone"]
            } else {
                ["customer_name", "order_no"]
            };
            let items: Vec<_> = rows
                .values()
                .filter(|row| {
                    fields.iter().any(|field| {
                        row[*field]
                            .as_str()
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(&q)
                    })
                })
                .take(limit)
                .collect();
            let details = items
                .iter()
                .map(|item| {
                    if customers {
                        format!(
                            "{} (ID {})",
                            item["name"].as_str().unwrap_or_default(),
                            item["id"]
                        )
                    } else {
                        format!(
                            "{} ({})",
                            item["order_no"].as_str().unwrap_or_default(),
                            item["status"].as_str().unwrap_or_default()
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let message = if details.is_empty() {
                "Tidak ada hasil.".to_owned()
            } else {
                details
            };
            (
                if customers {
                    Tool::SearchCustomers
                } else {
                    Tool::SearchOrders
                },
                json!({"items":items,"message":message}),
            )
        }
        (&Method::POST, ["customers"]) => {
            let name = body["name"].as_str().ok_or(INVALID)?;
            let id = store.next_customer;
            store.next_customer += 1;
            let customer = json!({"id":id,"name":name,"phone":body["phone"]});
            store.customers.insert(id, customer.clone());
            (
                Tool::CreateCustomer,
                json!({"customer":customer,"message":format!("Pelanggan {name} ditambahkan.")}),
            )
        }
        (&Method::POST, ["orders"]) => {
            let customer = store
                .customers
                .get(&body["customer_id"].as_u64().ok_or(INVALID)?)
                .ok_or(MISSING)?;
            let items = body["items"].as_array().ok_or(INVALID)?;
            let mut total = 0.0;
            for item in items {
                if item["service_id"] != 1 {
                    return Err(MISSING);
                }
                total += item["qty"].as_f64().ok_or(INVALID)? * 7000.0;
            }
            let id = store.next_order;
            store.next_order += 1;
            let code = format!("JL-{id:03}");
            let order = json!({"id":id,"order_no":code,"customer_name":customer["name"],"status":"antri","total_price":total.round() as u64});
            store.orders.insert(id, order.clone());
            (
                Tool::CreateOrder,
                json!({"order":order,"message":format!("Order {code} dibuat. Status antri dan belum dibayar.")}),
            )
        }
        (&Method::PATCH, ["orders", order, "status"]) => {
            let status = body["status"].as_str().ok_or(INVALID)?;
            if !matches!(status, "antri" | "proses" | "siap_ambil" | "selesai") {
                return Err(INVALID);
            }
            let order = store
                .orders
                .get_mut(&order.parse().map_err(|_| INVALID)?)
                .ok_or(MISSING)?;
            if order["status"] == "dibatalkan" {
                return Err((StatusCode::CONFLICT, "Order sudah dibatalkan."));
            }
            order["status"] = json!(status);
            (
                Tool::UpdateOrderStatus,
                json!({"order":order,"message":format!("Status order diubah ke {status}.")}),
            )
        }
        (&Method::GET, ["actions", id]) => {
            let id = id.parse().map_err(|_| INVALID)?;
            let item = store.approvals.get(&id).ok_or(MISSING)?;
            return Ok(json!({"approval_id":id,"status":item.status}));
        }
        (&Method::POST, ["actions"]) => {
            if body["tool"] != "cancel_order" {
                return Err(INVALID);
            }
            let payload = &body["payload"];
            let order = payload["order_id"].as_u64().ok_or(INVALID)?;
            let record = store.orders.get(&order).ok_or(MISSING)?;
            if record["status"] == "dibatalkan"
                || store
                    .approvals
                    .values()
                    .any(|item| item.order == order && item.status == "needs_approval")
            {
                return Err((
                    StatusCode::CONFLICT,
                    "Order sudah dibatalkan atau masih menunggu keputusan.",
                ));
            }
            let id = Uuid::new_v4();
            store.approvals.insert(
                id,
                Pending {
                    order,
                    status: "needs_approval",
                },
            );
            (
                Tool::DeleteOrder,
                json!({"status":"needs_approval","approval_id":id,"order_no":record["order_no"],"reason":payload["reason"]}),
            )
        }
        (&Method::GET, ["services"]) => (
            Tool::ListServices,
            json!({"items":[{"id":1,"name":"Cuci kering","unit":"kg","price":7000}],"message":"Cuci kering Rp7.000 per kg (ID 1)."}),
        ),
        (&Method::GET, ["leak-check"]) => (
            Tool::LeakCheck,
            json!({"alerts":[],"message":"Tidak ada temuan kebocoran pada data contoh."}),
        ),
        (&Method::GET, ["cash-shift"]) => (
            Tool::CashShiftStatus,
            json!({"shift":{"status":"open"},"message":"Shift kas contoh sedang dibuka."}),
        ),
        _ => return Err(MISSING),
    };
    let status = response["status"].as_str().unwrap_or("ok");
    store.log(tool.name(), status);
    Ok(response)
}

async fn owner_route(
    State(mock): State<Mock>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(approve): Json<bool>,
) -> Result<Json<Value>, ApiError> {
    authorized(&headers, &mock.owner_auth)?;
    let mut store = mock.store.lock().expect("demo store");
    let pending = store.approvals.get_mut(&id).ok_or(MISSING)?;
    if pending.status != "needs_approval" {
        return Err((StatusCode::CONFLICT, "Permintaan ini sudah diputuskan."));
    }
    pending.status = if approve { "approved" } else { "rejected" };
    let status = pending.status;
    let order = pending.order;
    if approve {
        store.orders.get_mut(&order).expect("pending demo order")["status"] = json!("dibatalkan");
    }
    store.log(Tool::DeleteOrder.name(), status);
    Ok(Json(json!({"status":status})))
}

pub(super) fn command(message: &str) -> Result<(Tool, Value), ApiError> {
    let prompt = message.trim().to_lowercase();
    let (tool, arguments) = match prompt.as_str() {
        "ringkasan hari ini" => (Tool::DailySummary, json!({})),
        "buat order" => (
            Tool::CreateOrder,
            json!({"customer_id":1,"items":[{"service_id":1,"qty":2}]}),
        ),
        "hapus order" | "hapus order jl-001" => (
            Tool::DeleteOrder,
            json!({"order_id":1,"reason":"Simulasi permintaan pemilik"}),
        ),
        "daftar layanan" => (Tool::ListServices, json!({})),
        "cek kebocoran" => (Tool::LeakCheck, json!({})),
        "status shift kas" => (Tool::CashShiftStatus, json!({})),
        _ => {
            if let Some(q) = prompt.strip_prefix("cari pelanggan ") {
                (Tool::SearchCustomers, json!({"q":q}))
            } else if let Some(q) = prompt.strip_prefix("cari order ") {
                (Tool::SearchOrders, json!({"q":q}))
            } else {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Coba ketik ringkasan hari ini, cari pelanggan Budi, buat order, atau hapus order.",
                ));
            }
        }
    };
    Ok((tool, arguments))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jagaapps::Outlet;

    async fn call(outlet: &Outlet, client: &Client, tool: Tool, args: Value) -> Value {
        outlet
            .call(client, tool, args, Uuid::new_v4())
            .await
            .unwrap()
            .data
    }

    #[tokio::test]
    async fn client_uses_outlet_bearer_and_replays_writes_with_the_same_key() {
        let (base, token, _, (listener, router)) = listen().await.unwrap();
        let mock = tokio::spawn(axum::serve(listener, router).into_future());
        let client = Client::new();
        let outlet = Outlet::new("Test".into(), base.clone(), &token, true).unwrap();
        let bad = Outlet::new("Test".into(), base, "expired-test-token", true).unwrap();
        let error = bad
            .call(&client, Tool::DailySummary, json!({}), Uuid::new_v4())
            .await
            .err()
            .unwrap();
        assert!(error.1.contains("Token outlet ditolak"));

        let key = Uuid::new_v4();
        let customer = json!({"name":"Dewi & Budi","phone":"0812"});
        let first = outlet
            .call(&client, Tool::CreateCustomer, customer.clone(), key)
            .await
            .unwrap();
        let replay = outlet
            .call(&client, Tool::CreateCustomer, customer, key)
            .await
            .unwrap();
        assert_eq!(first.data, replay.data);
        assert_eq!(
            outlet
                .call(&client, Tool::CreateCustomer, json!({"name":"Dewi"}), key)
                .await
                .err()
                .unwrap()
                .0,
            StatusCode::CONFLICT
        );
        let matches = call(
            &outlet,
            &client,
            Tool::SearchCustomers,
            json!({"q":"Dewi & Budi"}),
        )
        .await;
        assert_eq!(matches["items"].as_array().unwrap().len(), 1);
        assert_eq!(matches["items"][0]["name"], "Dewi & Budi");

        assert_eq!(
            call(&outlet, &client, Tool::ListServices, json!({})).await["items"][0]["id"],
            1
        );
        let order = call(
            &outlet,
            &client,
            Tool::CreateOrder,
            json!({"customer_id":2,"items":[{"service_id":1,"qty":2}]}),
        )
        .await;
        assert_eq!(order["order"]["id"], 2);
        assert_eq!(
            call(
                &outlet,
                &client,
                Tool::UpdateOrderStatus,
                json!({"order_id":2,"status":"proses"})
            )
            .await["order"]["status"],
            "proses"
        );
        assert!(call(&outlet, &client, Tool::LeakCheck, json!({})).await["alerts"].is_array());
        assert_eq!(
            call(&outlet, &client, Tool::CashShiftStatus, json!({})).await["shift"]["status"],
            "open"
        );
        assert_eq!(
            call(&outlet, &client, Tool::DailySummary, json!({})).await["orders"],
            2
        );
        let audit = outlet.history(&client).await.unwrap();
        let audit = audit["items"].as_array().unwrap();
        assert_eq!(
            audit
                .iter()
                .filter(|row| row["tool"] == "create_customer")
                .count(),
            1
        );
        mock.abort();
    }

    #[tokio::test]
    async fn agent_can_only_propose_and_owner_can_reject_or_approve_once() {
        let (base, token, owner, (listener, router)) = listen().await.unwrap();
        let mock = tokio::spawn(axum::serve(listener, router).into_future());
        let client = Client::new();
        let outlet = Outlet::new("Test".into(), base.clone(), &token, true).unwrap();
        let args = json!({"order_id":1,"reason":"Simulasi permintaan pemilik"});
        let proposal = outlet
            .call(&client, Tool::DeleteOrder, args.clone(), Uuid::new_v4())
            .await
            .unwrap();
        assert_eq!(proposal.data["status"], "needs_approval");
        let id: Uuid = proposal.approval.unwrap().id.parse().unwrap();
        let agent_decision = client
            .post(append_path(&base, ["owner", "approvals", &id.to_string()]))
            .bearer_auth(&token)
            .json(&true)
            .send()
            .await
            .unwrap();
        assert_eq!(agent_decision.status(), StatusCode::UNAUTHORIZED);
        let order = call(&outlet, &client, Tool::SearchOrders, json!({"q":"JL-001"})).await;
        assert_eq!(order["items"][0]["status"], "antri");
        assert_eq!(
            owner.decide(&client, id, Decision::Reject).await.unwrap()["status"],
            "rejected"
        );
        let order = call(&outlet, &client, Tool::SearchOrders, json!({"q":"JL-001"})).await;
        assert_eq!(order["items"][0]["status"], "antri");

        let next = outlet
            .call(&client, Tool::DeleteOrder, args, Uuid::new_v4())
            .await
            .unwrap();
        let id: Uuid = next.approval.unwrap().id.parse().unwrap();
        assert_eq!(
            owner.decide(&client, id, Decision::Approve).await.unwrap()["status"],
            "approved"
        );
        assert_eq!(
            owner
                .decide(&client, id, Decision::Approve)
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let order = call(&outlet, &client, Tool::SearchOrders, json!({"q":"JL-001"})).await;
        assert_eq!(order["items"][0]["status"], "dibatalkan");
        let audit = outlet.history(&client).await.unwrap();
        let statuses: Vec<_> = audit["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["tool"] == "delete_order")
            .map(|entry| entry["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            statuses,
            ["approved", "needs_approval", "rejected", "needs_approval"]
        );
        mock.abort();
    }
}

#[cfg(test)]
mod agent_tests {
    use super::*;
    use axum::http::header::CONTENT_TYPE;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn agent_stream_returns_approval_card_and_stops_without_a_second_model_call() {
        let count = Arc::new(AtomicUsize::new(0));
        let provider = Router::new().route(
            "/v1/chat/completions",
            post({
                let count = count.clone();
                move |Json(body): Json<Value>| {
                    let count = count.clone();
                    async move {
                        assert_eq!(count.fetch_add(1, Ordering::Relaxed), 0);
                        let tools = body["tools"].as_array().unwrap();
                        assert!(
                            tools
                                .iter()
                                .any(|tool| tool["function"]["name"] == "delete_order")
                        );
                        assert!(
                            tools
                                .iter()
                                .all(|tool| tool["function"]["name"] != "approve")
                        );
                        let frame = json!({"choices":[{"delta":{"tool_calls":[{
                            "index":0,"id":"cancel-1","function":{
                                "name":"delete_order",
                                "arguments":r#"{"order_id":1,"reason":"Uji proposal"}"#,
                            }
                        }]}}]});
                        (
                            [(CONTENT_TYPE, "text/event-stream")],
                            format!("data: {frame}\n\ndata: [DONE]\n\n"),
                        )
                    }
                }
            }),
        );
        let provider_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_url = format!("http://{}/v1", provider_listener.local_addr().unwrap());
        let provider = tokio::spawn(axum::serve(provider_listener, provider).into_future());
        let directory = tempfile::tempdir().unwrap();
        let jaga = start().await.unwrap();
        let outlet = jaga.outlet("Laundry Demo").unwrap().clone();
        let (listener, app, url) = crate::server::start_with_jaga(
            directory.path().join("workspace.sqlite3"),
            Default::default(),
            jaga,
        )
        .await
        .unwrap();
        let app = tokio::spawn(axum::serve(listener, app).into_future());
        let (origin, session) = url.split_once('#').unwrap();
        let client = Client::new();
        let url = format!("{origin}api/jagaapps/chat");
        let request = json!({
            "outlet":"Laundry Demo",
            "model":"mock",
            "base_url":provider_url,
            "api_key":"",
            "instruction":"Bantu pengguna",
            "messages":[{"role":"user","content":"Ajukan pembatalan JL-001"}]
        });
        assert_eq!(
            client
                .post(&url)
                .json(&request)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let sse = client
            .post(&url)
            .header("x-openkait-session", session)
            .json(&request)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        let frames: Vec<Value> = sse
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["jaga_result"]["data"]["status"], "needs_approval");
        assert!(frames[0]["jaga_result"]["approval"]["id"].is_string());
        assert_eq!(frames[1]["done"], true);
        assert_eq!(count.load(Ordering::Relaxed), 1);
        let order = outlet
            .call(
                &client,
                Tool::SearchOrders,
                json!({"q":"JL-001"}),
                Uuid::new_v4(),
            )
            .await
            .unwrap();
        assert_eq!(order.data["items"][0]["status"], "antri");
        app.abort();
        provider.abort();
    }
}
