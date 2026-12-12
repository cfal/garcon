use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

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
        WORKFLOW_INPUT_JSON_MAX_BYTES, WorkflowActionKind, WorkflowData, WorkflowSourceRef,
        workflow_data_json, workflow_due_at_ms,
    },
    workspace_reads::{ReadChatRequest, SearchTranscriptsRequest},
};
use garcon_script::budget::{Budget, VmLimits};
use garcon_script::keys::{EntriesError, sorted_entries};
use garcon_script::sandbox::{load_prelude, new_lua, prelude_functions};
use mlua::AnyUserData;
use mlua::{Function, Lua, Table, UserData, UserDataFields, Value as LuaValue};
use serde::Deserialize;

use crate::bundle::Bundle;
use crate::data::{Converter, Purpose};
use crate::declarations::{self, Declarations};
use crate::identity::{Checkpoint, Domain};
use crate::limits::{Interrupt, Limits};

pub(crate) use garcon_script::budget::Termination;
pub(crate) use garcon_script::sandbox::{error_message, root_error};
const ACTION_METHODS: &str = "garcon.workflows.action_methods";
const RUN_METHODS: &str = "garcon.workflows.run_methods";
pub(crate) type WorkspaceCall = WorkflowWorkspaceCall<WorkflowChatAddress>;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Load,
    Run,
}

pub(crate) struct ActionHandle(pub(crate) usize);
pub(crate) struct WorkflowHandle(pub(crate) usize);
pub(crate) struct RunHandle;
pub(crate) struct CheckpointHandle(pub(crate) Checkpoint);

impl UserData for ActionHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field_with("__index", |lua| {
            lua.named_registry_value::<Table>(ACTION_METHODS)
        });
    }
}

impl UserData for RunHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field_with("__index", |lua| {
            lua.named_registry_value::<Table>(RUN_METHODS)
        });
    }
}

impl UserData for WorkflowHandle {}

impl UserData for CheckpointHandle {}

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
        members: Vec<(String, Function)>,
    },
    Each {
        producer: usize,
        data: WorkflowData,
        signal: String,
        consumers: Vec<(String, Function)>,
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

pub(crate) struct Host {
    pub(crate) limits: Limits,
    pub(crate) domain: Domain,
    pub(crate) bundle: Bundle,
    budget: Rc<Budget>,
    program_bytes: Cell<usize>,
    phase: Cell<Phase>,
    request: RefCell<Option<Request>>,
    simulated_chats: RefCell<BTreeMap<SimulatedChatId, BTreeSet<String>>>,
    pub(crate) declarations: RefCell<Declarations>,
    pub(crate) modules: RefCell<BTreeMap<String, Option<LuaValue>>>,
    pub(crate) env: RefCell<Option<Table>>,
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

    fn chat_address(&self, value: &LuaValue) -> Option<WorkflowChatAddress> {
        let LuaValue::String(chat) = value else {
            return None;
        };
        if chat.as_bytes().len() > SimulatedChatId::MAX_BYTES {
            return None;
        }
        let address = WorkflowChatAddress::parse(&chat.to_str().ok()?)?;
        self.accepts_workspace_address(&address).then_some(address)
    }

    pub(crate) fn termination(&self) -> Option<Termination> {
        self.budget.termination()
    }

    pub(crate) fn set_phase(&self, phase: Phase) {
        self.phase.set(phase);
    }

    pub(crate) fn take_request(&self) -> Option<Request> {
        self.request.borrow_mut().take()
    }

    pub(crate) fn check_between_steps(&self) -> Result<(), Termination> {
        self.budget.check_between_steps()
    }

    pub(crate) fn tick(&self, lua: &Lua, cost: u64) -> mlua::Result<()> {
        self.budget.tick(lua, cost)
    }

    pub(crate) fn source_ref(&self, lua: &Lua) -> Option<WorkflowSourceRef> {
        for level in 1..=32 {
            let frame = lua.inspect_stack(level, |debug| {
                let source = debug.source();
                let name = source.source.as_deref()?.strip_prefix('=')?.to_owned();
                let line = debug.current_line()?;
                Some((name, line))
            })?;
            if let Some((name, line)) = frame
                && self.bundle.file(&name).is_some()
            {
                return Some(WorkflowSourceRef {
                    bundle_digest: self.bundle.digest().to_owned(),
                    relative_file: name,
                    line: u32::try_from(line).ok()?,
                    range: None,
                });
            }
        }
        None
    }

    pub(crate) fn located(&self, lua: &Lua, message: impl AsRef<str>) -> mlua::Error {
        match self.source_ref(lua) {
            Some(source) => mlua::Error::runtime(format!(
                "{}:{}: {}",
                source.relative_file,
                source.line,
                message.as_ref()
            )),
            None => mlua::Error::runtime(message.as_ref()),
        }
    }

    pub(crate) fn charge_program(&self, lua: &Lua, bytes: usize) -> mlua::Result<()> {
        let total = self.program_bytes.get().saturating_add(bytes);
        if total > self.limits.max_program_bytes {
            return Err(self.located(
                lua,
                format!(
                    "the workflow declarations exceed {} bytes",
                    self.limits.max_program_bytes
                ),
            ));
        }
        self.program_bytes.set(total);
        Ok(())
    }

    pub(crate) fn require_phase(&self, lua: &Lua, phase: Phase, what: &str) -> mlua::Result<()> {
        self.tick(lua, 0)?;
        if self.phase.get() == phase {
            return Ok(());
        }
        Err(self.located(
            lua,
            match phase {
                Phase::Load => format!("{what} is only available while the workflow loads"),
                Phase::Run => format!("{what} can only be called from the workflow's run function"),
            },
        ))
    }

    pub(crate) fn convert_record(
        &self,
        lua: &Lua,
        value: &LuaValue,
        subject: &str,
    ) -> mlua::Result<WorkflowData> {
        let converter = Converter::new(
            lua,
            Purpose::Data,
            &self.domain,
            self.limits.max_value_bytes,
        );
        let record = converter
            .record(value)
            .map_err(|reason| self.located(lua, format!("{subject}: {reason}")))?;
        self.tick(lua, 0)?;
        Ok(record)
    }
}

pub(crate) fn terminated_error(termination: Termination) -> mlua::Error {
    mlua::Error::runtime(match termination {
        Termination::Instructions => "the workflow exceeded its instruction budget",
        Termination::Memory => "the workflow exceeded its memory budget",
        Termination::Depth => "the workflow exceeded its call depth budget",
        Termination::Deadline => "the workflow exceeded its evaluation time budget",
        Termination::Cancelled => "the evaluation was cancelled",
    })
}

pub(crate) struct Sandbox {
    pub(crate) lua: Lua,
    pub(crate) env: Table,
    pub(crate) run_branch: Function,
    pub(crate) host: Rc<Host>,
}

impl Sandbox {
    pub(crate) fn new(
        bundle: &Bundle,
        domain: Domain,
        limits: &Limits,
        interrupt: &Interrupt,
    ) -> mlua::Result<Sandbox> {
        let lua = new_lua()?;
        let budget = Budget::new(
            VmLimits {
                max_instructions: limits.max_instructions,
                max_memory_bytes: limits.max_memory_bytes,
                max_call_depth: limits.max_call_depth,
                wall_clock: limits.wall_clock,
            },
            interrupt,
            "workflow",
        );
        let host = Rc::new(Host {
            limits: limits.clone(),
            domain,
            bundle: bundle.clone(),
            budget: Rc::clone(&budget),
            program_bytes: Cell::new(0),
            phase: Cell::new(Phase::Load),
            request: RefCell::new(None),
            simulated_chats: RefCell::default(),
            declarations: RefCell::new(Declarations::default()),
            modules: RefCell::new(BTreeMap::new()),
            env: RefCell::new(None),
        });
        let locating_host = Rc::clone(&host);
        let describing_host = Rc::clone(&host);
        let functions = prelude_functions(
            &lua,
            &budget,
            Rc::new(move |lua, message| locating_host.located(lua, message)),
            move |data| describe_handle(&describing_host, data),
        )?;
        functions.set("capture", capture_function(&lua, &host)?)?;
        functions.set("workflow_v2", !bundle.semantics_version().is_v1())?;
        declarations::register(&lua, &host, &functions)?;

        let prelude = load_prelude(&lua, functions, WORKFLOW_PRELUDE)?;
        let env: Table = prelude.get("env")?;
        lua.set_named_registry_value(ACTION_METHODS, prelude.get::<Table>("action_methods")?)?;
        let run_methods: Table = prelude.get("run_methods")?;
        if !bundle.semantics_version().is_v1() {
            let run_id = match &host.domain {
                Domain::Simulation => "sim",
                Domain::Live { run_id, .. } => run_id,
            };
            run_methods.raw_set("run_id", run_id)?;
        }
        lua.set_named_registry_value(RUN_METHODS, run_methods)?;
        let run_branch: Function = prelude.get("run_branch")?;
        *host.env.borrow_mut() = Some(env.clone());

        budget.attach(&lua)?;
        Ok(Sandbox {
            lua,
            env,
            run_branch,
            host,
        })
    }
}

fn describe_handle(host: &Host, data: &AnyUserData) -> String {
    if let Ok(action) = data.borrow::<ActionHandle>() {
        let declarations = host.declarations.borrow();
        match declarations.actions.get(action.0) {
            Some(declaration) => format!("action {}", declaration.action.id),
            None => "action".to_owned(),
        }
    } else if let Ok(checkpoint) = data.borrow::<CheckpointHandle>() {
        format!("checkpoint {}", checkpoint.0.operation.local_id())
    } else if data.is::<RunHandle>() {
        "workflow run".to_owned()
    } else if data.is::<WorkflowHandle>() {
        "workflow".to_owned()
    } else {
        "userdata".to_owned()
    }
}

fn capture_function(lua: &Lua, host: &Rc<Host>) -> mlua::Result<Function> {
    let host = Rc::clone(host);
    lua.create_function(
        move |lua, (method, receiver, first, second): (String, LuaValue, LuaValue, LuaValue)| {
            let request = match method.as_str() {
                "run" | "fork" | "ask" => {
                    host.require_phase(lua, Phase::Run, &method)?;
                    capture_action(lua, &host, &method, &receiver, &first, &second)?
                }
                "start_agent" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, "start_agent")?;
                    capture_action(lua, &host, &method, &receiver, &first, &second)?
                }
                "parallel" => {
                    host.require_phase(lua, Phase::Run, "wf:parallel")?;
                    run_receiver(lua, &host, &receiver, "parallel")?;
                    Request::Parallel {
                        members: named_functions(lua, &host, &first, "wf:parallel")?,
                    }
                }
                "each" => {
                    host.require_phase(lua, Phase::Run, "wf:each")?;
                    run_receiver(lua, &host, &receiver, "each")?;
                    capture_each(lua, &host, &first)?
                }
                "each_signal" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, "agent:each_signal")?;
                    capture_each(lua, &host, &first)?
                }
                "sleep_until" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, "wf:sleep_until")?;
                    run_receiver(lua, &host, &receiver, "sleep_until")?;
                    let due_at_ms = if let LuaValue::String(instant) = &first {
                        instant.to_str().ok().and_then(|text| workflow_due_at_ms(&text))
                    } else {
                        None
                    }.ok_or_else(|| host.located(lua, "sleep_until needs an ISO timestamp with a timezone and at most millisecond precision"))?;
                    Request::Timer { due_at_ms, source: host.source_ref(lua) }
                }
                "list_chats" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, "list_chats")?;
                    Request::Workspace {
                        call: capture_list_chats(lua, &host, &first)?,
                        source: host.source_ref(lua),
                    }
                }
                "read_chat" | "search_transcripts" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, &method)?;
                    Request::Workspace {
                        call: capture_workspace_read(lua, &host, &method, &first, &second)?,
                        source: host.source_ref(lua),
                    }
                }
                "send_message" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, &method)?;
                    Request::Workspace {
                        call: capture_send_message(lua, &host, &first, &second)?,
                        source: host.source_ref(lua),
                    }
                }
                "resume_agent" | "stop_agent" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, &method)?;
                    Request::Workspace {
                        call: capture_chat_control(lua, &host, &method, &first, &second)?,
                        source: host.source_ref(lua),
                    }
                }
                method if method.starts_with("tickets.") && !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, method)?;
                    Request::Workspace {
                        call: capture_ticket(lua, &host, method, &first)?,
                        source: host.source_ref(lua),
                    }
                }
                "schedule" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, &method)?;
                    Request::Workspace {
                        call: capture_schedule(lua, &host, &first, &second)?,
                        source: host.source_ref(lua),
                    }
                }
                "checkpoint" if !host.bundle.semantics_version().is_v1() => {
                    host.require_phase(lua, Phase::Run, "wf:checkpoint")?;
                    run_receiver(lua, &host, &receiver, "checkpoint")?;
                    let chat_id = host.chat_address(&first).ok_or_else(|| host.located(lua,
                        "wf:checkpoint needs the chat_id of an existing conversation or an issued simulated chat"))?;
                    Request::Workspace {
                        call: WorkflowWorkspaceCall::CaptureCheckpoint { chat_id },
                        source: host.source_ref(lua),
                    }
                }
                _ => return Err(host.located(lua, format!("unknown workflow method {method}"))),
            };
            *host.request.borrow_mut() = Some(request);
            Ok(())
        },
    )
}

fn capture_list_chats(lua: &Lua, host: &Host, value: &LuaValue) -> mlua::Result<WorkspaceCall> {
    let mut options = host.convert_record(lua, value, "list_chats options")?;
    let argument = |field: &str| host.located(lua, format!("invalid list_chats {field}"));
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
        return Err(host.located(lua, "list_chats accepts only filter, limit and offset"));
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
    lua: &Lua,
    host: &Host,
    method: &str,
    first: &LuaValue,
    second: &LuaValue,
) -> mlua::Result<WorkspaceCall> {
    let invalid = || host.located(lua, format!("invalid {method} arguments"));
    let LuaValue::String(text) = first else {
        return Err(invalid());
    };
    if text.as_bytes().len() > 16 * 1024 {
        return Err(invalid());
    }
    let text = text.to_str().map_err(|_| invalid())?;
    let options = serde_json::Value::Object(
        host.convert_record(lua, second, method)?
            .into_iter()
            .collect(),
    );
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
    lua: &Lua,
    host: &Host,
    recipients: &LuaValue,
    body: &LuaValue,
) -> mlua::Result<WorkspaceCall> {
    let invalid = || {
        host.located(
            lua,
            "send_message requires distinct chat IDs and a bounded nonempty message",
        )
    };
    let recipients: Vec<WorkflowChatAddress> = match recipients {
        LuaValue::String(_) => {
            vec![host.chat_address(recipients).ok_or_else(invalid)?]
        }
        LuaValue::Table(_) => {
            let max_bytes = match host.domain {
                Domain::Simulation => {
                    garcon_contract::garcon_commands::MAX_GARCON_MESSAGE_RECIPIENTS
                        * (SimulatedChatId::MAX_BYTES + 4)
                }
                Domain::Live { .. } => 1024,
            };
            let ids = Converter::new(lua, Purpose::Data, &host.domain, max_bytes)
                .value(recipients, 0)
                .map_err(|_| invalid())?;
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
    let LuaValue::String(body) = body else {
        return Err(invalid());
    };
    if body.as_bytes().len() > garcon_contract::garcon_commands::GARCON_MESSAGE_BODY_MAX_BYTES {
        return Err(invalid());
    }
    let call = WorkflowWorkspaceCall::SendMessage {
        recipients,
        body: body.to_str().map_err(|_| invalid())?.to_string(),
    };
    call.is_valid().then_some(call).ok_or_else(invalid)
}

fn capture_chat_control(
    lua: &Lua,
    host: &Host,
    method: &str,
    first: &LuaValue,
    second: &LuaValue,
) -> mlua::Result<WorkspaceCall> {
    let invalid = || host.located(lua, format!("invalid {method} arguments"));
    let chat_id = host.chat_address(first).ok_or_else(invalid)?;
    let call = if method == "resume_agent" {
        let LuaValue::String(prompt) = second else {
            return Err(invalid());
        };
        if prompt.as_bytes().len()
            > garcon_contract::garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES
        {
            return Err(invalid());
        }
        WorkflowWorkspaceCall::ResumeAgent {
            chat_id,
            prompt: prompt.to_str().map_err(|_| invalid())?.to_string(),
        }
    } else {
        let turn_id = match second {
            LuaValue::Nil => None,
            LuaValue::String(turn) if turn.as_bytes().len() <= 128 => {
                Some(turn.to_str().map_err(|_| invalid())?.to_string())
            }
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

fn capture_ticket(
    lua: &Lua,
    host: &Host,
    method: &str,
    options: &LuaValue,
) -> mlua::Result<WorkspaceCall> {
    let verb = method.trim_start_matches("tickets.");
    let action = TicketAction::from_wire(&verb.replace('_', "-"))
        .ok_or_else(|| host.located(lua, "Unknown workflow ticket operation"))?;
    let fields = host.convert_record(lua, options, method)?;
    let mut fields = garcon_script::ticket_argument_fields(
        fields.into_iter().collect(),
        action == TicketAction::Update,
    )
    .ok_or_else(|| host.located(lua, "Invalid workflow ticket fields"))?;
    let ticket_error = |error: garcon_contract::ticket_validation::TicketValidationError| {
        host.located(lua, format!("{method}: {error}"))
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
                return Err(
                    host.located(lua, "A workflow ticket call cannot override its operation")
                );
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

fn capture_schedule(
    lua: &Lua,
    host: &Host,
    first: &LuaValue,
    second: &LuaValue,
) -> mlua::Result<WorkspaceCall> {
    let invalid = || {
        host.located(
            lua,
            "schedule requires a chat ID, one due time or delay, and busy = 'skip'",
        )
    };
    let chat_id = host.chat_address(first).ok_or_else(invalid)?;
    let opts: ScheduleOptions = serde_json::from_value(serde_json::Value::Object(
        host.convert_record(lua, second, "schedule options")?
            .into_iter()
            .collect(),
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

fn run_receiver(lua: &Lua, host: &Host, receiver: &LuaValue, method: &str) -> mlua::Result<()> {
    match receiver {
        LuaValue::UserData(data) if data.is::<RunHandle>() => Ok(()),
        _ => Err(host.located(
            lua,
            format!("call {method} with ':' on the workflow passed to run, as wf:{method}{{...}}"),
        )),
    }
}

fn action_index(lua: &Lua, host: &Host, receiver: &LuaValue, method: &str) -> mlua::Result<usize> {
    if let LuaValue::UserData(data) = receiver
        && let Ok(handle) = data.borrow::<ActionHandle>()
    {
        return Ok(handle.0);
    }
    Err(host.located(
        lua,
        format!("call {method} with ':' on a declared action, as action:{method}(...)"),
    ))
}

fn capture_action(
    lua: &Lua,
    host: &Host,
    method: &str,
    receiver: &LuaValue,
    first: &LuaValue,
    second: &LuaValue,
) -> mlua::Result<Request> {
    let action = action_index(lua, host, receiver, method)?;
    let (id, kind, fork_sources) = {
        let declarations = host.declarations.borrow();
        let declaration = declarations
            .actions
            .get(action)
            .ok_or_else(|| host.located(lua, "unknown action"))?;
        (
            declaration.action.id.clone(),
            declaration.action.kind,
            declaration.action.fork_sources.clone(),
        )
    };
    let method = match (method, kind) {
        ("run", WorkflowActionKind::Agent | WorkflowActionKind::Shell) => Method::Run,
        ("start_agent", WorkflowActionKind::Agent) => Method::StartAgent,
        ("start_agent", _) => {
            return Err(host.located(lua, "start_agent requires an agent declaration"));
        }
        ("ask", WorkflowActionKind::UserDecision) => Method::Ask,
        ("fork", WorkflowActionKind::Agent)
            if !host.bundle.semantics_version().is_v1() || !fork_sources.is_empty() =>
        {
            Method::Fork
        }
        ("fork", WorkflowActionKind::Agent) => {
            return Err(host.located(
                lua,
                format!("{id} declares no fork_sources, so it cannot fork"),
            ));
        }
        (_, WorkflowActionKind::UserDecision) => {
            return Err(host.located(lua, format!("{id} is a user decision; call {id}:ask(...)")));
        }
        (_, WorkflowActionKind::Shell) => {
            return Err(host.located(lua, format!("{id} is a shell command; call {id}:run(...)")));
        }
        _ => {
            return Err(host.located(lua, format!("{id} is an agent; call {id}:run(...)")));
        }
    };
    let (checkpoint, data) = match method {
        Method::Fork => {
            let checkpoint = match first {
                LuaValue::UserData(data) => data
                    .borrow::<CheckpointHandle>()
                    .map(|handle| handle.0.clone())
                    .ok(),
                _ => None,
            }
            .ok_or_else(|| {
                host.located(
                    lua,
                    format!(
                        "{id}:fork needs a checkpoint from an agent result as its first argument"
                    ),
                )
            })?;
            if !checkpoint.belongs_to(&host.domain) {
                return Err(host.located(lua, "the checkpoint does not belong to this run"));
            }
            if host.bundle.semantics_version().is_v1()
                && !fork_sources.contains(&checkpoint.action_id)
            {
                return Err(host.located(
                    lua,
                    format!(
                        "{id} cannot fork from {}; add it to fork_sources",
                        checkpoint.action_id
                    ),
                ));
            }
            (
                Some(checkpoint),
                host.convert_record(lua, second, &format!("{id}:fork data"))?,
            )
        }
        Method::Run | Method::StartAgent | Method::Ask => (
            None,
            host.convert_record(lua, first, &format!("{id} data"))?,
        ),
    };
    if kind == WorkflowActionKind::Shell
        && workflow_data_json(&data).len() > WORKFLOW_INPUT_JSON_MAX_BYTES
    {
        return Err(host.located(
            lua,
            format!(
                "{id}: Shell input exceeds {WORKFLOW_INPUT_JSON_MAX_BYTES} UTF-8 bytes of JSON"
            ),
        ));
    }
    Ok(Request::Action {
        method,
        action,
        data,
        checkpoint,
        source: host.source_ref(lua),
    })
}

fn named_functions(
    lua: &Lua,
    host: &Host,
    value: &LuaValue,
    subject: &str,
) -> mlua::Result<Vec<(String, Function)>> {
    let LuaValue::Table(table) = value else {
        return Err(host.located(lua, format!("{subject} needs a table of named functions")));
    };
    let entries =
        sorted_entries(table, host.limits.max_branches).map_err(|failure| match failure {
            EntriesError::TooMany => host.located(
                lua,
                format!(
                    "{subject} accepts at most {} functions",
                    host.limits.max_branches
                ),
            ),
            EntriesError::Lua(failure) => failure,
        })?;
    let mut members = Vec::with_capacity(entries.len());
    for (key, item) in entries {
        let (LuaValue::String(name), LuaValue::Function(function)) = (&key, item) else {
            return Err(host.located(
                lua,
                format!("{subject} needs a table that maps names to functions"),
            ));
        };
        let name = name
            .to_str()
            .map_err(|_| host.located(lua, format!("{subject} names must be valid UTF-8")))?
            .to_owned();
        if name.is_empty() || name.len() > 64 {
            return Err(host.located(lua, format!("{subject} names must have 1 to 64 bytes")));
        }
        members.push((name, function));
    }
    if members.is_empty() {
        return Err(host.located(lua, format!("{subject} needs at least one function")));
    }
    Ok(members)
}

fn capture_each(lua: &Lua, host: &Host, spec: &LuaValue) -> mlua::Result<Request> {
    let LuaValue::Table(table) = spec else {
        return Err(host.located(lua, "wf:each needs a table"));
    };
    let entries = sorted_entries(table, 8).map_err(|failure| match failure {
        EntriesError::TooMany => host.located(
            lua,
            "wf:each accepts only producer, data, signal and consumers",
        ),
        EntriesError::Lua(failure) => failure,
    })?;
    for (key, _) in entries {
        let known = matches!(&key, LuaValue::String(name)
            if matches!(name.as_bytes().as_ref(), b"producer" | b"data" | b"signal" | b"consumers"));
        if !known {
            return Err(host.located(
                lua,
                "wf:each accepts only producer, data, signal and consumers",
            ));
        }
    }
    let producer_value: LuaValue = table.raw_get("producer")?;
    let producer = action_index(lua, host, &producer_value, "producer")
        .map_err(|_| host.located(lua, "wf:each producer must be a declared agent"))?;
    let signal = match table.raw_get::<LuaValue>("signal")? {
        LuaValue::String(text) => text.to_str()?.to_owned(),
        _ => return Err(host.located(lua, "wf:each signal must name a declared signal")),
    };
    {
        let declarations = host.declarations.borrow();
        let action = declarations
            .actions
            .get(producer)
            .map(|declaration| &declaration.action)
            .ok_or_else(|| host.located(lua, "unknown producer"))?;
        if action.kind != WorkflowActionKind::Agent {
            return Err(host.located(lua, "wf:each producer must be a declared agent"));
        }
        if !action.signals.contains_key(&signal) {
            return Err(host.located(
                lua,
                format!("{} does not declare the signal {signal:?}", action.id),
            ));
        }
    }
    let data = host.convert_record(lua, &table.raw_get::<LuaValue>("data")?, "wf:each data")?;
    let consumers = named_functions(
        lua,
        host,
        &table.raw_get::<LuaValue>("consumers")?,
        "wf:each consumers",
    )?;
    Ok(Request::Each {
        producer,
        data,
        signal,
        consumers,
        source: host.source_ref(lua),
    })
}

const WORKFLOW_PRELUDE: &str = r##"  agent = host.agent,
  shell = host.shell,
  user_decision = host.user_decision,
  workflow = host.workflow,
  require = host.require,
  bundled_text = host.bundled_text,
}

local capture = host.capture
local action_methods = {
  run = function(self, data)
    capture("run", self, data, nil)
    return yield()
  end,
  fork = function(self, checkpoint, data)
    capture("fork", self, checkpoint, data)
    return yield()
  end,
  ask = function(self, data)
    capture("ask", self, data, nil)
    return yield()
  end,
}

if host.workflow_v2 then
  env.start_agent = function(declared_agent, data)
    capture("start_agent", declared_agent, data, nil)
    return yield()
  end
  local each_signal = function(self, signal, data, callback)
    capture("each_signal", self, {
      producer = self, signal = signal, data = data, consumers = { item = callback },
    }, nil)
    return yield().item
  end
  action_methods.each_signal = each_signal
  action_methods.collect_signals = function(self, signal, data)
    local items = each_signal(self, signal, data, function(item) return item.data end)
    for index = 1, #items do
      local item = items[index]
      items[index] = { key = item.key, data = item.value }
    end
    return items
  end
end

local run_methods = {
  parallel = function(self, spec)
    capture("parallel", self, spec, nil)
    return yield()
  end,
  each = function(self, spec)
    capture("each", self, spec, nil)
    return yield()
  end,
}

if host.workflow_v2 then
  run_methods.sleep_until = function(self, instant)
    capture("sleep_until", self, instant, nil)
    yield()
  end
  run_methods.checkpoint = function(self, chat_id)
    capture("checkpoint", self, chat_id, nil)
    return yield()
  end
  env.list_chats = function(options)
    capture("list_chats", nil, options, nil)
    return yield()
  end
  env.read_chat = function(chat_id, options)
    capture("read_chat", nil, chat_id, options)
    return yield()
  end
  env.search_transcripts = function(query, options)
    capture("search_transcripts", nil, query, options)
    return yield()
  end
  env.send_message = function(recipients, body)
    capture("send_message", nil, recipients, body)
    return yield()
  end
  env.resume_agent = function(chat_id, prompt)
    capture("resume_agent", nil, chat_id, prompt)
    return yield()
  end
  env.stop_agent = function(chat_id, turn_id)
    capture("stop_agent", nil, chat_id, turn_id)
    return yield()
  end
  env.schedule = function(chat_id, options)
    capture("schedule", nil, chat_id, options)
    return yield()
  end
  local tickets = {}
  for _, verb in ipairs({
    "create", "update", "claim", "release", "close", "reopen", "comment",
    "comment_edit", "comment_delete", "link", "unlink", "list", "read", "history"
  }) do
    tickets[verb] = function(options)
      capture("tickets." .. verb, nil, options, nil)
      return yield()
    end
  end
  env.tickets = tickets
end

return {
  env = env,
  run_branch = run_branch,
  action_methods = action_methods,
  run_methods = run_methods,
  object_shapes = setmetatable({}, { __mode = "k" }),
}
"##;
