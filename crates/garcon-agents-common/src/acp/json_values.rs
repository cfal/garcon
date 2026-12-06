use std::error::Error;

use garcon_base::errors::NamedError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::as_number;
use serde_json::Value;

pub(super) fn null_member_error(expression: &str) -> Box<dyn Error> {
    NamedError {
        name: "TypeError".to_owned(),
        message: format!("null is not an object (evaluating '{expression}')"),
        code: None,
    }
    .into()
}

pub(super) fn member<'a>(
    object: &'a Value,
    key: &str,
    expression: &str,
) -> ExecutorResult<Option<&'a Value>> {
    match object {
        Value::Object(entries) => Ok(entries.get(key)),
        Value::Null => Err(null_member_error(expression)),
        _ => Ok(None),
    }
}

pub(super) fn is_number(value: &Value, expected: f64) -> bool {
    as_number(value) == Some(expected)
}
