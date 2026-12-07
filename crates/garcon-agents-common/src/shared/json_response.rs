//! Ports `server-agents/common/src/shared/json-response.ts` (TypeScript reference).

use std::borrow::Cow;

use garcon_base::errors::{ErrorInput, js_string};
use garcon_js::json;
use serde_json::Value;

pub(crate) fn truthy_message(value: &Value) -> Option<Cow<'_, str>> {
    json::is_truthy(value).then(|| js_string(ErrorInput::Json(value)))
}
