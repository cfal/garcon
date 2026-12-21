use std::error::Error;

use garcon_base::json_file_store::WriteFileError;
use garcon_base::listener_set::ListenerSet;
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_js::json;
use serde_json::Value;

type BoxError = Box<dyn Error>;
type Result<T> = crate::error::StoreResult<T>;

pub mod access;
pub mod assignments;
pub mod endpoint_resolver;
pub mod reference_writes;
pub mod service;
pub mod store;

#[cfg(test)]
mod tests;

type Listener = dyn Fn() -> std::result::Result<(), BoxError>;

fn publish(listeners: &ListenerSet<Listener>) -> Result<()> {
    Ok(listeners
        .snapshot()
        .into_iter()
        .try_for_each(|listener| listener())?)
}

fn revision(value: &Value) -> Option<i64> {
    json::as_number(value)
        .and_then(JsSafeU64::from_f64)
        .and_then(|number| i64::try_from(number.get()).ok())
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Number(_) => json::as_number(value).is_some_and(|value| value != 0.0),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct UncertainWrite(BoxError);

pub fn renamed_write(error: &(dyn Error + 'static)) -> bool {
    #[cfg(test)]
    if error.is::<UncertainWrite>() {
        return true;
    }
    matches!(error.downcast_ref::<WriteFileError>(), Some(WriteFileError::Atomic(error)) if error.renamed)
}
