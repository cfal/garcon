use super::*;
use garcon_contract::workflow_workspace::WorkflowChatAddress;
use garcon_contract::workflows::WorkflowTurnDisposition;

impl Engine {
    fn validate_submission(
        &self,
        index: usize,
        entry: &JournalEntry,
        chat: &str,
        turn: &str,
        kind: WorkflowTurnKind,
        delivery: WorkflowDelivery,
    ) -> Result<(), Rejection> {
        let op = &self.ops[index];
        let resume = op.request.kind == WorkflowOperationKind::ResumeAgent;
        let shell = self.program.actions.iter().any(|a| {
            a.id == op.request.action_id
                && a.kind == garcon_contract::workflows::WorkflowActionKind::Shell
        });
        let valid_chat = match (&self.domain, WorkflowChatAddress::parse(chat)) {
            (Domain::Live { .. }, Some(WorkflowChatAddress::Chat(_))) => true,
            (Domain::Simulation, Some(WorkflowChatAddress::Simulated(_))) => true,
            (Domain::Simulation, Some(WorkflowChatAddress::Chat(_))) => resume,
            _ => false,
        };
        if !valid_chat
            || shell != (kind == WorkflowTurnKind::Shell)
            || turn.trim().is_empty()
            || (resume && op.request.data.get("chat_id").and_then(Value::as_str) != Some(chat))
            || (delivery == WorkflowDelivery::Steered
                && (!resume
                    || op.turn.as_ref().is_some_and(|previous| {
                        previous.result.delivery() == WorkflowDelivery::Started
                    })
                    || op.request.data.get("allow_steer") != Some(&Value::Bool(true))))
            || entry
                .agent_chat_id
                .as_ref()
                .is_some_and(|id| id.as_str() != chat)
            || entry
                .admitted_turn_id
                .as_deref()
                .is_some_and(|id| id != turn)
        {
            return Err(Rejection::observation(
                "Submission does not match the requested turn.",
            ));
        }
        Ok(())
    }
    fn issue_turn(&mut self, chat: &str, turn: &str) {
        if let Some(id) = SimulatedChatId::parse(chat) {
            self.host.issue_simulated_chat(id, Some(turn.to_owned()))
        }
    }
    pub(super) fn receipt(
        &mut self,
        index: usize,
        entry: &JournalEntry,
        r: WorkflowTurnReceipt,
    ) -> Result<(), Rejection> {
        self.validate_submission(index, entry, &r.chat_id, &r.turn_id, r.kind, r.delivery)?;
        if r.receipt_id.trim().is_empty()
            || self.host.receipts.contains_key(&r.receipt_id)
            || entry.checkpoint.is_some()
            || !script_fits_encoded(&r, self.limits.max_value_bytes)
        {
            return Err(Rejection::observation("Invalid or duplicate receipt."));
        }
        if !self.charge_trace(&r, 0) {
            return Ok(());
        }
        self.issue_turn(&r.chat_id, &r.turn_id);
        self.host.receipts.insert(r.receipt_id.clone(), r.clone());
        let value = crate::records::python(json!(r));
        self.ops[index].receipt = Some(r);
        self.complete_host_operation(index, entry.attempt, value)
    }
    pub(super) fn turn(
        &mut self,
        index: usize,
        entry: &JournalEntry,
        result: WorkflowTurnResult,
    ) -> Result<(), Rejection> {
        let op = &self.ops[index];
        let status = result.status();
        let data = &op.request.data;
        let invalid = || Rejection::observation("Invalid turn observation or mismatched receipt.");
        if !result.is_valid() || !script_fits_encoded(&result, self.limits.max_value_bytes) {
            return Err(invalid());
        }
        if op.status == WorkflowOperationStatus::Unknown
            && let Some(ObservedTurn {
                attempt,
                result: previous,
            }) = &op.turn
            && *attempt == entry.attempt
            && (previous.chat_id() != result.chat_id()
                || previous.turn_id() != result.turn_id()
                || previous.kind() != result.kind()
                || previous.delivery() != result.delivery())
        {
            return Err(invalid());
        }
        if op.request.kind == WorkflowOperationKind::GetTurn {
            let receipt = data
                .get("receipt")
                .and_then(|r| r.get("receiptId"))
                .and_then(Value::as_str)
                .and_then(|id| self.host.receipts.get(id))
                .ok_or_else(invalid)?;
            if !result.matches_receipt(receipt) {
                return Err(invalid());
            }
        } else {
            self.validate_submission(
                index,
                entry,
                result.chat_id(),
                result.turn_id(),
                result.kind(),
                result.delivery(),
            )?;
        }
        if status == WorkflowTurnStatus::Running && data.get("wait") != Some(&Value::Bool(false)) {
            return Err(invalid());
        }
        let point = match &result {
            WorkflowTurnResult::Chat { checkpoint, .. } => checkpoint.clone(),
            _ => None,
        };
        if entry.checkpoint.is_some()
            && (self.domain == Domain::Simulation || entry.checkpoint != point)
        {
            return Err(invalid());
        }
        let checked = data.get("check") != Some(&Value::Bool(false));
        let mut value = crate::records::python(json!(result));
        let id = op.id.clone();
        if let Some(past) = self
            .ops
            .iter()
            .filter_map(|o| o.turn.as_ref().map(|turn| &turn.result))
            .find(|t| {
                t.chat_id() == result.chat_id()
                    && t.turn_id() == result.turn_id()
                    && !matches!(
                        t.status(),
                        WorkflowTurnStatus::Running | WorkflowTurnStatus::Unknown
                    )
            })
        {
            let mut previous = crate::records::python(json!(past));
            previous["delivery"] = value["delivery"].clone();
            if previous != value {
                return Err(Rejection::observation(
                    "Conflicting observations of a settled turn.",
                ));
            }
        }
        if !self.charge_trace(&result, 0) {
            return Ok(());
        }
        self.issue_turn(result.chat_id(), result.turn_id());
        self.ops[index].turn = Some(ObservedTurn {
            attempt: entry.attempt,
            result: result.clone(),
        });
        let problem = match status.disposition(checked) {
            WorkflowTurnDisposition::Return => None,
            WorkflowTurnDisposition::Failed => Some(WorkflowOperationStatus::Failed),
            WorkflowTurnDisposition::Unknown => Some(WorkflowOperationStatus::Unknown),
        };
        if let Some(problem) = problem {
            self.settle_problem(
                index,
                entry.attempt,
                problem,
                result.error().ok_or_else(invalid)?,
            );
            return Ok(());
        }
        if let Some(reference) = point {
            value["checkpoint"] = Value::String(id);
            let origin = match &self.domain {
                Domain::Simulation => CheckpointOrigin::Simulated,
                Domain::Live { run_id, .. } => CheckpointOrigin::Live {
                    run_id: run_id.clone(),
                    reference,
                },
            };
            self.complete_with_checkpoint(
                index,
                entry.attempt,
                value,
                self.ops[index].request.action_id.clone(),
                origin,
            )
        } else {
            self.complete_host_operation(index, entry.attempt, value)
        }
    }
}
