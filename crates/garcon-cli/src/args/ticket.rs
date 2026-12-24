use garcon_contract::{
    ticket_commands::{
        MarkupTicketMutationPayload, TICKET_ACTIONS, TicketAction, TicketMutationPayload,
        TicketReadPayload, parse_markup_ticket_mutation_payload,
    },
    ticket_query::{
        parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query,
        ticket_query_params,
    },
    ticket_validation::{parse_ticket_assignee_query, ticket_chat_id, ticket_uuid},
};
use garcon_js::{
    json::{self as js_json, WellFormedJsonError},
    path::native,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::{
    args::{
        connection_options::CliConnectionOptions,
        parse_options::{OptionSpec, OptionType, OptionValue, ParsedOptions},
    },
    errors::{CliError, argument_error},
};

pub const TICKET_STRING_OPTIONS: &[&str] = &[
    "project",
    "description",
    "priority",
    "assignee",
    "parent-id",
    "patch",
    "expected-revision",
    "request-id",
    "expected-store-id",
    "from-chat",
    "status",
    "query",
    "before-number",
    "expected-collection-revision",
    "include-description",
    "comment-limit",
    "before-comment-sequence",
    "before-sequence",
    "body",
    "comment-id",
    "target-id",
    "target-revision",
    "link-kind",
    "resolution",
    "comment",
];

pub fn ticket_parse_options() -> impl Iterator<Item = OptionSpec> {
    crate::args::shared_options::SHARED_PARSE_OPTIONS
        .iter()
        .copied()
        .chain(
            TICKET_STRING_OPTIONS
                .iter()
                .map(|&name| OptionSpec::new(name, OptionType::String)),
        )
        .chain([
            OptionSpec::new("stdin", OptionType::Boolean),
            OptionSpec::new("include-closed", OptionType::Boolean),
            OptionSpec::new("limit", OptionType::String),
        ])
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum TicketOperation {
    Read(TicketReadPayload),
    Mutate(MarkupTicketMutationPayload),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketRetry {
    pub request_id: String,
    pub expected_store_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename = "ticket", rename_all = "camelCase")]
pub struct TicketCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub operation: TicketOperation,
    pub json: bool,
    pub reads_body_from_stdin: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_chat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<TicketRetry>,
}

fn action_options(action: TicketAction) -> &'static [&'static str] {
    use TicketAction::*;
    match action {
        Create => &[
            "title",
            "description",
            "stdin",
            "project",
            "cwd",
            "priority",
            "label",
            "assignee",
            "parent-id",
        ],
        Update => &["expected-revision", "patch"],
        Claim | Release | Reopen => &["expected-revision"],
        Close => &["expected-revision", "resolution", "comment", "stdin"],
        Comment => &["body", "stdin"],
        CommentEdit => &["expected-revision", "body", "stdin", "comment-id"],
        CommentDelete => &["expected-revision", "comment-id"],
        Link | Unlink => &[
            "expected-revision",
            "target-id",
            "target-revision",
            "link-kind",
        ],
        List => &[
            "project",
            "status",
            "include-closed",
            "priority",
            "label",
            "assignee",
            "ready",
            "query",
            "before-number",
            "expected-collection-revision",
            "limit",
        ],
        Read => &[
            "include-description",
            "comment-limit",
            "before-comment-sequence",
            "expected-collection-revision",
        ],
        History => &["before-sequence", "limit"],
    }
}

fn query_key(flag: &str) -> String {
    let mut parts = flag.split('-');
    let mut result = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            result.push(first.to_ascii_uppercase());
        }
        result.push_str(chars.as_str());
    }
    result
}

fn parse_read(
    action: TicketAction,
    parsed: &ParsedOptions<'_>,
    target: Option<&str>,
) -> Result<TicketReadPayload, CliError> {
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    for key in action_options(action) {
        let value = match parsed.values.get(key) {
            Some(OptionValue::Text(text)) => *text,
            Some(OptionValue::Bool(flag)) => {
                if *flag {
                    "true"
                } else {
                    "false"
                }
            }
            Some(OptionValue::Multiple(list)) => match list.as_slice() {
                [item] => *item,
                _ => {
                    return Err(argument_error(format!(
                        "--{key} may be used only once with ticket {}",
                        action.as_str()
                    )));
                }
            },
            None => continue,
        };
        params.append_pair(&query_key(key), value);
    }
    if let Some(target) = target {
        params.append_pair("ticketId", target);
    }
    let raw = ticket_query_params(&params.finish()).map_err(ticket_error)?;
    match action {
        TicketAction::List => {
            parse_ticket_list_query(raw.as_value()).map(|query| TicketReadPayload::List { query })
        }
        TicketAction::Read => {
            parse_ticket_read_query(raw.as_value()).map(|query| TicketReadPayload::Read { query })
        }
        TicketAction::History => parse_ticket_history_query(raw.as_value())
            .map(|query| TicketReadPayload::History { query }),
        _ => return Err(argument_error("Invalid ticket arguments")),
    }
    .map_err(ticket_error)
}

fn optional_string(object: &mut Map<String, Value>, name: &str, value: Option<&str>) {
    if let Some(value) = value {
        object.insert(name.into(), json!(value));
    }
}

fn integer_option(parsed: &ParsedOptions<'_>, flag: &str) -> Result<Option<Value>, CliError> {
    let Some(value) = parsed.text(flag) else {
        return Ok(None);
    };
    if value != "0"
        && (value.is_empty()
            || value.starts_with('0')
            || !value.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(argument_error(format!(
            "--{flag} requires a nonnegative integer"
        )));
    }
    Ok(Some(json!(value.parse::<f64>().unwrap_or(f64::INFINITY))))
}

fn parse_mutation(
    action: TicketAction,
    parsed: &ParsedOptions<'_>,
    target: Option<&str>,
    body: Option<&str>,
) -> Result<MarkupTicketMutationPayload, CliError> {
    use TicketAction::*;
    let mut payload = Map::new();
    payload.insert("action".into(), json!(action.as_str()));
    optional_string(&mut payload, "ticketId", target);
    if let Some(revision) = integer_option(parsed, "expected-revision")? {
        payload.insert("expectedRevision".into(), revision);
    }
    match action {
        Create => {
            let mut input = Map::new();
            for (field, value) in [
                ("title", parsed.text("title")),
                ("description", body),
                ("project", parsed.text("project")),
                ("parentId", parsed.text("parent-id")),
            ] {
                optional_string(&mut input, field, value);
            }
            if let Some(priority) = integer_option(parsed, "priority")? {
                input.insert("priority".into(), priority);
            }
            if parsed.values.contains_key("label") {
                input.insert("labels".into(), json!(parsed.repeated("label")));
            }
            if let Some(assignee) = parsed.text("assignee") {
                let value = if assignee == "unassigned" {
                    Value::Null
                } else {
                    json!(parse_ticket_assignee_query(assignee).map_err(ticket_error)?)
                };
                input.insert("assignee".into(), value);
            }
            payload.insert("input".into(), Value::Object(input));
        }
        Update => {
            let raw = parsed.text("patch").unwrap_or_default();
            let patch = js_json::parse_well_formed(raw).map_err(|error| match error {
                WellFormedJsonError::Syntax(error) => ticket_error(error),
                WellFormedJsonError::LoneSurrogate => {
                    argument_error("--patch must be well-formed Unicode")
                }
            })?;
            payload.insert("patch".into(), patch);
        }
        Comment => optional_string(&mut payload, "body", body),
        CommentEdit | CommentDelete => {
            optional_string(&mut payload, "commentId", parsed.text("comment-id"));
            if action == CommentEdit {
                optional_string(&mut payload, "body", body);
            }
        }
        Link | Unlink => {
            optional_string(&mut payload, "targetId", parsed.text("target-id"));
            if let Some(revision) = integer_option(parsed, "target-revision")? {
                payload.insert("targetRevision".into(), revision);
            }
            optional_string(&mut payload, "kind", parsed.text("link-kind"));
        }
        Close => {
            optional_string(&mut payload, "resolution", parsed.text("resolution"));
            optional_string(&mut payload, "comment", body);
        }
        _ => {}
    }
    parse_markup_ticket_mutation_payload(&Value::Object(payload)).map_err(ticket_error)
}

pub fn parse_ticket_cli_command(
    parsed: &ParsedOptions<'_>,
    connection: CliConnectionOptions,
    cwd: &str,
) -> Result<TicketCliCommand, CliError> {
    parse_ticket_command(parsed, connection, cwd).map_err(|mut error| {
        if error.cause.is_none() {
            error = argument_error(error.message.clone()).with_cause(error);
        }
        error
    })
}

fn parse_ticket_command(
    parsed: &ParsedOptions<'_>,
    connection: CliConnectionOptions,
    cwd: &str,
) -> Result<TicketCliCommand, CliError> {
    let action = parsed
        .positionals
        .get(1)
        .and_then(|&verb| TicketAction::from_wire(verb))
        .ok_or_else(|| {
            argument_error(format!(
                "ticket requires one verb: {}",
                TICKET_ACTIONS.join(", ")
            ))
        })?;
    let verb = action.as_str();
    let reading = matches!(
        action,
        TicketAction::List | TicketAction::Read | TicketAction::History
    );
    for &key in parsed.values.keys() {
        if !(matches!(key, "config-dir" | "runtime" | "json")
            || action_options(action).contains(&key)
            || !reading && matches!(key, "request-id" | "expected-store-id" | "from-chat"))
        {
            return Err(argument_error(format!(
                "--{key} cannot be used with ticket {verb}"
            )));
        }
    }
    let no_target = matches!(action, TicketAction::Create | TicketAction::List);
    if parsed.positionals.len() != if no_target { 2 } else { 3 } {
        let detail = if no_target {
            "takes no positional arguments"
        } else {
            "requires one ticket ID"
        };
        return Err(argument_error(format!("ticket {verb} {detail}")));
    }
    let target = parsed.positionals.get(2).copied();
    let reads_body_from_stdin = parsed.flag("stdin");
    let body_field = match action {
        TicketAction::Create => "description",
        TicketAction::Close => "comment",
        _ => "body",
    };
    if reads_body_from_stdin && parsed.values.contains_key(body_field) {
        return Err(argument_error(format!(
            "--stdin and --{body_field} are mutually exclusive"
        )));
    }
    let operation = if reading {
        TicketOperation::Read(parse_read(action, parsed, target)?)
    } else {
        let body = if reads_body_from_stdin {
            Some("Pending stdin")
        } else {
            parsed.text(body_field)
        };
        TicketOperation::Mutate(parse_mutation(action, parsed, target, body)?)
    };
    let needs_project = matches!(&operation, TicketOperation::Mutate(TicketMutationPayload::Create { input }) if input.project.project.is_none());
    let request_id = parsed.text("request-id");
    let expected_store_id = parsed.text("expected-store-id");
    if request_id.is_some() != expected_store_id.is_some() {
        return Err(argument_error(
            "--request-id and --expected-store-id must be supplied together",
        ));
    }
    if request_id.is_some_and(|id| !id.is_empty()) && needs_project {
        return Err(argument_error(
            "create retry requires --project with the frozen value printed before the original submission",
        ));
    }
    let from_chat_id = parsed
        .text("from-chat")
        .map(|id| ticket_chat_id(&json!(id)))
        .transpose()
        .map_err(ticket_error)?;
    let retry = request_id
        .zip(expected_store_id)
        .map(|(request, store)| {
            Ok::<_, CliError>(TicketRetry {
                request_id: ticket_uuid(&json!(request), "requestId")
                    .map_err(ticket_error)?
                    .into(),
                expected_store_id: ticket_uuid(&json!(store), "expectedStoreId")
                    .map_err(ticket_error)?
                    .into(),
            })
        })
        .transpose()?;
    Ok(TicketCliCommand {
        connection,
        operation,
        json: parsed.flag("json"),
        reads_body_from_stdin,
        cwd: needs_project.then(|| native::resolve(cwd, &[parsed.text("cwd").unwrap_or(".")])),
        from_chat_id,
        retry,
    })
}

pub(crate) fn ticket_error(error: impl std::error::Error + 'static) -> CliError {
    argument_error(error.to_string()).with_cause(error)
}
