use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use garcon_contract::garcon_workflow_signal::{
    WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX, is_item_key,
    is_signal_name,
};
use garcon_contract::script::{
    SCRIPT_MAX_CALLS, SCRIPT_MAX_DEPTH, SCRIPT_MAX_PREFIX_BYTES, SCRIPT_MAX_SOURCE_BYTES,
    SCRIPT_MAX_STEP_BYTES, SCRIPT_MAX_VALUE_BYTES, SCRIPT_VERSION, ScriptAnswer, ScriptCall,
    ScriptCallResult, ScriptErrorCode as Code, ScriptObject, ScriptOutcome, ScriptProfile,
    ScriptReturn, ScriptSignal, ScriptStepReply, ScriptStepRequest, ScriptValue,
    object_depth_is_valid, script_fits_encoded,
};
use mlua::chunk::ChunkMode;
use mlua::thread::ThreadStatus;
use mlua::{Function, Lua, MultiValue, Table, Value};
use serde_json::Value as Json;

use crate::budget::{Budget, Interrupt, Termination, VmLimits};
use crate::codec::{Converter, object_table, to_lua};
use crate::sandbox::{error_message, load_prelude, new_lua, prelude_functions, root_error};

const SOURCE_NAME: &str = "garcon-script";
const LIMITS: VmLimits = VmLimits {
    max_instructions: 10_000_000,
    max_memory_bytes: 16 << 20,
    max_call_depth: 256,
    wall_clock: Duration::from_secs(10),
};

type Captured = Rc<RefCell<Option<Result<ScriptCall, Failure>>>>;

struct Failure {
    code: Code,
    line: Option<u32>,
    message: String,
}

impl Failure {
    fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            line: None,
            message: message.into(),
        }
    }

    fn located(mut self, line: Option<u32>) -> Self {
        self.line = line;
        self
    }

    fn from_lua(budget: &Budget, error: &mlua::Error) -> Self {
        if let Some(termination) = budget.termination() {
            return Self::from_termination(termination);
        }
        match root_error(error) {
            mlua::Error::MemoryError(_) => Self::from_termination(Termination::Memory),
            mlua::Error::SyntaxError { .. } => {
                Self::new(Code::LuaSyntax, "Lua could not compile the script.")
                    .located(error_line(error))
            }
            _ => Self::new(
                Code::LuaRuntime,
                "Lua failed while running the script. Check function names and arguments.",
            )
            .located(error_line(error)),
        }
    }

    fn from_termination(termination: Termination) -> Self {
        let (code, message) = match termination {
            Termination::Instructions => (
                Code::InstructionLimit,
                "The script exceeded its instruction budget.",
            ),
            Termination::Memory => (
                Code::MemoryLimit,
                "The script exceeded its Lua heap budget.",
            ),
            Termination::Depth => (
                Code::DepthLimit,
                "The script exceeded its Lua call depth budget.",
            ),
            Termination::Deadline => (
                Code::DeadlineExceeded,
                "The script exceeded its evaluation deadline.",
            ),
            Termination::Cancelled => (Code::Cancelled, "The script was cancelled."),
        };
        Self::new(code, message)
    }
}

fn validate_request(request: &ScriptStepRequest) -> Result<(), Failure> {
    if request.version != SCRIPT_VERSION {
        return Err(Failure::new(
            Code::UnsupportedVersion,
            "Unknown script semantics version.",
        ));
    }
    if request.source.len() > SCRIPT_MAX_SOURCE_BYTES || request.answers.len() > SCRIPT_MAX_CALLS {
        return Err(Failure::new(
            Code::InvalidArgument,
            "Script source or answer count exceeds the limit.",
        ));
    }
    match &request.profile {
        ScriptProfile::Interactive { persist, args } => {
            for object in persist.iter().chain(args) {
                if !object_depth_is_valid(object)
                    || !script_fits_encoded(object, SCRIPT_MAX_VALUE_BYTES)
                {
                    return Err(Failure::new(
                        Code::InvalidArgument,
                        "Script state or arguments exceed the data limits.",
                    ));
                }
            }
        }
        ScriptProfile::EmitOnly if !request.answers.is_empty() => {
            return Err(Failure::new(
                Code::InvalidArgument,
                "Emit-only scripts cannot replay host answers.",
            ));
        }
        ScriptProfile::EmitOnly => {}
    }
    for (index, answer) in request.answers.iter().enumerate() {
        if usize::try_from(answer.index).ok() != Some(index)
            || answer.call_digest.len() != 64
            || !answer
                .call_digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::new(
                Code::HistoryMismatch,
                "Script answer prefix has an invalid index or digest.",
            ));
        }
        if !script_fits_encoded(&answer.outcome, SCRIPT_MAX_VALUE_BYTES) {
            return Err(Failure::new(
                Code::InvalidArgument,
                "Script answer exceeds the size limit.",
            ));
        }
    }
    if !script_fits_encoded(&request.answers, SCRIPT_MAX_PREFIX_BYTES)
        || !script_fits_encoded(request, SCRIPT_MAX_STEP_BYTES)
    {
        return Err(Failure::new(
            Code::InvalidArgument,
            "Script request exceeds the encoded size limit.",
        ));
    }
    Ok(())
}

pub fn step(request: &ScriptStepRequest, interrupt: &Interrupt) -> ScriptStepReply {
    let budget = Budget::new(LIMITS, interrupt, "script");
    let result = budget
        .check_between_steps()
        .map_err(Failure::from_termination)
        .and_then(|()| validate_request(request))
        .and_then(|()| evaluate(request, &budget));
    match result {
        Ok(reply) if script_fits_encoded(&reply, SCRIPT_MAX_STEP_BYTES) => reply,
        Ok(_) => ScriptStepReply::Failed {
            code: Code::ResultTooLarge,
            line: None,
            message: "Script reply exceeds the encoded size limit.".into(),
        },
        Err(Failure {
            code,
            line,
            message,
        }) => ScriptStepReply::Failed {
            code,
            line,
            message,
        },
    }
}

fn evaluate(request: &ScriptStepRequest, budget: &Rc<Budget>) -> Result<ScriptStepReply, Failure> {
    let from_lua = |error| Failure::from_lua(budget, &error);
    let captured = Captured::default();
    let lua = new_lua().map_err(from_lua)?;
    let functions = prelude_functions(
        &lua,
        budget,
        Rc::new(|_, message| mlua::Error::runtime(message)),
        |_| "userdata".into(),
    )
    .map_err(from_lua)?;
    let captured_by_call = Rc::clone(&captured);
    let capture = lua
        .create_function(move |lua, args: MultiValue| {
            let call = if args.is_empty() {
                Ok(ScriptCall::ChatId)
            } else {
                Err(
                    Failure::new(Code::InvalidArgument, "chat_id takes no arguments.")
                        .located(source_line(lua)),
                )
            };
            *captured_by_call.borrow_mut() = Some(call);
            Ok(())
        })
        .map_err(from_lua)?;
    functions
        .set("capture_chat_id", capture)
        .map_err(from_lua)?;
    let prelude = load_prelude(&lua, functions, PROFILE).map_err(from_lua)?;
    let env: Table = prelude.get("env").map_err(from_lua)?;
    let run_branch: Function = prelude.get("run_branch").map_err(from_lua)?;
    budget.attach(&lua).map_err(from_lua)?;
    env.raw_set(
        "object",
        lua.create_function(|lua, args: MultiValue| {
            if !args.is_empty() {
                return Err(mlua::Error::runtime("object takes no arguments"));
            }
            object_table(lua, 0)
        })
        .map_err(from_lua)?,
    )
    .map_err(from_lua)?;
    let mut persist_root = None;
    let emitted = Rc::new(RefCell::new(Ok(Vec::new())));
    if let ScriptProfile::Interactive { persist, args } = &request.profile {
        env.raw_set(
            "chat_id",
            prelude.get::<Function>("chat_id").map_err(from_lua)?,
        )
        .map_err(from_lua)?;
        if let Some(state) = persist {
            let root = object_to_lua(&lua, state).map_err(from_lua)?;
            env.raw_set("persist", root.clone()).map_err(from_lua)?;
            persist_root = Some(root);
        }
        if let Some(args) = args {
            env.raw_set("args", object_to_lua(&lua, args).map_err(from_lua)?)
                .map_err(from_lua)?;
        }
    } else {
        install_emit(&lua, &env, Rc::clone(&emitted)).map_err(from_lua)?;
    }
    let chunk = lua
        .load(request.source.as_str())
        .set_name(format!("={SOURCE_NAME}"))
        .set_environment(env.clone())
        .set_mode(ChunkMode::Text)
        .into_function()
        .map_err(from_lua)?;
    let thread = lua.create_thread(run_branch).map_err(from_lua)?;
    let mut next = MultiValue::from_vec(vec![Value::Function(chunk)]);
    let mut index = 0;
    loop {
        budget
            .check_between_steps()
            .map_err(Failure::from_termination)?;
        let returned = thread.resume::<MultiValue>(next);
        if let Err(failure) = &*emitted.borrow() {
            return Err(Failure {
                code: failure.code,
                line: failure.line,
                message: failure.message.clone(),
            });
        }
        let returned = returned.map_err(from_lua)?;
        budget
            .check_between_steps()
            .map_err(Failure::from_termination)?;
        check_persist_root(&env, persist_root.as_ref())?;
        if thread.status() != ThreadStatus::Resumable {
            if index != request.answers.len() {
                return Err(Failure::new(
                    Code::HistoryMismatch,
                    "Script returned with unused host answers.",
                ));
            }
            if request.profile == ScriptProfile::EmitOnly {
                if returned.len() > 1 {
                    return Err(Failure::new(
                        Code::ResultArity,
                        "Return zero or one Lua values.",
                    ));
                }
                return Ok(ScriptStepReply::Emitted {
                    items: emitted.replace(Ok(Vec::new()))?,
                });
            }
            return done(&lua, returned, persist_root.as_ref());
        }
        let call = captured.borrow_mut().take().ok_or_else(|| {
            Failure::new(Code::LuaRuntime, "Script yielded without a host call.")
        })??;
        if index >= SCRIPT_MAX_CALLS {
            return Err(Failure::new(
                Code::InvalidArgument,
                "Script exceeded the host call limit.",
            ));
        }
        let Some(answer) = request.answers.get(index) else {
            return Ok(ScriptStepReply::Need {
                index: index as u32,
                call,
            });
        };
        next = MultiValue::from_vec(vec![replay(&lua, &call, answer)?]);
        index += 1;
    }
}

fn install_emit(
    lua: &Lua,
    env: &Table,
    emitted: Rc<RefCell<Result<Vec<ScriptSignal>, Failure>>>,
) -> mlua::Result<()> {
    env.raw_set(
        "emit_signal",
        lua.create_function(move |lua, args: MultiValue| {
            let mut batch = emitted.borrow_mut();
            let Ok(batch_items) = batch.as_mut() else {
                return Err(mlua::Error::runtime("invalid signal batch"));
            };
            match stage_signal(lua, batch_items, args) {
                Ok(()) => Ok(true),
                Err(failure) => {
                    *batch = Err(failure.located(source_line(lua)));
                    Err(mlua::Error::runtime("invalid signal batch"))
                }
            }
        })?,
    )
}

fn stage_signal(
    lua: &Lua,
    batch: &mut Vec<ScriptSignal>,
    mut args: MultiValue,
) -> Result<(), Failure> {
    let invalid = || {
        Failure::new(
            Code::InvalidArgument,
            "emit_signal requires a valid signal name, item key and record.",
        )
    };
    let too_large = || {
        Failure::new(
            Code::ResultTooLarge,
            "Emitted signals exceed the size or count limits.",
        )
    };
    if batch.len() >= WORKFLOW_SIGNALS_PER_MESSAGE_MAX {
        return Err(too_large());
    }
    if args.len() != 3 {
        return Err(invalid());
    }
    let Some(Value::String(name)) = args.pop_front() else {
        return Err(invalid());
    };
    let Some(Value::String(key)) = args.pop_front() else {
        return Err(invalid());
    };
    let name = name.to_str().map_err(|_| invalid())?;
    let key = key.to_str().map_err(|_| invalid())?;
    if !is_signal_name(&name) || !is_item_key(&key) {
        return Err(invalid());
    }
    let value = args.pop_front().ok_or_else(invalid)?;
    let data = Converter::new(lua, SCRIPT_MAX_DEPTH + 1, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES)
        .value(&value, 0)
        .map_err(|error| Failure::new(Code::InvalidArgument, error))?;
    let data = match from_json(data) {
        Some(ScriptValue::Object(data)) => data,
        Some(ScriptValue::Array(data)) if data.is_empty() => ScriptObject::new(),
        _ => return Err(invalid()),
    };
    if !script_fits_encoded(&data, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES) {
        return Err(too_large());
    }
    batch.push(ScriptSignal {
        name: name.to_owned(),
        key: key.to_owned(),
        data,
    });
    if !script_fits_encoded(batch, SCRIPT_MAX_PREFIX_BYTES) {
        return Err(too_large());
    }
    Ok(())
}

fn replay(lua: &Lua, call: &ScriptCall, answer: &ScriptAnswer) -> Result<Value, Failure> {
    if call.digest().ok().as_deref() != Some(&answer.call_digest) {
        return Err(Failure::new(
            Code::HistoryMismatch,
            "Script call differs from the recorded answer.",
        ));
    }
    match (&answer.outcome, call) {
        (ScriptOutcome::Success(ScriptCallResult::ChatId { chat_id }), ScriptCall::ChatId)
            if !chat_id.is_empty()
                && chat_id.len() <= 256
                && !chat_id.chars().any(char::is_control) =>
        {
            lua.create_string(chat_id)
                .map(Value::String)
                .map_err(|_| Failure::from_termination(Termination::Memory))
        }
        (ScriptOutcome::Success(_), _) => Err(Failure::new(
            Code::HistoryMismatch,
            "Script received an invalid host result.",
        )),
        (ScriptOutcome::Refused { message }, _) => Err(host_failure(Code::HostRefused, message)),
        (ScriptOutcome::Unknown { message }, _) => Err(host_failure(Code::HostUnknown, message)),
    }
}

fn host_failure(code: Code, message: &str) -> Failure {
    Failure::new(code, message.chars().take(256).collect::<String>())
}

fn check_persist_root(env: &Table, persist: Option<&Table>) -> Result<(), Failure> {
    let value = env
        .raw_get::<Value>("persist")
        .map_err(|_| invalid_persist())?;
    match (persist, value) {
        (None, Value::Nil) => Ok(()),
        (Some(root), Value::Table(table)) if root == &table => Ok(()),
        _ => Err(invalid_persist()),
    }
}

fn invalid_persist() -> Failure {
    Failure::new(
        Code::InvalidPersist,
        "Script must not replace the persist binding.",
    )
}

fn done(
    lua: &Lua,
    mut returned: MultiValue,
    persist: Option<&Table>,
) -> Result<ScriptStepReply, Failure> {
    let result = match returned.len() {
        0 => ScriptReturn::Silent,
        1 => match returned.pop_front() {
            Some(Value::Nil) => ScriptReturn::Null,
            Some(value) => ScriptReturn::Value(convert(lua, &value, Code::InvalidResult)?),
            None => {
                return Err(Failure::new(
                    Code::InvalidResult,
                    "Script did not return a value.",
                ));
            }
        },
        _ => {
            return Err(Failure::new(
                Code::ResultArity,
                "Return zero or one Lua values.",
            ));
        }
    };
    if !script_fits_encoded(&result, SCRIPT_MAX_VALUE_BYTES) {
        return Err(Failure::new(
            Code::ResultTooLarge,
            "Script result exceeds the encoded size limit.",
        ));
    }
    let persist = persist
        .map(|table| {
            let value = Value::Table(table.clone());
            match convert(lua, &value, Code::InvalidPersist)? {
                ScriptValue::Object(fields)
                    if script_fits_encoded(&fields, SCRIPT_MAX_VALUE_BYTES) =>
                {
                    Ok(fields)
                }
                _ => Err(Failure::new(
                    Code::InvalidPersist,
                    "The persist dictionary must be a bounded record.",
                )),
            }
        })
        .transpose()?;
    Ok(ScriptStepReply::Done { result, persist })
}

fn convert(lua: &Lua, value: &Value, code: Code) -> Result<ScriptValue, Failure> {
    let depth = if code == Code::InvalidPersist {
        SCRIPT_MAX_DEPTH + 1
    } else {
        SCRIPT_MAX_DEPTH
    };
    let data = Converter::new(lua, depth, SCRIPT_MAX_VALUE_BYTES)
        .value(value, 0)
        .map_err(|error| Failure::new(code, error))?;
    from_json(data).ok_or_else(|| Failure::new(code, "Script data cannot contain null."))
}

fn from_json(value: Json) -> Option<ScriptValue> {
    Some(match value {
        Json::Null => return None,
        Json::Bool(value) => ScriptValue::Bool(value),
        Json::Number(value) => ScriptValue::Number(value),
        Json::String(value) => ScriptValue::String(value),
        Json::Array(values) => {
            ScriptValue::Array(values.into_iter().map(from_json).collect::<Option<_>>()?)
        }
        Json::Object(values) => ScriptValue::Object(
            values
                .into_iter()
                .map(|(key, value)| Some((key, from_json(value)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

fn object_to_lua(lua: &Lua, value: &ScriptObject) -> mlua::Result<Table> {
    let root = object_table(lua, value.len())?;
    for (key, item) in value {
        let json = serde_json::to_value(item).map_err(mlua::Error::external)?;
        root.raw_set(
            key.as_str(),
            to_lua(lua, &json, "null is not supported in script data")?,
        )?;
    }
    Ok(root)
}

fn error_line(error: &mlua::Error) -> Option<u32> {
    let message = error_message(error);
    let (_, tail) = message.split_once("garcon-script:")?;
    tail.split_once(':')?
        .0
        .parse::<u32>()
        .ok()
        .filter(|line| *line > 0)
}

fn source_line(lua: &Lua) -> Option<u32> {
    for level in 1..=32 {
        if let Some(line) = lua.inspect_stack(level, |frame| {
            let source = frame.source();
            if source.source.as_deref()?.strip_prefix('=')? != SOURCE_NAME {
                return None;
            }
            u32::try_from(frame.current_line()?).ok()
        })? {
            return Some(line);
        }
    }
    None
}

const PROFILE: &str = r#"}

return {
  env = env,
  run_branch = run_branch,
  object_shapes = setmetatable({}, { __mode = "k" }),
  chat_id = function(...)
    host.capture_chat_id(...)
    return yield()
  end,
}
"#;
