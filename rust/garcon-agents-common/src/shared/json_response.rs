//! Ports `server-agents/common/src/shared/json-response.ts`.

use std::borrow::Cow;

use garcon_base::errors::{ErrorInput, js_string};
use serde_json::Value;

pub(crate) fn truthy_message(value: &Value) -> Option<Cow<'_, str>> {
    let truthy = match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    };
    truthy.then(|| js_string(ErrorInput::Json(value)))
}
