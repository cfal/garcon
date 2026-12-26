use garcon_contract::workflows::{
    WorkflowFieldType, WorkflowModelSpec, WorkflowProjectSpec, WorkflowSchema,
};
use serde_json::Value;

const KEYS: &[(&str, &str)] = &[
    ("executor_id", "executorId"),
    ("agent_id", "agentId"),
    ("provider_id", "apiProviderId"),
    ("endpoint_id", "modelEndpointId"),
    ("reasoning_effort", "thinkingMode"),
    ("project_path", "projectPath"),
    ("receipt_id", "receiptId"),
    ("chat_id", "chatId"),
    ("turn_id", "turnId"),
    ("exit_code", "exitCode"),
];

pub(crate) fn wire(mut value: Value) -> Result<Value, String> {
    let fields = value.as_object_mut().ok_or("Expected record")?;
    for &(python, shared) in KEYS {
        if fields.contains_key(shared) {
            return Err(format!("Expected {python}"));
        }
        if let Some(v) = fields.remove(python) {
            fields.insert(shared.into(), v);
        }
    }
    Ok(value)
}
pub(crate) fn python(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        for &(python, shared) in KEYS {
            if let Some(v) = fields.remove(shared) {
                fields.insert(python.into(), v);
            }
        }
    }
    value
}
pub(crate) fn selection(key: &str, value: &Value) -> Result<Value, String> {
    let invalid = || selection_error(key, value);
    let v = wire(value.clone()).map_err(|_| invalid())?;
    if key == "model" {
        let model: WorkflowModelSpec =
            serde_json::from_value(v.clone()).map_err(|_| invalid())?;
        if model.agent_id == "shell" {
            return Err("A model cannot select Shell".into());
        }
    } else {
        serde_json::from_value::<WorkflowProjectSpec>(v.clone()).map_err(|_| invalid())?;
    }
    Ok(v)
}
fn selection_error(key: &str, value: &Value) -> String {
    let hint = if key == "model" {
        r#"Use model=create_model_spec(executor_id=..., agent_id="claude", model="haiku") or a model input."#
    } else {
        "Use project=create_project_spec(executor_id=..., project_path=...) or a project input."
    };
    let kind = match value {
        Value::Null => "None",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => return format!("Invalid {key} record. {hint}"),
    };
    format!("{key} must be a record, not {kind}. {hint}")
}
pub(crate) fn field(kind: Option<&WorkflowFieldType>, value: &Value) -> Value {
    match kind {
        Some(
            WorkflowFieldType::Model
            | WorkflowFieldType::Project
            | WorkflowFieldType::ProjectAllowNew,
        ) => python(value.clone()),
        _ => value.clone(),
    }
}
pub(crate) fn schema(value: &Value) -> Result<WorkflowSchema, String> {
    let mut value = value.clone();
    for field in value.as_object_mut().ok_or("Expected schema")?.values_mut() {
        if let Some(obj) = field.as_object_mut()
            && let Some(v) = obj.remove("allow_new")
            && obj.insert("allowNew".into(), v).is_some()
        {
            return Err("Duplicate project setting".into());
        }
    }
    serde_json::from_value(value).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remote_selections_round_trip_only_through_declared_fields() {
        let model = json!({"kind":"model","executor_id":"remote","agent_id":"codex","model":"test","provider_id":"p","endpoint_id":"e","reasoning_effort":null});
        let project = json!({"kind":"project","executor_id":"remote","project_path":"/work"});
        for (key, kind, v) in [
            ("model", WorkflowFieldType::Model, model),
            ("project", WorkflowFieldType::ProjectAllowNew, project),
        ] {
            let shared = selection(key, &v).unwrap();
            assert_eq!(shared["executorId"], "remote");
            assert_eq!(field(Some(&kind), &shared), v);
            assert_eq!(field(Some(&WorkflowFieldType::Json), &shared), shared);
        }
    }
}
