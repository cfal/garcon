use crate::identity::{Checkpoint, Domain};
use garcon_contract::{
    chat_search::{
        CHAT_SEARCH_DEFAULT_PAGE_SIZE, CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT, ChatSearchSort,
    },
    garcon_schedule::parse_garcon_schedule_fields,
    script::{ScriptSchedule, script_fits_encoded},
    ticket_commands::{TicketAction, TicketReadPayload, parse_ticket_mutation_payload},
    ticket_query::{parse_ticket_history_query, parse_ticket_list_query, parse_ticket_read_query},
    workflow_workspace::{
        MAX_WORKFLOW_CHAT_PAGE, SimulatedChatId, WorkflowChatAddress, WorkflowWorkspaceCall,
    },
    workflows::{
        WORKFLOW_BRANCH_MEMBER_MAX_BYTES, WORKFLOW_INPUT_JSON_MAX_BYTES, WorkflowActionKind,
        WorkflowData, WorkflowOperationKind, WorkflowSourceRef, workflow_due_at_ms,
    },
    workspace_reads::SearchTranscriptsRequest,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
pub(crate) type WorkspaceCall = WorkflowWorkspaceCall<WorkflowChatAddress>;

pub(crate) enum Request {
    Action {
        kind: WorkflowOperationKind,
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

pub(crate) struct Host {
    pub(crate) domain: Domain,
    pub(crate) simulated_chats: BTreeMap<SimulatedChatId, BTreeSet<String>>,
    pub(crate) receipts: BTreeMap<String, garcon_contract::workflows::WorkflowTurnReceipt>,
    pub(crate) selections: BTreeSet<String>,
    pub(crate) checkpoints: BTreeMap<String, Checkpoint>,
}
fn record(v: &Value) -> Result<WorkflowData, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}
impl Host {
    pub(crate) fn issue_simulated_chat(&mut self, id: SimulatedChatId, turn: Option<String>) {
        if self.domain == Domain::Simulation {
            self.simulated_chats.entry(id).or_default().extend(turn);
        }
    }

    fn accepts_workspace_address(&self, address: &WorkflowChatAddress) -> bool {
        match address {
            WorkflowChatAddress::Chat(_) => true,
            WorkflowChatAddress::Simulated(id) => {
                self.domain == Domain::Simulation && self.simulated_chats.contains_key(id)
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
        let chat_id = host.chat_address(first).ok_or_else(invalid)?;
        WorkflowWorkspaceCall::ReadChat {
            request: garcon_script::read_chat_request(chat_id, Some(options))
                .ok_or_else(invalid)?,
        }
    } else {
        let opts: SearchOptions = serde_json::from_value(options).map_err(|_| invalid())?;
        WorkflowWorkspaceCall::SearchTranscripts {
            request: SearchTranscriptsRequest {
                role: None,
                query: text.to_string(),
                filter: opts.filter,
                sort: ChatSearchSort::Relevance,
                offset: opts.offset.unwrap_or(0),
                limit: opts.limit.unwrap_or(CHAT_SEARCH_DEFAULT_PAGE_SIZE as u32),
                snippet_limit: opts
                    .snippet_limit
                    .unwrap_or(CHAT_SEARCH_DEFAULT_SNIPPETS_PER_CHAT as u32),
            },
        }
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
    let call = {
        let turn_id = match second {
            Value::Null => None,
            Value::String(turn) if turn.len() <= 128 => Some(turn.to_string()),
            _ => return Err(invalid()),
        };
        if let (WorkflowChatAddress::Simulated(id), Some(turn)) = (&chat_id, &turn_id)
            && !host
                .simulated_chats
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
    pub(crate) fn approve(
        &mut self,
        schema: &garcon_contract::workflows::WorkflowSchema,
        values: &WorkflowData,
    ) {
        use garcon_contract::workflows::WorkflowFieldType::*;
        for (key, kind) in schema {
            if matches!(kind, Model | Project | ProjectAllowNew)
                && let Some(v) = values.get(key)
            {
                self.selections
                    .insert(garcon_contract::workflows::workflow_json_digest(v.clone()));
            }
        }
    }

    fn invocation(
        &self,
        program: &garcon_contract::workflows::WorkflowProgram,
        index: usize,
        mut data: WorkflowData,
    ) -> Result<WorkflowData, String> {
        let action = &program.actions[index];
        let settings = &action.settings;
        if action.kind != WorkflowActionKind::GetTurn
            && data.get("prompt").and_then(Value::as_str).is_none_or(|s| {
                s.trim().is_empty()
                    || s.len() > garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES
            })
        {
            return Err("Expected a bounded nonempty prompt".into());
        }
        if data.get("data").is_some_and(|v| !v.is_object()) {
            return Err("Workflow data must be a dictionary".into());
        }
        for flag in ["wait", "check", "allow_steer"] {
            if data.get(flag).is_some_and(|v| !v.is_boolean()) {
                return Err(format!("Invalid {flag}"));
            }
        }
        if action.kind == WorkflowActionKind::ResumeAgent
            && data
                .get("chat_id")
                .and_then(|v| self.chat_address(v))
                .is_none()
        {
            return Err("Invalid resume chat".into());
        }
        if action.kind == WorkflowActionKind::GetTurn {
            let receipt = crate::records::wire(data.remove("receipt").ok_or("Missing receipt")?)?;
            let parsed: garcon_contract::workflows::WorkflowTurnReceipt =
                serde_json::from_value(receipt.clone()).map_err(|e| e.to_string())?;
            if self.receipts.get(&parsed.receipt_id) != Some(&parsed) {
                return Err("Expected an exact confirmed receipt from this run".into());
            }
            data.insert("receipt".into(), receipt);
        }
        if action.kind == WorkflowActionKind::Shell
            && (action.script.as_deref() != data.get("prompt").and_then(Value::as_str)
                || data
                    .get("data")
                    .is_some_and(|v| !script_fits_encoded(v, WORKFLOW_INPUT_JSON_MAX_BYTES)))
        {
            return Err("Invalid run_shell command or oversized data".into());
        }
        let mut executor = settings.executor_id.clone();
        for (key, dynamic) in [
            ("model", settings.dynamic_model),
            ("project", settings.dynamic_project),
        ] {
            let Some(v) = data.get_mut(key) else {
                if dynamic {
                    return Err(format!("Missing {key}"));
                }
                continue;
            };
            *v = crate::records::selection(key, v)?;
            let id = v["executorId"].as_str().ok_or("Missing executor")?;
            if executor.as_deref().is_some_and(|e| e != id) {
                return Err("Model and project must use the same executor".into());
            }
            executor = Some(id.into());
            if key == "model"
                && settings
                    .agent_id
                    .as_deref()
                    .is_some_and(|a| v["agentId"] != a)
            {
                return Err("Conflicting agent".into());
            }
            let fixed = program.actions.iter().any(|a| {
                let s = &a.settings;
                s.executor_id.as_deref() == Some(id)
                    && if key == "project" {
                        !s.dynamic_project && s.project_path.as_deref() == v["projectPath"].as_str()
                    } else {
                        !s.dynamic_model
                            && s.agent_id.as_deref() == v["agentId"].as_str()
                            && s.model.as_deref() == v["model"].as_str()
                            && s.api_provider_id.as_deref() == v["apiProviderId"].as_str()
                            && s.model_endpoint_id.as_deref() == v["modelEndpointId"].as_str()
                            && serde_json::json!(s.thinking_mode) == v["thinkingMode"]
                    }
            });
            if !fixed
                && !(dynamic
                    && self
                        .selections
                        .contains(&garcon_contract::workflows::workflow_json_digest(v.clone())))
            {
                return Err(format!("Unapproved {key} selection"));
            }
        }
        Ok(data)
    }
    pub(crate) fn capture(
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
                    data: self.invocation(program, producer, data(value)?)?,
                    consumers: names(members)?,
                    source,
                });
            }
            (
                "ask"
                | "start_chat"
                | "start_chat_blocking"
                | "resume_chat"
                | "resume_chat_blocking"
                | "get_turn",
                [Ref { key }, Data { value }],
            )
            | ("fork", [Ref { key }, Ref { .. }, Data { value }]) => {
                let action = action(key)?;
                let mut data = self.invocation(program, action, data(value)?)?;
                let kind = match (name, program.actions[action].kind) {
                    ("start_chat_blocking", WorkflowActionKind::Shell) => {
                        WorkflowOperationKind::Shell
                    }
                    ("start_chat_blocking", WorkflowActionKind::Agent) => {
                        WorkflowOperationKind::Agent
                    }
                    ("start_chat", WorkflowActionKind::Agent | WorkflowActionKind::Shell) => {
                        WorkflowOperationKind::StartAgent
                    }
                    ("resume_chat" | "resume_chat_blocking", WorkflowActionKind::ResumeAgent) => {
                        data.insert(
                            "blocking".into(),
                            Value::Bool(name == "resume_chat_blocking"),
                        );
                        WorkflowOperationKind::ResumeAgent
                    }
                    ("get_turn", WorkflowActionKind::GetTurn) => WorkflowOperationKind::GetTurn,
                    ("ask", WorkflowActionKind::UserDecision) => {
                        WorkflowOperationKind::UserDecision
                    }
                    ("fork", WorkflowActionKind::Agent) => WorkflowOperationKind::Fork,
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
                    kind,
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
            ("stop_chat", [Data { value: a }]) => {
                capture_chat_control(self, name, a, &Value::Null)?
            }
            ("stop_chat", [Data { value: a }, Data { value: b }]) => {
                capture_chat_control(self, name, a, b)?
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
