mod client;
pub(crate) mod demo;
mod tools;

use crate::server::{ApiError, App};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error};
use uuid::Uuid;

pub(crate) use client::Outlet;
pub(crate) use tools::{Tool, definitions};

#[derive(Clone, Default)]
pub(crate) struct JagaApps {
    outlets: BTreeMap<String, Outlet>,
    demo: Option<demo::Owner>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    outlets: BTreeMap<String, OutletSettings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutletSettings {
    base_url: String,
    token_env: String,
}

#[derive(Serialize)]
pub(crate) struct ResultCard {
    pub(crate) outlet: String,
    pub(crate) tool: String,
    pub(crate) data: Value,
    pub(crate) approval: Option<Approval>,
}

#[derive(Serialize)]
pub(crate) struct Approval {
    id: String,
    owner_url: Option<String>,
    demo: bool,
}

impl JagaApps {
    pub(crate) fn load() -> Result<Self, Box<dyn Error + Send + Sync>> {
        let Some(path) = std::env::var_os("OPENKAIT_JAGAAPPS_CONFIG") else {
            return Ok(Self::default());
        };
        let bytes =
            std::fs::read(path).map_err(|_| "Berkas konfigurasi JagaApps tidak bisa dibuka.")?;
        let settings: Settings = serde_json::from_slice(&bytes)
            .map_err(|_| "Format konfigurasi JagaApps tidak valid. Periksa contoh konfigurasi.")?;
        let mut outlets = BTreeMap::new();
        for (name, settings) in settings.outlets {
            if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
                return Err("Nama outlet JagaApps harus berisi 1–80 karakter.".into());
            }
            let token = std::env::var(&settings.token_env).map_err(|_| {
                format!("Token JagaApps untuk outlet \"{name}\" belum diatur di environment.")
            })?;
            let base = client::base_url(&settings.base_url).ok_or_else(|| {
                format!("URL JagaApps untuk outlet \"{name}\" harus HTTPS atau HTTP lokal.")
            })?;
            let outlet = Outlet::new(name.clone(), base, &token, false).ok_or_else(|| {
                format!("Format token JagaApps untuk outlet \"{name}\" tidak valid.")
            })?;
            outlets.insert(name, outlet);
        }
        Ok(Self {
            outlets,
            demo: None,
        })
    }

    fn for_demo(base: Url, token: &str, owner: demo::Owner) -> Self {
        let name = "Laundry Demo".to_owned();
        let outlet = Outlet::new(name.clone(), base, token, true).expect("generated demo token");
        Self {
            outlets: BTreeMap::from([(name, outlet)]),
            demo: Some(owner),
        }
    }

    pub(crate) fn outlet(&self, name: &str) -> Result<&Outlet, ApiError> {
        self.outlets.get(name).ok_or((
            StatusCode::NOT_FOUND,
            "Outlet JagaApps belum dikonfigurasi.",
        ))
    }
}

pub(crate) async fn settings(State(app): State<App>) -> Json<Value> {
    Json(
        json!({"outlets": app.jagaapps.outlets.keys().collect::<Vec<_>>(), "demo": app.jagaapps.demo.is_some()}),
    )
}

pub(crate) async fn history(
    State(app): State<App>,
    Path(outlet): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let outlet = app.jagaapps.outlet(&outlet)?;
    Ok(Json(outlet.history(&app.client).await?))
}

pub(crate) async fn approval_status(
    State(app): State<App>,
    Path((outlet, id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let outlet = app.jagaapps.outlet(&outlet)?;
    Ok(Json(outlet.approval_status(&app.client, id).await?))
}

#[derive(Deserialize)]
pub(crate) struct DemoChat {
    outlet: String,
    content: String,
}

pub(crate) async fn demo_chat(
    State(app): State<App>,
    Json(chat): Json<DemoChat>,
) -> Result<Json<ResultCard>, ApiError> {
    if app.jagaapps.demo.is_none() {
        return Err((StatusCode::NOT_FOUND, "Mode demo JagaApps tidak aktif."));
    }
    let outlet = app.jagaapps.outlet(&chat.outlet)?;
    let (tool, arguments) = demo::command(&chat.content)?;
    Ok(Json(
        outlet
            .call(&app.client, tool, arguments, Uuid::new_v4())
            .await?,
    ))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Decision {
    Approve,
    Reject,
}

pub(crate) async fn demo_decision(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(decision): Json<Decision>,
) -> Result<Json<Value>, ApiError> {
    let owner = app.jagaapps.demo.as_ref().ok_or((
        StatusCode::NOT_FOUND,
        "Putuskan permintaan ini sebagai pemilik di aplikasi JagaApps.",
    ))?;
    Ok(Json(owner.decide(&app.client, id, decision).await?))
}
