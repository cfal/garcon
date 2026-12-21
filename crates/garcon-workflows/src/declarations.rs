use crate::Bundle;
use garcon_contract::chat_modes::PERMISSION_MODE_VALUES;
use garcon_contract::garcon_workflow_signal::is_signal_name;
use garcon_contract::script::script_encoded_len;
use garcon_contract::script_permissions::ScriptPermissions;
use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowChoice, WorkflowFieldType, WorkflowModelSpec,
    WorkflowProgram, WorkflowProjectSpec, WorkflowSchema, WorkflowSettings, WorkflowSourceRef,
};
use garcon_eval_protocol::{Argument, HostValue, ProposedCall};

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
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
pub(crate) fn valid_field_names<T>(fields: &BTreeMap<String, T>) -> bool {
    fields.len() <= MAX_DECLARATION_ENTRIES && fields.keys().all(|name| is_field_name(name))
}

fn input_schema(value: Option<&Value>) -> Result<WorkflowSchema, String> {
    let Some(value) = value else {
        return Ok(Default::default());
    };
    let fields: WorkflowSchema = crate::records::schema(value)?;
    if !valid_field_names(&fields) {
        return Err("Invalid field name or schema size".into());
    }
    Ok(fields)
}
fn schema(value: Option<&Value>) -> Result<WorkflowSchema, String> {
    let fields = input_schema(value)?;
    if fields.values().any(|field| {
        matches!(
            field,
            WorkflowFieldType::Model
                | WorkflowFieldType::Project
                | WorkflowFieldType::ProjectAllowNew
        )
    }) {
        return Err("Selections are not allowed in signal data".into());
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
        if name == "workflow" {
            let id = required("name")?;
            if self.workflow.is_some() {
                return Err("Duplicate workflow".into());
            }
            let header = WorkflowProgram {
                name: id,
                inputs: input_schema(obj.get("inputs"))?,
                actions: Vec::new(),
            };
            self.charge(&header, limit, 0)?;
            self.workflow = Some((header.name, header.inputs));
            return Ok(HostValue::Ack {});
        }
        if name != "site" {
            return Err("Invalid declaration".into());
        }
        let method = required("method")?;
        let id = text("name")?.unwrap_or_else(|| format!("site_{}_{}", call.line, call.column));
        if !is_action_id(&id)
            || self.actions.len() >= MAX_DECLARATIONS
            || self.actions.iter().any(|a| a.id == id)
        {
            return Err(format!("Duplicate or invalid action {id}"));
        }
        let mut settings = WorkflowSettings::default();
        let mut signals = BTreeMap::new();
        let mut choices = Vec::new();
        let defaults = &bundle.run_defaults;
        let start = matches!(method.as_str(), "start_chat" | "start_chat_blocking");
        let shell = text("agent_id")?.as_deref() == Some("shell");
        if shell
            && (!start
                || obj.contains_key("model")
                || obj.contains_key("model_dynamic")
                || obj.contains_key("permission_mode")
                || obj.contains_key("script_permissions"))
        {
            return Err("Invalid Shell settings".into());
        }
        let kind = match method.as_str() {
            "get_turn" => WorkflowActionKind::GetTurn,
            "resume_chat" | "resume_chat_blocking" => WorkflowActionKind::ResumeAgent,
            "start_chat" | "start_chat_blocking" if shell => WorkflowActionKind::Shell,
            "start_chat"
            | "start_chat_blocking"
            | "fork"
            | "each"
            | "each_signal"
            | "collect_signals" => {
                settings.agent_id = text("agent_id")?;
                settings.dynamic_model = obj.get("model_dynamic") == Some(&Value::Bool(true));
                let model = obj
                    .get("model")
                    .map(|v| {
                        crate::records::selection("model", v).and_then(|v| {
                            serde_json::from_value::<WorkflowModelSpec>(v)
                                .map_err(|e| e.to_string())
                        })
                    })
                    .transpose()?;
                settings.inherits_model = !settings.dynamic_model && model.is_none();
                if !settings.dynamic_model {
                    let compatible = |spec: &&WorkflowModelSpec| {
                        settings
                            .agent_id
                            .as_ref()
                            .is_none_or(|agent| agent == &spec.agent_id)
                    };
                    let inherited = bundle
                        .target
                        .as_ref()
                        .and_then(|target| target.model_spec.as_ref())
                        .filter(compatible)
                        .or_else(|| defaults.model_spec.as_ref().filter(compatible));
                    if let Some(m) = model.as_ref().or(inherited) {
                        if settings.agent_id.as_ref().is_some_and(|a| a != &m.agent_id)
                            || m.agent_id == "shell"
                        {
                            return Err("Conflicting model agent".into());
                        }
                        settings.executor_id = Some(m.executor_id.clone());
                        settings.agent_id = Some(m.agent_id.clone());
                        settings.model = Some(m.model.clone());
                        settings.api_provider_id = m.api_provider_id.clone();
                        settings.model_endpoint_id = m.model_endpoint_id.clone();
                        settings.thinking_mode = m.thinking_mode;
                    } else if defaults.model_spec.is_none()
                        && (settings.agent_id.is_none() || settings.agent_id == defaults.agent_id)
                    {
                        settings.agent_id = settings.agent_id.or_else(|| defaults.agent_id.clone());
                        settings.model = defaults.model.clone();
                        settings.api_provider_id = defaults.api_provider_id.clone();
                        settings.model_endpoint_id = defaults.model_endpoint_id.clone();
                        settings.thinking_mode = defaults.thinking_mode;
                    }
                }
                if settings.agent_id.as_deref() == Some("shell") {
                    return Err("Conversational defaults cannot select Shell".into());
                }
                if let Some(mode) = text("permission_mode")? {
                    settings.permission_mode = Some(
                        PERMISSION_MODE_VALUES
                            .iter()
                            .copied()
                            .find(|v| v.as_str() == mode)
                            .ok_or("Unknown permission_mode")?,
                    )
                }
                if let Some(signal) = text("signal")? {
                    if !is_signal_name(&signal) {
                        return Err("Invalid signal name".into());
                    }
                    signals.insert(signal, schema(obj.get("schema"))?);
                }
                settings.permission_mode = settings.permission_mode.or(defaults.permission_mode);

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
            "ask" if obj.contains_key("fields") => {
                let fields = input_schema(obj.get("fields"))?;
                if fields.is_empty() || fields.contains_key("choice") || obj.contains_key("choices")
                {
                    return Err("Invalid decision fields".into());
                }
                choices.push(WorkflowChoice {
                    id: String::new(),
                    fields,
                });
                WorkflowActionKind::UserDecision
            }
            "ask" => {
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
                    let fields = input_schema(choice.get("fields"))?;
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
            _ => return Err("Invalid workflow method".into()),
        };
        if matches!(kind, WorkflowActionKind::Agent | WorkflowActionKind::Shell) {
            settings.dynamic_project = obj.get("project_dynamic") == Some(&Value::Bool(true));
            if settings.dynamic_project
                && settings.model.is_some()
                && settings.executor_id.is_none()
            {
                return Err(
                    "Use runDefaults.modelSpec instead of runDefaults.model for a dynamic project"
                        .into(),
                );
            }
            let project = obj
                .get("project")
                .map(|v| {
                    crate::records::selection("project", v).and_then(|v| {
                        serde_json::from_value::<WorkflowProjectSpec>(v).map_err(|e| e.to_string())
                    })
                })
                .transpose()?;
            settings.inherits_project = !settings.dynamic_project && project.is_none();
            if !settings.dynamic_project
                && let Some(p) = project
                    .as_ref()
                    .or_else(|| bundle.target.as_ref()?.project_spec.as_ref())
                    .or(defaults.project_spec.as_ref())
            {
                if settings
                    .executor_id
                    .as_ref()
                    .is_some_and(|e| e != &p.executor_id)
                {
                    return Err("Model and project must use the same executor".into());
                }
                settings.executor_id = Some(p.executor_id.clone());
                settings.project_path = Some(p.project_path.clone());
            }
        }
        let action = WorkflowAction {
            id,
            kind,
            settings,
            signals,
            choices,
            source,
            prompt: if shell { None } else { text("prompt")? },
            script: if shell {
                Some(required("prompt")?)
            } else {
                None
            },
        };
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
