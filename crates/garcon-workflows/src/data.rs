use garcon_contract::workflows::WorkflowData;
use serde_json::Value;
pub(crate) fn record_value(record: &WorkflowData) -> Value {
    Value::Object(
        record
            .iter()
            .map(|(name, item)| (name.clone(), item.clone()))
            .collect(),
    )
}
