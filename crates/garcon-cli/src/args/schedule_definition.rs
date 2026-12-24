use garcon_contract::{
    chat_id::parse_chat_id,
    executors::is_executor_id,
    scheduled_prompts::{
        ScheduledPromptDefinitionInput, ScheduledPromptTarget,
        normalize_scheduled_prompt_definition_input,
    },
};
use garcon_js::json::{self, WellFormedJsonError};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

use crate::{
    args::{executor_path::is_absolute_executor_path, stdin::read_bounded_utf8},
    errors::{CliError, argument_error},
};

pub const SCHEDULE_DEFINITION_BYTES: usize = 256 * 1024;
const EXISTING_CHAT_TARGET_FIELDS: &[&str] =
    &["type", "chatId", "busyBehavior", "expectedSelection"];
const NEW_CHAT_TARGET_FIELDS: &[&str] = &[
    "type",
    "executorId",
    "agentId",
    "projectPath",
    "model",
    "apiProviderId",
    "modelEndpointId",
    "modelProtocol",
    "permissionMode",
    "thinkingMode",
    "agentSettingsById",
    "tags",
    "preambleChoice",
    "chatTitleTemplate",
];

fn require_known_fields<'a>(
    value: &'a Value,
    allowed: &[&str],
    label: &str,
) -> Result<&'a Map<String, Value>, CliError> {
    let object = value
        .as_object()
        .ok_or_else(|| argument_error(format!("{label} must be an object")))?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(argument_error(format!(
            "{label} contains an unsupported field"
        )));
    }
    Ok(object)
}

#[derive(Debug, Clone)]
pub struct CliScheduleDefinition {
    definition: ScheduledPromptDefinitionInput,
    explicit_local: bool,
}

impl Serialize for CliScheduleDefinition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.explicit_local {
            return self.definition.serialize(serializer);
        }
        let text = serde_json::to_vec(&self.definition).map_err(serde::ser::Error::custom)?;
        let mut value: Value = json::from_slice(&text).map_err(serde::ser::Error::custom)?;
        let target = value
            .get_mut("target")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| serde::ser::Error::custom("invalid schedule target"))?;
        target.insert("executorId".into(), Value::String("local".into()));
        json::Opaque::from(value).serialize(serializer)
    }
}

pub fn parse_schedule_definition(input: &str) -> Result<CliScheduleDefinition, CliError> {
    if input.len() > SCHEDULE_DEFINITION_BYTES {
        return Err(argument_error(
            "schedule definition must be valid UTF-8 JSON of at most 256 KiB",
        ));
    }
    let value = json::parse_well_formed(input).map_err(|error| {
        argument_error(match error {
            WellFormedJsonError::Syntax(_) => "schedule definition must be valid JSON",
            WellFormedJsonError::LoneSurrogate => "schedule definition must be well-formed Unicode",
        })
    })?;
    require_known_fields(
        &value,
        &["name", "schedule", "target", "prompt"],
        "definition",
    )?;
    let schedule = &value["schedule"];
    require_known_fields(
        schedule,
        &[
            "type",
            "runAtUtc",
            "firstRunAtUtc",
            "intervalMinutes",
            "endAtUtc",
        ],
        "schedule",
    )?;
    let schedule_fields: &[&str] = if schedule["type"] == "once" {
        &["type", "runAtUtc"]
    } else {
        &["type", "firstRunAtUtc", "intervalMinutes", "endAtUtc"]
    };
    require_known_fields(schedule, schedule_fields, "schedule")?;

    let target = &value["target"];
    let fields = [EXISTING_CHAT_TARGET_FIELDS, NEW_CHAT_TARGET_FIELDS].concat();
    require_known_fields(target, &fields, "target")?;
    let executor = match target["type"].as_str() {
        Some("existing-chat") => {
            require_known_fields(target, EXISTING_CHAT_TARGET_FIELDS, "existing-chat target")?;
            parse_chat_id(&target["chatId"]).map_err(|_| {
                argument_error("existing-chat target requires a valid 16-digit chatId")
            })?;
            if let Some(expected) = target.get("expectedSelection") {
                require_known_fields(
                    expected,
                    &["agentId", "agentOwnershipEpoch", "model"],
                    "expectedSelection",
                )?;
            }
            None
        }
        Some("new-chat") => {
            require_known_fields(target, NEW_CHAT_TARGET_FIELDS, "new-chat target")?;
            let executor = target.get("executorId").filter(|value| is_executor_id(value)).and_then(Value::as_str)
                .ok_or_else(|| argument_error("new-chat target requires an explicit executorId: local or an executor UUID"))?;
            if !is_absolute_executor_path(&target["projectPath"]) {
                return Err(argument_error(
                    "new-chat target requires an absolute projectPath on its executor",
                ));
            }
            let preamble = &target["preambleChoice"];
            require_known_fields(preamble, &["mode", "orderedPreambleIds"], "preambleChoice")?;
            if preamble["mode"] == "defaults" {
                require_known_fields(preamble, &["mode"], "preambleChoice")?;
            }
            Some(executor)
        }
        _ => None,
    };

    let definition = normalize_scheduled_prompt_definition_input(&value).ok_or_else(|| argument_error("invalid schedule definition; use a complete target, nonblank prompt, and minute-aligned UTC schedule"))?;
    let explicit_local =
        executor == Some("local") && matches!(definition.target, ScheduledPromptTarget::NewChat(_));
    Ok(CliScheduleDefinition {
        definition,
        explicit_local,
    })
}

pub async fn read_schedule_definition_stdin(
    source: impl AsyncRead + Unpin,
    signal: Option<&CancellationToken>,
) -> Result<String, CliError> {
    read_bounded_utf8(
        source,
        signal,
        SCHEDULE_DEFINITION_BYTES,
        "schedule stdin must be valid UTF-8 of at most 256 KiB",
    )
    .await
}
