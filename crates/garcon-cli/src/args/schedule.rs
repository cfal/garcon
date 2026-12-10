use garcon_contract::scheduled_prompts::SCHEDULED_PROMPT_RUN_LOG_LIMIT;
use garcon_js::trim;
use serde::Serialize;

use crate::{
    args::{
        connection_options::CliConnectionOptions,
        parse_options::ParsedOptions,
        schedule_definition::{CliScheduleDefinition, parse_schedule_definition},
    },
    errors::{CliError, argument_error},
};

pub const SCHEDULE_ACTIONS: &[&str] = &[
    "list", "show", "history", "create", "update", "enable", "disable", "delete",
];

#[derive(Debug, Serialize)]
#[serde(
    tag = "action",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ScheduleOperation {
    List,
    Show {
        id: String,
    },
    History {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        limit: usize,
    },
    Create {
        definition: Option<Box<CliScheduleDefinition>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    Update {
        id: String,
        definition: Option<Box<CliScheduleDefinition>>,
        expected_revision: u64,
    },
    Enable {
        id: String,
        expected_revision: u64,
    },
    Disable {
        id: String,
        expected_revision: u64,
    },
    Delete {
        id: String,
        expected_revision: u64,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "schedule", rename_all = "camelCase")]
pub struct ScheduleCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub operation: ScheduleOperation,
    pub json: bool,
    pub reads_definition_from_stdin: bool,
}

pub fn parse_schedule_cli_command(
    values: &ParsedOptions<'_>,
    connection: CliConnectionOptions,
) -> Result<ScheduleCliCommand, CliError> {
    let action = values.positionals.get(1).copied().unwrap_or_default();
    let allowed: &[&str] = match action {
        "list" | "show" => &[],
        "history" => &["limit"],
        "create" | "update" => &["definition", "expected-revision"],
        "enable" | "disable" | "delete" => &["expected-revision"],
        _ => {
            return Err(argument_error(format!(
                "schedule requires one verb: {}",
                SCHEDULE_ACTIONS.join(", ")
            )));
        }
    };
    for key in values.values.keys() {
        if !["config-dir", "runtime", "json"].contains(key) && !allowed.contains(key) {
            return Err(argument_error(format!(
                "--{key} cannot be used with schedule {action}"
            )));
        }
    }
    let needs_id = !matches!(action, "list" | "create");
    let expected = if needs_id { 3 } else { 2 };
    if values.positionals.len() != expected
        && !(action == "history" && values.positionals.len() == 2)
    {
        let detail = if needs_id {
            "requires one schedule ID"
        } else {
            "takes no ID"
        };
        return Err(argument_error(format!("schedule {action} {detail}")));
    }
    let id = values
        .positionals
        .get(2)
        .map(|&id| {
            uuid::Uuid::parse_str(id)
                .ok()
                .filter(|uuid| uuid.hyphenated().to_string() == id)
                .map(|_| id.to_owned())
                .ok_or_else(|| argument_error("schedule ID must be an exact UUID"))
        })
        .transpose()?;
    let revision = values
        .text("expected-revision")
        .map(|value| {
            decimal(value)
                .filter(|value| *value <= 9_007_199_254_740_991)
                .ok_or_else(|| {
                    argument_error("--expected-revision must be a nonnegative safe integer")
                })
        })
        .transpose()?;
    let require_revision = || {
        revision.ok_or_else(|| {
            argument_error(format!(
                "schedule {action} requires --expected-revision from a recent read"
            ))
        })
    };
    let reads_definition_from_stdin = values.text("definition") == Some("-");
    let definition = || {
        let input = values
            .text("definition")
            .filter(|input| !trim(input).is_empty())
            .ok_or_else(|| argument_error("--definition requires JSON or - for stdin"))?;
        if reads_definition_from_stdin {
            Ok(None)
        } else {
            parse_schedule_definition(input).map(|value| Some(Box::new(value)))
        }
    };
    let id_required = || {
        id.clone()
            .ok_or_else(|| argument_error("schedule ID is required"))
    };
    let operation = match action {
        "list" => ScheduleOperation::List,
        "show" => ScheduleOperation::Show { id: id_required()? },
        "history" => {
            let limit = decimal(values.text("limit").unwrap_or("50"))
                .filter(|value| (1..=SCHEDULED_PROMPT_RUN_LOG_LIMIT as u64).contains(value))
                .ok_or_else(|| {
                    argument_error(format!(
                        "--limit must be between 1 and {SCHEDULED_PROMPT_RUN_LOG_LIMIT}"
                    ))
                })?;
            ScheduleOperation::History {
                id: id.clone(),
                limit: limit as usize,
            }
        }
        "create" => ScheduleOperation::Create {
            definition: definition()?,
            expected_revision: revision,
        },
        "update" => {
            let expected_revision = require_revision()?;
            ScheduleOperation::Update {
                id: id_required()?,
                definition: definition()?,
                expected_revision,
            }
        }
        "enable" => ScheduleOperation::Enable {
            id: id_required()?,
            expected_revision: require_revision()?,
        },
        "disable" => ScheduleOperation::Disable {
            id: id_required()?,
            expected_revision: require_revision()?,
        },
        "delete" => ScheduleOperation::Delete {
            id: id_required()?,
            expected_revision: require_revision()?,
        },
        _ => {
            return Err(argument_error(format!(
                "schedule requires one verb: {}",
                SCHEDULE_ACTIONS.join(", ")
            )));
        }
    };
    Ok(ScheduleCliCommand {
        connection,
        operation,
        json: values.flag("json"),
        reads_definition_from_stdin,
    })
}

fn decimal(value: &str) -> Option<u64> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

pub fn apply_schedule_definition_stdin(
    command: &mut ScheduleCliCommand,
    input: &str,
) -> Result<(), CliError> {
    match &mut command.operation {
        ScheduleOperation::Create { definition, .. }
        | ScheduleOperation::Update { definition, .. } => {
            *definition = Some(Box::new(parse_schedule_definition(input)?));
            command.reads_definition_from_stdin = false;
            Ok(())
        }
        _ => Err(argument_error(
            "this schedule command does not accept stdin",
        )),
    }
}
