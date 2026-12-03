use std::error::Error;

use garcon_base::json_file_store::{JsonFileStore, JsonWriteOptions, WriteFileError};
use garcon_base::listener_set::ListenerSet;
use garcon_js::{is_safe_integer, json};
use serde::Serialize;
use serde_json::Value;

type BoxError = Box<dyn Error>;
type Result<T> = std::result::Result<T, BoxError>;

pub mod access;
pub mod assignments;
pub mod endpoint_resolver;
pub mod reference_writes;
pub mod service;
pub mod store;

#[cfg(test)]
mod tests;

type Listener = dyn Fn() -> Result<()>;

fn publish(listeners: &ListenerSet<Listener>) -> Result<()> {
    listeners
        .snapshot()
        .into_iter()
        .try_for_each(|listener| listener())
}

fn revision(value: &Value) -> Option<i64> {
    json::as_number(value)
        .filter(|number| *number >= 0.0 && is_safe_integer(*number))
        .map(|number| number as i64)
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

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct UncertainWrite(BoxError);

pub fn renamed_write(error: &(dyn Error + 'static)) -> bool {
    error.is::<UncertainWrite>()
        || matches!(error.downcast_ref::<WriteFileError>(), Some(WriteFileError::Atomic(error)) if error.renamed)
}

#[async_trait::async_trait(?Send)]
trait SnapshotWriter<T> {
    async fn write(&self, path: &str, value: &T) -> Result<()>;
}

#[async_trait::async_trait(?Send)]
impl<T: Serialize> SnapshotWriter<T> for JsonFileStore {
    async fn write(&self, path: &str, value: &T) -> Result<()> {
        self.write_json_file_atomic(
            path,
            value,
            JsonWriteOptions {
                mode: Some(0o600),
                ..Default::default()
            },
        )
        .await
        .map_err(Into::into)
    }
}
