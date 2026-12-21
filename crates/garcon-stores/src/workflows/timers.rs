use garcon_contract::workflows::WorkflowData;
use garcon_js::clock::to_iso_string;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{
    errors::{FaultResult, invalid},
    limits::PAGE_SIZE,
    records::{JournalEventKind, PendingTimer, TimerFireOutcome, TimerIntent, TimerPage},
    store::{Int, append_event, rows},
};

pub(super) fn intent(data: &WorkflowData) -> FaultResult<TimerIntent> {
    let intent: TimerIntent = serde_json::from_value(serde_json::to_value(data)?)
        .map_err(|_| invalid("A timer requires only an integer dueAtMs."))?;
    if to_iso_string(intent.due_at_ms).is_err() {
        return Err(invalid(
            "The timer deadline is outside the supported UTC range.",
        ));
    }
    Ok(intent)
}

pub(super) fn register(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    intent: TimerIntent,
) -> FaultResult<()> {
    db.prepare_cached("INSERT INTO workflow_pending_timers VALUES (?, ?, ?)")?
        .execute(params![run_id, operation_id, intent.due_at_ms])?;
    Ok(())
}

pub(super) fn next_due(db: &Connection) -> FaultResult<Option<i64>> {
    Ok(db
        .prepare_cached("SELECT due_at_ms FROM workflow_pending_timers ORDER BY due_at_ms LIMIT 1")?
        .query_row([], |row| row.get(0))
        .optional()?)
}

pub(super) fn due(
    db: &Connection,
    through_ms: i64,
    after: Option<&PendingTimer>,
) -> FaultResult<TimerPage> {
    fn read_timer(row: &Row<'_>) -> rusqlite::Result<PendingTimer> {
        Ok(PendingTimer {
            run_id: row.get(0)?,
            operation_id: row.get(1)?,
            due_at_ms: row.get(2)?,
        })
    }
    let limit = PAGE_SIZE as i64 + 1;
    let mut items = if let Some(after) = after {
        rows(
            db,
            "SELECT run_id, operation_id, due_at_ms FROM workflow_pending_timers
             WHERE due_at_ms <= ? AND (due_at_ms, run_id, operation_id) > (?, ?, ?)
             ORDER BY due_at_ms, run_id, operation_id LIMIT ?",
            params![
                through_ms,
                after.due_at_ms,
                after.run_id,
                after.operation_id,
                limit
            ],
            read_timer,
        )?
    } else {
        rows(
            db,
            "SELECT run_id, operation_id, due_at_ms FROM workflow_pending_timers
             WHERE due_at_ms <= ? ORDER BY due_at_ms, run_id, operation_id LIMIT ?",
            params![through_ms, limit],
            read_timer,
        )?
    };
    let next_cursor = if items.len() > PAGE_SIZE {
        items.truncate(PAGE_SIZE);
        items.last().cloned()
    } else {
        None
    };
    Ok(TimerPage { items, next_cursor })
}

pub(super) fn fire(
    db: &Connection,
    run_id: &str,
    operation_id: &str,
    expected_due_at_ms: i64,
    now_ms: i64,
) -> FaultResult<TimerFireOutcome> {
    let pending = db
        .prepare_cached(
            "SELECT 1 FROM workflow_pending_timers AS timer
         JOIN execution_state AS run ON run.id = timer.run_id
         JOIN workflow_operations AS operation
           ON operation.run_id = timer.run_id AND operation.id = timer.operation_id
         WHERE timer.run_id = ? AND timer.operation_id = ? AND timer.due_at_ms = ?
           AND run.status = 'active' AND run.archived = 0
           AND operation.status = 'pending' AND operation.kind = 'timer'",
        )?
        .exists(params![run_id, operation_id, expected_due_at_ms])?;
    if !pending {
        return Ok(TimerFireOutcome::NotPending);
    }
    if now_ms < expected_due_at_ms {
        return Ok(TimerFireOutcome::NotDue);
    }
    let at = to_iso_string(now_ms)
        .map_err(|_| invalid("The wake time is outside the supported UTC range."))?;
    let (sequence, version) = append_event(
        db,
        run_id,
        &at,
        Some(operation_id),
        &JournalEventKind::TimerFired {
            operation_id: operation_id.into(),
            due_at_ms: expected_due_at_ms,
        },
        false,
    )?;
    db.prepare_cached(
        "UPDATE workflow_operations SET status = 'completed', result_sequence = ? WHERE run_id = ? AND id = ?",
    )?.execute(params![Int(sequence), run_id, operation_id])?;
    db.prepare_cached("DELETE FROM workflow_pending_timers WHERE run_id = ? AND operation_id = ?")?
        .execute([run_id, operation_id])?;
    Ok(TimerFireOutcome::Fired { version })
}
