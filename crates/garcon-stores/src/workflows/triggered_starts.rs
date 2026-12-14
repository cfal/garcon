use garcon_contract::{
    chat_modes::PermissionMode,
    workflows::{WorkflowRunOrigin, workflow_json_digest},
};
use garcon_js::clock::{parse_iso_timestamp, to_iso_string};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{
    errors::{FaultResult, conflict, idempotency_conflict, invalid},
    receipts::{recorded, with_receipt},
    records::{Receipt, ReceiptKind, Receipted, RunSource, StartRunRequest, StartedRun},
    runs::insert_run,
    store::Changes,
    validation,
};

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct TriggeredStart(Option<StartedRun>);

impl Receipted for TriggeredStart {
    const KIND: ReceiptKind = ReceiptKind::StartTriggeredRun;
}

struct Identity {
    origin: WorkflowRunOrigin,
    key: String,
    receipt: Receipt,
}

impl Identity {
    fn new(
        receipt: &Receipt,
        definition_id: &str,
        revision: u32,
        mut origin: WorkflowRunOrigin,
    ) -> FaultResult<Self> {
        validation::receipt(receipt)?;
        validation::id("definitionId", definition_id)?;
        if revision == 0 {
            return Err(invalid("A trigger requires a published revision."));
        }
        let key = match &mut origin {
            WorkflowRunOrigin::Manual => {
                return Err(invalid("A trigger requires an automatic run origin."));
            }
            WorkflowRunOrigin::Schedule {
                schedule_id,
                slot_utc,
            } => {
                validation::id("scheduleId", schedule_id)?;
                validation::id("slotUtc", slot_utc)?;
                *slot_utc = parse_iso_timestamp(slot_utc)
                    .and_then(|instant| to_iso_string(instant).ok())
                    .ok_or_else(|| invalid("The schedule slot must be a valid UTC instant."))?;
                json!(["schedule", schedule_id, definition_id, revision, slot_utc])
            }
            WorkflowRunOrigin::PullRequest {
                trigger_id,
                claim_id,
                repo_id,
                pr_number,
                observed_head,
            } => {
                validation::id("triggerId", trigger_id)?;
                validation::id("claimId", claim_id)?;
                validation::id("repoId", repo_id)?;
                if *pr_number == 0
                    || !matches!(observed_head.len(), 40 | 64)
                    || !observed_head.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err(invalid(
                        "A pull request origin requires a positive number and full head hash.",
                    ));
                }
                observed_head.make_ascii_lowercase();
                json!(["pullRequest", trigger_id, repo_id, pr_number, observed_head])
            }
        };
        let receipt = Receipt {
            intent_digest: workflow_json_digest(json!([
                receipt.actor,
                receipt.operation_id,
                receipt.intent_digest,
                definition_id,
                revision,
                origin
            ])),
            ..receipt.clone()
        };
        Ok(Self {
            origin,
            key: workflow_json_digest(key),
            receipt,
        })
    }

    fn recorded(&self, db: &Connection) -> FaultResult<Option<TriggeredStart>> {
        if let Some(result) = recorded::<TriggeredStart>(db, &self.receipt)? {
            return Ok(Some(result));
        }
        let stored: Option<(String, StartedRun)> = db.prepare_cached(
            "SELECT intent_digest, result_json FROM workflow_triggered_starts WHERE start_key = ?",
        )?.query_row([&self.key], |row| Ok((row.get(0)?, super::store::json_column(row, 1)?))).optional()?;
        match stored {
            Some((intent, started)) if intent == self.receipt.intent_digest => {
                Ok(Some(TriggeredStart(Some(started))))
            }
            Some(_) => Err(idempotency_conflict()),
            None => Ok(None),
        }
    }
}

pub(super) fn recorded_start(
    db: &Connection,
    receipt: &Receipt,
    definition_id: &str,
    revision: u32,
    origin: WorkflowRunOrigin,
) -> FaultResult<Option<StartedRun>> {
    match Identity::new(receipt, definition_id, revision, origin)?.recorded(db)? {
        Some(TriggeredStart(Some(started))) => Ok(Some(started)),
        Some(TriggeredStart(None)) => Err(admission_closed()),
        None => Ok(None),
    }
}

pub(super) fn close_start(
    db: &Connection,
    receipt: &Receipt,
    definition_id: &str,
    revision: u32,
    origin: WorkflowRunOrigin,
) -> FaultResult<Option<StartedRun>> {
    let identity = Identity::new(receipt, definition_id, revision, origin)?;
    if let Some(TriggeredStart(outcome)) = identity.recorded(db)? {
        return Ok(outcome);
    }
    let TriggeredStart(outcome) = with_receipt(db, &identity.receipt, || Ok(TriggeredStart(None)))?;
    Ok(outcome)
}

fn admission_closed() -> super::errors::Fault {
    conflict("Workflow trigger admission was permanently closed for this receipt.")
}

pub(super) fn check_admission(signal: &CancellationToken) -> FaultResult<()> {
    if signal.is_cancelled() {
        return Err(conflict("Workflow trigger admission was revoked."));
    }
    Ok(())
}

pub(super) fn start(
    db: &Connection,
    changes: &mut Changes,
    request: &StartRunRequest,
    origin: WorkflowRunOrigin,
    signal: CancellationToken,
    now: &str,
) -> FaultResult<StartedRun> {
    let RunSource::Published {
        definition_id,
        revision,
    } = &request.source
    else {
        return Err(invalid("A trigger cannot start a draft workflow."));
    };
    let identity = Identity::new(&request.receipt, definition_id, *revision, origin)?;
    if let Some(TriggeredStart(outcome)) = identity.recorded(db)? {
        return outcome.ok_or_else(admission_closed);
    }
    check_admission(&signal)?;
    let snapshot = &request.snapshot;
    if snapshot.consent.confirmed_by != request.receipt.actor
        || snapshot.consent.bypass_confirmed
        || snapshot.program.actions.iter().any(|action| {
            matches!(
                action.settings.permission_mode,
                Some(PermissionMode::ManualBypass | PermissionMode::BypassPermissions)
            )
        })
    {
        return Err(invalid(
            "A trigger requires matching consent without permission bypass.",
        ));
    }
    let TriggeredStart(started) = with_receipt(db, &identity.receipt, || {
        let started = insert_run(db, changes, request, &identity.origin, now)?;
        db.prepare_cached("INSERT INTO workflow_triggered_starts VALUES (?, ?, ?, ?)")?
            .execute(params![
                identity.key,
                started.run_id,
                identity.receipt.intent_digest,
                serde_json::to_string(&started)?
            ])?;
        Ok(TriggeredStart(Some(started)))
    })?;
    changes.require_trigger_admission(signal);
    started.ok_or_else(admission_closed)
}
