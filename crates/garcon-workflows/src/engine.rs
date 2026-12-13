use std::collections::BTreeMap;
use std::rc::Rc;

use garcon_contract::garcon_workflow_signal::{WORKFLOW_SIGNAL_KEY_MAX_BYTES, is_item_key};
use garcon_contract::script::script_fits_encoded;
use garcon_contract::workflow_workspace::{
    MAX_WORKFLOW_WORKSPACE_RESULT_BYTES, SimulatedChatId, WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID,
    WorkflowChatAddress, WorkflowScheduleOutcome, WorkflowTicketReadResult, WorkflowWorkspaceCall,
    WorkflowWorkspaceResult,
};
use garcon_contract::workflows::{
    WORKFLOW_TIMER_ACTION_ID, WorkflowActionKind, WorkflowCause, WorkflowData, WorkflowDiagnostic,
    WorkflowObservation, WorkflowObservationKind, WorkflowOperationKind, WorkflowOperationStatus,
    WorkflowProgram, WorkflowSourceRef, WorkflowTraceAttempt, WorkflowTraceOperation,
    check_workflow_record, workflow_decision_choice, workflow_json_digest,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::bundle::Bundle;
use crate::data::record_value;
use crate::declarations::{self, Bindings, Declarations};
use crate::diagnostics::{DiagnosticCode, error, warning};
use crate::identity::{
    Checkpoint, CheckpointOrigin, Domain, IntentDigest, OperationKey, each_segment, escape,
    parallel_segment,
};
use crate::journal::{
    Delivery, EvaluatedOperation, Evaluation, EvaluationStatus, JournalEntry, OperationRequest,
    Subscription,
};
use crate::limits::{Interrupt, Limits};
use crate::output::SuccessfulOutput;

use crate::sandbox::{Host, Method, Request};
use garcon_eval_protocol::{
    Command, EvaluatorPass, Event, HostValue, Method as Wire, PassFailure, PassInput, PassOutput,
    Profile, ProposedCall,
};
use std::time::Instant;
mod pass;
mod source;
use source::SourceIndex;
#[derive(PartialEq, Eq, Copy, Clone)]
enum Phase {
    Ready,
    Waiting(u32),
    Joining(usize),
    Done,
}
pub(crate) fn check_signal_item(
    program: &WorkflowProgram,
    action_id: &str,
    signal_id: &str,
    item_key: &str,
    data: &WorkflowData,
    max_bytes: usize,
) -> Result<(), String> {
    let schema = program
        .actions
        .iter()
        .find(|action| action.id == action_id)
        .ok_or_else(|| format!("{action_id:?} is not a declared action."))?
        .signals
        .get(signal_id)
        .ok_or_else(|| format!("{action_id} declares no signal {signal_id:?}."))?;
    if !is_item_key(item_key) {
        return Err(format!(
            "Signal item keys must have 1 to {WORKFLOW_SIGNAL_KEY_MAX_BYTES} bytes, without surrounding whitespace or control characters."
        ));
    }
    check_workflow_record(
        schema,
        data,
        &format!("Signal {signal_id} item {item_key:?}"),
    )?;
    let encoded = serde_json::to_string(data).map_or(usize::MAX, |encoded| encoded.len());
    if encoded > max_bytes {
        return Err(format!(
            "Signal {signal_id} item {item_key:?} has {encoded} bytes; at most {max_bytes} are allowed."
        ));
    }
    Ok(())
}
const TRACE_OPERATION_OVERHEAD: usize = 256;
const TRACE_ATTEMPT_BYTES: usize = 64;
const MAX_DIAGNOSTICS: usize = 64;
const COMMAND_UNSUCCESSFUL: &str = "The command ended unsuccessfully.";
const COMMAND_INCOMPLETE: &str =
    "The command has no confirmed successful exit with complete output.";

pub(crate) struct Halt {
    pub(crate) status: EvaluationStatus,
    pub(crate) diagnostics: Vec<WorkflowDiagnostic>,
    pub(crate) program: Option<WorkflowProgram>,
}

impl Halt {
    pub(crate) fn into_evaluation(self, bundle_digest: &str) -> Evaluation {
        Evaluation {
            bundle_digest: bundle_digest.to_owned(),
            program: self.program,
            status: self.status,
            operations: Vec::new(),
            deliveries: Vec::new(),
            applied: 0,
            diagnostics: self.diagnostics,
            result: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rejection {
    pub(crate) code: DiagnosticCode,
    pub(crate) message: String,
    pub(crate) not_reached: bool,
}

impl Rejection {
    fn new(code: DiagnosticCode, message: impl Into<String>) -> Rejection {
        Rejection {
            code,
            message: message.into(),
            not_reached: false,
        }
    }
}

struct Branch {
    path: Vec<String>,
    key: String,
    phase: Phase,
    sequence: u32,
    cause: Rc<WorkflowCause>,
    tail: Vec<String>,

    membership: Option<(usize, usize)>,
    delivery: Option<usize>,
    pending_delivery: Option<usize>,
}

struct Member {
    branch: usize,
}

struct EachGroup {
    producer: usize,
    signal: String,
    subscribers: Vec<String>,
    key: String,
    wait: Option<u32>,
}

struct Group {
    id: String,
    parent: usize,
    sequence: u32,
    members: Vec<Member>,
    each: Option<EachGroup>,
    joined: bool,
}

struct Op {
    key: OperationKey,
    id: String,
    branch: usize,
    request: OperationRequest,
    intent: IntentDigest,
    group: Option<usize>,
    status: WorkflowOperationStatus,
    attempts: Vec<WorkflowTraceAttempt>,
    causes: Vec<WorkflowCause>,
    source: Option<WorkflowSourceRef>,
    result: Option<Value>,
    checkpoint: Option<Checkpoint>,
    items: BTreeMap<String, WorkflowData>,
    closed: bool,
    delivery: Option<usize>,
}

pub(crate) struct Engine {
    host: Host,
    bundle: Bundle,
    sources: SourceIndex,

    session: Option<Box<dyn EvaluatorPass>>,
    command: Option<Command>,
    bindings: Bindings,
    last_call: u32,
    program: WorkflowProgram,
    domain: Domain,
    limits: Limits,
    branches: Vec<Branch>,
    groups: Vec<Group>,
    ops: Vec<Op>,
    op_index: BTreeMap<OperationKey, usize>,
    occurrences: BTreeMap<(Vec<String>, String), u32>,

    admitted: u32,
    halted: Option<EvaluationStatus>,
    diagnostics: Vec<WorkflowDiagnostic>,
    result: Option<Value>,
    finished: bool,
    expected: BTreeMap<OperationKey, IntentDigest>,
    deliveries: Vec<Delivery>,
    trace_bytes: usize,
}

fn observation_kind(observation: &WorkflowObservation) -> WorkflowObservationKind {
    match observation {
        WorkflowObservation::Agent { .. } => WorkflowObservationKind::Agent,
        WorkflowObservation::AgentStarted {} => WorkflowObservationKind::AgentStarted,
        WorkflowObservation::Shell { .. } => WorkflowObservationKind::Shell,
        WorkflowObservation::Decision { .. } => WorkflowObservationKind::Decision,
        WorkflowObservation::Signal { .. } => WorkflowObservationKind::Signal,
        WorkflowObservation::Close { .. } => WorkflowObservationKind::Close,
        WorkflowObservation::TimerFired { .. } => WorkflowObservationKind::TimerFired,
        WorkflowObservation::Workspace { .. } => WorkflowObservationKind::Workspace,
        WorkflowObservation::Failure { .. } => WorkflowObservationKind::Failure,
        WorkflowObservation::Unknown { .. } => WorkflowObservationKind::Unknown,
        WorkflowObservation::Stopped { .. } => WorkflowObservationKind::Stopped,
    }
}

fn simulated_chat(operation_id: &str, attempt: u32) -> Result<SimulatedChatId, Rejection> {
    let address = format!("sim:{operation_id}:{attempt}");
    let address = if address.len() <= SimulatedChatId::MAX_BYTES {
        address
    } else {
        format!(
            "sim:sim/hash:{:x}:{attempt}",
            Sha256::digest(operation_id.as_bytes())
        )
    };
    SimulatedChatId::parse(&address).ok_or_else(|| {
        Rejection::new(
            DiagnosticCode::ObservationRejected,
            "Invalid simulated chat identity.",
        )
    })
}

fn workspace_list_value(
    items: &[garcon_contract::workflow_workspace::WorkflowChatSummary],
    page: &garcon_contract::workflow_workspace::WorkflowPage,
) -> Value {
    let items: Vec<_> = items
        .iter()
        .map(|item| {
            let mut value = json!({
                "chat_id": item.chat_id,
                "executor_id": item.executor_id,
                "title": item.title,
                "agent_id": item.agent_id,
            });
            if let Some(phase) = item.processing_phase {
                value["processing_phase"] = json!(phase);
            }
            value
        })
        .collect();
    let mut pagination = json!({
        "offset": page.offset,
        "limit": page.limit,
        "total": page.total,
        "has_more": page.has_more,
    });
    if let Some(next) = page.next_offset {
        pagination["next_offset"] = json!(next);
    }
    json!({ "items": items, "page": pagination })
}

pub(crate) fn observation_kind_name(kind: WorkflowObservationKind) -> &'static str {
    match kind {
        WorkflowObservationKind::Agent => "agent",
        WorkflowObservationKind::AgentStarted => "agent-started",
        WorkflowObservationKind::Shell => "shell",
        WorkflowObservationKind::Decision => "decision",
        WorkflowObservationKind::Signal => "signal",
        WorkflowObservationKind::Close => "close",
        WorkflowObservationKind::TimerFired => "timer-fired",
        WorkflowObservationKind::Workspace => "workspace",
        WorkflowObservationKind::Failure => "failure",
        WorkflowObservationKind::Unknown => "unknown",
        WorkflowObservationKind::Stopped => "stopped",
    }
}

fn checkpoint_value(checkpoint: &Checkpoint) -> Value {
    let origin = match &checkpoint.origin {
        CheckpointOrigin::Simulated => json!("simulated"),
        CheckpointOrigin::Live { run_id, reference } => {
            json!({ "run": run_id, "reference": reference })
        }
    };
    json!({
        "operation": checkpoint.operation.local_id(),
        "action": checkpoint.action_id,
        "attempt": checkpoint.attempt,
        "origin": origin,
    })
}

fn intent_digest(
    semantics: &str,
    domain: &Domain,
    declaration: &str,
    request: &OperationRequest,
) -> IntentDigest {
    let domain = match domain {
        Domain::Simulation => json!("simulation"),
        Domain::Live {
            run_id,
            launch_digest,
        } => json!({ "run": run_id, "launch": launch_digest }),
    };
    let subscription = request.subscription.as_ref().map(|subscription| {
        json!({ "signal": subscription.signal_id, "subscribers": subscription.subscribers })
    });
    IntentDigest(workflow_json_digest(json!({
        "semantics": semantics,
        "domain": domain,
        "kind": request.kind.as_str(),
        "action": request.action_id,
        "declaration": declaration,
        "data": request.data,
        "forkFrom": request.fork_source.as_ref().map(checkpoint_value),
        "subscription": subscription,
    })))
}

impl Engine {
    pub(crate) fn inspect(bundle: &Bundle, interrupt: &Interrupt) -> Result<WorkflowProgram, Halt> {
        pass::load(
            bundle,
            &Limits::SERVER,
            interrupt,
            PassInput::Inspect {
                entry: bundle.entry().into(),
                bundle: bundle.files().clone(),
            },
            garcon_eval_client::open,
        )
        .map(|loaded| loaded.program)
    }
    pub(crate) fn load(
        bundle: &Bundle,
        domain: Domain,
        inputs: &WorkflowData,
        limits: &Limits,
        interrupt: &Interrupt,
    ) -> Result<Self, Halt> {
        Self::load_with(
            bundle,
            domain,
            inputs,
            &limits.clamped(),
            interrupt,
            garcon_eval_client::open,
        )
    }
    fn load_with(
        bundle: &Bundle,
        domain: Domain,
        inputs: &WorkflowData,
        limits: &Limits,
        interrupt: &Interrupt,
        open: pass::Factory,
    ) -> Result<Self, Halt> {
        let run_id = match &domain {
            Domain::Simulation => "sim".into(),
            Domain::Live { run_id, .. } => run_id.clone(),
        };
        let loaded = pass::load(
            bundle,
            limits,
            interrupt,
            PassInput::Workflow {
                entry: bundle.entry().into(),
                bundle: bundle.files().clone(),
                inputs: record_value(inputs),
                run_id,
            },
            open,
        )?;
        let limits = limits.clone();
        Ok(Self {
            host: Host {
                domain: domain.clone(),
                simulated_chats: Default::default(),
                checkpoints: Default::default(),
            },
            bundle: bundle.clone(),
            sources: loaded.sources,
            session: loaded.session,
            command: None,
            bindings: loaded.bindings,
            last_call: loaded.last_call,
            program: loaded.program,
            domain,
            limits,
            branches: Vec::new(),
            groups: Vec::new(),
            ops: Vec::new(),
            op_index: BTreeMap::new(),
            occurrences: BTreeMap::new(),

            admitted: 0,
            halted: None,
            diagnostics: Vec::new(),
            result: None,
            finished: false,
            expected: BTreeMap::new(),
            deliveries: Vec::new(),
            trace_bytes: 0,
        })
    }

    pub(crate) fn is_halted(&self) -> bool {
        self.halted.is_some()
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn begin(
        &mut self,
        inputs: &WorkflowData,
        approved: Option<&WorkflowProgram>,
        expected: BTreeMap<OperationKey, IntentDigest>,
    ) {
        if approved.is_some_and(|program| program != &self.program) {
            self.halt(
                EvaluationStatus::Invalid,
                error(
                    DiagnosticCode::HistoryMismatch,
                    "Declarations changed during replay",
                    None,
                ),
            );
            return;
        }
        self.expected = expected;
        if let Err(reason) =
            check_workflow_record(&self.program.inputs, inputs, "the workflow inputs")
        {
            self.halt(
                EvaluationStatus::Invalid,
                error(DiagnosticCode::InvalidInputs, reason, None),
            );
            return;
        }

        if let Some(root) = self.spawn(Vec::new(), Rc::new(WorkflowCause::Entry), Vec::new(), None)
        {
            self.command = Some(Command::Reply {
                call: self.last_call,
                value: HostValue::Ref {
                    key: self.branches[root].key.clone(),
                },
            });
        }
    }
    fn charge_trace(&mut self, value: &Value, overhead: usize) -> bool {
        self.charge_bytes(value.to_string().len().saturating_add(overhead))
    }

    fn charge_bytes(&mut self, bytes: usize) -> bool {
        if self.halted.is_some() {
            return false;
        }
        self.trace_bytes = self.trace_bytes.saturating_add(bytes);
        if self.trace_bytes <= self.limits.max_trace_bytes {
            return true;
        }
        self.halt(
            EvaluationStatus::Error,
            error(
                DiagnosticCode::TraceLimit,
                format!(
                    "The run's recorded data exceeded {} bytes.",
                    self.limits.max_trace_bytes
                ),
                None,
            ),
        );
        false
    }

    fn diagnose(&mut self, diagnostic: WorkflowDiagnostic) {
        match self.diagnostics.len() {
            count if count < MAX_DIAGNOSTICS => self.diagnostics.push(diagnostic),
            count if count == MAX_DIAGNOSTICS => self.diagnostics.push(warning(
                DiagnosticCode::DiagnosticsTruncated,
                "Further diagnostics were omitted.",
                None,
            )),
            _ => {}
        }
    }

    pub(crate) fn halt(&mut self, status: EvaluationStatus, diagnostic: WorkflowDiagnostic) {
        if self.halted.is_none() {
            self.halted = Some(status);
            self.diagnostics.push(diagnostic);
        }
    }

    pub(crate) fn reject(&mut self, rejection: Rejection, prefix: &str) {
        let message = if prefix.is_empty() {
            rejection.message
        } else {
            format!("{prefix}{}", rejection.message)
        };
        self.halt(
            EvaluationStatus::Invalid,
            error(rejection.code, message, None),
        );
    }

    fn spawn(
        &mut self,
        path: Vec<String>,
        cause: Rc<WorkflowCause>,
        tail: Vec<String>,
        membership: Option<(usize, usize)>,
    ) -> Option<usize> {
        if self.branches.len() >= self.limits.max_branches {
            self.halt(
                EvaluationStatus::Error,
                error(
                    DiagnosticCode::BranchLimit,
                    format!(
                        "The workflow started more than {} branches.",
                        self.limits.max_branches
                    ),
                    None,
                ),
            );
            return None;
        }
        let index = self.branches.len();
        self.branches.push(Branch {
            path,
            key: declarations::key(),
            phase: Phase::Ready,
            sequence: 0,
            cause,
            tail,

            membership,
            delivery: None,
            pending_delivery: None,
        });

        Some(index)
    }

    fn next_sequence(&mut self, branch: usize) -> u32 {
        let branch = &mut self.branches[branch];
        branch.sequence += 1;
        branch.sequence
    }

    fn next_occurrence(&mut self, path: &[String], action_id: &str) -> u32 {
        let counter = self
            .occurrences
            .entry((path.to_vec(), action_id.to_owned()))
            .or_insert(0);
        *counter += 1;
        *counter
    }

    fn handle(&mut self, branch: usize, request: Request) {
        match request {
            Request::Action {
                method,
                action,
                data,
                checkpoint,
                source,
            } => {
                let (action_id, action_kind) = {
                    let declarations = &self.program;
                    let Some(declaration) = declarations.actions.get(action) else {
                        return;
                    };
                    (declaration.id.clone(), declaration.kind)
                };
                let kind = match (method, action_kind) {
                    (Method::Fork, _) => WorkflowOperationKind::Fork,
                    (Method::StartAgent, _) => WorkflowOperationKind::StartAgent,
                    (_, WorkflowActionKind::Shell) => WorkflowOperationKind::Shell,
                    (_, WorkflowActionKind::UserDecision) => WorkflowOperationKind::UserDecision,
                    (_, WorkflowActionKind::Agent) => WorkflowOperationKind::Agent,
                };
                let sequence = self.next_sequence(branch);
                let path = self.branches[branch].path.clone();
                let occurrence = self.next_occurrence(&path, &action_id);
                let key = OperationKey {
                    branch_path: path,
                    sequence,
                };
                let request = OperationRequest {
                    kind,
                    action_id,
                    occurrence,
                    data,
                    fork_source: checkpoint,
                    subscription: None,
                };
                self.emit(branch, key, Some(action), request, source, None);
            }
            Request::Parallel { members } => {
                let sequence = self.next_sequence(branch);
                let path = self.branches[branch].path.clone();
                let key = OperationKey {
                    branch_path: path.clone(),
                    sequence,
                };
                let group = self.groups.len();
                self.groups.push(Group {
                    id: self.domain.operation_id(&key),
                    parent: branch,
                    sequence,
                    members: Vec::new(),
                    each: None,
                    joined: false,
                });
                let cause = self.branches[branch].cause.clone();
                let tail: Vec<String> = Vec::new();
                for name in members {
                    let mut child_path = path.clone();
                    child_path.push(parallel_segment(sequence, &name));
                    let member = self.groups[group].members.len();

                    let Some(child) = self.spawn(
                        child_path,
                        Rc::clone(&cause),
                        tail.clone(),
                        Some((group, member)),
                    ) else {
                        return;
                    };
                    self.groups[group].members.push(Member { branch: child });
                }
            }
            Request::Each {
                producer,
                data,
                signal,
                consumers,
                source,
            } => {
                let action_id = {
                    let declarations = &self.program;
                    match declarations.actions.get(producer) {
                        Some(declaration) => declaration.id.clone(),
                        None => return,
                    }
                };
                let sequence = self.next_sequence(branch);
                let path = self.branches[branch].path.clone();
                let occurrence = self.next_occurrence(&path, &action_id);
                let key = OperationKey {
                    branch_path: path,
                    sequence,
                };
                let group = self.groups.len();
                let subscribers: Vec<String> = consumers.clone();
                self.groups.push(Group {
                    id: self.domain.operation_id(&key),
                    parent: branch,
                    sequence,
                    members: Vec::new(),
                    each: Some(EachGroup {
                        producer: self.ops.len(),
                        signal: signal.clone(),
                        subscribers: consumers,
                        key: declarations::key(),
                        wait: None,
                    }),
                    joined: false,
                });
                let request = OperationRequest {
                    kind: WorkflowOperationKind::Agent,
                    action_id,
                    occurrence,
                    data,
                    fork_source: None,
                    subscription: Some(Subscription {
                        signal_id: signal,
                        subscribers,
                    }),
                };
                self.emit(branch, key, Some(producer), request, source, Some(group));
            }
            Request::Timer { due_at_ms, source } => {
                self.emit_host_operation(
                    branch,
                    WorkflowOperationKind::Timer,
                    WORKFLOW_TIMER_ACTION_ID,
                    WorkflowData::from([("dueAtMs".into(), json!(due_at_ms))]),
                    source,
                );
            }
            Request::Workspace { call, source } => {
                let action_id = call.action_id();
                let data = match serde_json::to_value(call) {
                    Ok(Value::Object(data)) => data.into_iter().collect(),
                    _ => {
                        self.halt(
                            EvaluationStatus::Error,
                            error(
                                DiagnosticCode::InvalidResult,
                                "Could not encode the workspace call.",
                                source,
                            ),
                        );
                        return;
                    }
                };
                self.emit_host_operation(
                    branch,
                    WorkflowOperationKind::Workspace,
                    action_id,
                    data,
                    source,
                );
            }
        }
    }

    fn emit_host_operation(
        &mut self,
        branch: usize,
        kind: WorkflowOperationKind,
        action_id: &'static str,
        data: WorkflowData,
        source: Option<WorkflowSourceRef>,
    ) {
        let sequence = self.next_sequence(branch);
        let branch_path = self.branches[branch].path.clone();
        let occurrence = self.next_occurrence(&branch_path, action_id);
        let request = OperationRequest {
            kind,
            action_id: action_id.into(),
            occurrence,
            data,
            fork_source: None,
            subscription: None,
        };
        self.emit(
            branch,
            OperationKey {
                branch_path,
                sequence,
            },
            None,
            request,
            source,
            None,
        );
    }

    fn emit(
        &mut self,
        branch: usize,
        key: OperationKey,
        action: Option<usize>,
        request: OperationRequest,
        source: Option<WorkflowSourceRef>,
        group: Option<usize>,
    ) {
        let declaration = if let Some(action) = action {
            match self.bindings.digest(&self.program, action) {
                Some(digest) => digest.to_owned(),
                None => return,
            }
        } else {
            request.action_id.clone()
        };
        let id = self.domain.operation_id(&key);
        let cause_bytes = serde_json::to_string(&*self.branches[branch].cause)
            .map_or(usize::MAX, |encoded| encoded.len());
        if !self.charge_trace(
            &record_value(&request.data),
            TRACE_OPERATION_OVERHEAD
                .saturating_add(id.len())
                .saturating_add(cause_bytes),
        ) {
            return;
        }
        let intent = intent_digest(
            self.bundle.semantics_version().as_str(),
            &self.domain,
            &declaration,
            &request,
        );
        if let Some(expected) = self.expected.get(&key)
            && *expected != intent
        {
            self.halt(
                EvaluationStatus::Invalid,
                error(
                    DiagnosticCode::HistoryMismatch,
                    format!(
                        "Operation {id} was recorded with a different call; the program now calls {} there.",
                        request.action_id
                    ),
                    source,
                ),
            );
            return;
        }
        let status = if self.admitted >= self.limits.max_operations {
            if !self
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == DiagnosticCode::OperationBudget.as_str())
            {
                self.diagnose(warning(
                    DiagnosticCode::OperationBudget,
                    format!(
                        "The run reached its budget of {} operations; {id} was not started.",
                        self.limits.max_operations
                    ),
                    source.clone(),
                ));
            }
            WorkflowOperationStatus::BudgetLimited
        } else {
            self.admitted += 1;
            WorkflowOperationStatus::Pending
        };
        let index = self.ops.len();
        let causes = vec![(*self.branches[branch].cause).clone()];
        let delivery = self.branches[branch].pending_delivery.take();
        self.ops.push(Op {
            key: key.clone(),
            id,
            branch,
            request,
            intent,
            group,
            status,
            attempts: Vec::new(),
            causes,
            source,
            result: None,
            checkpoint: None,
            items: BTreeMap::new(),
            closed: false,
            delivery,
        });
        self.op_index.insert(key, index);
    }

    fn finish_branch(&mut self, index: usize) {
        if let Some(delivery) = self.branches[index].delivery
            && let Some(delivery) = self.deliveries.get_mut(delivery)
        {
            delivery.settled = true;
        }

        self.branches[index].phase = Phase::Done;
        if let Some((group, _)) = self.branches[index].membership {
            self.try_join(group)
        }
    }
    fn try_join(&mut self, group: usize) {
        if let Some(each) = &mut self.groups[group].each {
            let producer = &self.ops[each.producer];
            if producer.status == WorkflowOperationStatus::Completed
                && producer.closed
                && let Some(call) = each.wait.take()
            {
                self.command = Some(Command::Resolve {
                    call,
                    value: HostValue::Ack {},
                });
            }
        }
        let ready = {
            let current = &self.groups[group];
            !current.joined
                && current
                    .members
                    .iter()
                    .all(|member| self.branches[member.branch].phase == Phase::Done)
                && current.each.as_ref().is_none_or(|each| {
                    let producer = &self.ops[each.producer];
                    producer.status == WorkflowOperationStatus::Completed && producer.closed
                })
        };
        if !ready {
            return;
        }
        let current = &mut self.groups[group];
        current.joined = true;
        let mut member_refs: Vec<String> = Vec::new();
        for member in &current.members {
            for reference in &self.branches[member.branch].tail {
                if !member_refs.contains(reference) {
                    member_refs.push(reference.clone());
                }
            }
        }
        let cause = WorkflowCause::Join {
            group_id: current.id.clone(),
            member_refs: member_refs.clone(),
        };
        let parent = current.parent;

        let branch = &mut self.branches[parent];
        branch.phase = Phase::Ready;
        branch.cause = Rc::new(cause);
        branch.tail = member_refs;
    }
    fn accepts(op: &Op) -> Vec<WorkflowObservationKind> {
        let success = match op.request.kind {
            WorkflowOperationKind::Agent | WorkflowOperationKind::Fork => {
                WorkflowObservationKind::Agent
            }
            WorkflowOperationKind::StartAgent => WorkflowObservationKind::AgentStarted,
            WorkflowOperationKind::Shell => WorkflowObservationKind::Shell,
            WorkflowOperationKind::UserDecision => WorkflowObservationKind::Decision,
            WorkflowOperationKind::Timer => WorkflowObservationKind::TimerFired,
            WorkflowOperationKind::Workspace => WorkflowObservationKind::Workspace,
        };
        let producer = op.group.is_some();
        match op.status {
            WorkflowOperationStatus::BudgetLimited | WorkflowOperationStatus::Stopped => Vec::new(),
            WorkflowOperationStatus::Completed if producer && !op.closed => {
                vec![
                    WorkflowObservationKind::Signal,
                    WorkflowObservationKind::Close,
                ]
            }
            WorkflowOperationStatus::Completed => Vec::new(),
            WorkflowOperationStatus::Unknown => vec![success, WorkflowObservationKind::Failure],
            WorkflowOperationStatus::Pending
            | WorkflowOperationStatus::Running
            | WorkflowOperationStatus::Failed => {
                let mut kinds = vec![success];
                if producer {
                    kinds.push(WorkflowObservationKind::Signal);
                }
                kinds.extend([
                    WorkflowObservationKind::Failure,
                    WorkflowObservationKind::Unknown,
                    WorkflowObservationKind::Stopped,
                ]);
                kinds
            }
        }
    }

    fn next_attempt(op: &Op) -> u32 {
        match op.attempts.last() {
            None => 1,
            Some(attempt) if attempt.status == WorkflowOperationStatus::Failed => {
                attempt.number + 1
            }
            Some(attempt) => attempt.number,
        }
    }

    pub(crate) fn locate_fixture(
        &self,
        branch_path: &[String],
        action_id: &str,
        occurrence: u32,
    ) -> Option<(OperationKey, IntentDigest, u32, WorkflowOperationStatus)> {
        self.ops
            .iter()
            .find(|op| {
                op.key.branch_path == branch_path
                    && op.request.action_id == action_id
                    && op.request.occurrence == occurrence
            })
            .map(|op| {
                (
                    op.key.clone(),
                    op.intent.clone(),
                    Self::next_attempt(op),
                    op.status,
                )
            })
    }

    fn settle_attempt(
        &mut self,
        index: usize,
        number: u32,
        status: WorkflowOperationStatus,
        reason: Option<&str>,
    ) {
        let fresh = self.ops[index]
            .attempts
            .last()
            .is_none_or(|attempt| attempt.number != number);
        if fresh && !self.charge_bytes(TRACE_ATTEMPT_BYTES) {
            return;
        }
        let op = &mut self.ops[index];
        let settled = WorkflowTraceAttempt {
            number,
            status,
            outstanding_unknown: None,
            chat_id: None,
            reason: reason.map(str::to_owned),
        };
        match op.attempts.last_mut() {
            Some(attempt) if attempt.number == number => *attempt = settled,
            _ => op.attempts.push(settled),
        }
        op.status = status;
    }

    fn settle_problem(
        &mut self,
        index: usize,
        attempt: u32,
        status: WorkflowOperationStatus,
        message: &str,
    ) {
        if self.charge_bytes(message.len()) {
            self.settle_attempt(index, attempt, status, Some(message));
        }
    }

    pub(crate) fn apply(&mut self, entry: &JournalEntry) -> Result<(), Rejection> {
        let Some(&index) = self.op_index.get(&entry.operation) else {
            return Err(Rejection {
                code: DiagnosticCode::ObservationRejected,
                message: format!(
                    "Operation {} has not been reached.",
                    self.domain.operation_id(&entry.operation)
                ),
                not_reached: true,
            });
        };
        let op = &self.ops[index];
        let id = op.id.clone();
        if op.intent != entry.intent {
            return Err(Rejection::new(
                DiagnosticCode::HistoryMismatch,
                format!("The observation for {id} was recorded against a different call."),
            ));
        }
        let kind = observation_kind(&entry.observation);
        if !Self::accepts(op).contains(&kind) {
            return Err(Rejection::new(
                DiagnosticCode::ObservationRejected,
                format!(
                    "Operation {id} ({}) does not accept {} observations while {}.",
                    op.request.kind.as_str(),
                    observation_kind_name(kind),
                    op.status.as_str()
                ),
            ));
        }
        let attempt = Self::next_attempt(op);
        if entry.attempt != attempt {
            return Err(Rejection::new(
                DiagnosticCode::ObservationRejected,
                format!(
                    "Operation {id} expects attempt {attempt}, not attempt {}.",
                    entry.attempt
                ),
            ));
        }
        match &entry.observation {
            WorkflowObservation::TimerFired { due_at_ms } => {
                if self.ops[index]
                    .request
                    .data
                    .get("dueAtMs")
                    .and_then(Value::as_i64)
                    != Some(*due_at_ms)
                {
                    return Err(Rejection::new(
                        DiagnosticCode::ObservationRejected,
                        format!("The timer evidence for {id} names a different deadline."),
                    ));
                }
                self.complete_host_operation(index, attempt, Value::Null)
            }
            WorkflowObservation::Workspace { result } => {
                let call: WorkflowWorkspaceCall<WorkflowChatAddress> = serde_json::from_value(
                    record_value(&self.ops[index].request.data),
                )
                .map_err(|_| {
                    Rejection::new(
                        DiagnosticCode::ObservationRejected,
                        format!("The workspace intent for {id} is invalid."),
                    )
                })?;
                if !call.accepts(result)
                    || !script_fits_encoded(result, MAX_WORKFLOW_WORKSPACE_RESULT_BYTES)
                {
                    return Err(Rejection::new(
                        DiagnosticCode::ObservationRejected,
                        format!(
                            "The workspace result for {id} is out of bounds or does not match the call."
                        ),
                    ));
                }
                if result.has_uncertain_effect() {
                    if entry.checkpoint.is_some() {
                        return Err(Rejection::new(
                            DiagnosticCode::ObservationRejected,
                            "An uncertain workspace result cannot carry a checkpoint.",
                        ));
                    }
                    self.settle_problem(
                        index,
                        attempt,
                        WorkflowOperationStatus::Unknown,
                        "The workspace effect is uncertain.",
                    );
                    return Ok(());
                }
                match result {
                    WorkflowWorkspaceResult::ListChats { items, page } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A listing cannot carry a checkpoint.",
                            ));
                        }
                        self.complete_host_operation(
                            index,
                            attempt,
                            workspace_list_value(items, page),
                        )
                    }
                    WorkflowWorkspaceResult::ReadChat { .. }
                    | WorkflowWorkspaceResult::SearchTranscripts { .. } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A workspace read cannot carry a checkpoint.",
                            ));
                        }
                        let value = match (&call, result) {
                            (_, WorkflowWorkspaceResult::ReadChat { window }) => {
                                garcon_script::read_window_data(window)
                            }
                            (
                                WorkflowWorkspaceCall::SearchTranscripts { request },
                                WorkflowWorkspaceResult::SearchTranscripts { page },
                            ) => garcon_script::search_page_data(request, page),
                            _ => {
                                return Err(Rejection::new(
                                    DiagnosticCode::ObservationRejected,
                                    "Unexpected workspace read result.",
                                ));
                            }
                        }
                        .map_err(|_| {
                            Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "The workspace read cannot be represented as workflow data.",
                            )
                        })?;
                        self.complete_host_operation(index, attempt, value)
                    }
                    WorkflowWorkspaceResult::SendMessage { recipients } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A workspace send cannot carry a checkpoint.",
                            ));
                        }
                        let recipients =
                            garcon_script::message_receipt_data(recipients).map_err(|_| {
                                Rejection::new(
                                    DiagnosticCode::ObservationRejected,
                                    "Could not encode the message delivery receipts.",
                                )
                            })?;
                        self.complete_host_operation(
                            index,
                            attempt,
                            json!({"recipients": recipients}),
                        )
                    }
                    WorkflowWorkspaceResult::ResumeAgent {
                        chat_id, turn_id, ..
                    } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A resumed turn cannot carry a checkpoint.",
                            ));
                        }
                        if let WorkflowChatAddress::Simulated(id) = chat_id {
                            self.host.issue_simulated_chat(id.clone(), turn_id.clone());
                        }
                        self.complete_host_operation(
                            index,
                            attempt,
                            json!({"chat_id": chat_id, "turn_id": turn_id}),
                        )
                    }
                    WorkflowWorkspaceResult::StopAgent {
                        chat_id,
                        turn_id,
                        outcome,
                    } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A stopped turn cannot carry a checkpoint.",
                            ));
                        }
                        let mut result = json!({"chat_id": chat_id, "outcome": outcome});
                        if let Some(turn_id) = turn_id {
                            result["turn_id"] = json!(turn_id);
                        }
                        self.complete_host_operation(index, attempt, result)
                    }
                    WorkflowWorkspaceResult::TicketRead { reply } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A ticket query cannot carry a checkpoint.",
                            ));
                        }
                        use garcon_contract::garcon_ticket_result::TicketResultData;
                        let data = match reply {
                            WorkflowTicketReadResult::List(page) => {
                                TicketResultData::List(page.clone())
                            }
                            WorkflowTicketReadResult::Read(detail) => {
                                TicketResultData::Read(detail.clone())
                            }
                            WorkflowTicketReadResult::History(page) => {
                                TicketResultData::History(page.clone())
                            }
                        };
                        let value = garcon_script::ticket_result_data(&data).map_err(|_| {
                            Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "Could not project the ticket query result.",
                            )
                        })?;
                        self.complete_host_operation(index, attempt, value)
                    }
                    WorkflowWorkspaceResult::TicketWrite { receipt } => {
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A ticket receipt cannot carry a checkpoint.",
                            ));
                        }
                        let value = garcon_script::ticket_mutation_data(receipt).map_err(|_| {
                            Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "Could not project the ticket mutation receipt.",
                            )
                        })?;
                        self.complete_host_operation(index, attempt, value)
                    }
                    WorkflowWorkspaceResult::SchedulePrompt { outcome, .. } => {
                        let WorkflowScheduleOutcome::Scheduled { receipt } = outcome else {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A known schedule result needs a receipt.",
                            ));
                        };
                        if entry.checkpoint.is_some() {
                            return Err(Rejection::new(
                                DiagnosticCode::ObservationRejected,
                                "A schedule receipt cannot carry a checkpoint.",
                            ));
                        }
                        let value = json!({"schedule_id": receipt.schedule_id,
                            "next_run_at": receipt.next_run_at, "busy": receipt.busy});
                        self.complete_host_operation(index, attempt, value)
                    }
                    WorkflowWorkspaceResult::CaptureCheckpoint {
                        chat_id,
                        checkpoint_id,
                    } => {
                        let origin = match (&self.domain, &entry.checkpoint) {
                            (Domain::Simulation, None) => CheckpointOrigin::Simulated,
                            (Domain::Live { run_id, .. }, Some(reference))
                                if reference == checkpoint_id =>
                            {
                                CheckpointOrigin::Live {
                                    run_id: run_id.clone(),
                                    reference: reference.clone(),
                                }
                            }
                            _ => {
                                return Err(Rejection::new(
                                    DiagnosticCode::ObservationRejected,
                                    "The workspace checkpoint has no matching capture.",
                                ));
                            }
                        };
                        let checkpoint = Checkpoint {
                            operation: self.ops[index].key.clone(),
                            action_id: WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID.into(),
                            attempt,
                            origin,
                        };
                        self.settle_attempt(
                            index,
                            attempt,
                            WorkflowOperationStatus::Completed,
                            None,
                        );
                        self.ops[index].checkpoint = Some(checkpoint.clone());
                        self.complete(
                            index,
                            json!({"chat_id": chat_id}),
                            Some(checkpoint),
                            WorkflowCause::Completion { operation_id: id },
                        )
                    }
                }
            }
            WorkflowObservation::AgentStarted {} => {
                let mut simulated = None;
                let names = match (&self.domain, &entry.agent_chat_id, &entry.admitted_turn_id) {
                    (Domain::Live { .. }, Some(chat), Some(turn))
                        if !turn.is_empty() && turn.len() <= 512 =>
                    {
                        (chat.to_string(), turn.clone())
                    }
                    (Domain::Simulation, None, None) => {
                        let chat = simulated_chat(&id, attempt)?;
                        let turn = format!("sim-turn:{}", chat.as_str().trim_start_matches("sim:"));
                        let names = (chat.as_str().to_owned(), turn.clone());
                        simulated = Some((chat, turn));
                        names
                    }
                    _ => {
                        return Err(Rejection::new(
                            DiagnosticCode::ObservationRejected,
                            "The agent admission has no exact chat and turn receipt.",
                        ));
                    }
                };
                if entry.checkpoint.is_some() {
                    return Err(Rejection::new(
                        DiagnosticCode::ObservationRejected,
                        "An admitted turn cannot supply a settled checkpoint.",
                    ));
                }
                if let Some((chat, turn)) = simulated {
                    self.host.issue_simulated_chat(chat, Some(turn));
                }
                self.complete_host_operation(
                    index,
                    attempt,
                    json!({"chat_id": names.0, "turn_id": names.1}),
                )
            }
            WorkflowObservation::Agent { text } => {
                let mut simulated = None;
                let output = match (&self.domain, &entry.agent_chat_id) {
                    (Domain::Live { .. }, Some(chat_id)) => SuccessfulOutput::AgentWithChat {
                        text,
                        chat_id: chat_id.as_str(),
                    },
                    (Domain::Simulation, None) => SuccessfulOutput::AgentWithChat {
                        text,
                        chat_id: simulated.insert(simulated_chat(&id, attempt)?).as_str(),
                    },
                    _ => {
                        return Err(Rejection::new(
                            DiagnosticCode::ObservationRejected,
                            format!(
                                "The chat identity for {id} does not match its workflow semantics or domain."
                            ),
                        ));
                    }
                };
                match output.bounded_result(self.limits.max_value_bytes) {
                    Ok(result) => {
                        self.apply_agent(index, attempt, result, entry)?;
                        if let Some(chat) = simulated {
                            self.host.issue_simulated_chat(chat, None);
                        }
                        Ok(())
                    }
                    Err(reason) => {
                        self.settle_problem(
                            index,
                            attempt,
                            WorkflowOperationStatus::Unknown,
                            reason,
                        );
                        Ok(())
                    }
                }
            }
            WorkflowObservation::Shell { exit_code, .. } if *exit_code != 0 => {
                self.settle_problem(
                    index,
                    attempt,
                    WorkflowOperationStatus::Failed,
                    COMMAND_UNSUCCESSFUL,
                );
                Ok(())
            }
            WorkflowObservation::Shell {
                complete: false, ..
            } => {
                self.settle_problem(
                    index,
                    attempt,
                    WorkflowOperationStatus::Unknown,
                    COMMAND_INCOMPLETE,
                );
                Ok(())
            }
            WorkflowObservation::Shell { output, .. } => {
                let result = match SuccessfulOutput::Shell(output)
                    .bounded_result(self.limits.max_value_bytes)
                {
                    Ok(result) => result,
                    Err(reason) => {
                        self.settle_problem(
                            index,
                            attempt,
                            WorkflowOperationStatus::Unknown,
                            reason,
                        );
                        return Ok(());
                    }
                };
                self.settle_attempt(index, attempt, WorkflowOperationStatus::Completed, None);
                self.complete(
                    index,
                    result,
                    None,
                    WorkflowCause::Completion { operation_id: id },
                )
            }
            WorkflowObservation::Decision { choice, fields } => {
                let declared = self
                    .program
                    .actions
                    .iter()
                    .find(|action| action.id == self.ops[index].request.action_id)
                    .and_then(|action| workflow_decision_choice(action, choice))
                    .cloned()
                    .ok_or_else(|| {
                        Rejection::new(
                            DiagnosticCode::ObservationRejected,
                            format!("{choice:?} is not a choice of {id}."),
                        )
                    })?;
                check_workflow_record(&declared.fields, fields, &format!("The {choice} answer"))
                    .map_err(|reason| {
                        Rejection::new(DiagnosticCode::ObservationRejected, reason)
                    })?;
                let mut result = Map::new();
                result.insert("choice".to_owned(), Value::String(choice.clone()));
                for (name, value) in fields {
                    result.insert(name.clone(), value.clone());
                }
                self.settle_attempt(index, attempt, WorkflowOperationStatus::Completed, None);
                self.complete(
                    index,
                    Value::Object(result),
                    None,
                    WorkflowCause::Choice {
                        operation_id: id,
                        choice_id: choice.clone(),
                    },
                )
            }
            WorkflowObservation::Signal {
                signal_id,
                key,
                data,
            } => self.apply_signal(index, attempt, signal_id, key, data, entry),
            WorkflowObservation::Close { signal_id } => {
                let Some(group) = self.ops[index].group else {
                    return Err(Rejection::new(
                        DiagnosticCode::ObservationRejected,
                        format!("{id} has no intake to close."),
                    ));
                };
                if self.groups[group]
                    .each
                    .as_ref()
                    .is_none_or(|each| &each.signal != signal_id)
                {
                    return Err(Rejection::new(
                        DiagnosticCode::ObservationRejected,
                        format!("{id} has no subscription to signal {signal_id:?}."),
                    ));
                }
                self.ops[index].closed = true;
                self.try_join(group);
                Ok(())
            }
            WorkflowObservation::Failure { message } => {
                self.settle_problem(index, attempt, WorkflowOperationStatus::Failed, message);
                Ok(())
            }
            WorkflowObservation::Unknown { message } => {
                self.settle_problem(index, attempt, WorkflowOperationStatus::Unknown, message);
                Ok(())
            }
            WorkflowObservation::Stopped { message } => {
                self.settle_problem(index, attempt, WorkflowOperationStatus::Stopped, message);
                Ok(())
            }
        }
    }

    fn apply_agent(
        &mut self,
        index: usize,
        attempt: u32,
        result: Value,
        entry: &JournalEntry,
    ) -> Result<(), Rejection> {
        let id = self.ops[index].id.clone();
        let origin = match (&self.domain, &entry.checkpoint) {
            (Domain::Simulation, None) => CheckpointOrigin::Simulated,
            (Domain::Live { run_id, .. }, Some(reference)) => CheckpointOrigin::Live {
                run_id: run_id.clone(),
                reference: reference.clone(),
            },
            (Domain::Simulation, Some(_)) => {
                return Err(Rejection::new(
                    DiagnosticCode::ObservationRejected,
                    "A simulated result cannot carry a live checkpoint.",
                ));
            }
            (Domain::Live { .. }, None) => {
                return Err(Rejection::new(
                    DiagnosticCode::ObservationRejected,
                    format!("The live result for {id} needs its checkpoint reference."),
                ));
            }
        };
        let checkpoint = Checkpoint {
            operation: self.ops[index].key.clone(),
            action_id: self.ops[index].request.action_id.clone(),
            attempt,
            origin,
        };
        self.settle_attempt(index, attempt, WorkflowOperationStatus::Completed, None);
        self.ops[index].checkpoint = Some(checkpoint.clone());
        self.complete(
            index,
            result,
            Some(checkpoint),
            WorkflowCause::Completion { operation_id: id },
        )
    }

    fn complete_host_operation(
        &mut self,
        index: usize,
        attempt: u32,
        result: Value,
    ) -> Result<(), Rejection> {
        let operation_id = self.ops[index].id.clone();
        if self.ops[index].request.kind == WorkflowOperationKind::Timer {
            self.ops[index].status = WorkflowOperationStatus::Completed;
        } else {
            self.settle_attempt(index, attempt, WorkflowOperationStatus::Completed, None);
        }
        self.complete(
            index,
            result,
            None,
            WorkflowCause::Completion { operation_id },
        )
    }

    fn complete(
        &mut self,
        index: usize,
        result: Value,
        checkpoint: Option<Checkpoint>,
        cause: WorkflowCause,
    ) -> Result<(), Rejection> {
        if !self.charge_trace(&result, 0) {
            return Ok(());
        }
        self.ops[index].result = Some(result.clone());
        if let Some(group) = self.ops[index].group {
            self.try_join(group);
            return Ok(());
        }

        let branch = &mut self.branches[self.ops[index].branch];
        let Phase::Waiting(call) = branch.phase else {
            return Err(Rejection::new(
                DiagnosticCode::HistoryMismatch,
                "Missing operation wait",
            ));
        };
        branch.phase = Phase::Ready;
        branch.cause = Rc::new(cause);
        branch.tail = vec![self.ops[index].id.clone()];
        let value = if let Some(point) = checkpoint {
            let key = declarations::key();
            self.host.checkpoints.insert(key.clone(), point);
            HostValue::Checkpoint {
                key,
                display: self.ops[index].id.clone(),
                value: (self.ops[index].request.kind != WorkflowOperationKind::Workspace)
                    .then_some(result),
            }
        } else if self.ops[index].request.kind == WorkflowOperationKind::Timer {
            HostValue::Ack {}
        } else {
            HostValue::Data { value: result }
        };
        self.command = Some(Command::Resolve { call, value });
        Ok(())
    }
    fn apply_signal(
        &mut self,
        index: usize,
        attempt: u32,
        signal_id: &str,
        key: &str,
        data: &WorkflowData,
        entry: &JournalEntry,
    ) -> Result<(), Rejection> {
        let id = self.ops[index].id.clone();
        let Some(group) = self.ops[index].group else {
            return Err(Rejection::new(
                DiagnosticCode::ObservationRejected,
                format!("{id} has no signal subscription."),
            ));
        };
        let (signal, subscribers) = match &self.groups[group].each {
            Some(each) => (each.signal.clone(), each.subscribers.clone()),
            None => {
                return Err(Rejection::new(
                    DiagnosticCode::ObservationRejected,
                    format!("{id} has no signal subscription."),
                ));
            }
        };
        if signal != signal_id {
            return Err(Rejection::new(
                DiagnosticCode::ObservationRejected,
                format!("{id} is subscribed to {signal:?}, not {signal_id:?}."),
            ));
        }
        check_signal_item(
            &self.program,
            &self.ops[index].request.action_id,
            signal_id,
            key,
            data,
            self.limits.max_value_bytes,
        )
        .map_err(|reason| Rejection::new(DiagnosticCode::ObservationRejected, reason))?;
        if let Some(existing) = self.ops[index].items.get(key) {
            if existing == data {
                self.diagnose(warning(
                    DiagnosticCode::DuplicateSignal,
                    format!("{id} repeated signal item {key:?}; the duplicate was ignored."),
                    None,
                ));
                return Ok(());
            }
            return Err(Rejection::new(
                DiagnosticCode::SignalConflict,
                format!("{id} sent signal item {key:?} again with different data."),
            ));
        }
        if self.ops[index].items.len() >= self.limits.max_signal_items {
            return Err(Rejection::new(
                DiagnosticCode::SignalItemLimit,
                format!(
                    "{id} sent more than {} signal items.",
                    self.limits.max_signal_items
                ),
            ));
        }
        let occurrence_id = match (&self.domain, &entry.occurrence_id) {
            (Domain::Simulation, None) => format!("{id}/{}/{}", escape(signal_id), escape(key)),
            (Domain::Live { .. }, Some(occurrence)) => occurrence.clone(),
            (Domain::Simulation, Some(_)) => {
                return Err(Rejection::new(
                    DiagnosticCode::ObservationRejected,
                    "A simulated signal cannot carry a live occurrence.",
                ));
            }
            (Domain::Live { .. }, None) => {
                return Err(Rejection::new(
                    DiagnosticCode::ObservationRejected,
                    format!("The live signal for {id} needs its occurrence id."),
                ));
            }
        };
        if self.ops[index].status != WorkflowOperationStatus::Completed {
            self.settle_attempt(index, attempt, WorkflowOperationStatus::Running, None);
        }
        if !self.charge_trace(&record_value(data), key.len() + occurrence_id.len()) {
            return Ok(());
        }
        self.ops[index].items.insert(key.to_owned(), data.clone());
        let parent = self.groups[group].parent;
        let sequence = self.groups[group].sequence;
        let parent_path = self.branches[parent].path.clone();
        let cause = Rc::new(WorkflowCause::Signal {
            operation_id: id,
            occurrence_id: occurrence_id.clone(),
            signal_id: signal_id.to_owned(),
            item_key: key.to_owned(),
        });

        let mut keys = Vec::new();
        for subscriber in subscribers {
            let mut path = parent_path.clone();
            path.push(each_segment(sequence, &subscriber, key));
            let delivery = self.deliveries.len();
            self.deliveries.push(Delivery {
                producer: self.ops[index].key.clone(),
                signal_id: signal_id.to_owned(),
                item_key: key.to_owned(),
                occurrence_id: occurrence_id.clone(),
                subscriber: subscriber.clone(),
                branch_path: path.clone(),
                settled: false,
            });
            let member = self.groups[group].members.len();
            let Some(child) =
                self.spawn(path, Rc::clone(&cause), Vec::new(), Some((group, member)))
            else {
                return Ok(());
            };
            self.branches[child].delivery = Some(delivery);
            self.branches[child].pending_delivery = Some(delivery);

            keys.push(self.branches[child].key.clone());
            self.groups[group].members.push(Member { branch: child });
        }
        let call = self.groups[group]
            .each
            .as_mut()
            .and_then(|e| e.wait.take())
            .ok_or_else(|| {
                Rejection::new(DiagnosticCode::HistoryMismatch, "Missing delivery wait")
            })?;
        self.command = Some(Command::Resolve {
            call,
            value: HostValue::Delivery {
                value: json!({"key":key,"data":data}),
                keys,
            },
        });
        Ok(())
    }
    fn overall_status(&self) -> EvaluationStatus {
        if let Some(status) = self.halted {
            return status;
        }
        if self.finished {
            return EvaluationStatus::Completed;
        }
        let any = |status: WorkflowOperationStatus| self.ops.iter().any(|op| op.status == status);
        let awaiting = self.ops.iter().any(|op| {
            matches!(
                op.status,
                WorkflowOperationStatus::Pending | WorkflowOperationStatus::Running
            ) || (op.status == WorkflowOperationStatus::Completed
                && op.group.is_some()
                && !op.closed)
        });
        if awaiting {
            EvaluationStatus::Waiting
        } else if any(WorkflowOperationStatus::Unknown) {
            EvaluationStatus::Unknown
        } else if any(WorkflowOperationStatus::Failed) {
            EvaluationStatus::Failed
        } else if any(WorkflowOperationStatus::Stopped) {
            EvaluationStatus::Stopped
        } else if any(WorkflowOperationStatus::BudgetLimited) {
            EvaluationStatus::BudgetLimited
        } else {
            EvaluationStatus::Error
        }
    }

    pub(crate) fn finish(mut self, applied: usize) -> Evaluation {
        if let Some(session) = self.session.take()
            && let Err(e) = session.close()
        {
            return Halt {
                status: if e == PassFailure::Cancelled {
                    EvaluationStatus::Cancelled
                } else {
                    EvaluationStatus::Error
                },
                diagnostics: vec![pass::failure(e)],
                program: Some(self.program),
            }
            .into_evaluation(self.bundle.digest());
        }
        if self.halted.is_none() && self.expected.keys().any(|k| !self.op_index.contains_key(k)) {
            self.halt(
                EvaluationStatus::Invalid,
                error(
                    DiagnosticCode::HistoryMismatch,
                    "Unconsumed recorded operation",
                    None,
                ),
            )
        }
        let status = self.overall_status();
        if status == EvaluationStatus::Error && self.halted.is_none() {
            self.diagnostics.push(error(
                DiagnosticCode::Runtime,
                "The workflow stopped without finishing or waiting on an operation.",
                None,
            ));
        }
        let halted = self.halted.is_some();
        let operations = self
            .ops
            .into_iter()
            .map(|op| {
                let accepts = if halted {
                    Vec::new()
                } else {
                    Self::accepts(&op)
                };
                let next_attempt = Self::next_attempt(&op);
                let trace = WorkflowTraceOperation {
                    id: op.id,
                    kind: op.request.kind,
                    branch_path: op.key.branch_path.clone(),
                    action_id: op.request.action_id.clone(),
                    occurrence: op.request.occurrence,
                    status: op.status,
                    data: op.request.data.clone(),
                    result: op.result,
                    attempts: op.attempts,
                    causes: op.causes,
                    fork_from: op
                        .request
                        .fork_source
                        .as_ref()
                        .map(|checkpoint| self.domain.operation_id(&checkpoint.operation)),
                    source: op.source,
                };
                EvaluatedOperation {
                    key: op.key,
                    intent: op.intent,
                    request: op.request,
                    accepts,
                    next_attempt,
                    checkpoint: op.checkpoint,
                    delivery: op.delivery,
                    trace,
                }
            })
            .collect();
        Evaluation {
            bundle_digest: self.bundle.digest().to_owned(),
            program: Some(self.program),
            status,
            operations,
            deliveries: self.deliveries,
            applied,
            diagnostics: self.diagnostics,
            result: if status == EvaluationStatus::Completed {
                self.result
            } else {
                None
            },
        }
    }
}

#[cfg(test)]
mod tests;
