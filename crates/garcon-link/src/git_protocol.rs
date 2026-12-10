use garcon_js::{Number, json::Opaque};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCall {
    pub input: Opaque,
    pub budget_ms: Number,
}
