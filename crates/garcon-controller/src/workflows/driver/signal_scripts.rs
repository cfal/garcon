use std::time::Duration;

use garcon_contract::{
    garcon_workflow_signal::{WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES, WORKFLOW_SIGNALS_PER_MESSAGE_MAX},
    script::{
        SCRIPT_MAX_EMITTED_BYTES, SCRIPT_VERSION, ScriptErrorCode, ScriptProfile, ScriptStepReply,
        ScriptStepRequest, script_encoded_len, script_fits_encoded,
    },
    script_result::ScriptResultStatus,
    workflows::WorkflowData,
};
use garcon_execution::managed_operation::{
    ManagedSignalScript,
    observer::{MAX_SIGNAL_BYTES_PER_TURN, MAX_SIGNALS_PER_TURN},
};
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    records::{SignalBatchItem, SignalBatchRequest, SignalOutcome},
};

use super::{
    WorkflowDriver,
    observe::{Intake, Recorded, Watched},
};

const SIGNAL_SCRIPT_DEADLINE: Duration = Duration::from_secs(3);

enum SignalResult {
    Ok,
    Error(&'static str),
    Unknown,
    Skip,
}

fn block_limit() -> String {
    format!(
        "A signal block is limited to {WORKFLOW_SIGNALS_PER_MESSAGE_MAX} signals of at most {WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES} bytes each, within {SCRIPT_MAX_EMITTED_BYTES} bytes."
    )
}

impl SignalResult {
    fn into_terminal(self) -> Option<(ScriptResultStatus, Option<String>)> {
        match self {
            Self::Ok => Some((ScriptResultStatus::Ok, None)),
            Self::Error(code) => Some((ScriptResultStatus::Error, Some(code.to_owned()))),
            Self::Unknown => Some((ScriptResultStatus::Unknown, None)),
            Self::Skip => None,
        }
    }
}

impl WorkflowDriver {
    pub(super) async fn accept_signal_script(
        &self,
        watched: &Watched,
        recorded: Recorded,
        intake: &mut Intake,
        occurrence: ManagedSignalScript,
    ) {
        let (key, activity) = if occurrence.turn == watched.turn {
            self.deps.managed.start_signal_script(&occurrence)
        } else {
            (None, None)
        };
        let result = self
            .evaluate_signal_script(watched, recorded, intake, &occurrence)
            .await;
        drop(activity);
        if let Some((status, code)) = result.into_terminal() {
            self.deps
                .managed
                .record_signal_script(
                    &occurrence,
                    key,
                    status,
                    code,
                    &watched.live.cancelling,
                    &self.cancel,
                )
                .await;
        }
    }

    async fn evaluate_signal_script(
        &self,
        watched: &Watched,
        recorded: Recorded,
        intake: &mut Intake,
        occurrence: &ManagedSignalScript,
    ) -> SignalResult {
        if occurrence.turn != watched.turn {
            return SignalResult::Skip;
        }
        if intake.invalid.is_some() || intake.gap {
            return SignalResult::Unknown;
        }
        let (Some(executor), Some(spec)) = (&watched.script_executor, &watched.intake) else {
            intake.gap = true;
            return SignalResult::Unknown;
        };
        if recorded == Recorded::Unknown || occurrence.executor_id != watched.executor_id {
            intake.gap = true;
            return SignalResult::Unknown;
        }
        let deadline = tokio::time::Instant::now() + SIGNAL_SCRIPT_DEADLINE;
        let ready = tokio::select! {
            biased;
            () = self.cancel.cancelled() => false,
            () = watched.live.cancelling.cancelled() => false,
            () = tokio::time::sleep_until(deadline) => false,
            ready = async {
                self.wait_signal_admission(watched, intake).await
                    && executor.ensure_ready(occurrence).await
                    && self.wait_signal_admission(watched, intake).await
                    && executor.is_current(occurrence)
            } => ready,
        };
        if !ready {
            intake.gap = true;
            return SignalResult::Unknown;
        }
        let source = match &occurrence.source {
            Ok(source) => source.clone(),
            Err(error) => {
                intake.invalid = Some(error.message().to_owned());
                return SignalResult::Error(error.code());
            }
        };
        let cancel = watched.live.cancelling.child_token();
        let reply = tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            () = cancel.cancelled() => None,
            () = tokio::time::sleep_until(deadline) => None,
            reply = executor.step(ScriptStepRequest {
                libraries: vec![],
                version: SCRIPT_VERSION,
                source,
                profile: ScriptProfile::EmitOnly,
                answers: Vec::new(),
            }, &cancel) => reply.ok(),
        };
        cancel.cancel();
        if !self.wait_signal_admission(watched, intake).await {
            return SignalResult::Unknown;
        }
        if !executor.is_current(occurrence) {
            intake.gap = true;
            return SignalResult::Unknown;
        }
        let items = match reply {
            Some(ScriptStepReply::Emitted { items }) => {
                if items.len() > WORKFLOW_SIGNALS_PER_MESSAGE_MAX
                    || !script_fits_encoded(&items, SCRIPT_MAX_EMITTED_BYTES)
                {
                    intake.invalid = Some(block_limit());
                    return SignalResult::Error("SIGNAL_LIMIT_EXCEEDED");
                }
                items
            }
            Some(ScriptStepReply::Failed {
                code: ScriptErrorCode::ResultTooLarge,
                ..
            }) => {
                intake.invalid = Some(block_limit());
                return SignalResult::Error("SIGNAL_LIMIT_EXCEEDED");
            }
            Some(ScriptStepReply::Failed { code, .. })
                if !matches!(
                    code,
                    ScriptErrorCode::DeadlineExceeded | ScriptErrorCode::Cancelled
                ) =>
            {
                intake.invalid =
                    Some("The producer's signal script did not evaluate successfully.".to_owned());
                return SignalResult::Error("SIGNAL_EVALUATION_FAILED");
            }
            _ => {
                intake.gap = true;
                return SignalResult::Unknown;
            }
        };
        if items.is_empty() {
            return SignalResult::Ok;
        }
        let Some(action) = spec.run.action(spec.action_index) else {
            intake.gap = true;
            return SignalResult::Unknown;
        };
        let mut batch = Vec::with_capacity(items.len());
        let mut bytes = 0;
        for item in items {
            let Ok(value) = serde_json::to_value(item.data) else {
                intake.invalid = Some("The producer emitted invalid signal data.".to_owned());
                return SignalResult::Error("SIGNAL_INVALID");
            };
            let serde_json::Value::Object(data) = value else {
                intake.invalid = Some("The producer emitted invalid signal data.".to_owned());
                return SignalResult::Error("SIGNAL_INVALID");
            };
            let data: WorkflowData = data.into_iter().collect();
            let Some(payload_bytes) = script_encoded_len(&data, WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES)
            else {
                intake.invalid = Some(format!(
                    "Each signal item is limited to {WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES} bytes of data."
                ));
                return SignalResult::Error("SIGNAL_LIMIT_EXCEEDED");
            };
            if item.name != spec.signal
                || garcon_workflows::check_signal(
                    &spec.run.snapshot.program,
                    &action.id,
                    &item.name,
                    &item.key,
                    &data,
                )
                .is_err()
            {
                intake.invalid = Some(
                    "The producer emitted a workflow signal that does not match its declaration."
                        .to_owned(),
                );
                return SignalResult::Error("SIGNAL_INVALID");
            }
            bytes += payload_bytes + item.name.len() + item.key.len();
            batch.push(SignalBatchItem {
                signal_id: item.name,
                item_key: item.key,
                data,
            });
        }
        if intake.items + batch.len() > MAX_SIGNALS_PER_TURN {
            intake.limit = Some(format!(
                "The producer's turn is limited to {MAX_SIGNALS_PER_TURN} signal items, so a later block was not recorded."
            ));
            intake.gap = true;
            return SignalResult::Unknown;
        }
        if intake.bytes + bytes > MAX_SIGNAL_BYTES_PER_TURN {
            intake.limit = Some(format!(
                "The producer's turn is limited to {MAX_SIGNAL_BYTES_PER_TURN} bytes of signal data, so a later block was not recorded."
            ));
            intake.gap = true;
            return SignalResult::Unknown;
        }
        intake.items += batch.len();
        intake.bytes += bytes;
        match self
            .deps
            .journal
            .record_signal_batch(SignalBatchRequest {
                run_id: watched.run_id.clone(),
                producer_operation_id: watched.operation_id.clone(),
                attempt: watched.number,
                items: batch,
            })
            .await
        {
            Ok(outcomes)
                if outcomes
                    .iter()
                    .any(|outcome| matches!(outcome, SignalOutcome::Recorded { .. })) =>
            {
                self.wake(&watched.run_id);
                SignalResult::Ok
            }
            Ok(_) => SignalResult::Ok,
            Err(error) => {
                if !self.wait_signal_admission(watched, intake).await {
                    return SignalResult::Unknown;
                }
                match error.kind {
                    WorkflowStoreErrorKind::Invalid | WorkflowStoreErrorKind::Conflict => {
                        intake.invalid = Some(
                            "The producer's signal batch conflicts with its declared intake or an accepted key."
                                .to_owned(),
                        );
                        SignalResult::Error("SIGNAL_INVALID")
                    }
                    WorkflowStoreErrorKind::LimitReached => {
                        intake.invalid = Some(error.message);
                        SignalResult::Error("SIGNAL_LIMIT_EXCEEDED")
                    }
                    _ => {
                        intake.gap = true;
                        SignalResult::Unknown
                    }
                }
            }
        }
    }
}
