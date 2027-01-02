use crate::server::ApiError;
use axum::http::StatusCode;
use reqwest::Method;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    DailySummary,
    SearchCustomers,
    CreateCustomer,
    SearchOrders,
    CreateOrder,
    UpdateOrderStatus,
    ListServices,
    LeakCheck,
    CashShiftStatus,
    DeleteOrder,
}

pub(super) struct Request {
    pub(super) method: Method,
    pub(super) path: Vec<String>,
    pub(super) parameters: Value,
}

const INVALID: ApiError = (
    StatusCode::UNPROCESSABLE_ENTITY,
    "Isian tindakan JagaApps belum lengkap atau tidak didukung. Periksa nomor referensi dan detailnya.",
);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Customer {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Order {
    customer_id: u64,
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    service_id: u64,
    qty: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    order_id: u64,
    status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delete {
    order_id: u64,
    reason: String,
}

fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, ApiError> {
    serde_json::from_value(arguments).map_err(|_| INVALID)
}

fn text(value: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&value.trim().chars().count()) && !value.chars().any(char::is_control)
}

impl Tool {
    const ALL: [Self; 10] = [
        Self::DailySummary,
        Self::SearchCustomers,
        Self::CreateCustomer,
        Self::SearchOrders,
        Self::CreateOrder,
        Self::UpdateOrderStatus,
        Self::ListServices,
        Self::LeakCheck,
        Self::CashShiftStatus,
        Self::DeleteOrder,
    ];

    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::DailySummary => "daily_summary",
            Self::SearchCustomers => "search_customers",
            Self::CreateCustomer => "create_customer",
            Self::SearchOrders => "search_orders",
            Self::CreateOrder => "create_order",
            Self::UpdateOrderStatus => "update_order_status",
            Self::ListServices => "list_services",
            Self::LeakCheck => "leak_check",
            Self::CashShiftStatus => "cash_shift_status",
            Self::DeleteOrder => "delete_order",
        }
    }

    pub(crate) fn is_write(self) -> bool {
        matches!(
            self,
            Self::CreateCustomer | Self::CreateOrder | Self::UpdateOrderStatus | Self::DeleteOrder
        )
    }

    pub(super) fn requires_approval(self) -> bool {
        self == Self::DeleteOrder
    }

    pub(super) fn request(self, arguments: Value) -> Result<Request, ApiError> {
        let (method, path, parameters) = match self {
            Self::SearchCustomers | Self::SearchOrders => {
                let search: Search = parse(arguments)?;
                if !text(&search.q, 1, 80) {
                    return Err(INVALID);
                }
                let resource = if self == Self::SearchCustomers {
                    "customers"
                } else {
                    "orders"
                };
                (
                    Method::GET,
                    vec![resource.into()],
                    json!({"q": search.q.trim(), "limit": 20}),
                )
            }
            Self::CreateCustomer => {
                let customer: Customer = parse(arguments)?;
                if !text(&customer.name, 1, 120)
                    || customer
                        .phone
                        .as_deref()
                        .is_some_and(|phone| !text(phone, 0, 40))
                {
                    return Err(INVALID);
                }
                (Method::POST, vec!["customers".into()], json!(customer))
            }
            Self::CreateOrder => {
                let order: Order = parse(arguments)?;
                if order.customer_id == 0
                    || !(1..=60).contains(&order.items.len())
                    || order
                        .items
                        .iter()
                        .any(|item| item.service_id == 0 || item.qty <= 0.0)
                {
                    return Err(INVALID);
                }
                (Method::POST, vec!["orders".into()], json!(order))
            }
            Self::UpdateOrderStatus => {
                let status: Status = parse(arguments)?;
                if status.order_id == 0 || !text(&status.status, 1, 60) {
                    return Err(INVALID);
                }
                if matches!(
                    status.status.trim().to_ascii_lowercase().as_str(),
                    "dibatalkan" | "cancelled" | "canceled" | "deleted" | "refunded"
                ) {
                    return Err((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Untuk membatalkan order, ajukan penghapusan agar pemilik dapat meninjau.",
                    ));
                }
                (
                    Method::PATCH,
                    vec![
                        "orders".into(),
                        status.order_id.to_string(),
                        "status".into(),
                    ],
                    json!({"status": status.status.trim()}),
                )
            }
            Self::DeleteOrder => {
                let delete: Delete = parse(arguments)?;
                if delete.order_id == 0 || !text(&delete.reason, 4, 200) {
                    return Err(INVALID);
                }
                (
                    Method::POST,
                    vec!["actions".into()],
                    json!({"tool":"cancel_order","payload":{"order_id":delete.order_id,"reason":delete.reason.trim()}}),
                )
            }
            _ => {
                let _: Empty = parse(arguments)?;
                let path = match self {
                    Self::DailySummary => "daily-summary",
                    Self::ListServices => "services",
                    Self::LeakCheck => "leak-check",
                    Self::CashShiftStatus => "cash-shift",
                    _ => unreachable!("handled tools"),
                };
                (Method::GET, vec![path.into()], Value::Null)
            }
        };
        Ok(Request {
            method,
            path,
            parameters,
        })
    }

    fn definition(self) -> Value {
        let id = json!({"type":"integer","minimum":1});
        let string = |min: u16, max: u16| json!({"type":"string","minLength":min,"maxLength":max});
        let (description, properties, required) = match self {
            Self::DailySummary => (
                "Baca ringkasan aktivitas outlet hari ini menurut zona waktu usaha.",
                json!({}),
                vec![],
            ),
            Self::SearchCustomers => (
                "Cari pelanggan dengan nama atau nomor telepon.",
                json!({"q":string(1,80)}),
                vec!["q"],
            ),
            Self::CreateCustomer => (
                "Tambah pelanggan setelah diminta. Periksa pelanggan yang sudah ada bila perlu.",
                json!({"name":string(1,120),"phone":string(0,40)}),
                vec!["name"],
            ),
            Self::SearchOrders => (
                "Cari order dengan kode order atau nama pelanggan.",
                json!({"q":string(1,80)}),
                vec!["q"],
            ),
            Self::CreateOrder => (
                "Buat order belum dibayar dengan pelanggan, layanan, dan jumlah yang jelas. Ambil ID dari pencarian pelanggan dan daftar layanan.",
                json!({"customer_id":id,"items":{"type":"array","minItems":1,"maxItems":60,"items":{"type":"object","properties":{"service_id":id,"qty":{"type":"number","exclusiveMinimum":0}},"required":["service_id","qty"],"additionalProperties":false}}}),
                vec!["customer_id", "items"],
            ),
            Self::UpdateOrderStatus => (
                "Ubah tahap operasional order. Gunakan tahap resmi outlet.",
                json!({"order_id":id,"status":string(1,60)}),
                vec!["order_id", "status"],
            ),
            Self::ListServices => (
                "Baca layanan yang tersedia di outlet beserta satuan dan harga.",
                json!({}),
                vec![],
            ),
            Self::LeakCheck => (
                "Baca temuan detektif kebocoran untuk outlet yang mendukung fitur ini.",
                json!({}),
                vec![],
            ),
            Self::CashShiftStatus => ("Baca status shift kas outlet.", json!({}), vec![]),
            Self::DeleteOrder => (
                "Ajukan pembatalan order untuk persetujuan pemilik. Gunakan ID dari hasil pencarian dan alasan yang diberikan pengguna.",
                json!({"order_id":id,"reason":string(4,200)}),
                vec!["order_id", "reason"],
            ),
        };
        json!({
            "type":"function",
            "function":{
                "name":self.name(),
                "description":description,
                "parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}
            }
        })
    }
}

pub(crate) fn definitions() -> Vec<Value> {
    Tool::ALL.into_iter().map(Tool::definition).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_schemas_match_names_and_allow_only_operational_writes() {
        assert_eq!(definitions().len(), 10);
        for definition in definitions() {
            let name = definition["function"]["name"].as_str().unwrap();
            assert_eq!(Tool::named(name).unwrap().name(), name);
        }
        for name in ["approve", "reject", "refund", "update_price"] {
            assert!(Tool::named(name).is_none());
        }
        assert!(
            Tool::CreateOrder
                .request(json!({
                    "customer_id": 1, "items": [{"service_id": 1, "qty": 2}], "discount": 20
                }))
                .is_err()
        );
        assert!(
            Tool::UpdateOrderStatus
                .request(json!({"order_id":1,"status":"DIBATALKAN"}))
                .is_err()
        );
        assert!(
            Tool::SearchCustomers
                .request(json!({"q":" ","outlet_id":2}))
                .is_err()
        );
        let search = Tool::SearchCustomers
            .request(json!({"q":"Budi & Dewi"}))
            .unwrap();
        assert_eq!(search.method, Method::GET);
        assert_eq!(search.parameters["q"], "Budi & Dewi");
    }
}
