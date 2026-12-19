use std::collections::HashMap;

use garcon_contract::workflows::WorkflowOperationStatus;
use rusqlite::Connection;
use tokio_util::sync::CancellationToken;

use super::super::{codes::read_operation_status, errors::FaultResult, records::RunAttention};
use super::check_cancelled;

const UNKNOWN_BATCH_ROWS: usize = 256;

pub(super) const ATTENTION_STATUS_SQL: &str = "SELECT status, count(*)
     FROM workflow_operations
     WHERE run_id = ? AND status IN ('running','failed','unknown','budget-limited')
     GROUP BY status";

pub(super) const ATTENTION_DECISION_SQL: &str = "SELECT count(*)
     FROM workflow_operations INDEXED BY workflow_operations_status
     WHERE run_id = ? AND status = 'pending' AND kind = 'user_decision'";

pub(super) const CLAIMED_ATTEMPT_SQL: &str = "SELECT 1
     FROM workflow_attempts INDEXED BY workflow_attempts_claimed
     WHERE run_id = ? AND status = 'claimed'
     LIMIT 1";

pub(super) const UNKNOWN_ATTEMPTS_SQL: &str = "SELECT sequence, run_id
     FROM workflow_attempts INDEXED BY workflow_attempts_unknown
     WHERE status = 'unknown' AND late_outcome_json IS NULL AND sequence > ?
     ORDER BY sequence
     LIMIT ?";

pub(super) fn run_attention(db: &Connection, run_id: &str) -> FaultResult<RunAttention> {
    let mut attention = RunAttention::default();
    {
        let mut statement = db.prepare_cached(ATTENTION_STATUS_SQL)?;
        let mut counts = statement.query([run_id])?;
        while let Some(row) = counts.next()? {
            let count: u32 = row.get(1)?;
            match read_operation_status(row, 0)? {
                WorkflowOperationStatus::Running => attention.running = count,
                WorkflowOperationStatus::Failed => attention.failed = count,
                WorkflowOperationStatus::Unknown => attention.unknown = count,
                WorkflowOperationStatus::BudgetLimited => attention.budget_limited = count,
                _ => {}
            }
        }
    }
    attention.awaiting_decision = db
        .prepare_cached(ATTENTION_DECISION_SQL)?
        .query_row([run_id], |row| row.get(0))?;
    Ok(attention)
}

pub(super) fn has_claimed_attempt(db: &Connection, run_id: &str) -> FaultResult<bool> {
    Ok(db.prepare_cached(CLAIMED_ATTEMPT_SQL)?.exists([run_id])?)
}

pub(super) fn scan_unknown_attempts(
    db: &Connection,
    signal: &CancellationToken,
    positions: &mut HashMap<String, usize>,
    mut on_found: impl FnMut(usize),
) -> FaultResult<()> {
    if positions.is_empty() {
        return Ok(());
    }
    let mut statement = db.prepare_cached(UNKNOWN_ATTEMPTS_SQL)?;
    let mut after = 0i64;
    loop {
        check_cancelled(signal)?;
        let batch = statement
            .query_map([after, UNKNOWN_BATCH_ROWS as i64], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if batch.is_empty() {
            break;
        }
        let full = batch.len() == UNKNOWN_BATCH_ROWS;
        for (sequence, run_id) in batch {
            after = sequence;
            if let Some(index) = positions.remove(&run_id) {
                on_found(index);
            }
            if positions.is_empty() {
                return Ok(());
            }
        }
        if !full {
            break;
        }
    }
    Ok(())
}
