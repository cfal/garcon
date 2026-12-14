use garcon_contract::workflows::{WorkflowDiagnostic, WorkflowSeverity};
use rusqlite::{Connection, params};

use super::{
    errors::FaultResult,
    records::{AttemptRef, RunStatus, RunTerminal},
    runs::{OUTSTANDING_UNKNOWN, fence_pending, run_state},
    store::{Int, rows},
};

#[derive(Clone, Copy)]
pub enum PrReviewFailure {
    PermissionTimeout,
    PermissionObservationLost,
    DetachedTurn,
    Interrupted,
}

impl PrReviewFailure {
    fn description(self) -> (&'static str, &'static str) {
        match self {
            Self::PermissionTimeout => (
                "pr-review-permission-timeout",
                "The pull request workflow turn timed out waiting for provider permission.",
            ),
            Self::PermissionObservationLost => (
                "pr-review-permission-observation-lost",
                "Provider permissions could no longer be tracked for this pull request workflow turn.",
            ),
            Self::DetachedTurn => (
                "pr-review-detached-agent",
                "Pull request workflows cannot use start_agent. Use a managed agent run or fork so permissions and completion can be observed.",
            ),
            Self::Interrupted => (
                "pr-review-interrupted",
                "The controller restarted before a pull request workflow turn settled. Its result cannot be published.",
            ),
        }
    }

    pub fn message(self) -> &'static str {
        self.description().1
    }

    fn diagnostic(self) -> WorkflowDiagnostic {
        let (code, message) = self.description();
        WorkflowDiagnostic {
            severity: WorkflowSeverity::Error,
            code: code.into(),
            message: message.into(),
            source: None,
        }
    }
}

pub(super) fn fail_turn(
    db: &Connection,
    attempt: &AttemptRef,
    failure: PrReviewFailure,
    now: &str,
) -> FaultResult<()> {
    let exact = db
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM workflow_attempts AS a
          JOIN workflow_runs AS r ON r.id = a.run_id
          WHERE a.run_id = ? AND a.operation_id = ? AND a.number = ?
            AND r.origin_kind = 'pullRequest' AND a.status IN ('claimed','unknown')
            AND a.chat_id = ? AND a.turn_id = ? AND a.executor_id = ?)",
        )?
        .query_row(
            params![
                attempt.run_id,
                attempt.operation_id,
                attempt.number,
                attempt.reservation.chat_id,
                attempt.reservation.turn_id,
                attempt.reservation.executor_id,
            ],
            |row| row.get::<_, bool>(0),
        )?;
    if exact {
        fail_run(db, &attempt.run_id, failure, now)?;
    }
    Ok(())
}

pub(super) fn fail_interrupted(db: &Connection, now: &str) -> FaultResult<()> {
    let runs = rows(
        db,
        &format!(
            "SELECT r.id FROM workflow_runs AS r
             WHERE r.origin_kind = 'pullRequest' AND r.archived = 0
               AND r.status IN ('active','blocked','completed')
               AND EXISTS(SELECT 1 FROM workflow_attempts
                 WHERE run_id = r.id AND executor_id IS NOT NULL AND {OUTSTANDING_UNKNOWN})"
        ),
        [],
        |row| row.get::<_, String>(0),
    )?;
    for run in runs {
        fail_run(db, &run, PrReviewFailure::Interrupted, now)?;
    }
    Ok(())
}

fn fail_run(db: &Connection, run_id: &str, failure: PrReviewFailure, now: &str) -> FaultResult<()> {
    let terminal = RunTerminal::Failed {
        diagnostic: failure.diagnostic(),
    };
    let encoded = serde_json::to_string(&terminal)?;
    if db.execute(
        "UPDATE workflow_runs SET status = 'failed', terminal_json = ?, updated_at = ?,
           journal_version = journal_version + 1, journal_bytes = journal_bytes + ?
         WHERE id = ? AND origin_kind = 'pullRequest' AND archived = 0
           AND status IN ('active','blocked','completed')",
        params![encoded, now, Int(encoded.len() as u64), run_id],
    )? != 0
    {
        fence_pending(db, run_id)?;
    }
    Ok(())
}

pub(super) fn blocks_trigger_claim(db: &Connection, run_id: &str) -> FaultResult<bool> {
    match run_state(db, run_id)?.status {
        RunStatus::Active | RunStatus::Blocked => Ok(true),
        _ => outstanding(db, run_id),
    }
}

pub(super) fn outstanding(db: &Connection, run_id: &str) -> FaultResult<bool> {
    Ok(db
        .prepare_cached(&format!(
        "SELECT EXISTS(SELECT 1 FROM workflow_attempts WHERE run_id = ?1 AND executor_id IS NOT NULL
            AND (status = 'claimed' OR (({OUTSTANDING_UNKNOWN}) AND
                (SELECT status FROM workflow_runs WHERE id = ?1) != 'abandoned')))",
    ))?
        .query_row([run_id], |row| row.get(0))?)
}

pub(super) fn is_pr_run(db: &Connection, run_id: &str) -> FaultResult<bool> {
    Ok(db
        .prepare_cached("SELECT origin_kind = 'pullRequest' FROM workflow_runs WHERE id = ?")?
        .query_row([run_id], |row| row.get(0))?)
}
