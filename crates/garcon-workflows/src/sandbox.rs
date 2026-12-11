use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use garcon_contract::workflows::{
    WORKFLOW_INPUT_JSON_MAX_BYTES, WorkflowActionKind, WorkflowData, WorkflowSourceRef,
    workflow_data_json,
};
use mlua::chunk::ChunkMode;
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, UserData, UserDataFields,
    Value as LuaValue, VmState,
};

use crate::bundle::Bundle;
use crate::data::{Converter, OBJECT_SHAPES, Purpose};
use crate::declarations::{self, Declarations};
use crate::identity::{Checkpoint, Domain};
use crate::keys::{EntriesError, is_orderable, sorted_entries};
use crate::limits::{Interrupt, Limits};

pub(crate) const HOOK_INTERVAL: u32 = 1_000;
const ACTION_METHODS: &str = "garcon.workflows.action_methods";
const RUN_METHODS: &str = "garcon.workflows.run_methods";
const PRELUDE_NAME: &str = "=[garcon prelude]";
const MEMORY_ERROR_MESSAGE: &str = "not enough memory";
const MAX_PAIRS_KEYS: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Termination {
    Instructions,
    Memory,
    Depth,
    Deadline,
    Cancelled,
}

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
}

pub(crate) struct Host {
    pub(crate) limits: Limits,
    pub(crate) domain: Domain,
    pub(crate) bundle: Bundle,
    interrupt: Interrupt,
    deadline: Instant,
    instructions: Cell<u64>,
    program_bytes: Cell<usize>,
    termination: Cell<Option<Termination>>,
    phase: Cell<Phase>,
    request: RefCell<Option<Request>>,
    pub(crate) declarations: RefCell<Declarations>,
    pub(crate) modules: RefCell<BTreeMap<String, Option<LuaValue>>>,
    pub(crate) env: RefCell<Option<Table>>,
}

impl Host {
    pub(crate) fn termination(&self) -> Option<Termination> {
        self.termination.get()
    }

    pub(crate) fn set_phase(&self, phase: Phase) {
        self.phase.set(phase);
    }

    pub(crate) fn take_request(&self) -> Option<Request> {
        self.request.borrow_mut().take()
    }

    pub(crate) fn check_between_steps(&self) -> Result<(), Termination> {
        if let Some(termination) = self.termination.get() {
            return Err(termination);
        }
        let termination = if self.interrupt.is_cancelled() {
            Termination::Cancelled
        } else if Instant::now() >= self.deadline {
            Termination::Deadline
        } else {
            return Ok(());
        };
        self.termination.set(Some(termination));
        Err(termination)
    }

    pub(crate) fn tick(&self, lua: &Lua, cost: u64) -> mlua::Result<()> {
        if let Some(termination) = self.termination.get() {
            return Err(terminated_error(termination));
        }
        let spent = self.instructions.get().saturating_add(cost);
        self.instructions.set(spent);
        let termination = if self.interrupt.is_cancelled() {
            Termination::Cancelled
        } else if spent > self.limits.max_instructions {
            Termination::Instructions
        } else if Instant::now() >= self.deadline {
            Termination::Deadline
        } else if lua
            .inspect_stack(self.limits.max_call_depth, |_| ())
            .is_some()
        {
            Termination::Depth
        } else {
            return Ok(());
        };
        self.termination.set(Some(termination));
        Err(terminated_error(termination))
    }

    fn catches(&self, error: &LuaValue) -> bool {
        if self.termination.get().is_some() {
            return true;
        }
        let memory = match error {
            LuaValue::String(text) => text.as_bytes().as_ref() == MEMORY_ERROR_MESSAGE.as_bytes(),
            LuaValue::Error(error) => matches!(root_error(error), mlua::Error::MemoryError(_)),
            _ => false,
        };
        if memory {
            self.termination.set(Some(Termination::Memory));
        }
        memory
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
        let mut converter = Converter::new(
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

pub(crate) fn root_error(error: &mlua::Error) -> &mlua::Error {
    match error {
        mlua::Error::CallbackError { cause, .. } => root_error(cause),
        mlua::Error::WithContext { cause, .. } => root_error(cause),
        other => other,
    }
}

pub(crate) fn error_message(error: &mlua::Error) -> String {
    let message = match root_error(error) {
        mlua::Error::RuntimeError(message) | mlua::Error::MemoryError(message) => message.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        other => other.to_string(),
    };
    match message.split_once("\nstack traceback:") {
        Some((head, _)) => head.to_owned(),
        None => message,
    }
}

fn describe(value: &LuaValue) -> String {
    match value {
        LuaValue::String(text) => text.to_string_lossy(),
        LuaValue::Error(error) => error_message(error),
        LuaValue::Nil => "nil".to_owned(),
        LuaValue::Boolean(flag) => flag.to_string(),
        LuaValue::Integer(number) => number.to_string(),
        LuaValue::Number(number) => number.to_string(),
        other => format!("(error object is a {} value)", other.type_name()),
    }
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
        let lua = Lua::new_with(
            StdLib::COROUTINE | StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH,
            LuaOptions::new(),
        )?;
        let host = Rc::new(Host {
            limits: limits.clone(),
            domain,
            bundle: bundle.clone(),
            interrupt: interrupt.clone(),
            deadline: Instant::now() + limits.wall_clock,
            instructions: Cell::new(0),
            program_bytes: Cell::new(0),
            termination: Cell::new(None),
            phase: Cell::new(Phase::Load),
            request: RefCell::new(None),
            declarations: RefCell::new(Declarations::default()),
            modules: RefCell::new(BTreeMap::new()),
            env: RefCell::new(None),
        });
        let globals = lua.globals();
        let original_tostring: Function = globals.get("tostring")?;
        let string_library: Table = globals.get("string")?;
        let original_format: Function = string_library.get("format")?;

        let functions = lua.create_table()?;
        let terminated_host = Rc::clone(&host);
        functions.set(
            "terminated",
            lua.create_function(move |_, error: LuaValue| Ok(terminated_host.catches(&error)))?,
        )?;
        functions.set(
            "describe",
            lua.create_function(|_, error: LuaValue| Ok(describe(&error)))?,
        )?;
        functions.set(
            "host_error",
            lua.create_function(|lua, error: LuaValue| match error {
                LuaValue::Error(failure) => Ok(LuaValue::String(
                    lua.create_string(error_message(&failure))?,
                )),
                other => Ok(other),
            })?,
        )?;
        functions.set("pairs", pairs_function(&lua, &host)?)?;
        functions.set(
            "tostring",
            tostring_function(&lua, &host, original_tostring)?,
        )?;
        functions.set("format", format_function(&lua, &host, original_format)?)?;
        functions.set("find", find_function(&lua, &host)?)?;
        functions.set("capture", capture_function(&lua, &host)?)?;
        declarations::register(&lua, &host, &functions)?;

        let prelude: Table = lua
            .load(PRELUDE)
            .set_name(PRELUDE_NAME)
            .set_mode(ChunkMode::Text)
            .call(functions)?;
        let env: Table = prelude.get("env")?;
        lua.set_named_registry_value(ACTION_METHODS, prelude.get::<Table>("action_methods")?)?;
        lua.set_named_registry_value(RUN_METHODS, prelude.get::<Table>("run_methods")?)?;
        lua.set_named_registry_value(OBJECT_SHAPES, prelude.get::<Table>("object_shapes")?)?;
        let run_branch: Function = prelude.get("run_branch")?;
        *host.env.borrow_mut() = Some(env.clone());

        let hook_host = Rc::clone(&host);
        lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
            move |lua, _| {
                hook_host.tick(lua, u64::from(HOOK_INTERVAL))?;
                Ok(VmState::Continue)
            },
        )?;
        lua.set_memory_limit(lua.used_memory().saturating_add(limits.max_memory_bytes))?;
        Ok(Sandbox {
            lua,
            env,
            run_branch,
            host,
        })
    }
}

fn pairs_function(lua: &Lua, host: &Rc<Host>) -> mlua::Result<Function> {
    let host = Rc::clone(host);
    lua.create_function(move |lua, value: LuaValue| {
        let LuaValue::Table(table) = value else {
            return Err(host.located(
                lua,
                format!(
                    "bad argument #1 to 'pairs' (table expected, got {})",
                    value.type_name()
                ),
            ));
        };
        let entries = sorted_entries(&table, MAX_PAIRS_KEYS).map_err(|failure| match failure {
            EntriesError::TooMany => host.located(
                lua,
                format!("pairs supports tables with at most {MAX_PAIRS_KEYS} keys"),
            ),
            EntriesError::Lua(failure) => failure,
        })?;
        if let Some((key, _)) = entries.iter().find(|(key, _)| !is_orderable(key)) {
            return Err(host.located(
                lua,
                format!(
                    "pairs cannot order a key of type {}; use string or number keys",
                    key.type_name()
                ),
            ));
        }
        let count = entries.len() as u64;
        host.tick(lua, count.saturating_mul(u64::from(count.max(2).ilog2())))?;
        let keys: Vec<LuaValue> = entries.into_iter().map(|(key, _)| key).collect();
        let position = Cell::new(0usize);
        let iterator = lua.create_function(move |_, (table, _): (Table, LuaValue)| {
            while let Some(key) = keys.get(position.get()) {
                position.set(position.get() + 1);
                let item: LuaValue = table.raw_get(key.clone())?;
                if !item.is_nil() {
                    return Ok((key.clone(), item));
                }
            }
            Ok((LuaValue::Nil, LuaValue::Nil))
        })?;
        Ok((iterator, table, LuaValue::Nil))
    })
}

fn tostring_function(lua: &Lua, host: &Rc<Host>, original: Function) -> mlua::Result<Function> {
    let host = Rc::clone(host);
    lua.create_function(move |lua, value: LuaValue| {
        let text = match &value {
            LuaValue::Nil
            | LuaValue::Boolean(_)
            | LuaValue::Integer(_)
            | LuaValue::Number(_)
            | LuaValue::String(_) => return original.call::<LuaValue>(value),
            LuaValue::UserData(data) => {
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
            LuaValue::Error(error) => error_message(error),
            other => other.type_name().to_owned(),
        };
        Ok(LuaValue::String(lua.create_string(text)?))
    })
}

fn format_function(lua: &Lua, host: &Rc<Host>, original: Function) -> mlua::Result<Function> {
    let host = Rc::clone(host);
    lua.create_function(move |lua, arguments: MultiValue| {
        if let Some(LuaValue::String(pattern)) = arguments.front() {
            let pattern = pattern.as_bytes().to_vec();
            host.tick(lua, pattern.len() as u64)?;
            let mut index = 0;
            let mut argument = 1;
            while index < pattern.len() {
                if pattern[index] != b'%' {
                    index += 1;
                    continue;
                }
                index += 1;
                if pattern.get(index) == Some(&b'%') {
                    index += 1;
                    continue;
                }
                while pattern
                    .get(index)
                    .is_some_and(|byte| b"-+ #0123456789.".contains(byte))
                {
                    index += 1;
                }
                let Some(&conversion) = pattern.get(index) else {
                    break;
                };
                index += 1;
                if conversion == b'p' {
                    return Err(host.located(lua, "string.format does not support %p"));
                }
                if matches!(conversion, b's' | b'q')
                    && let Some(value) = arguments.get(argument)
                    && !matches!(
                        value,
                        LuaValue::Nil
                            | LuaValue::Boolean(_)
                            | LuaValue::Integer(_)
                            | LuaValue::Number(_)
                            | LuaValue::String(_)
                    )
                {
                    return Err(host.located(
                        lua,
                        format!("string.format cannot print a {} value", value.type_name()),
                    ));
                }
                argument += 1;
            }
        }
        let formatted: LuaValue = original.call(arguments)?;
        if let LuaValue::String(text) = &formatted {
            host.tick(lua, text.as_bytes().len() as u64)?;
        }
        Ok(formatted)
    })
}

fn find_function(lua: &Lua, host: &Rc<Host>) -> mlua::Result<Function> {
    let host = Rc::clone(host);
    lua.create_function(
        move |lua,
              (text, needle, init, plain): (
            mlua::LuaString,
            mlua::LuaString,
            Option<i64>,
            LuaValue,
        )| {
            if !matches!(plain, LuaValue::Boolean(true)) {
                return Err(host.located(
                    lua,
                    "string.find supports only plain search; pass true as the fourth argument",
                ));
            }
            let haystack = text.as_bytes();
            let needle = needle.as_bytes();
            host.tick(lua, (haystack.len() + needle.len()) as u64)?;
            let length = i64::try_from(haystack.len()).unwrap_or(i64::MAX);
            let start = match init.unwrap_or(1) {
                position if position > 0 => position,
                0 => 1,
                position if position < -length => 1,
                position => length + position + 1,
            };
            if start > length + 1 {
                return Ok((LuaValue::Nil, LuaValue::Nil));
            }
            let offset = usize::try_from(start - 1).unwrap_or(usize::MAX);
            let Some(found) = haystack
                .get(offset..)
                .and_then(|rest| memchr::memmem::find(rest, &needle))
            else {
                return Ok((LuaValue::Nil, LuaValue::Nil));
            };
            let first = i64::try_from(offset + found + 1).unwrap_or(i64::MAX);
            let last = first + i64::try_from(needle.len()).unwrap_or(i64::MAX) - 1;
            Ok((LuaValue::Integer(first), LuaValue::Integer(last)))
        },
    )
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
                _ => return Err(host.located(lua, format!("unknown workflow method {method}"))),
            };
            *host.request.borrow_mut() = Some(request);
            Ok(())
        },
    )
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
        ("ask", WorkflowActionKind::UserDecision) => Method::Ask,
        ("fork", WorkflowActionKind::Agent) if !fork_sources.is_empty() => Method::Fork,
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
            if !fork_sources.contains(&checkpoint.action_id) {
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
        Method::Run | Method::Ask => (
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

const PRELUDE: &str = r##"
local host = ...
local yield = coroutine.yield
local raw_pcall, raw_xpcall, raw_error, raw_select = pcall, xpcall, error, select
local raw_type, math_type, math_min = type, math.type, math.min
local terminated, describe, capture = host.terminated, host.describe, host.capture
local host_error = host.host_error

local function settle(ok, ...)
  if ok then return ok, ... end
  local err = ...
  if terminated(err) then raw_error(err, 0) end
  return false, host_error(err)
end

local function safe_pcall(f, ...)
  return settle(raw_pcall(f, ...))
end

local function safe_xpcall(f, handler, ...)
  return settle(raw_xpcall(f, function(e)
    if terminated(e) then return e end
    return handler(host_error(e))
  end, ...))
end

local function finish(ok, ...)
  if ok then return ... end
  local err = ...
  if terminated(err) then raw_error(err, 0) end
  raw_error(describe(err), 0)
end

local function run_branch(f, ...)
  return finish(raw_pcall(f, ...))
end

local function safe_insert(t, ...)
  local count = raw_select("#", ...)
  local size = #t
  if count == 1 then
    t[size + 1] = ...
    return
  end
  if count ~= 2 then raw_error("wrong number of arguments to 'insert'", 2) end
  local position, value = ...
  if math_type(position) ~= "integer" then
    raw_error("bad argument #2 to 'insert' (number has no integer representation)", 2)
  end
  if position < 1 or position > size + 1 then
    raw_error("bad argument #2 to 'insert' (position out of bounds)", 2)
  end
  for index = size, position, -1 do t[index + 1] = t[index] end
  t[position] = value
end

local function safe_remove(t, position)
  local size = #t
  if position == nil then position = size end
  if math_type(position) ~= "integer" then
    raw_error("bad argument #2 to 'remove' (number has no integer representation)", 2)
  end
  if position ~= size and (position < 1 or position > size + 1) then
    raw_error("bad argument #2 to 'remove' (position out of bounds)", 2)
  end
  local value = t[position]
  while position < size do
    t[position] = t[position + 1]
    position = position + 1
  end
  t[position] = nil
  return value
end

local function less_than(a, b) return a < b end

local function safe_sort(t, lt)
  if lt == nil then lt = less_than end
  if raw_type(lt) ~= "function" then
    raw_error("bad argument #2 to 'sort' (function expected)", 2)
  end
  local size = #t
  local source, target = {}, {}
  for index = 1, size do source[index] = t[index] end
  local width = 1
  while width < size do
    local low = 1
    while low <= size do
      local middle = math_min(low + width, size + 1)
      local high = math_min(low + 2 * width, size + 1)
      local left, right, out = low, middle, low
      while left < middle and right < high do
        if lt(source[right], source[left]) then
          target[out] = source[right]
          right = right + 1
        else
          target[out] = source[left]
          left = left + 1
        end
        out = out + 1
      end
      while left < middle do
        target[out] = source[left]
        left = left + 1
        out = out + 1
      end
      while right < high do
        target[out] = source[right]
        right = right + 1
        out = out + 1
      end
      low = low + 2 * width
    end
    source, target = target, source
    width = width * 2
  end
  for index = 1, size do t[index] = source[index] end
end

local function copy(library, names)
  local out = {}
  for index = 1, #names do out[names[index]] = library[names[index]] end
  return out
end

local safe_string = copy(string, { "byte", "char", "len", "lower", "reverse", "sub", "upper" })
safe_string.format = host.format
safe_string.find = host.find
getmetatable("").__index = safe_string

local env = {
  assert = assert,
  error = error,
  ipairs = ipairs,
  pairs = host.pairs,
  pcall = safe_pcall,
  xpcall = safe_xpcall,
  select = select,
  tonumber = tonumber,
  tostring = host.tostring,
  type = type,
  string = safe_string,
  table = {
    concat = table.concat,
    insert = safe_insert,
    remove = safe_remove,
    pack = table.pack,
    unpack = table.unpack,
    sort = safe_sort,
  },
  math = copy(math, {
    "abs", "ceil", "floor", "fmod", "huge", "max", "maxinteger", "min",
    "mininteger", "modf", "pi", "sqrt", "tointeger", "type", "ult",
  }),
  utf8 = copy(utf8, { "char", "charpattern", "codepoint", "codes", "len", "offset" }),
  agent = host.agent,
  shell = host.shell,
  user_decision = host.user_decision,
  workflow = host.workflow,
  require = host.require,
  bundled_text = host.bundled_text,
}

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

return {
  env = env,
  run_branch = run_branch,
  action_methods = action_methods,
  run_methods = run_methods,
  object_shapes = setmetatable({}, { __mode = "k" }),
}
"##;
