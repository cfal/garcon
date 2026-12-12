use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use garcon_contract::chat_modes::{PERMISSION_MODE_VALUES, THINKING_MODE_VALUES};
use garcon_contract::garcon_workflow_signal::is_signal_name;
use garcon_contract::script_permissions::{ScriptPermissionMode, ScriptPermissions};
use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowChoice, WorkflowDiagnostic, WorkflowFieldType,
    WorkflowProgram, WorkflowSchema, WorkflowSettings, WorkflowSourceRef,
};
use mlua::chunk::ChunkMode;
use mlua::{Function, Lua, Table, Value as LuaValue};

use crate::canonical::digest_of;
use crate::diagnostics::{DiagnosticCode, error};
use crate::sandbox::{ActionHandle, Host, Phase, WorkflowHandle};
use garcon_script::keys::{EntriesError, sorted_entries};

pub(crate) struct ActionDeclaration {
    pub(crate) action: WorkflowAction,
    pub(crate) source: Option<WorkflowSourceRef>,
    pub(crate) digest: String,
}

pub(crate) struct WorkflowDeclaration {
    pub(crate) name: String,
    pub(crate) inputs: WorkflowSchema,
    pub(crate) run: Function,
}

#[derive(Default)]
pub(crate) struct Declarations {
    pub(crate) actions: Vec<ActionDeclaration>,
    pub(crate) workflows: Vec<WorkflowDeclaration>,
}

pub(crate) struct Program {
    pub(crate) workflow: WorkflowProgram,
    pub(crate) run: Function,
}

const AGENT_FIELDS: [&str; 12] = [
    "id",
    "prompt",
    "fork_sources",
    "signals",
    "executor_id",
    "project_path",
    "agent_id",
    "model",
    "permission_mode",
    "thinking_mode",
    "api_provider_id",
    "model_endpoint_id",
];
const AGENT_V2_FIELDS: [&str; 12] = [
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
const SHELL_FIELDS: [&str; 4] = ["id", "script", "executor_id", "project_path"];
const SHELL_V2_FIELDS: [&str; 4] = ["name", "script", "executor_id", "project_path"];
const DECISION_FIELDS: [&str; 3] = ["id", "prompt", "choices"];
const DECISION_V2_FIELDS: [&str; 3] = ["name", "prompt", "choices"];
const WORKFLOW_FIELDS: [&str; 3] = ["name", "inputs", "run"];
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

struct Spec<'a> {
    lua: &'a Lua,
    host: &'a Host,
    table: Table,
    subject: &'static str,
}

impl<'a> Spec<'a> {
    fn open(
        lua: &'a Lua,
        host: &'a Host,
        value: LuaValue,
        subject: &'static str,
        allowed: &[&str],
    ) -> mlua::Result<Spec<'a>> {
        let LuaValue::Table(table) = value else {
            return Err(host.located(lua, format!("{subject} needs a table of settings")));
        };
        let mut unknown = BTreeSet::new();
        for (key, _) in entries(lua, host, &table, subject)? {
            match &key {
                LuaValue::String(name)
                    if allowed
                        .iter()
                        .any(|field| name.as_bytes().as_ref() == field.as_bytes()) => {}
                LuaValue::String(name) => {
                    unknown.insert(name.to_string_lossy());
                }
                _ => return Err(host.located(lua, format!("{subject} fields must be named"))),
            }
        }
        if let Some(name) = unknown.into_iter().next() {
            return Err(host.located(lua, format!("{subject} has no setting named {name:?}")));
        }
        Ok(Spec {
            lua,
            host,
            table,
            subject,
        })
    }

    fn fail(&self, message: impl AsRef<str>) -> mlua::Error {
        self.host
            .located(self.lua, format!("{}: {}", self.subject, message.as_ref()))
    }

    fn text(&self, field: &str) -> mlua::Result<Option<String>> {
        match self.table.raw_get::<LuaValue>(field)? {
            LuaValue::Nil => Ok(None),
            LuaValue::String(text) => {
                let bytes = text.as_bytes();
                if bytes.is_empty() {
                    return Err(self.fail(format!("{field} must not be empty")));
                }
                if bytes.len() > self.host.limits.max_value_bytes {
                    return Err(self.fail(format!("{field} is too long")));
                }
                self.host.charge_program(self.lua, bytes.len())?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| self.fail(format!("{field} must be valid UTF-8")))?;
                Ok(Some(text.to_owned()))
            }
            other => Err(self.fail(format!("{field} must be text, got {}", other.type_name()))),
        }
    }

    fn required_text(&self, field: &str) -> mlua::Result<String> {
        self.text(field)?
            .ok_or_else(|| self.fail(format!("{field} is required")))
    }

    fn id(&self) -> mlua::Result<String> {
        self.identifier("id")
    }

    fn action_id(&self) -> mlua::Result<String> {
        let field = if self.host.bundle.semantics_version().is_v1() {
            "id"
        } else {
            "name"
        };
        self.identifier(field)
    }

    fn identifier(&self, field: &str) -> mlua::Result<String> {
        let id = self.required_text(field)?;
        if !is_action_id(&id) {
            return Err(self.fail(format!(
                "{field} must start with a letter and use only letters, digits, '_' and '-' (at most 64)"
            )));
        }
        Ok(id)
    }

    fn sequence(&self, field: &str) -> mlua::Result<Vec<LuaValue>> {
        match self.table.raw_get::<LuaValue>(field)? {
            LuaValue::Nil => Ok(Vec::new()),
            LuaValue::Table(table) => sequence(self.lua, self.host, &table)
                .map_err(|_| self.fail(format!("{field} must be a list"))),
            other => Err(self.fail(format!("{field} must be a list, got {}", other.type_name()))),
        }
    }
}

fn entries(
    lua: &Lua,
    host: &Host,
    table: &Table,
    subject: &str,
) -> mlua::Result<Vec<(LuaValue, LuaValue)>> {
    sorted_entries(table, MAX_DECLARATION_ENTRIES).map_err(|failure| match failure {
        EntriesError::TooMany => host.located(
            lua,
            format!("{subject} has more than {MAX_DECLARATION_ENTRIES} entries"),
        ),
        EntriesError::Lua(failure) => failure,
    })
}

fn charged_name(lua: &Lua, host: &Host, name: &mlua::LuaString) -> mlua::Result<String> {
    let bytes = name.as_bytes();
    host.charge_program(lua, bytes.len())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn sequence(lua: &Lua, host: &Host, table: &Table) -> mlua::Result<Vec<LuaValue>> {
    let mut items: Vec<(i64, LuaValue)> = Vec::new();
    for (key, item) in entries(lua, host, table, "a list")? {
        let LuaValue::Integer(index) = key else {
            return Err(host.located(lua, "expected a list"));
        };
        items.push((index, item));
    }
    if !items
        .iter()
        .enumerate()
        .all(|(position, (index, _))| usize::try_from(*index).ok() == Some(position + 1))
    {
        return Err(host.located(lua, "expected a list"));
    }
    Ok(items.into_iter().map(|(_, item)| item).collect())
}

fn schema(lua: &Lua, host: &Host, value: LuaValue, subject: &str) -> mlua::Result<WorkflowSchema> {
    let table = match value {
        LuaValue::Nil => return Ok(WorkflowSchema::new()),
        LuaValue::Table(table) => table,
        other => {
            return Err(host.located(
                lua,
                format!(
                    "{subject} must be a table of field types, got {}",
                    other.type_name()
                ),
            ));
        }
    };
    let mut out = WorkflowSchema::new();
    for (key, kind) in entries(lua, host, &table, subject)? {
        let name = match &key {
            LuaValue::String(name) => charged_name(lua, host, name)?,
            _ => return Err(host.located(lua, format!("{subject} field names must be text"))),
        };
        if !is_field_name(&name) {
            return Err(host.located(
                lua,
                format!("{subject} field {name:?} must be a name of letters, digits and '_'"),
            ));
        }
        let kind = match &kind {
            LuaValue::String(text) => match text.as_bytes().as_ref() {
                b"text" => WorkflowFieldType::Text,
                b"number" => WorkflowFieldType::Number,
                b"boolean" => WorkflowFieldType::Boolean,
                b"json" => WorkflowFieldType::Json,
                _ => {
                    return Err(host.located(
                        lua,
                        format!("{subject} field {name:?} must be \"text\", \"number\", \"boolean\" or \"json\""),
                    ));
                }
            },
            _ => {
                return Err(host.located(
                    lua,
                    format!("{subject} field {name:?} must name a type such as \"text\""),
                ));
            }
        };
        out.insert(name, kind);
    }
    Ok(out)
}

fn settings(spec: &Spec<'_>, kind: WorkflowActionKind) -> mlua::Result<WorkflowSettings> {
    let mut settings = WorkflowSettings {
        executor_id: spec.text("executor_id")?,
        project_path: spec.text("project_path")?,
        ..WorkflowSettings::default()
    };
    if kind != WorkflowActionKind::Agent {
        return Ok(settings);
    }
    settings.agent_id = spec.text("agent_id")?;
    settings.model = spec.text("model")?;
    settings.api_provider_id = spec.text("api_provider_id")?;
    settings.model_endpoint_id = spec.text("model_endpoint_id")?;
    if let Some(mode) = spec.text("permission_mode")? {
        settings.permission_mode = Some(
            PERMISSION_MODE_VALUES
                .iter()
                .copied()
                .find(|value| value.as_str() == mode)
                .ok_or_else(|| {
                    spec.fail(format!("permission_mode {mode:?} is not a known mode"))
                })?,
        );
    }
    if let Some(mode) = spec.text("thinking_mode")? {
        settings.thinking_mode = Some(
            THINKING_MODE_VALUES
                .iter()
                .copied()
                .find(|value| value.as_str() == mode)
                .ok_or_else(|| spec.fail(format!("thinking_mode {mode:?} is not a known mode")))?,
        );
    }
    Ok(settings)
}

fn declare(lua: &Lua, host: &Host, mut action: WorkflowAction) -> mlua::Result<ActionHandle> {
    let mut declarations = host.declarations.borrow_mut();
    if declarations.actions.len() >= MAX_DECLARATIONS {
        return Err(host.located(
            lua,
            format!("a workflow declares at most {MAX_DECLARATIONS} actions"),
        ));
    }
    if declarations
        .actions
        .iter()
        .any(|existing| existing.action.id == action.id)
    {
        return Err(host.located(
            lua,
            format!("the action id {:?} is declared twice", action.id),
        ));
    }
    let encoded =
        serde_json::to_value(&action).map_err(|failure| host.located(lua, failure.to_string()))?;
    let source = host.source_ref(lua);
    if !host.bundle.semantics_version().is_v1() {
        action.source = source.clone();
    }
    let index = declarations.actions.len();
    declarations.actions.push(ActionDeclaration {
        action,
        source,
        digest: digest_of(&encoded),
    });
    Ok(ActionHandle(index))
}

fn agent(lua: &Lua, host: &Host, value: LuaValue) -> mlua::Result<ActionHandle> {
    host.require_phase(lua, Phase::Load, "agent{...}")?;
    let legacy = host.bundle.semantics_version().is_v1();
    let fields: &[&str] = if legacy {
        &AGENT_FIELDS
    } else {
        &AGENT_V2_FIELDS
    };
    let spec = Spec::open(lua, host, value, "agent", fields)?;
    let id = spec.action_id()?;
    let prompt = spec.required_text("prompt")?;
    let mut fork_sources = Vec::new();
    for item in spec.sequence("fork_sources")? {
        match item {
            LuaValue::String(text) => fork_sources.push(charged_name(lua, host, &text)?),
            _ => return Err(spec.fail("fork_sources must list action ids")),
        }
    }
    let mut signals = BTreeMap::new();
    match spec.table.raw_get::<LuaValue>("signals")? {
        LuaValue::Nil => {}
        LuaValue::Table(table) => {
            for (key, fields) in entries(lua, host, &table, "agent signals")? {
                let LuaValue::String(name) = key else {
                    return Err(spec.fail("signals must map signal names to field types"));
                };
                let name = charged_name(lua, host, &name)?;
                if !is_signal_name(&name) {
                    return Err(
                        spec.fail(format!("signal {name:?} must match [a-z][a-z0-9_]{{0,63}}"))
                    );
                }
                signals.insert(
                    name.clone(),
                    schema(lua, host, fields, &format!("agent signal {name}"))?,
                );
            }
        }
        other => {
            return Err(spec.fail(format!(
                "signals must be a table, got {}",
                other.type_name()
            )));
        }
    }
    let mut settings = settings(&spec, WorkflowActionKind::Agent)?;
    if !legacy {
        let profile = spec.table.raw_get::<LuaValue>("script_permissions")?;
        let profile = if profile.is_nil() {
            ScriptPermissions::OFF
        } else {
            let fields = host.convert_record(lua, &profile, "script_permissions")?;
            let value = serde_json::Value::Object(fields.into_iter().collect());
            let profile =
                serde_json::from_value(value).map_err(|error| spec.fail(error.to_string()))?;
            ScriptPermissions::workflow_child(profile)
        };
        if !signals.is_empty() && profile.mode() != ScriptPermissionMode::Off {
            return Err(spec.fail("a signal producer cannot enable ordinary script permissions"));
        }
        settings.script_permissions = Some(profile);
    }
    declare(
        lua,
        host,
        WorkflowAction {
            id,
            kind: WorkflowActionKind::Agent,
            prompt: Some(prompt),
            script: None,
            settings,
            choices: Vec::new(),
            fork_sources,
            signals,
            source: None,
        },
    )
}

fn shell(lua: &Lua, host: &Host, value: LuaValue) -> mlua::Result<ActionHandle> {
    host.require_phase(lua, Phase::Load, "shell{...}")?;
    let fields = if host.bundle.semantics_version().is_v1() {
        &SHELL_FIELDS
    } else {
        &SHELL_V2_FIELDS
    };
    let spec = Spec::open(lua, host, value, "shell", fields)?;
    let id = spec.action_id()?;
    let script = spec.required_text("script")?;
    let settings = settings(&spec, WorkflowActionKind::Shell)?;
    declare(
        lua,
        host,
        WorkflowAction {
            id,
            kind: WorkflowActionKind::Shell,
            prompt: None,
            script: Some(script),
            settings,
            choices: Vec::new(),
            fork_sources: Vec::new(),
            signals: BTreeMap::new(),
            source: None,
        },
    )
}

fn user_decision(lua: &Lua, host: &Host, value: LuaValue) -> mlua::Result<ActionHandle> {
    host.require_phase(lua, Phase::Load, "user_decision{...}")?;
    let fields = if host.bundle.semantics_version().is_v1() {
        &DECISION_FIELDS
    } else {
        &DECISION_V2_FIELDS
    };
    let spec = Spec::open(lua, host, value, "user_decision", fields)?;
    let id = spec.action_id()?;
    let prompt = spec.required_text("prompt")?;
    let mut choices: Vec<WorkflowChoice> = Vec::new();
    for item in spec.sequence("choices")? {
        let choice = Spec::open(lua, host, item, "user_decision choice", &["id", "fields"])?;
        let choice_id = choice.id()?;
        if choices.iter().any(|existing| existing.id == choice_id) {
            return Err(spec.fail(format!("choice {choice_id:?} is listed twice")));
        }
        let fields = schema(
            lua,
            host,
            choice.table.raw_get::<LuaValue>("fields")?,
            &format!("choice {choice_id}"),
        )?;
        if fields.contains_key("choice") {
            return Err(spec.fail("a choice field cannot be named \"choice\""));
        }
        choices.push(WorkflowChoice {
            id: choice_id,
            fields,
        });
    }
    if choices.is_empty() {
        return Err(spec.fail("choices must list at least one choice"));
    }
    declare(
        lua,
        host,
        WorkflowAction {
            id,
            kind: WorkflowActionKind::UserDecision,
            prompt: Some(prompt),
            script: None,
            settings: WorkflowSettings::default(),
            choices,
            fork_sources: Vec::new(),
            signals: BTreeMap::new(),
            source: None,
        },
    )
}

fn workflow(lua: &Lua, host: &Host, value: LuaValue) -> mlua::Result<WorkflowHandle> {
    host.require_phase(lua, Phase::Load, "workflow{...}")?;
    let spec = Spec::open(lua, host, value, "workflow", &WORKFLOW_FIELDS)?;
    let name = spec.required_text("name")?;
    let inputs = schema(
        lua,
        host,
        spec.table.raw_get::<LuaValue>("inputs")?,
        "workflow inputs",
    )?;
    let run = match spec.table.raw_get::<LuaValue>("run")? {
        LuaValue::Function(function) => function,
        _ => return Err(spec.fail("run must be a function(wf, inputs)")),
    };
    let mut declarations = host.declarations.borrow_mut();
    if !declarations.workflows.is_empty() {
        return Err(host.located(lua, "a bundle declares exactly one workflow"));
    }
    declarations
        .workflows
        .push(WorkflowDeclaration { name, inputs, run });
    Ok(WorkflowHandle(declarations.workflows.len() - 1))
}

fn module_path(name: &str) -> Option<String> {
    if name.split('.').all(is_field_name) {
        Some(format!("{}.lua", name.replace('.', "/")))
    } else {
        None
    }
}

fn require(lua: &Lua, host: &Host, name: String) -> mlua::Result<LuaValue> {
    host.require_phase(lua, Phase::Load, "require")?;
    let Some(path) = module_path(&name) else {
        return Err(host.located(
            lua,
            format!("require({name:?}) must name a bundled module such as \"lib.helpers\""),
        ));
    };
    match host.modules.borrow().get(&path) {
        Some(Some(value)) => return Ok(value.clone()),
        Some(None) => {
            return Err(host.located(lua, format!("require({name:?}) is part of a require cycle")));
        }
        None => {}
    }
    let Some(text) = host.bundle.file(&path).map(str::to_owned) else {
        return Err(host.located(
            lua,
            format!("require({name:?}) found no bundled file {path:?}"),
        ));
    };
    let Some(env) = host.env.borrow().clone() else {
        return Err(host.located(lua, "the sandbox environment is not ready"));
    };
    host.modules.borrow_mut().insert(path.clone(), None);
    let value: LuaValue = lua
        .load(text)
        .set_name(format!("={path}"))
        .set_mode(ChunkMode::Text)
        .set_environment(env)
        .call(())?;
    let value = if value.is_nil() {
        LuaValue::Boolean(true)
    } else {
        value
    };
    host.modules.borrow_mut().insert(path, Some(value.clone()));
    Ok(value)
}

fn bundled_text(lua: &Lua, host: &Host, path: String) -> mlua::Result<String> {
    host.require_phase(lua, Phase::Load, "bundled_text")?;
    host.bundle
        .file(&path)
        .map(str::to_owned)
        .ok_or_else(|| host.located(lua, format!("bundled_text({path:?}) names no bundled file")))
}

pub(crate) fn register(lua: &Lua, host: &Rc<Host>, functions: &Table) -> mlua::Result<()> {
    let shared = Rc::clone(host);
    functions.set(
        "agent",
        lua.create_function(move |lua, value: LuaValue| agent(lua, &shared, value))?,
    )?;
    let shared = Rc::clone(host);
    functions.set(
        "shell",
        lua.create_function(move |lua, value: LuaValue| shell(lua, &shared, value))?,
    )?;
    let shared = Rc::clone(host);
    functions.set(
        "user_decision",
        lua.create_function(move |lua, value: LuaValue| user_decision(lua, &shared, value))?,
    )?;
    let shared = Rc::clone(host);
    functions.set(
        "workflow",
        lua.create_function(move |lua, value: LuaValue| workflow(lua, &shared, value))?,
    )?;
    let shared = Rc::clone(host);
    functions.set(
        "require",
        lua.create_function(move |lua, name: String| require(lua, &shared, name))?,
    )?;
    let shared = Rc::clone(host);
    functions.set(
        "bundled_text",
        lua.create_function(move |lua, path: String| bundled_text(lua, &shared, path))?,
    )?;
    Ok(())
}

pub(crate) fn assemble(
    host: &Host,
    returned: &LuaValue,
) -> Result<Program, Vec<WorkflowDiagnostic>> {
    let declarations = host.declarations.borrow();
    let mut diagnostics = Vec::new();
    for declaration in &declarations.actions {
        for source in &declaration.action.fork_sources {
            let known = declarations.actions.iter().any(|candidate| {
                &candidate.action.id == source && candidate.action.kind == WorkflowActionKind::Agent
            });
            if !known {
                diagnostics.push(error(
                    DiagnosticCode::UnknownForkSource,
                    format!(
                        "{} lists fork source {source:?}, which is not a declared agent",
                        declaration.action.id
                    ),
                    declaration.source.clone(),
                ));
            }
        }
    }
    let returned_index = match returned {
        LuaValue::UserData(data) => data.borrow::<WorkflowHandle>().ok().map(|handle| handle.0),
        _ => None,
    };
    let Some(declaration) = returned_index.and_then(|index| declarations.workflows.get(index))
    else {
        diagnostics.push(error(
            DiagnosticCode::MissingWorkflow,
            "The entry file must return workflow{ name = ..., run = function(wf, inputs) ... end }.",
            None,
        ));
        return Err(diagnostics);
    };
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(Program {
        workflow: WorkflowProgram {
            name: declaration.name.clone(),
            inputs: declaration.inputs.clone(),
            actions: declarations
                .actions
                .iter()
                .map(|declaration| declaration.action.clone())
                .collect(),
        },
        run: declaration.run.clone(),
    })
}
