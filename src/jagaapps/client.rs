use super::{Approval, ResultCard, Tool};
use crate::server::ApiError;
use axum::http::StatusCode;
use reqwest::{Client, Method, Response, Url, header::HeaderValue};
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

const PREFIX: [&str; 3] = ["api", "agent", "v1"];

#[derive(Clone)]
pub(crate) struct Outlet {
    name: String,
    base: Url,
    authorization: HeaderValue,
    demo: bool,
}

pub(super) fn base_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim()).ok()?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    (url.host_str().is_some()
        && (url.scheme() == "https" || (url.scheme() == "http" && loopback))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

impl Outlet {
    pub(super) fn new(name: String, base: Url, token: &str, demo: bool) -> Option<Self> {
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return None;
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
        authorization.set_sensitive(true);
        Some(Self {
            name,
            base,
            authorization,
            demo,
        })
    }

    fn endpoint(&self, path: &[&str]) -> Url {
        append_path(&self.base, PREFIX.into_iter().chain(path.iter().copied()))
    }

    pub(crate) async fn call(
        &self,
        client: &Client,
        tool: Tool,
        arguments: Value,
        key: Uuid,
    ) -> Result<ResultCard, ApiError> {
        let request = tool.request(arguments)?;
        let raw = self
            .send(
                client,
                request.method,
                &request.path,
                request.parameters,
                key,
            )
            .await?;
        let approval = if raw["status"] == "needs_approval" {
            let id = approval_id(&raw)?;
            Some(Approval {
                owner_url: (!self.demo).then(|| {
                    self.owner_url(&raw).unwrap_or_else(|| {
                        let mut owner = append_path(&self.base, ["app"]);
                        owner.set_fragment(Some("nota/setuju"));
                        owner.into()
                    })
                }),
                demo: self.demo,
                id,
            })
        } else if tool.requires_approval() {
            return Err((
                StatusCode::BAD_GATEWAY,
                "JagaApps tidak mengembalikan permintaan persetujuan. Periksa riwayat outlet sebelum mencoba lagi.",
            ));
        } else {
            None
        };

        Ok(ResultCard {
            outlet: self.name.clone(),
            tool: tool.name().to_owned(),
            data: raw,
            approval,
        })
    }

    pub(super) async fn history(&self, client: &Client) -> Result<Value, ApiError> {
        self.send(
            client,
            Method::GET,
            &["audit".to_owned()],
            Value::Null,
            Uuid::nil(),
        )
        .await
    }

    pub(super) async fn approval_status(
        &self,
        client: &Client,
        id: String,
    ) -> Result<Value, ApiError> {
        if !valid_approval_id(&id) {
            return Err((StatusCode::BAD_REQUEST, "Nomor persetujuan tidak valid."));
        }
        self.send(
            client,
            Method::GET,
            &["actions".to_owned(), id],
            Value::Null,
            Uuid::nil(),
        )
        .await
    }

    async fn send(
        &self,
        client: &Client,
        method: Method,
        path: &[String],
        parameters: Value,
        key: Uuid,
    ) -> Result<Value, ApiError> {
        let path: Vec<_> = path.iter().map(String::as_str).collect();
        let mut request = client
            .request(method.clone(), self.endpoint(&path))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone())
            .timeout(Duration::from_secs(15));
        if method == Method::GET {
            if !parameters.is_null() {
                request = request.query(&parameters);
            }
        } else {
            request = request
                .header("Idempotency-Key", key.to_string())
                .json(&parameters);
        }
        let response = request.send().await.map_err(|_| {
            if method == Method::GET {
                (StatusCode::BAD_GATEWAY, "OpenKAIT tidak bisa menghubungi JagaApps. Periksa internet dan alamat outlet.")
            } else {
                (StatusCode::BAD_GATEWAY, "Koneksi ke JagaApps terputus saat mengirim perubahan. Periksa riwayat outlet sebelum mengulangi.")
            }
        })?;
        decode(response).await
    }

    fn owner_url(&self, raw: &Value) -> Option<String> {
        let path = raw["approval_url"].as_str()?;
        let url = self.base.join(path).ok()?;
        (url.origin() == self.base.origin()
            && url.username().is_empty()
            && url.password().is_none())
        .then(|| url.into())
    }
}

pub(super) fn append_path<'a>(base: &Url, parts: impl IntoIterator<Item = &'a str>) -> Url {
    let mut url = base.clone();
    url.path_segments_mut()
        .expect("HTTP(S) URL")
        .pop_if_empty()
        .extend(parts);
    url
}

pub(super) async fn decode(mut response: Response) -> Result<Value, ApiError> {
    let status = response.status();
    if !status.is_success() {
        return Err(match status {
            StatusCode::UNAUTHORIZED => (
                StatusCode::BAD_GATEWAY,
                "Token outlet ditolak JagaApps. Minta token aktif untuk outlet ini.",
            ),
            StatusCode::FORBIDDEN => (
                StatusCode::FORBIDDEN,
                "Token outlet tidak punya izin untuk tindakan ini.",
            ),
            StatusCode::NOT_FOUND => (
                StatusCode::NOT_FOUND,
                "Data atau fitur ini tidak tersedia di outlet JagaApps.",
            ),
            StatusCode::CONFLICT => (
                StatusCode::CONFLICT,
                "Data berubah atau tindakan ini sudah diputuskan. Muat ulang riwayat.",
            ),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Data yang dikirim belum sesuai. Periksa pilihan dan isian, lalu coba lagi.",
            ),
            StatusCode::TOO_MANY_REQUESTS => (
                StatusCode::TOO_MANY_REQUESTS,
                "JagaApps menerima terlalu banyak permintaan. Tunggu sebentar.",
            ),
            _ => (
                StatusCode::BAD_GATEWAY,
                "JagaApps belum bisa menyelesaikan permintaan. Periksa riwayat outlet sebelum mengulang perubahan.",
            ),
        });
    }

    const MAX_RESPONSE: usize = 1024 * 1024;
    const INVALID: ApiError = (
        StatusCode::BAD_GATEWAY,
        "Balasan JagaApps tidak dapat dibaca. Periksa versi Agent API outlet.",
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| INVALID)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err(INVALID);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID)
}

fn valid_approval_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn approval_id(raw: &Value) -> Result<String, ApiError> {
    raw["approval_id"].as_str().filter(|id| valid_approval_id(id)).map(str::to_owned)
        .or_else(|| raw["approval_id"].as_u64().map(|id| id.to_string()))
        .ok_or((StatusCode::BAD_GATEWAY, "JagaApps meminta persetujuan tetapi nomor permintaannya tidak tersedia. Buka menu persetujuan di JagaApps."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_base_urls_and_restricts_owner_links_to_the_outlet_origin() {
        for invalid in [
            "http://jaga.example",
            "https://name@jaga.example",
            "https://jaga.example#secret",
            "file:///tmp/file",
        ] {
            assert!(base_url(invalid).is_none(), "{invalid}");
        }
        let base = base_url("https://jaga.example/cabang/").unwrap();
        let outlet = Outlet::new("Cabang".into(), base, "test-token", false).unwrap();
        assert_eq!(
            outlet.endpoint(&["orders", "1"]).as_str(),
            "https://jaga.example/cabang/api/agent/v1/orders/1"
        );
        assert_eq!(
            outlet
                .owner_url(&serde_json::json!({"approval_url":"/app.html#nota/setuju"}))
                .as_deref(),
            Some("https://jaga.example/app.html#nota/setuju")
        );
        assert!(
            outlet
                .owner_url(&serde_json::json!({"approval_url":"https://other.example"}))
                .is_none()
        );
        assert!(
            outlet
                .owner_url(&serde_json::json!({"approval_url":"javascript:alert(1)"}))
                .is_none()
        );
    }
}
