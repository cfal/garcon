use garcon_contract::workflows::WorkflowOperationStatus;
use rusqlite::Connection;

use super::super::{codes::read_operation_status, records::RunAttention};

pub(super) const ATTENTION_STATUS_SQL: &str = "SELECT status, count(*)
     FROM workflow_operations
     WHERE run_id = ? AND status IN ('running','failed','unknown','budget-limited')
     GROUP BY status";

pub(super) const ATTENTION_DECISION_SQL: &str = "SELECT count(*)
     FROM workflow_operations INDEXED BY workflow_operations_status
     WHERE run_id = ? AND status = 'pending' AND (kind = 'user_decision' OR id IN (SELECT operation_id FROM bypass_scopes WHERE approved=0))";

pub(in crate::workflows) fn run_attention(
    db: &Connection,
    run_id: &str,
) -> rusqlite::Result<RunAttention> {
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
