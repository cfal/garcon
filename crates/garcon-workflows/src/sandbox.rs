use crate::identity::{Checkpoint, Domain};
use garcon_contract::{
    chat_search::{
        CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, ChatSearchSort,
    },
    garcon_schedule::parse_garcon_schedule_fields,
    script::ScriptSchedule,
    ticket_commands::{TicketAction, TicketReadPayload, parse_ticket_mutation_payload},
    ticket_query::{parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query},
    workflow_workspace::{
        MAX_WORKFLOW_CHAT_PAGE, SimulatedChatId, WorkflowChatAddress, WorkflowWorkspaceCall,
    },
    workflows::{
        WORKFLOW_BRANCH_MEMBER_MAX_BYTES, WORKFLOW_INPUT_JSON_MAX_BYTES, WorkflowActionKind,
        WorkflowData, WorkflowSourceRef, workflow_data_json, workflow_due_at_ms,
    },
    workspace_reads::{ReadChatRequest, SearchTranscriptsRequest},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
pub(crate) type WorkspaceCall = WorkflowWorkspaceCall<WorkflowChatAddress>;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Method {
    Run,
    StartAgent,
    Fork,
    Ask,
}

pub(crate) enum Request {
    Action {
        method: Method,
        action: usize,
        data: WorkflowData,
        checkpoint: Option<Checkpoint>,
        source: Option<WorkflowSourceRef>,
    },
    Parallel {
        members: Vec<String>,
    },
    Each {
        producer: usize,
        data: WorkflowData,
        signal: String,
        consumers: Vec<String>,
        source: Option<WorkflowSourceRef>,
    },
    Timer {
        due_at_ms: i64,
        source: Option<WorkflowSourceRef>,
    },
    Workspace {
        call: WorkspaceCall,
        source: Option<WorkflowSourceRef>,
    },
}

use garcon_eval_protocol::Argument;
use serde_json::Value;
use std::cell::RefCell;
pub struct Host {
    pub domain: Domain,
    pub simulated_chats: RefCell<BTreeMap<SimulatedChatId, BTreeSet<String>>>,
    pub checkpoints: BTreeMap<String, Checkpoint>,
}
fn record(v: &Value) -> Result<WorkflowData, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}
impl Host {
    pub(crate) fn issue_simulated_chat(&self, id: SimulatedChatId, turn: Option<String>) {
        if self.domain == Domain::Simulation {
            self.simulated_chats
                .borrow_mut()
                .entry(id)
                .or_default()
                .extend(turn);
        }
    }

    fn accepts_workspace_address(&self, address: &WorkflowChatAddress) -> bool {
        match address {
            WorkflowChatAddress::Chat(_) => true,
            WorkflowChatAddress::Simulated(id) => {
                self.domain == Domain::Simulation && self.simulated_chats.borrow().contains_key(id)
            }
        }
    }

    fn chat_address(&self, value: &Value) -> Option<WorkflowChatAddress> {
        let Value::String(chat) = value else {
            return None;
        };
        if chat.len() > SimulatedChatId::MAX_BYTES {
            return None;
        }
        let address = WorkflowChatAddress::parse(chat)?;
        self.accepts_workspace_address(&address).then_some(address)
    }
}
fn capture_list_chats(value: &Value) -> Result<WorkspaceCall, String> {
    let mut options = record(value)?;
    let argument = |field: &str| format!("invalid list_chats {field}");
    let filter = options
        .remove("filter")
        .map(|value| match value {
            serde_json::Value::String(value)
                if value.len()
                    <= garcon_contract::workflow_workspace::MAX_WORKFLOW_CHAT_FILTER_BYTES =>
            {
                Ok(value)
            }
            _ => Err(argument("filter")),
        })
        .transpose()?;
    let mut number = |field: &str, default: u32| {
        options.remove(field).map_or(Ok(default), |value| {
            value
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| argument(field))
        })
    };
    let limit = number("limit", 25)?;
    let offset = number("offset", 0)?;
    if !(1..=MAX_WORKFLOW_CHAT_PAGE).contains(&limit) {
        return Err(argument("limit"));
    }
    if !options.is_empty() {
        return Err("list_chats accepts only filter, limit and offset".to_owned());
    }
    Ok(WorkflowWorkspaceCall::ListChats {
        filter,
        limit,
        offset,
    })
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadOptions {
    ordinal: Option<u64>,
    before: Option<u32>,
    after: Option<u32>,
    limit: Option<u32>,
    transcript_view_id: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchOptions {
    filter: Option<String>,
    offset: Option<u64>,
    limit: Option<u32>,
    snippet_limit: Option<u32>,
}

fn capture_workspace_read(
    host: &Host,
    method: &str,
    first: &Value,
    second: &Value,
) -> Result<WorkspaceCall, String> {
    let invalid = || format!("invalid {method} arguments");
    let Value::String(text) = first else {
        return Err(invalid());
    };
    if text.len() > 16 * 1024 {
        return Err(invalid());
    }

    let options = serde_json::Value::Object(record(second)?.into_iter().collect());
    let call = if method == "read_chat" {
        let opts: ReadOptions = serde_json::from_value(options).map_err(|_| invalid())?;
        if opts.ordinal.is_none() && (opts.before.is_some() || opts.after.is_some()) {
            return Err(invalid());
        }
        WorkflowWorkspaceCall::ReadChat {
            request: ReadChatRequest {
                chat_id: host.chat_address(first).ok_or_else(invalid)?,
                ordinal: opts.ordinal,
                before: opts.before.unwrap_or(0),
                after: opts.after.unwrap_or(0),
                limit: opts.limit,
                transcript_view_id: opts.transcript_view_id,
                included_categories: Vec::new(),
            },
        }
    } else {
        let opts: SearchOptions = serde_json::from_value(options).map_err(|_| invalid())?;
        WorkflowWorkspaceCall::SearchTranscripts {
            request: SearchTranscriptsRequest {
                query: text.to_string(),
                filter: opts.filter,
                sort: ChatSearchSort::Relevance,
                offset: opts.offset.unwrap_or(0),
                limit: opts.limit.unwrap_or(CHAT_SEARCH_DEFAULT_PAGE_SIZE as u32),
                snippet_limit: opts
                    .snippet_limit
                    .unwrap_or(CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT as u32),
            },
        }
    };
    call.is_valid().then_some(call).ok_or_else(invalid)
}

fn capture_send_message(
    host: &Host,
    recipients: &Value,
    body: &Value,
) -> Result<WorkspaceCall, String> {
    let invalid =
        || "send_message requires distinct chat IDs and a bounded nonempty message".to_owned();
    let recipients: Vec<WorkflowChatAddress> = match recipients {
        Value::String(_) => {
            vec![host.chat_address(recipients).ok_or_else(invalid)?]
        }
        Value::Array(_) => {
            let max_bytes = match host.domain {
                Domain::Simulation => {
                    garcon_contract::garcon_commands::MAX_GARCON_MESSAGE_RECIPIENTS
                        * (SimulatedChatId::MAX_BYTES + 4)
                }
                Domain::Live { .. } => 1024,
            };
            if !garcon_contract::script::script_fits_encoded(recipients, max_bytes) {
                return Err(invalid());
            }
            let ids = recipients.clone();
            serde_json::from_value(ids).map_err(|_| invalid())?
        }
        _ => return Err(invalid()),
    };
    if !recipients
        .iter()
        .all(|id| host.accepts_workspace_address(id))
    {
        return Err(invalid());
    }
    let Value::String(body) = body else {
        return Err(invalid());
    };
    if body.len() > garcon_contract::garcon_commands::GARCON_MESSAGE_BODY_MAX_BYTES {
        return Err(invalid());
    }
    let call = WorkflowWorkspaceCall::SendMessage {
        recipients,
        body: body.to_string(),
    };
    call.is_valid().then_some(call).ok_or_else(invalid)
}

fn capture_chat_control(
    host: &Host,
    method: &str,
    first: &Value,
    second: &Value,
) -> Result<WorkspaceCall, String> {
    let invalid = || format!("invalid {method} arguments");
    let chat_id = host.chat_address(first).ok_or_else(invalid)?;
    let call = if method == "resume_agent" {
        let Value::String(prompt) = second else {
            return Err(invalid());
        };
        if prompt.len() > garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES {
            return Err(invalid());
        }
        WorkflowWorkspaceCall::ResumeAgent {
            chat_id,
            prompt: prompt.to_string(),
        }
    } else {
        let turn_id = match second {
            Value::Null => None,
            Value::String(turn) if turn.len() <= 128 => Some(turn.to_string()),
            _ => return Err(invalid()),
        };
        if let (WorkflowChatAddress::Simulated(id), Some(turn)) = (&chat_id, &turn_id)
            && !host
                .simulated_chats
                .borrow()
                .get(id)
                .is_some_and(|turns| turns.contains(turn))
        {
            return Err(invalid());
        }
        WorkflowWorkspaceCall::StopAgent { chat_id, turn_id }
    };
    call.is_valid().then_some(call).ok_or_else(invalid)
}

fn capture_ticket(method: &str, options: &Value) -> Result<WorkspaceCall, String> {
    let verb = method.trim_start_matches("tickets.");
    let action = TicketAction::from_wire(&verb.replace('_', "-"))
        .ok_or_else(|| "Unknown workflow ticket operation".to_owned())?;
    let fields = record(options)?;
    let mut fields = garcon_script::ticket_argument_fields(
        fields.into_iter().collect(),
        action == TicketAction::Update,
    )
    .ok_or_else(|| "Invalid workflow ticket fields".to_owned())?;
    let ticket_error = |error: garcon_contract::ticket_validation::TicketValidationError| {
        format!("{method}: {error}")
    };
    let payload = match action {
        TicketAction::List => TicketReadPayload::List {
            query: parse_ticket_list_query(&serde_json::Value::Object(fields))
                .map_err(ticket_error)?,
        },
        TicketAction::Read => TicketReadPayload::Read {
            query: parse_ticket_read_query(&serde_json::Value::Object(fields))
                .map_err(ticket_error)?,
        },
        TicketAction::History => TicketReadPayload::History {
            query: parse_ticket_history_query(&serde_json::Value::Object(fields))
                .map_err(ticket_error)?,
        },
        _ => {
            if fields.contains_key("action") {
                return Err("A workflow ticket call cannot override its operation".to_owned());
            }
            let input = if action == TicketAction::Create {
                serde_json::json!({"action":action, "input":fields})
            } else {
                fields.insert("action".into(), serde_json::json!(action));
                serde_json::Value::Object(fields)
            };
            let payload = parse_ticket_mutation_payload(&input).map_err(ticket_error)?;
            return Ok(WorkflowWorkspaceCall::TicketWrite { payload });
        }
    };
    Ok(WorkflowWorkspaceCall::TicketRead { payload })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleOptions {
    after: Option<String>,
    at: Option<String>,
    busy: String,
    body: String,
}

fn capture_schedule(host: &Host, first: &Value, second: &Value) -> Result<WorkspaceCall, String> {
    let invalid =
        || "schedule requires a chat ID, one due time or delay, and busy = 'skip'".to_owned();
    let chat_id = host.chat_address(first).ok_or_else(invalid)?;
    let opts: ScheduleOptions = serde_json::from_value(serde_json::Value::Object(
        record(second)?.into_iter().collect(),
    ))
    .map_err(|_| invalid())?;
    let parsed = parse_garcon_schedule_fields(
        opts.after.as_deref(),
        opts.at.as_deref(),
        None,
        None,
        Some(&opts.busy),
        &opts.body,
    )
    .ok_or_else(invalid)?;
    let call = WorkflowWorkspaceCall::SchedulePrompt {
        chat_id,
        schedule: ScriptSchedule {
            first_run: parsed.first_run,
            interval_minutes: parsed.interval_minutes,
            end_at: parsed.end_at_utc,
            busy: parsed.busy_behavior,
            body: parsed.body,
        },
    };
    call.is_valid().then_some(call).ok_or_else(invalid)
}

fn names(value: &Value) -> Result<Vec<String>, String> {
    let names: Vec<String> = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    if names.is_empty()
        || names.windows(2).any(|pair| pair[0] >= pair[1])
        || names.iter().any(|n| {
            n.trim().is_empty()
                || n.len() > WORKFLOW_BRANCH_MEMBER_MAX_BYTES
                || n.chars().any(char::is_control)
        })
    {
        return Err("Invalid branch names".into());
    }
    Ok(names)
}
impl Host {
    pub fn capture(
        &self,
        bindings: &crate::declarations::Bindings,
        program: &garcon_contract::workflows::WorkflowProgram,
        name: &str,
        args: &[Argument],
        source: Option<WorkflowSourceRef>,
        limit: usize,
    ) -> Result<Request, String> {
        use Argument::{Data, Patch, Ref};
        let invalid = || format!("Invalid {name} arguments");
        let action = |key: &String| bindings.handles.get(key).copied().ok_or_else(invalid);
        let data = |v: &Value| {
            if garcon_contract::script::script_fits_encoded(v, limit) {
                record(v)
            } else {
                Err(invalid())
            }
        };
        if name == "tickets.update" {
            let options = match args {
                [Data { value }] => value,
                [Patch { value, clear }] if !clear.is_empty() => value,
                _ => return Err(invalid()),
            };
            if options
                .get("patch")
                .and_then(Value::as_object)
                .is_none_or(|patch| patch.values().any(Value::is_null))
            {
                return Err(invalid());
            }
        }
        let call = match (name, args) {
            ("parallel", [Data { value }]) => {
                return Ok(Request::Parallel {
                    members: names(value)?,
                });
            }
            (
                "each",
                [
                    Ref { key },
                    Data {
                        value: Value::String(signal),
                    },
                    Data { value },
                    Data { value: members },
                ],
            ) => {
                let producer = action(key)?;
                if !program.actions[producer].signals.contains_key(signal) {
                    return Err(invalid());
                }
                return Ok(Request::Each {
                    producer,
                    signal: signal.clone(),
                    data: data(value)?,
                    consumers: names(members)?,
                    source,
                });
            }
            ("run" | "ask" | "start_agent", [Ref { key }, Data { value }])
            | ("fork", [Ref { key }, Ref { .. }, Data { value }]) => {
                let action = action(key)?;
                let kind = program.actions[action].kind;
                let data = data(value)?;
                let method = match (name, kind) {
                    ("run", WorkflowActionKind::Shell)
                        if workflow_data_json(&data).len() <= WORKFLOW_INPUT_JSON_MAX_BYTES =>
                    {
                        Method::Run
                    }
                    ("run", WorkflowActionKind::Agent) => Method::Run,
                    ("ask", WorkflowActionKind::UserDecision) => Method::Ask,
                    ("start_agent", WorkflowActionKind::Agent) => Method::StartAgent,
                    ("fork", WorkflowActionKind::Agent) => Method::Fork,
                    _ => return Err(invalid()),
                };
                let checkpoint = if let Ref { key } = &args[1] {
                    Some(
                        self.checkpoints
                            .get(key)
                            .filter(|point| point.belongs_to(&self.domain))
                            .ok_or_else(invalid)?
                            .clone(),
                    )
                } else {
                    None
                };
                return Ok(Request::Action {
                    method,
                    action,
                    data,
                    checkpoint,
                    source,
                });
            }
            ("sleep_until", [Data { value }]) => {
                return Ok(Request::Timer {
                    due_at_ms: value
                        .as_str()
                        .and_then(workflow_due_at_ms)
                        .ok_or_else(invalid)?,
                    source,
                });
            }
            ("list_chats", [Data { value }]) => capture_list_chats(value)?,
            ("checkpoint", [Data { value }]) => WorkflowWorkspaceCall::CaptureCheckpoint {
                chat_id: self.chat_address(value).ok_or_else(invalid)?,
            },
            ("read_chat" | "search_transcripts", [Data { value: a }, Data { value: b }]) => {
                capture_workspace_read(self, name, a, b)?
            }
            ("stop_agent", [Data { value: a }]) => {
                capture_chat_control(self, name, a, &Value::Null)?
            }
            ("resume_agent" | "stop_agent", [Data { value: a }, Data { value: b }]) => {
                capture_chat_control(self, name, a, b)?
            }
            ("send_message", [Data { value: a }, Data { value: b }]) => {
                capture_send_message(self, a, b)?
            }
            ("schedule", [Data { value: a }, Data { value: b }]) => capture_schedule(self, a, b)?,
            (verb, [Data { value }]) if verb.starts_with("tickets.") => {
                capture_ticket(name, value)?
            }
            ("tickets.update", [Patch { value, clear }]) => {
                let mut options = value.clone();
                let patch = options
                    .get_mut("patch")
                    .and_then(Value::as_object_mut)
                    .ok_or_else(invalid)?;
                for field in clear {
                    if !matches!(field.as_str(), "assignee" | "parent_id")
                        || patch.insert(field.clone(), Value::Null).is_some()
                    {
                        return Err(invalid());
                    }
                }
                capture_ticket(name, &options)?
            }
            _ => return Err(invalid()),
        };
        Ok(Request::Workspace { call, source })
    }
}
