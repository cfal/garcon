use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use garcon_contract::garcon_workflow_signal::{WORKFLOW_SIGNAL_KEY_MAX_BYTES, is_item_key};
use garcon_contract::script::{script_encoded_len, script_fits_encoded};
use garcon_contract::workflow_workspace::SimulatedChatId;
use garcon_contract::workflows::identity::escape;
use garcon_contract::workflows::{
    WORKFLOW_TIMER_ACTION_ID, WorkflowCause, WorkflowData, WorkflowDiagnostic, WorkflowObservation,
    WorkflowObservationKind, WorkflowOperationKind, WorkflowOperationStatus, WorkflowProgram,
    WorkflowSourceRef, WorkflowTraceAttempt, WorkflowTraceOperation, check_workflow_record,
    workflow_decision_choice, workflow_json_digest,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::bundle::Bundle;
use crate::data::record_value;
use crate::declarations::{self, Bindings, Declarations};
use crate::diagnostics::{DiagnosticCode, error, warning};
use crate::identity::{
    Checkpoint, CheckpointOrigin, Domain, IntentDigest, OperationKey, each_segment,
    parallel_segment,
};
use crate::journal::{
    Delivery, EvaluatedOperation, Evaluation, EvaluationStatus, JournalEntry, OperationRequest,
    Subscription,
};
use crate::limits::{Interrupt, Limits};
use crate::output::{bounded_agent_result, completed_chat_result};

use crate::sandbox::{Host, Request};
use garcon_eval_protocol::{
    Command, EvaluatorPass, Event, HostValue, Method as Wire, PassFailure, PassInput, PassOutput,
    Profile, ProposedCall,
};
use std::time::Instant;
mod pass;
mod turn;
use garcon_contract::workflows::{
    WorkflowDelivery, WorkflowTurnKind, WorkflowTurnReceipt, WorkflowTurnResult, WorkflowTurnStatus,
};
mod source;
mod workspace;

use source::SourceIndex;

#[derive(PartialEq, Eq, Copy, Clone)]
enum Phase {
    Ready,
    Waiting(u32),
    Joining,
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
}

impl Rejection {
    fn observation(message: impl Into<String>) -> Self {
        Self::new(DiagnosticCode::ObservationRejected, message)
    }

    fn new(code: DiagnosticCode, message: impl Into<String>) -> Rejection {
        Rejection {
            code,
            message: message.into(),
        }
    }
}

struct BranchPath(Vec<String>);

impl BranchPath {
    fn root() -> Self {
        Self(Vec::new())
    }

    fn child(parent: &OperationKey, segment: String) -> Self {
        let mut segments = parent.branch_path.clone();
        segments.push(segment);
        Self(segments)
    }
}

struct Branch {
    path: BranchPath,
    key: String,
    phase: Phase,
    sequence: u32,
    occurrences: BTreeMap<String, u32>,
    cause: Rc<WorkflowCause>,
    tail: Vec<String>,
    parent_group: Option<usize>,
    delivery: Option<usize>,
    pending_delivery: Option<usize>,
}

impl Branch {
    fn next_key(&mut self) -> OperationKey {
        self.sequence += 1;
        OperationKey {
            branch_path: self.path.0.clone(),
            sequence: self.sequence,
        }
    }

    fn next_operation(&mut self, action_id: &str) -> (OperationKey, u32) {
        let key = self.next_key();
        let occurrence = self.occurrences.entry(action_id.to_owned()).or_default();
        *occurrence += 1;
        (key, *occurrence)
    }
}

struct EachGroup {
    producer: usize,
    key: String,
    wait: Option<u32>,
}

struct Group {
    id: String,
    parent: usize,
    members: Vec<usize>,
    each: Option<EachGroup>,
    joined: bool,
}

struct ObservedTurn {
    attempt: u32,
    result: WorkflowTurnResult,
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
    receipt: Option<WorkflowTurnReceipt>,
    turn: Option<ObservedTurn>,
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

    admitted: u32,
    halted: Option<EvaluationStatus>,
    diagnostics: Vec<WorkflowDiagnostic>,
    result: Option<Value>,
    finished: bool,
    expected: BTreeMap<OperationKey, IntentDigest>,
    deliveries: Vec<Delivery>,
    registered_subscribers: usize,
    trace_bytes: usize,
}

fn observation_kind(observation: &WorkflowObservation) -> WorkflowObservationKind {
    match observation {
        WorkflowObservation::Receipt { .. } => WorkflowObservationKind::Receipt,
        WorkflowObservation::Turn { .. } => WorkflowObservationKind::Turn,
        WorkflowObservation::Refused { .. } => WorkflowObservationKind::Refused,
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
    SimulatedChatId::parse(&address)
        .ok_or_else(|| Rejection::observation("Invalid simulated chat identity."))
}

pub(crate) fn observation_kind_name(kind: WorkflowObservationKind) -> &'static str {
    match kind {
        WorkflowObservationKind::Receipt => "receipt",
        WorkflowObservationKind::Turn => "turn",
        WorkflowObservationKind::Refused => "refused",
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
        let bundle = match &bundle.inputs {
            Some(frozen) if frozen != inputs => {
                return Err(Halt {
                    status: EvaluationStatus::Invalid,
                    diagnostics: vec![error(
                        DiagnosticCode::HistoryMismatch,
                        "Workflow inputs changed during replay",
                        None,
                    )],
                    program: None,
                });
            }
            Some(_) => bundle.clone(),
            None => bundle.clone().with_inputs(inputs),
        };
        let loaded = pass::load(
            &bundle,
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
                receipts: Default::default(),
                selections: Default::default(),
                checkpoints: Default::default(),
            },
            bundle,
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

            admitted: 0,
            halted: None,
            diagnostics: Vec::new(),
            result: None,
            finished: false,
            expected: BTreeMap::new(),
            deliveries: Vec::new(),
            registered_subscribers: 0,
            trace_bytes: 0,
        })
    }

    pub(crate) fn is_halted(&self) -> bool {
        self.halted.is_some()
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn restart_subscriber_count(&mut self) {
        self.registered_subscribers = 0;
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

        self.host.approve(&self.program.inputs, inputs);
        if let Some(target) = &self.bundle.target {
            for value in [
                serde_json::json!(target.project_spec),
                serde_json::json!(target.model_spec),
            ] {
                if !value.is_null() {
                    self.host
                        .selections
                        .insert(garcon_contract::workflows::workflow_json_digest(value));
                }
            }
        }
        if let Some(root) = self.spawn(BranchPath::root(), Rc::new(WorkflowCause::Entry), None) {
            self.command = Some(Command::Reply {
                call: self.last_call,
                value: HostValue::Ref {
                    key: self.branches[root].key.clone(),
                },
            });
        }
    }

    fn trace_size(&self, value: &impl Serialize) -> usize {
        script_encoded_len(value, self.limits.max_trace_bytes).unwrap_or(usize::MAX)
    }

    fn charge_trace(&mut self, value: &impl Serialize, overhead: usize) -> bool {
        self.charge_bytes(self.trace_size(value).saturating_add(overhead))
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
        let message = format!("{prefix}{}", rejection.message);
        self.halt(
            EvaluationStatus::Invalid,
            error(rejection.code, message, None),
        );
    }

    fn spawn(
        &mut self,
        path: BranchPath,
        cause: Rc<WorkflowCause>,
        parent_group: Option<usize>,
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
            occurrences: BTreeMap::new(),
            cause,
            tail: Vec::new(),
            parent_group,
            delivery: None,
            pending_delivery: None,
        });

        if let Some(group) = parent_group {
            self.groups[group].members.push(index);
        }
        Some(index)
    }

    fn open_group(&mut self, parent: usize, key: &OperationKey, each: Option<EachGroup>) -> usize {
        let index = self.groups.len();
        self.groups.push(Group {
            id: self.domain.operation_id(key),
            parent,
            members: Vec::new(),
            each,
            joined: false,
        });
        index
    }

    fn handle(&mut self, branch: usize, request: Request) {
        match request {
            Request::Action {
                kind,
                action,
                data,
                checkpoint,
                source,
            } => {
                let Some(declaration) = self.program.actions.get(action) else {
                    return;
                };
                let action_id = declaration.id.clone();
                let (key, occurrence) = self.branches[branch].next_operation(&action_id);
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
                let key = self.branches[branch].next_key();
                let group = self.open_group(branch, &key, None);
                let cause = self.branches[branch].cause.clone();
                for name in members {
                    let child_path = BranchPath::child(&key, parallel_segment(key.sequence, &name));
                    if self
                        .spawn(child_path, Rc::clone(&cause), Some(group))
                        .is_none()
                    {
                        return;
                    }
                }
            }
            Request::Each {
                producer,
                data,
                signal,
                consumers,
                source,
            } => {
                let Some(declaration) = self.program.actions.get(producer) else {
                    return;
                };
                let action_id = declaration.id.clone();
                let (key, occurrence) = self.branches[branch].next_operation(&action_id);
                if !self.expected.contains_key(&key) {
                    let registered = self.registered_subscribers.saturating_add(consumers.len());
                    if registered > self.limits.max_branches {
                        self.halt(
                            EvaluationStatus::Error,
                            error(
                                DiagnosticCode::BranchLimit,
                                format!(
                                    "The workflow registered more than {} signal subscribers.",
                                    self.limits.max_branches
                                ),
                                source,
                            ),
                        );
                        return;
                    }
                    self.registered_subscribers = registered;
                }
                let each = EachGroup {
                    producer: self.ops.len(),
                    key: declarations::key(),
                    wait: None,
                };
                let group = self.open_group(branch, &key, Some(each));
                let request = OperationRequest {
                    kind: WorkflowOperationKind::Agent,
                    action_id,
                    occurrence,
                    data,
                    fork_source: None,
                    subscription: Some(Subscription {
                        signal_id: signal,
                        subscribers: consumers,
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
        let (key, occurrence) = self.branches[branch].next_operation(action_id);
        let request = OperationRequest {
            kind,
            action_id: action_id.into(),
            occurrence,
            data,
            fork_source: None,
            subscription: None,
        };
        self.emit(branch, key, None, request, source, None);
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
        let cause_bytes = self.trace_size(self.branches[branch].cause.as_ref());
        if !self.charge_trace(
            &request.data,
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
            receipt: None,
            turn: None,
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
        if let Some(group) = self.branches[index].parent_group {
            self.try_join(group);
        }
    }

    fn try_join(&mut self, group: usize) {
        let current = &mut self.groups[group];
        if let Some(each) = &mut current.each {
            let producer = &self.ops[each.producer];
            if producer.status != WorkflowOperationStatus::Completed || !producer.closed {
                return;
            }
            if let Some(call) = each.wait.take() {
                self.command = Some(Command::Resolve {
                    call,
                    value: HostValue::Ack {},
                });
            }
        }
        if current.joined
            || current
                .members
                .iter()
                .any(|&member| self.branches[member].phase != Phase::Done)
        {
            return;
        }
        current.joined = true;
        let mut seen = BTreeSet::new();
        let mut member_refs = Vec::new();
        for &member in &current.members {
            for reference in &self.branches[member].tail {
                if seen.insert(reference) {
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

    fn accepts(op: &Op, domain: &Domain) -> Vec<WorkflowObservationKind> {
        let producer = op.group.is_some();
        let resume = op.request.kind == WorkflowOperationKind::ResumeAgent;
        if op.status == WorkflowOperationStatus::Failed
            && (op.request.kind == WorkflowOperationKind::GetTurn
                || !op.items.is_empty()
                || op
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.result.delivery() == WorkflowDelivery::Steered))
        {
            return Vec::new();
        }
        let success = match op.request.kind {
            WorkflowOperationKind::Agent if producer => WorkflowObservationKind::Agent,
            WorkflowOperationKind::Fork => WorkflowObservationKind::Agent,
            WorkflowOperationKind::StartAgent => WorkflowObservationKind::Receipt,
            WorkflowOperationKind::ResumeAgent
                if !op.request.kind.blocks_on_turn(&op.request.data) =>
            {
                WorkflowObservationKind::Receipt
            }
            WorkflowOperationKind::Agent
            | WorkflowOperationKind::Shell
            | WorkflowOperationKind::ResumeAgent
            | WorkflowOperationKind::GetTurn => WorkflowObservationKind::Turn,
            WorkflowOperationKind::UserDecision => WorkflowObservationKind::Decision,
            WorkflowOperationKind::Timer => WorkflowObservationKind::TimerFired,
            WorkflowOperationKind::Workspace => WorkflowObservationKind::Workspace,
        };

        let mut kinds = vec![success];
        if op.status != WorkflowOperationStatus::Unknown
            && (matches!(
                op.request.kind,
                WorkflowOperationKind::Agent
                    | WorkflowOperationKind::StartAgent
                    | WorkflowOperationKind::Fork
                    | WorkflowOperationKind::Shell
            ) || resume)
        {
            kinds.push(WorkflowObservationKind::Refused)
        }

        if *domain == Domain::Simulation {
            match op.request.kind {
                WorkflowOperationKind::Agent if !producer => {
                    kinds.push(WorkflowObservationKind::Agent)
                }
                WorkflowOperationKind::Shell => kinds.push(WorkflowObservationKind::Shell),
                WorkflowOperationKind::StartAgent => {
                    kinds.push(WorkflowObservationKind::AgentStarted)
                }
                _ => {}
            }
        }
        match op.status {
            WorkflowOperationStatus::BudgetLimited | WorkflowOperationStatus::Stopped => Vec::new(),
            WorkflowOperationStatus::Completed if producer && !op.closed => {
                vec![
                    WorkflowObservationKind::Signal,
                    WorkflowObservationKind::Close,
                ]
            }
            WorkflowOperationStatus::Completed => Vec::new(),
            WorkflowOperationStatus::Unknown => {
                kinds.push(WorkflowObservationKind::Failure);
                kinds
            }
            WorkflowOperationStatus::Pending
            | WorkflowOperationStatus::Running
            | WorkflowOperationStatus::Failed => {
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
            can_retry: false,
            can_abandon: false,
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
            return Err(Rejection::observation(format!(
                "Operation {} has not been reached.",
                self.domain.operation_id(&entry.operation)
            )));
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
        if !Self::accepts(op, &self.domain).contains(&kind) {
            return Err(Rejection::observation(format!(
                "Operation {id} ({}) does not accept {} observations while {}.",
                op.request.kind.as_str(),
                observation_kind_name(kind),
                op.status.as_str()
            )));
        }
        let attempt = Self::next_attempt(op);
        if entry.attempt != attempt {
            return Err(Rejection::observation(format!(
                "Operation {id} expects attempt {attempt}, not attempt {}.",
                entry.attempt
            )));
        }
        match &entry.observation {
            WorkflowObservation::Receipt { receipt } => self.receipt(index, entry, receipt.clone()),
            WorkflowObservation::Turn { result } => self.turn(index, entry, result.clone()),
            WorkflowObservation::Refused { message } => {
                self.settle_problem(index, attempt, WorkflowOperationStatus::Failed, message);
                Ok(())
            }
            WorkflowObservation::TimerFired { due_at_ms } => {
                if self.ops[index]
                    .request
                    .data
                    .get("dueAtMs")
                    .and_then(Value::as_i64)
                    != Some(*due_at_ms)
                {
                    return Err(Rejection::observation(format!(
                        "The timer evidence for {id} names a different deadline."
                    )));
                }
                self.complete_host_operation(index, attempt, Value::Null)
            }
            WorkflowObservation::Workspace { result } => self.apply_workspace(index, entry, result),
            WorkflowObservation::AgentStarted {} => {
                let chat = simulated_chat(&id, attempt)?;
                let kind = if self.program.actions.iter().any(|a| {
                    a.id == op.request.action_id
                        && a.kind == garcon_contract::workflows::WorkflowActionKind::Shell
                }) {
                    WorkflowTurnKind::Shell
                } else {
                    WorkflowTurnKind::Chat
                };
                self.receipt(
                    index,
                    entry,
                    WorkflowTurnReceipt {
                        receipt_id: format!("sim-receipt:{id}:{attempt}"),
                        chat_id: chat.as_str().into(),
                        turn_id: format!("sim-turn:{}", chat.as_str().trim_start_matches("sim:")),
                        kind,
                        delivery: WorkflowDelivery::Started,
                    },
                )
            }
            WorkflowObservation::Agent { text } => {
                if op.group.is_none() {
                    let chat = match &self.domain {
                        Domain::Simulation => simulated_chat(&id, attempt)?.as_str().to_owned(),
                        Domain::Live { .. } => entry
                            .agent_chat_id
                            .as_ref()
                            .ok_or_else(|| Rejection::observation("Missing fork chat"))?
                            .to_string(),
                    };
                    let turn_id = match &self.domain {
                        Domain::Simulation => {
                            format!("sim-turn:{}", chat.trim_start_matches("sim:"))
                        }
                        Domain::Live { .. } => entry
                            .admitted_turn_id
                            .clone()
                            .ok_or_else(|| Rejection::observation("Missing fork turn"))?,
                    };
                    let checkpoint = if self.domain == Domain::Simulation {
                        Some(id)
                    } else {
                        entry.checkpoint.clone()
                    };
                    return self.turn(
                        index,
                        entry,
                        completed_chat_result(chat, turn_id, text.clone(), checkpoint),
                    );
                }

                let mut simulated = None;
                let chat_id = match (&self.domain, &entry.agent_chat_id) {
                    (Domain::Live { .. }, Some(chat_id)) => chat_id.as_str(),
                    (Domain::Simulation, None) => {
                        simulated.insert(simulated_chat(&id, attempt)?).as_str()
                    }
                    _ => {
                        return Err(Rejection::observation(format!(
                            "The chat identity for {id} does not match its workflow semantics or domain."
                        )));
                    }
                };
                match bounded_agent_result(text, chat_id, None, self.limits.max_value_bytes) {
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
            WorkflowObservation::Shell {
                exit_code,
                output,
                complete,
            } => {
                let chat = simulated_chat(&id, attempt)?;
                let (status, error) = if *exit_code != 0 {
                    (
                        WorkflowTurnStatus::Failed,
                        Some(COMMAND_UNSUCCESSFUL.into()),
                    )
                } else {
                    (WorkflowTurnStatus::Completed, None)
                };
                self.turn(
                    index,
                    entry,
                    WorkflowTurnResult::Shell {
                        chat_id: chat.as_str().into(),
                        turn_id: format!("sim-turn:{}", chat.as_str().trim_start_matches("sim:")),
                        delivery: WorkflowDelivery::Started,
                        status,
                        error,
                        exit_code: Some(*exit_code),
                        output: Some(output.clone()),
                        complete: Some(*complete),
                    },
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
                        Rejection::observation(format!("{choice:?} is not a choice of {id}."))
                    })?;
                check_workflow_record(&declared.fields, fields, &format!("The {choice} answer"))
                    .map_err(Rejection::observation)?;
                let mut result = Map::new();
                self.host.approve(&declared.fields, fields);
                if !choice.is_empty() {
                    result.insert("choice".to_owned(), Value::String(choice.clone()));
                }
                for (name, value) in fields {
                    result.insert(
                        name.clone(),
                        crate::records::field(declared.fields.get(name), value),
                    );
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
                    return Err(Rejection::observation(format!(
                        "{id} has no intake to close."
                    )));
                };
                if op
                    .request
                    .subscription
                    .as_ref()
                    .is_none_or(|subscription| &subscription.signal_id != signal_id)
                {
                    return Err(Rejection::observation(format!(
                        "{id} has no subscription to signal {signal_id:?}."
                    )));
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
        let id = &self.ops[index].id;
        let origin = match (&self.domain, &entry.checkpoint) {
            (Domain::Simulation, None) => CheckpointOrigin::Simulated,
            (Domain::Live { run_id, .. }, Some(reference)) => CheckpointOrigin::Live {
                run_id: run_id.clone(),
                reference: reference.clone(),
            },
            (Domain::Simulation, Some(_)) => {
                return Err(Rejection::observation(
                    "A simulated result cannot carry a live checkpoint.",
                ));
            }
            (Domain::Live { .. }, None) => {
                return Err(Rejection::observation(format!(
                    "The live result for {id} needs its checkpoint reference."
                )));
            }
        };
        self.complete_with_checkpoint(
            index,
            attempt,
            result,
            self.ops[index].request.action_id.clone(),
            origin,
        )
    }

    fn complete_with_checkpoint(
        &mut self,
        index: usize,
        attempt: u32,
        result: Value,
        action_id: String,
        origin: CheckpointOrigin,
    ) -> Result<(), Rejection> {
        let checkpoint = Checkpoint {
            operation: self.ops[index].key.clone(),
            action_id,
            attempt,
            origin,
        };
        self.settle_attempt(index, attempt, WorkflowOperationStatus::Completed, None);
        self.ops[index].checkpoint = Some(checkpoint.clone());
        self.complete(
            index,
            result,
            Some(checkpoint),
            WorkflowCause::Completion {
                operation_id: self.ops[index].id.clone(),
            },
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
        let missing_subscription =
            || Rejection::observation(format!("{id} has no signal subscription."));
        let group = self.ops[index].group.ok_or_else(missing_subscription)?;
        let subscription = self.ops[index]
            .request
            .subscription
            .as_ref()
            .ok_or_else(missing_subscription)?;
        if subscription.signal_id != signal_id {
            return Err(Rejection::observation(format!(
                "{id} is subscribed to {:?}, not {signal_id:?}.",
                subscription.signal_id
            )));
        }
        check_signal_item(
            &self.program,
            &self.ops[index].request.action_id,
            signal_id,
            key,
            data,
            self.limits.max_value_bytes,
        )
        .map_err(Rejection::observation)?;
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
                return Err(Rejection::observation(
                    "A simulated signal cannot carry a live occurrence.",
                ));
            }
            (Domain::Live { .. }, None) => {
                return Err(Rejection::observation(format!(
                    "The live signal for {id} needs its occurrence id."
                )));
            }
        };
        let subscribers = subscription.subscribers.clone();
        if self.ops[index].status != WorkflowOperationStatus::Completed {
            self.settle_attempt(index, attempt, WorkflowOperationStatus::Running, None);
        }
        if !self.charge_trace(data, key.len() + occurrence_id.len()) {
            return Ok(());
        }
        self.ops[index].items.insert(key.to_owned(), data.clone());
        let cause = Rc::new(WorkflowCause::Signal {
            operation_id: id,
            occurrence_id: occurrence_id.clone(),
            signal_id: signal_id.to_owned(),
            item_key: key.to_owned(),
        });

        let mut keys = Vec::new();
        for subscriber in subscribers {
            let producer = &self.ops[index].key;
            let path =
                BranchPath::child(producer, each_segment(producer.sequence, &subscriber, key));
            let delivery = self.deliveries.len();
            self.deliveries.push(Delivery {
                producer: producer.clone(),
                signal_id: signal_id.to_owned(),
                item_key: key.to_owned(),
                occurrence_id: occurrence_id.clone(),
                subscriber,
                branch_path: path.0.clone(),
                settled: false,
            });
            let Some(child) = self.spawn(path, Rc::clone(&cause), Some(group)) else {
                return Ok(());
            };
            self.branches[child].delivery = Some(delivery);
            self.branches[child].pending_delivery = Some(delivery);

            keys.push(self.branches[child].key.clone());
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
                    Self::accepts(&op, &self.domain)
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
                    turn: op
                        .turn
                        .filter(|turn| op.attempts.last().is_some_and(|a| a.number == turn.attempt))
                        .map(|turn| turn.result),
                    attempts: op.attempts,
                    causes: op.causes,
                    fork_from: op
                        .request
                        .fork_source
                        .as_ref()
                        .map(|checkpoint| self.domain.operation_id(&checkpoint.operation)),
                    source: op.source,
                    receipt: op.receipt,
                    resolved_settings: None,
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
