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
mod syntax;
mod value;
#[global_allocator]
static ALLOC: monty_alloc::LimitedAllocator = monty_alloc::LimitedAllocator;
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
}
impl Engine {
    fn begin(&mut self, input: PassInput) -> Result<Step, Code> {
        let p = self.profile;
        let (source, vars) = match (p, input) {
            (
                Profile::Interactive,
                PassInput::Interactive {
                    source,
                    args,
                    persist,
                },
            ) => {
                let mut vars = vec![("args", value::input(args)?)];
                if let Some(x) = persist {
                    vars.push(("persist", value::initial_persist(x)?))
                }
                (source, vars)
            }
            (Profile::EmitOnly, PassInput::EmitOnly { source }) => (source, vec![]),
            (Profile::Inspect, PassInput::Inspect { entry, bundle }) => {
                self.workflow(entry, bundle, serde_json::Value::Null, String::new())?
            }
            (
                Profile::Workflow,
                PassInput::Workflow {
                    entry,
                    bundle,
                    inputs,
                    run_id,
                },
            ) => self.workflow(entry, bundle, inputs, run_id)?,
            _ => return Err(Code::InvalidArgument),
        };
        self.user_lines = source.lines().count() as u32;
        let (code, offset, columns) = syntax::compile(
            &source,
            p,
            vars.len() == 2 && p == Profile::Interactive,
            &self.bundle,
            &mut self.position,
        )?;
        self.offset = offset;
        self.columns = columns;
        let (names, values) = vars.into_iter().map(|(k, v)| (k.to_owned(), v)).unzip();
        let run = MontyRun::new(code, ENTRY_FILE, names, CompileOptions::default())
            .map_err(|e| {
                self.map_traceback(&e);
                Code::Syntax
            })?
            .with_os_policy(OsPolicy {
                datetime: monty_types::DateTimeSource::CallHost,
                sleep: monty_types::SleepMode::CallHost,
                random_start: monty_types::RandomStart::CallHost,
                ..Default::default()
            });
        let limits = ResourceLimits::default()
            .max_memory(memory(p))
            .max_feed_duration(std::time::Duration::from_secs(if p == Profile::EmitOnly {
                3
            } else {
                10
            }))
            .max_recursion_depth(if memory(p) > 16 << 20 { 512 } else { 256 })
            .max_suspensions(p.event_limit());
        run.start(values, ResourceTracker::new(limits), Out)
            .map_err(|e| self.error(e))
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
                    && self.offset < f.start.line
                    && f.start.line <= self.offset + self.user_lines)
        }) {
            if let Some(original) = self.modules.get(&frame.filename) {
                self.position.file = original.clone();
                self.position.line = frame.start.line;
                self.position.column = frame.start.column;
            } else {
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
    fn advance(&mut self, cmd: Command) -> Result<Event, Code> {
        let bad = Code::InvalidArgument;
        let mut s = match (self.step.take(), cmd) {
            (None, Command::Begin { input }) => self.begin(*input)?,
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
                    .map_err(|e| self.error(e))?
            }
            (Some(Step::FunctionCall(c)), Command::Park { call })
                if call == self.calls && c.function_name == "_g_wait" =>
            {
                self.pending.insert(call, c.call_id);
                c.resume_pending(Out).map_err(|e| self.error(e))?
            }
            (Some(Step::ResolveFutures(w)), Command::Resolve { call, value }) => {
                let id = self.pending.remove(&call).ok_or(bad)?;
                w.resume(vec![(id, value::answer(value)?.into())], Out)
                    .map_err(|e| self.error(e))?
            }
            _ => return Err(bad),
        };
        loop {
            if !matches!(s, Step::Complete(_)) {
                self.events += 1;
                if self.events > self.profile.event_limit() {
                    return Err(Code::DataLimit);
                }
            }
            let event = match &s {
                Step::NameLookup(_) => {
                    let n = s.into_name_lookup().ok_or(bad)?;
                    if n.object_id().is_some() {
                        return Err(bad);
                    }
                    let v = match n.name.as_str() {
                        "_g_export" | "_g_error" => V::function(n.name.clone(), None),
                        "_g_wait" => V::async_function(n.name.clone(), None),
                        _ => return Err(Code::Runtime),
                    };
                    s = n
                        .resume(NameLookupResult::Value(v), Out)
                        .map_err(|e| self.error(e))?;
                    continue;
                }
                Step::OsCall(_) => {
                    let c = s.into_os_call().ok_or(bad)?;
                    let OsFunctionCall::Import(i) = &c.function_call else {
                        return Err(bad);
                    };
                    let base = i.module.replace('.', "/");
                    let path = format!("{base}.py");
                    let (path, source) = if let Some(source) = self.bundle.get(&path) {
                        let alias = format!("module{}.py", self.modules.len());
                        self.modules.insert(alias.clone(), path);
                        (alias, source.clone())
                    } else {
                        let prefix = format!("{base}/");
                        if !self
                            .bundle
                            .keys()
                            .any(|name| name.starts_with(&prefix) && name.ends_with(".py"))
                        {
                            return Err(bad);
                        }
                        let init = format!("{prefix}__init__.py");
                        let alias = format!("module{}/__init__.py", self.modules.len());
                        self.modules.insert(alias.clone(), init.clone());
                        (alias, self.bundle.get(&init).cloned().unwrap_or_default())
                    };
                    s = c
                        .resume(
                            ExtFunctionResult::ModuleFile(ModuleFile { path, source }),
                            Out,
                        )
                        .map_err(|e| self.error(e))?;
                    continue;
                }
                Step::FunctionCall(c) => {
                    self.position.locate_call(c)?;
                    if c.function_name == "_g_error" {
                        return Err(match c.args.arg(0).and_then(|x| x.as_str()) {
                            Some("limit") => Code::DataLimit,
                            Some("persist") => Code::InvalidPersist,
                            _ => bad,
                        });
                    }
                    self.calls += 1;
                    if self.profile == Profile::Interactive && self.calls > 16 {
                        return Err(Code::InvalidArgument);
                    }
                    if self.profile == Profile::EmitOnly && self.calls > 64 {
                        return Err(Code::DataLimit);
                    }
                    let req = value::request(
                        c,
                        self.profile,
                        self.calls,
                        &self.position,
                        &mut self.program_left,
                    )?;
                    Event::Call {
                        request: Box::new(req),
                    }
                }
                Step::ResolveFutures(w) => {
                    let ids = w.pending_call_ids();
                    if ids.is_empty()
                        || ids.len() != self.pending.len()
                        || !self.pending.values().all(|id| ids.contains(id))
                    {
                        return Err(bad);
                    }
                    Event::Waiting {
                        pending: self.pending.keys().copied().collect(),
                    }
                }
                Step::Complete(_) => {
                    if !self.pending.is_empty() {
                        return Err(bad);
                    }
                    return Ok(Event::Finished {
                        output: Box::new(value::output(
                            s.into_complete().ok_or(bad)?,
                            self.profile,
                        )?),
                    });
                }
            };
            self.step = Some(s);
            return Ok(event);
        }
    }
}
fn memory(p: Profile) -> usize {
    if matches!(p, Profile::Interactive | Profile::EmitOnly) {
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
    monty_alloc::set_hard_limit(monty_types::memory_limit_with_headroom(
        Some(memory(profile)),
        false,
    ))
    .ok()?;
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
            engine
                .advance(packet.body)
                .unwrap_or_else(|code| Event::Failed {
                    diagnostic: EvalDiagnostic {
                        code,
                        file: engine.position.file.clone(),
                        line: engine.position.line,
                        column: engine.position.column,
                        message: format!("Python evaluation failed ({code:?})"),
                    },
                })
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
fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--licenses")
    {
        print!("{}", include_str!("../../../THIRD_PARTY_NOTICES.txt"));
        return;
    }
    if garcon_eval_client::confine().is_err() || serve().is_none() {
        std::process::exit(1)
    }
}
