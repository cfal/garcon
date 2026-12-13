use std::collections::BTreeMap;

use garcon_contract::chat_id::ChatId;
use garcon_contract::workflows::{
    WorkflowData, WorkflowObservation, WorkflowOperationKind, WorkflowOperationStatus,
    WorkflowTraceOperation,
};
use garcon_contract::workflows::{WorkflowDiagnostic, WorkflowObservationKind, WorkflowProgram};
use serde_json::Value;

use crate::bundle::Bundle;
use crate::identity::{Checkpoint, Domain, IntentDigest, OperationKey};
use crate::limits::{Interrupt, Limits};

#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntry {
    pub operation: OperationKey,
    pub intent: IntentDigest,
    pub attempt: u32,
    pub observation: WorkflowObservation,
    pub agent_chat_id: Option<ChatId>,
    pub admitted_turn_id: Option<String>,
    pub checkpoint: Option<String>,
    pub occurrence_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplayPrefix {
    pub intents: BTreeMap<OperationKey, IntentDigest>,
    pub journal: Vec<JournalEntry>,
}

pub struct EvaluationRequest<'a> {
    pub bundle: &'a Bundle,
    pub inputs: &'a WorkflowData,
    pub domain: Domain,
    pub prefix: &'a ReplayPrefix,
    pub limits: &'a Limits,
    pub interrupt: &'a Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvaluationStatus {
    Completed,
    Waiting,
    Failed,
    Unknown,
    Stopped,
    BudgetLimited,
    Error,
    Invalid,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Subscription {
    pub signal_id: String,
    pub subscribers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OperationRequest {
    pub kind: WorkflowOperationKind,
    pub action_id: String,
    pub occurrence: u32,
    pub data: WorkflowData,
    pub fork_source: Option<Checkpoint>,
    pub subscription: Option<Subscription>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub producer: OperationKey,
    pub signal_id: String,
    pub item_key: String,
    pub occurrence_id: String,
    pub subscriber: String,
    pub branch_path: Vec<String>,
    pub settled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedOperation {
    pub key: OperationKey,
    pub intent: IntentDigest,
    pub request: OperationRequest,
    pub accepts: Vec<WorkflowObservationKind>,
    pub next_attempt: u32,
    pub checkpoint: Option<Checkpoint>,
    pub delivery: Option<usize>,
    pub trace: WorkflowTraceOperation,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    pub bundle_digest: String,
    pub program: Option<WorkflowProgram>,
    pub status: EvaluationStatus,
    pub operations: Vec<EvaluatedOperation>,
    pub deliveries: Vec<Delivery>,
    pub applied: usize,
    pub diagnostics: Vec<WorkflowDiagnostic>,
    pub result: Option<Value>,
}

impl Evaluation {
    pub fn frontier(&self) -> impl Iterator<Item = &EvaluatedOperation> {
        self.operations
            .iter()
            .filter(|operation| operation.awaits())
    }
}

impl EvaluatedOperation {
    pub fn awaits(&self) -> bool {
        !self.accepts.is_empty()
            && matches!(
                self.trace.status,
                WorkflowOperationStatus::Pending
                    | WorkflowOperationStatus::Running
                    | WorkflowOperationStatus::Unknown
                    | WorkflowOperationStatus::Completed
            )
    }
}
