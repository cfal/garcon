use super::*;
use std::sync::{Arc, atomic::AtomicBool};
pub(super) type Factory =
    fn(Profile, Instant, Arc<AtomicBool>) -> Result<Box<dyn EvaluatorPass>, PassFailure>;

pub(super) fn failure(e: PassFailure) -> WorkflowDiagnostic {
    let code = match e {
        PassFailure::Cancelled => DiagnosticCode::Cancelled,
        PassFailure::DeadlineExceeded => DiagnosticCode::DeadlineExceeded,
        PassFailure::MemoryLimit => DiagnosticCode::MemoryLimit,
        _ => DiagnosticCode::EvaluatorUnavailable,
    };
    error(code, format!("Workflow evaluator failed ({e:?})"), None)
}
enum Stage {
    Declarations,
    Execution,
}
fn diagnostic(
    bundle: &Bundle,
    sources: &mut SourceIndex,
    stage: Stage,
    d: garcon_eval_protocol::EvalDiagnostic,
) -> WorkflowDiagnostic {
    use garcon_eval_protocol::DiagnosticCode as Code;
    error(
        match d.code {
            Code::DataLimit if matches!(stage, Stage::Declarations) => {
                DiagnosticCode::InvalidDeclaration
            }
            Code::Syntax => DiagnosticCode::Syntax,
            Code::DeadlineExceeded => DiagnosticCode::DeadlineExceeded,
            Code::MemoryLimit => DiagnosticCode::MemoryLimit,
            _ => DiagnosticCode::Runtime,
        },
        d.message,
        sources.source(bundle, &d.file, d.line, d.column),
    )
}
fn invalid() -> WorkflowDiagnostic {
    failure(PassFailure::Protocol)
}
fn declaration(
    bundle: &Bundle,
    sources: &mut SourceIndex,
    decl: &mut Declarations,
    request: &ProposedCall,
    name: &str,
    limit: usize,
) -> Result<Command, WorkflowDiagnostic> {
    if request.receiver.is_some() {
        return Err(invalid());
    }
    let location = sources.source(bundle, &request.file, request.line, request.column);
    let value = decl
        .register(bundle, request, name, location.clone(), limit)
        .map_err(|e| error(DiagnosticCode::InvalidDeclaration, e, location))?;
    Ok(Command::Reply {
        call: request.call,
        value,
    })
}

pub(super) struct Loaded {
    pub(super) program: WorkflowProgram,
    pub(super) bindings: Bindings,
    pub(super) sources: SourceIndex,
    pub(super) session: Option<Box<dyn EvaluatorPass>>,
    pub(super) last_call: u32,
}
fn advance(
    session: &mut Option<Box<dyn EvaluatorPass>>,
    command: Command,
) -> Result<Event, PassFailure> {
    let mut active = session.take().ok_or(PassFailure::Protocol)?;
    let event = active.advance(command)?;
    *session = Some(active);
    Ok(event)
}

pub(super) fn load(
    bundle: &Bundle,
    limits: &Limits,
    interrupt: &Interrupt,
    input: PassInput,
    open: Factory,
) -> Result<Loaded, Halt> {
    let profile = input.profile();
    let deadline = Instant::now() + limits.wall_clock;
    let halt = |diagnostic: WorkflowDiagnostic| {
        let diagnostic = if interrupt.is_cancelled() {
            failure(PassFailure::Cancelled)
        } else {
            diagnostic
        };
        let status = match diagnostic.code.as_str() {
            "cancelled" => EvaluationStatus::Cancelled,
            "deadline-exceeded" | "evaluator-unavailable" => EvaluationStatus::Error,
            _ => EvaluationStatus::Invalid,
        };
        Halt {
            status,
            diagnostics: vec![diagnostic],
            program: None,
        }
    };
    let mut session = Some(
        open(profile, deadline, interrupt.flag())
            .map_err(failure)
            .map_err(halt)?,
    );
    let mut sources = SourceIndex::default();
    let result = (|| {
        let mut decl = Declarations::default();
        let mut cmd = Command::Begin {
            input: Box::new(input),
        };
        let mut last_call = 0;
        loop {
            match advance(&mut session, cmd).map_err(failure)? {
                Event::Call { request }
                    if request.call == last_call + 1
                        && request.call as usize <= profile.event_limit() =>
                {
                    last_call = request.call;
                    match &request.method {
                        Wire::Declaration { name } => {
                            cmd = declaration(
                                bundle,
                                &mut sources,
                                &mut decl,
                                &request,
                                name,
                                limits.max_program_bytes,
                            )?
                        }
                        Wire::Group { name }
                            if profile == Profile::Workflow
                                && name == "root"
                                && request.receiver.is_none()
                                && request.args.is_empty() =>
                        {
                            break;
                        }
                        _ => return Err(invalid()),
                    }
                }
                Event::Finished { output }
                    if profile == Profile::Inspect && matches!(*output, PassOutput::Inspect {}) =>
                {
                    break;
                }
                Event::Failed { diagnostic: d } => {
                    return Err(diagnostic(bundle, &mut sources, Stage::Declarations, d));
                }
                _ => return Err(invalid()),
            }
        }
        let (program, bindings) = decl
            .finish()
            .map_err(|e| error(DiagnosticCode::MissingWorkflow, e, None))?;
        if profile == Profile::Inspect
            && let Some(inputs) = &bundle.inputs
        {
            check_workflow_record(&program.inputs, inputs, "the workflow inputs")
                .map_err(|message| error(DiagnosticCode::InvalidInputs, message, None))?;
        }
        Ok((program, bindings, last_call))
    })();
    if (profile == Profile::Inspect || result.is_err() || interrupt.is_cancelled())
        && let Some(active) = session.take()
    {
        active.close().map_err(failure).map_err(halt)?;
    }
    if interrupt.is_cancelled() {
        return Err(halt(failure(PassFailure::Cancelled)));
    }
    let (program, bindings, last_call) = result.map_err(halt)?;
    Ok(Loaded {
        program,
        bindings,
        sources,
        session,
        last_call,
    })
}
impl Engine {
    fn fail(&mut self, d: WorkflowDiagnostic) {
        self.ops.clear();
        self.deliveries.clear();
        self.halt(
            if d.code == "cancelled" {
                EvaluationStatus::Cancelled
            } else {
                EvaluationStatus::Error
            },
            d,
        )
    }
    fn pending(&self) -> Vec<u32> {
        let mut calls: Vec<_> = self
            .branches
            .iter()
            .filter_map(|b| {
                if let Phase::Waiting(c) = b.phase {
                    Some(c)
                } else {
                    None
                }
            })
            .chain(self.groups.iter().filter_map(|g| g.each.as_ref()?.wait))
            .collect();
        calls.sort_unstable();
        calls
    }
    pub(crate) fn drive(&mut self) {
        while !self.is_halted() {
            let Some(cmd) = self.command.take() else {
                return;
            };
            match advance(&mut self.session, cmd) {
                Err(e) => self.fail(failure(e)),
                Ok(Event::Failed { diagnostic: d }) => {
                    let diagnostic =
                        diagnostic(&self.bundle, &mut self.sources, Stage::Execution, d);
                    self.fail(diagnostic)
                }
                Ok(Event::Call { request }) => match self.route(*request) {
                    Ok(cmd) => self.command = Some(cmd),
                    Err(d) => {
                        if !self.is_halted() {
                            self.fail(d)
                        }
                    }
                },
                Ok(Event::Waiting { mut pending }) => {
                    pending.sort_unstable();
                    if pending.is_empty()
                        || pending != self.pending()
                        || self.branches.iter().any(|b| b.phase == Phase::Ready)
                    {
                        self.fail(invalid())
                    }
                }
                Ok(Event::Finished { output }) => {
                    let PassOutput::Workflow { value } = *output else {
                        self.fail(invalid());
                        return;
                    };
                    if self
                        .branches
                        .first()
                        .is_none_or(|b| b.phase != Phase::Ready)
                        || self.branches.iter().skip(1).any(|b| b.phase != Phase::Done)
                        || !self.pending().is_empty()
                    {
                        self.fail(invalid());
                        return;
                    }
                    if !script_fits_encoded(&value, self.limits.max_value_bytes) {
                        self.fail(error(
                            DiagnosticCode::InvalidResult,
                            "Workflow result too large",
                            None,
                        ));
                        return;
                    }
                    if !value.is_null() && self.charge_trace(&value, 0) {
                        self.result = Some(value)
                    }
                    self.finished = true;
                }
                _ => self.fail(invalid()),
            }
        }
    }
    fn route(&mut self, r: ProposedCall) -> Result<Command, WorkflowDiagnostic> {
        let call = r.call;
        if call != self.last_call + 1 || call as usize > Profile::Workflow.event_limit() {
            return Err(invalid());
        }
        self.last_call = call;
        let reply = |value| Ok(Command::Reply { call, value });
        let receiver = r.receiver.ok_or_else(invalid)?;
        if matches!(r.method, Wire::Delivery {}) {
            let stream = self
                .groups
                .iter_mut()
                .filter(|g| !g.joined)
                .filter_map(|g| g.each.as_mut())
                .find(|s| s.key == receiver)
                .ok_or_else(invalid)?;
            if self.ops[stream.producer].closed
                || !r.args.is_empty()
                || stream.wait.replace(call).is_some()
            {
                return Err(invalid());
            }
            return Ok(Command::Park { call });
        }
        let branch = self
            .branches
            .iter()
            .position(|b| b.key == receiver && b.phase == Phase::Ready)
            .ok_or_else(invalid)?;
        let (name, group) = match r.method {
            Wire::BranchDone {} if branch != 0 && r.args.is_empty() => {
                self.finish_branch(branch);
                return reply(HostValue::Ack {});
            }
            Wire::Group { name } => (name, true),
            Wire::Operation { name } => (name, false),
            _ => return Err(invalid()),
        };
        if group != matches!(name.as_str(), "each" | "parallel") {
            return Err(invalid());
        }
        let location = self.sources.source(&self.bundle, &r.file, r.line, r.column);
        let request = self
            .host
            .capture(
                &self.bindings,
                &self.program,
                &name,
                &r.args,
                location.clone(),
                self.limits.max_value_bytes,
            )
            .map_err(|e| error(DiagnosticCode::Runtime, e, location))?;
        let index = self.groups.len();
        self.handle(branch, request);
        if self.is_halted() {
            return Err(invalid());
        }
        if !group {
            self.branches[branch].phase = Phase::Waiting(call);
            return Ok(Command::Park { call });
        }
        self.branches[branch].phase = Phase::Joining;
        let g = &self.groups[index];
        if let Some(each) = &g.each {
            return reply(HostValue::Ref {
                key: each.key.clone(),
            });
        }
        reply(HostValue::Refs {
            keys: g
                .members
                .iter()
                .map(|&member| self.branches[member].key.clone())
                .collect(),
        })
    }
}
