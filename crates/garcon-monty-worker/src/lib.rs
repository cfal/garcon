use garcon_eval_protocol::{DiagnosticCode as Code, *};
use monty::{MontyRun, RunProgress as Step};
use monty_types::{
    CompileOptions, ExcType, ExtFunctionResult, ModuleFile, MontyObject as V, NameLookupResult,
    OsFunctionCall, OsPolicy, PrintWriter::Disabled as Out, ResourceLimits, ResourceTracker,
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
};

mod allocator;
mod syntax;
mod value;

pub fn dispatch() {
    let sole_arg = {
        let mut args = std::env::args_os().skip(1);
        match (args.next(), args.next()) {
            (arg, None) => arg,
            _ => None,
        }
    };
    if sole_arg.as_deref() == Some(std::ffi::OsStr::new(garcon_eval_client::WORKER_ARG)) {
        drop(sole_arg);
        run_worker();
    }
    allocator::disable_for_host();
    if sole_arg.is_some_and(|arg| arg == "--licenses") {
        print!("{}", include_str!("../../../THIRD_PARTY_NOTICES.txt"));
        std::process::exit(0);
    }
    if let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) {
        let _ = garcon_eval_client::install_host(&exe);
    }
}

fn run_worker() -> ! {
    if garcon_eval_client::confine().is_err() || serve().is_none() {
        std::process::exit(1);
    }
    std::process::exit(0)
}

const ENTRY_FILE: &str = "entry.py";
const PROGRAM_LIMIT: usize = 1 << 20;
fn limit(p: Profile) -> usize {
    match p {
        Profile::Interactive => 65536,
        Profile::EmitOnly => 16384,
        _ => 262144,
    }
}
type ProgramInputs = (String, Vec<(&'static str, V)>);
struct Failure {
    code: Code,
    detail: Option<ScriptFailureDetail>,
}
impl From<Code> for Failure {
    fn from(code: Code) -> Self {
        Self { code, detail: None }
    }
}
struct Position {
    file: String,
    line: u32,
    column: u32,
}
impl Position {
    fn locate_call(&mut self, call: &monty::FunctionCall) -> Result<(), Code> {
        let coordinate = |index| {
            call.args
                .arg(index)
                .and_then(|x| x.as_int())
                .and_then(|i| u32::try_from(i).ok())
                .filter(|x| *x > 0)
                .ok_or(Code::InvalidArgument)
        };
        let offset = call
            .args
            .args()
            .len()
            .checked_sub(2)
            .ok_or(Code::InvalidArgument)?;
        self.line = coordinate(offset)?;
        self.column = coordinate(offset + 1)?;
        Ok(())
    }

    fn locate(&mut self, source: &str, offset: usize) {
        let prefix = &source[..offset];
        self.line = prefix.bytes().filter(|b| *b == b'\n').count() as u32 + 1;
        self.column = prefix
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count() as u32
            + 1;
    }
}
struct Engine {
    profile: Profile,
    position: Position,
    bundle: Bundle,
    modules: BTreeMap<String, String>,
    step: Option<Step>,
    calls: u32,
    events: usize,
    program_left: usize,
    pending: BTreeMap<u32, u32>,
    offset: u32,
    columns: syntax::Columns,
    user_lines: u32,
    libraries: Vec<syntax::LibraryMap>,
}
impl Engine {
    fn begin(&mut self, input: PassInput) -> Result<Step, Failure> {
        let profile = self.profile;
        if input.profile() != profile {
            return Err(Code::InvalidArgument.into());
        }
        let has_chat_data = matches!(
            &input,
            PassInput::Interactive {
                chat_data: Some(_),
                ..
            }
        );
        let mut libraries = vec![];
        let (source, vars) = match input {
            PassInput::Interactive {
                source,
                libraries: selected,
                answered,
                args,
                chat_data,
            } => {
                libraries = selected;
                let mut vars = vec![
                    ("args", value::input(args)?),
                    ("_g_replay", value::input(serde_json::json!([answered]))?),
                ];
                if !libraries.is_empty() {
                    let data = libraries
                        .iter_mut()
                        .map(|library| {
                            (
                                library.data.take().unwrap_or_default(),
                                library.data_unavailable,
                            )
                        })
                        .collect::<Vec<_>>();
                    vars.push(("_g_preambles", value::input(serde_json::json!(data))?));
                }
                if let Some(saved) = chat_data {
                    vars.push(("chat_data", value::initial_chat_data(saved)?));
                }
                (source, vars)
            }
            PassInput::EmitOnly { source } => (source, vec![]),
            PassInput::Inspect { entry, bundle } => {
                self.workflow(entry, bundle, serde_json::Value::Null, String::new())?
            }
            PassInput::Workflow {
                entry,
                bundle,
                inputs,
                run_id,
            } => self.workflow(entry, bundle, inputs, run_id)?,
        };
        self.user_lines = source.lines().count() as u32;
        let (code, offset, columns) = syntax::compile(
            &source,
            profile,
            has_chat_data,
            &self.bundle,
            &mut self.position,
            &libraries,
            &mut self.libraries,
        )?;
        self.offset = offset;
        self.columns = columns;
        let (names, values) = vars.into_iter().map(|(k, v)| (k.to_owned(), v)).unzip();
        let run = MontyRun::new(code, ENTRY_FILE, names, CompileOptions::default())
            .map_err(|e| {
                self.map_traceback(&e);
                Failure::from(Code::Syntax)
            })?
            .with_os_policy(OsPolicy {
                datetime: monty_types::DateTimeSource::CallHost,
                sleep: monty_types::SleepMode::CallHost,
                random_start: monty_types::RandomStart::CallHost,
                ..Default::default()
            });
        let feed_seconds = if profile == Profile::EmitOnly { 3 } else { 10 };
        let recursion_depth = match profile {
            Profile::Interactive | Profile::EmitOnly => 256,
            Profile::Inspect | Profile::Workflow => 512,
        };
        let limits = ResourceLimits::default()
            .max_memory(memory(profile))
            .max_feed_duration(std::time::Duration::from_secs(feed_seconds))
            .max_recursion_depth(recursion_depth)
            .max_suspensions(profile.event_limit());
        Ok(run
            .start(values, ResourceTracker::new(limits), Out)
            .map_err(|e| self.error(e))?)
    }

    fn workflow(
        &mut self,
        entry: String,
        mut bundle: Bundle,
        inputs: serde_json::Value,
        run_id: String,
    ) -> Result<ProgramInputs, Code> {
        if bundle.values().map(String::len).sum::<usize>() > 1 << 20 {
            return Err(Code::DataLimit);
        }
        let source = bundle.remove(&entry).ok_or(Code::Syntax)?;
        self.position.file = entry;
        self.bundle = bundle;
        Ok((
            source,
            vec![
                ("_g_inputs", value::input(inputs)?),
                ("_g_run_id", V::string(run_id)),
            ],
        ))
    }

    fn map_traceback(&mut self, e: &monty_types::MontyException) {
        if let Some(frame) = e.traceback().iter().rev().find(|f| {
            self.modules.contains_key(&f.filename)
                || (f.filename == ENTRY_FILE
                    && ((self.offset < f.start.line
                        && f.start.line <= self.offset + self.user_lines)
                        || self.libraries.iter().any(|lib| lib.contains(f.start.line))))
        }) {
            if let Some(original) = self.modules.get(&frame.filename) {
                self.position.file = original.clone();
                self.position.line = frame.start.line;
                self.position.column = frame.start.column;
            } else if let Some(lib) = self
                .libraries
                .iter()
                .find(|lib| lib.contains(frame.start.line))
            {
                self.position.file = lib.file.clone();
                self.position.line = frame.start.line - lib.offset;
                self.position.column = lib.columns.original(self.position.line, frame.start.column);
            } else {
                if self.profile == Profile::Interactive {
                    self.position.file = "main.py".into()
                }
                self.position.line = frame.start.line - self.offset;
                self.position.column = self
                    .columns
                    .original(self.position.line, frame.start.column);
            }
        }
    }

    fn error(&mut self, e: monty_types::MontyException) -> Code {
        self.map_traceback(&e);
        match e.exc_type() {
            ExcType::MemoryError => Code::MemoryLimit,
            ExcType::TimeoutError => Code::DeadlineExceeded,
            _ => Code::Runtime,
        }
    }

    fn resume(&mut self, command: Command) -> Result<Step, Code> {
        let bad = Code::InvalidArgument;
        match (self.step.take(), command) {
            (Some(Step::FunctionCall(c)), Command::Reply { call, value }) if call == self.calls => {
                if c.args.arg(1).and_then(|v| v.as_str()) == Some("bundled_text") {
                    let HostValue::Data {
                        value: serde_json::Value::String(text),
                    } = &value
                    else {
                        return Err(bad);
                    };
                    if text.len() > PROGRAM_LIMIT || encode(text, PROGRAM_LIMIT).is_err() {
                        return Err(Code::DataLimit);
                    }
                }
                c.resume(value::answer(value)?, Out)
                    .map_err(|e| self.error(e))
            }
            (Some(Step::FunctionCall(c)), Command::Park { call })
                if call == self.calls && c.function_name == "_g_wait" =>
            {
                self.pending.insert(call, c.call_id);
                c.resume_pending(Out).map_err(|e| self.error(e))
            }
            (Some(Step::ResolveFutures(w)), Command::Resolve { call, value }) => {
                let id = self.pending.remove(&call).ok_or(bad)?;
                w.resume(vec![(id, value::answer(value)?.into())], Out)
                    .map_err(|e| self.error(e))
            }
            _ => Err(bad),
        }
    }

    fn import_module(&mut self, module: &str) -> Result<ModuleFile, Code> {
        let base = module.replace('.', "/");
        let file = format!("{base}.py");
        let index = self.modules.len();
        let (original, path, source) = if let Some(source) = self.bundle.get(&file) {
            (file, format!("module{index}.py"), source.clone())
        } else {
            let prefix = format!("{base}/");
            if !self
                .bundle
                .keys()
                .any(|name| name.starts_with(&prefix) && name.ends_with(".py"))
            {
                return Err(Code::InvalidArgument);
            }
            let init = format!("{prefix}__init__.py");
            let source = self.bundle.get(&init).cloned().unwrap_or_default();
            (init, format!("module{index}/__init__.py"), source)
        };
        self.modules.insert(path.clone(), original);
        Ok(ModuleFile { path, source })
    }

    fn propose(&mut self, call: &monty::FunctionCall) -> Result<Event, Failure> {
        self.position.locate_call(call)?;
        if self.profile == Profile::Interactive {
            if self.position.line > syntax::HOST_LIBRARY_BASE {
                let line = self.position.line - syntax::HOST_LIBRARY_BASE;
                let lib = self
                    .libraries
                    .iter()
                    .find(|lib| lib.contains(line))
                    .ok_or(Code::InvalidArgument)?;
                self.position.file = lib.file.clone();
                self.position.line = line - lib.offset;
            } else {
                self.position.file = "main.py".into();
            }
        }
        if call.function_name == "_g_error" {
            return Err(self.check_failure(call));
        }
        self.calls += 1;
        match self.profile {
            Profile::Interactive if self.calls > 16 => {
                return Err(Failure {
                    code: Code::InvalidArgument,
                    detail: Some(ScriptFailureDetail::CallLimit),
                });
            }
            Profile::EmitOnly if self.calls > 64 => return Err(Code::DataLimit.into()),
            _ => {}
        }
        let request = value::request(
            call,
            self.profile,
            self.calls,
            &self.position,
            &mut self.program_left,
        )?;
        Ok(Event::Call {
            request: Box::new(request),
        })
    }

    fn check_failure(&mut self, call: &monty::FunctionCall) -> Failure {
        let text = |index| call.args.arg(index).and_then(|arg| arg.as_str());
        let key = call.args.arg(2).and_then(|arg| arg.as_bool()) == Some(true);
        let name = text(1);
        let detail = match name {
            Some("int-range") => Some(ScriptFailureDetail::IntegerRange),
            Some(name) => Some(ScriptFailureDetail::ValueType {
                name: name.to_owned(),
                key,
            }),
            None => None,
        }
        .filter(ScriptFailureDetail::is_valid);
        match text(0) {
            Some("unavailable-data") => Failure {
                code: Code::InvalidArgument,
                detail: Some(ScriptFailureDetail::UnavailablePreambleData),
            },
            Some("missing-key") => Failure {
                code: Code::InvalidArgument,
                detail: name
                    .map(|key| ScriptFailureDetail::MissingPreambleKey { key: key.into() })
                    .filter(ScriptFailureDetail::is_valid),
            },
            Some("limit") => Code::DataLimit.into(),
            Some("result") => Failure {
                code: Code::InvalidResult,
                detail,
            },
            Some("chat_data") => {
                self.position.line = 0;
                self.position.column = 0;
                Failure {
                    code: Code::InvalidChatData,
                    detail,
                }
            }
            Some("str") => Failure {
                code: Code::InvalidArgument,
                detail: name
                    .map(|name| ScriptFailureDetail::StringConversion { name: name.into() })
                    .filter(ScriptFailureDetail::is_valid),
            },
            Some("number") => Failure {
                code: Code::InvalidArgument,
                detail: name
                    .map(|name| ScriptFailureDetail::NumberOperand { name: name.into() })
                    .filter(ScriptFailureDetail::is_valid),
            },
            Some("arguments") => Failure {
                code: Code::InvalidArgument,
                detail: name
                    .map(|function| ScriptFailureDetail::Arguments {
                        function: function.into(),
                    })
                    .filter(ScriptFailureDetail::is_valid),
            },
            _ => {
                let detail = match (text(3), detail) {
                    (Some(function), Some(ScriptFailureDetail::ValueType { name, key })) => {
                        Some(ScriptFailureDetail::CallValueType {
                            function: function.into(),
                            name,
                            key,
                        })
                        .filter(ScriptFailureDetail::is_valid)
                    }
                    (_, detail) => detail,
                };
                Failure {
                    code: Code::InvalidArgument,
                    detail,
                }
            }
        }
    }

    fn advance(&mut self, command: Command) -> Result<Event, Failure> {
        let mut step = match command {
            Command::Begin { input } if self.step.is_none() => self.begin(*input)?,
            other => self.resume(other)?,
        };
        loop {
            if !matches!(step, Step::Complete(_)) {
                self.events += 1;
                if self.events > self.profile.event_limit() {
                    return Err(Code::DataLimit.into());
                }
            }
            let event = match step {
                Step::NameLookup(lookup) => {
                    if lookup.object_id().is_some() {
                        return Err(Code::InvalidArgument.into());
                    }
                    let function = match lookup.name.as_str() {
                        "_g_export" | "_g_error" => V::function(lookup.name.clone(), None),
                        "_g_wait" => V::async_function(lookup.name.clone(), None),
                        _ => return Err(Code::Runtime.into()),
                    };
                    step = lookup
                        .resume(NameLookupResult::Value(function), Out)
                        .map_err(|e| self.error(e))?;
                    continue;
                }
                Step::OsCall(call) => {
                    let OsFunctionCall::Import(import) = &call.function_call else {
                        return Err(Code::InvalidArgument.into());
                    };
                    let module = self.import_module(&import.module)?;
                    step = call
                        .resume(ExtFunctionResult::ModuleFile(module), Out)
                        .map_err(|e| self.error(e))?;
                    continue;
                }
                Step::FunctionCall(ref call) => self.propose(call)?,
                Step::ResolveFutures(ref waiting) => {
                    let ids = waiting.pending_call_ids();
                    if ids.is_empty()
                        || ids.len() != self.pending.len()
                        || !self.pending.values().all(|id| ids.contains(id))
                    {
                        return Err(Code::InvalidArgument.into());
                    }
                    Event::Waiting {
                        pending: self.pending.keys().copied().collect(),
                    }
                }
                Step::Complete(value) => {
                    if !self.pending.is_empty() {
                        return Err(Code::InvalidArgument.into());
                    }
                    return Ok(Event::Finished {
                        output: Box::new(value::output(value, self.profile).inspect_err(
                            |failure| {
                                if matches!(failure.code, Code::InvalidChatData | Code::DataLimit)
                                    || matches!(
                                        &failure.detail,
                                        Some(ScriptFailureDetail::NonFiniteNumber)
                                    )
                                {
                                    self.position.line = 0;
                                    self.position.column = 0;
                                }
                            },
                        )?),
                    });
                }
            };
            self.step = Some(step);
            return Ok(event);
        }
    }
}

fn memory(p: Profile) -> usize {
    if matches!(p, Profile::EmitOnly) {
        16 << 20
    } else {
        64 << 20
    }
}
fn serve() -> Option<()> {
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    let mut h = [0; HEADER_LEN];
    input.read_exact(&mut h).ok()?;
    let pass_id = std::str::from_utf8(&h[37..]).ok()?;
    if !pass_id
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    let profile = [
        Profile::Interactive,
        Profile::EmitOnly,
        Profile::Inspect,
        Profile::Workflow,
    ]
    .into_iter()
    .find(|p| header(*p, pass_id) == h)?;
    allocator::arm(memory(profile))?;
    output.write_all(&h).ok()?;
    output.flush().ok()?;
    let mut engine = Engine {
        profile,
        position: Position {
            file: "main.py".into(),
            line: 1,
            column: 1,
        },
        offset: 0,
        columns: syntax::Columns::default(),
        user_lines: 0,
        libraries: vec![],
        step: None,
        bundle: Bundle::new(),
        modules: BTreeMap::new(),
        pending: BTreeMap::new(),
        calls: 0,
        events: 0,
        program_left: PROGRAM_LIMIT,
    };
    let mut left = TRAFFIC_LIMIT;
    for sequence in 1..=u32::MAX {
        let mut prefix = [0; 4];
        input.read_exact(&mut prefix).ok()?;
        let n = u32::from_be_bytes(prefix) as usize;
        let max = if sequence == 1 {
            BEGIN_LIMIT
        } else {
            FRAME_LIMIT
        };
        if n > max {
            return None;
        }
        left = left.checked_sub(n + 4)?;
        let mut bytes = vec![0; n];
        input.read_exact(&mut bytes).ok()?;
        let packet: Packet<Command> = decode(&bytes, max).ok()?;
        drop(bytes);
        if packet.pass_id != pass_id || packet.revision != REVISION || packet.sequence != sequence {
            return None;
        }
        let end = matches!(packet.body, Command::End {});
        let body = if end {
            engine.step = None;
            Event::Closed {}
        } else {
            if (sequence == 1) != matches!(packet.body, Command::Begin { .. })
                || sequence > 1 && engine.step.is_none()
            {
                return None;
            }
            match engine.advance(packet.body) {
                Ok(event) => event,
                Err(failure) => Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code: failure.code,
                        file: engine.position.file.clone(),
                        line: engine.position.line,
                        column: engine.position.column,
                        message: format!("Python evaluation failed ({:?})", failure.code),
                        detail: failure.detail,
                    },
                },
            }
        };
        let b = encode(
            &Packet {
                revision: REVISION,
                sequence,
                pass_id: packet.pass_id,
                body,
            },
            FRAME_LIMIT,
        )
        .ok()?;
        left = left.checked_sub(b.len() + 4)?;
        output
            .write_all(&u32::try_from(b.len()).ok()?.to_be_bytes())
            .ok()?;
        output.write_all(&b).ok()?;
        output.flush().ok()?;
        if end {
            return Some(());
        }
    }
    None
}
