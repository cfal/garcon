use crate::Bundle;
use garcon_contract::chat_modes::{PERMISSION_MODE_VALUES, THINKING_MODE_VALUES};
use garcon_contract::garcon_workflow_signal::is_signal_name;
use garcon_contract::script::script_encoded_len;
use garcon_contract::script_permissions::ScriptPermissions;
use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowChoice, WorkflowProgram, WorkflowSchema,
    WorkflowSettings, WorkflowSourceRef,
};
use garcon_eval_protocol::{Argument, HostValue, ProposedCall};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
const AGENT_FIELDS: [&str; 12] = [
    "name",
    "prompt",
    "signals",
    "executor_id",
    "project_path",
    "agent_id",
    "model",
    "permission_mode",
    "thinking_mode",
    "api_provider_id",
    "model_endpoint_id",
    "script_permissions",
];
const MAX_NAME_BYTES: usize = 64;
const MAX_DECLARATIONS: usize = 256;
const MAX_DECLARATION_ENTRIES: usize = 256;

pub(crate) fn is_action_id(text: &str) -> bool {
    let mut characters = text.chars();
    text.len() <= MAX_NAME_BYTES
        && characters
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|rest| rest.is_ascii_alphanumeric() || matches!(rest, '_' | '-'))
}

pub(crate) fn is_field_name(text: &str) -> bool {
    let mut characters = text.chars();
    text.len() <= MAX_NAME_BYTES
        && characters
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|rest| rest.is_ascii_alphanumeric() || rest == '_')
}

#[derive(Default)]
pub(crate) struct Declarations {
    pub(crate) actions: Vec<WorkflowAction>,
    bindings: Bindings,
    workflow: Option<(String, WorkflowSchema)>,
    encoded_bytes: usize,
}
#[derive(Default)]
pub(crate) struct Bindings {
    digests: BTreeMap<usize, String>,
    pub(crate) handles: BTreeMap<String, usize>,
}
fn schema(value: Option<&Value>) -> Result<WorkflowSchema, String> {
    let Some(value) = value else {
        return Ok(Default::default());
    };
    let fields: WorkflowSchema = WorkflowSchema::deserialize(value).map_err(|e| e.to_string())?;
    if fields.len() > MAX_DECLARATION_ENTRIES || fields.keys().any(|k| !is_field_name(k)) {
        return Err("Invalid field name or schema size".into());
    }
    Ok(fields)
}
pub(crate) fn key() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
impl Declarations {
    fn charge(
        &mut self,
        value: &impl serde::Serialize,
        limit: usize,
        separator: usize,
    ) -> Result<(), String> {
        let remaining = limit
            .checked_sub(self.encoded_bytes + separator)
            .ok_or("Program too large")?;
        let size = script_encoded_len(value, remaining).ok_or("Program too large")?;
        self.encoded_bytes += size + separator;
        Ok(())
    }
    pub(crate) fn register(
        &mut self,
        bundle: &Bundle,
        call: &ProposedCall,
        name: &str,
        source: Option<WorkflowSourceRef>,
        limit: usize,
    ) -> Result<HostValue, String> {
        let [Argument::Data { value }] = call.args.as_slice() else {
            return Err("Expected one declaration".into());
        };
        if name == "bundled_text" {
            let path = value.as_str().ok_or("Expected a file path")?;
            let text = bundle.file(path).ok_or("Missing bundled file")?;
            if text.len() > limit || script_encoded_len(text, limit).is_none() {
                return Err(
                    "The encoded bundled_text value exceeds the workflow program limit.".into(),
                );
            }
            return Ok(HostValue::Data {
                value: Value::from(text),
            });
        }
        let obj = value.as_object().ok_or("Expected declaration settings")?;
        let text = |field: &str| -> Result<Option<String>, String> {
            obj.get(field)
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                        .ok_or_else(|| format!("Invalid {field}"))
                })
                .transpose()
        };
        let required = |field: &str| text(field)?.ok_or_else(|| format!("Missing {field}"));
        let id = required("name")?;
        let allowed: &[&str] = match name {
            "workflow" => &["name", "inputs"],
            "agent" => &AGENT_FIELDS,
            "user_decision" => &["name", "prompt", "choices"],
            "shell" => &["name", "script", "executor_id", "project_path"],
            _ => return Err("Invalid declaration".into()),
        };
        if let Some(field) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
            return Err(format!("Unknown setting {field}"));
        }
        if name == "workflow" {
            if self.workflow.is_some() {
                return Err("Duplicate workflow".into());
            }
            let header = WorkflowProgram {
                name: id,
                inputs: schema(obj.get("inputs"))?,
                actions: Vec::new(),
            };
            self.charge(&header, limit, 0)?;
            self.workflow = Some((header.name, header.inputs));
            return Ok(HostValue::Ack {});
        }
        if !is_action_id(&id)
            || self.actions.len() >= MAX_DECLARATIONS
            || self.actions.iter().any(|a| a.id == id)
        {
            return Err(format!("Duplicate or invalid action {id}"));
        }
        let mut settings = WorkflowSettings {
            executor_id: text("executor_id")?,
            project_path: text("project_path")?,
            ..Default::default()
        };
        let mut signals = BTreeMap::new();
        let mut choices = Vec::new();
        let kind = match name {
            "agent" => {
                settings.agent_id = text("agent_id")?;
                settings.api_provider_id = text("api_provider_id")?;
                settings.model_endpoint_id = text("model_endpoint_id")?;
                settings.model = text("model")?;
                if let Some(mode) = text("permission_mode")? {
                    settings.permission_mode = Some(
                        PERMISSION_MODE_VALUES
                            .iter()
                            .copied()
                            .find(|v| v.as_str() == mode)
                            .ok_or("Unknown permission_mode")?,
                    )
                }
                if let Some(mode) = text("thinking_mode")? {
                    settings.thinking_mode = Some(
                        THINKING_MODE_VALUES
                            .iter()
                            .copied()
                            .find(|v| v.as_str() == mode)
                            .ok_or("Unknown thinking_mode")?,
                    )
                }
                if let Some(v) = obj.get("signals") {
                    for (signal, fields) in v.as_object().ok_or("Expected signals dictionary")? {
                        if !is_signal_name(signal) || signals.len() >= MAX_DECLARATION_ENTRIES {
                            return Err("Invalid signal name or count".into());
                        }
                        signals.insert(signal.clone(), schema(Some(fields))?);
                    }
                }
                let defaults = &bundle.run_defaults;
                settings.agent_id = settings.agent_id.or_else(|| defaults.agent_id.clone());
                settings.model = settings.model.or_else(|| defaults.model.clone());
                settings.api_provider_id = settings
                    .api_provider_id
                    .or_else(|| defaults.api_provider_id.clone());
                settings.model_endpoint_id = settings
                    .model_endpoint_id
                    .or_else(|| defaults.model_endpoint_id.clone());
                settings.permission_mode = settings.permission_mode.or(defaults.permission_mode);
                settings.thinking_mode = settings.thinking_mode.or(defaults.thinking_mode);
                settings.script_permissions = obj
                    .get("script_permissions")
                    .map(|value| {
                        serde_json::from_value::<ScriptPermissions>(value.clone())
                            .map_err(|error| error.to_string())
                    })
                    .transpose()?
                    .or_else(|| defaults.script_permissions.clone());
                WorkflowActionKind::Agent
            }
            "shell" => WorkflowActionKind::Shell,
            _ => {
                let mut seen = BTreeSet::new();
                for choice in obj
                    .get("choices")
                    .and_then(Value::as_array)
                    .filter(|v| !v.is_empty() && v.len() <= MAX_DECLARATION_ENTRIES)
                    .ok_or("Expected choices")?
                {
                    let id = choice
                        .get("id")
                        .and_then(Value::as_str)
                        .ok_or("Expected choice id")?;
                    let fields = schema(choice.get("fields"))?;
                    if !is_action_id(id)
                        || !seen.insert(id)
                        || fields.contains_key("choice")
                        || choice
                            .as_object()
                            .is_none_or(|o| o.keys().any(|k| k != "id" && k != "fields"))
                    {
                        return Err("Invalid choice".into());
                    }
                    choices.push(WorkflowChoice {
                        id: id.into(),
                        fields,
                    });
                }
                WorkflowActionKind::UserDecision
            }
        };
        let action = WorkflowAction {
            id,
            kind,
            settings,
            signals,
            choices,
            source,
            prompt: text("prompt")?,
            script: text("script")?,
        };
        if kind == WorkflowActionKind::Shell {
            required("script")?;
        } else {
            required("prompt")?;
        }
        self.charge(&action, limit, usize::from(!self.actions.is_empty()))?;
        let key = key();
        self.bindings
            .handles
            .insert(key.clone(), self.actions.len());
        self.actions.push(action);
        Ok(HostValue::Ref { key })
    }
    pub(crate) fn finish(self) -> Result<(WorkflowProgram, Bindings), String> {
        let (name, inputs) = self.workflow.ok_or("Missing workflow registration")?;
        Ok((
            WorkflowProgram {
                name,
                inputs,
                actions: self.actions,
            },
            self.bindings,
        ))
    }
}
impl Bindings {
    pub(crate) fn digest(&mut self, program: &WorkflowProgram, index: usize) -> Option<&str> {
        let action = program.actions.get(index)?;
        Some(self.digests.entry(index).or_insert_with(|| {
            let mut semantic = serde_json::json!(action);
            if let Value::Object(fields) = &mut semantic {
                fields.remove("source");
            }
            garcon_contract::workflows::workflow_json_digest(semantic)
        }))
    }
}
