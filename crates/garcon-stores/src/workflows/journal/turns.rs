use super::super::limits::{MAX_PAYLOAD_BYTES, MAX_RUN_TURN_OBSERVATIONS, MAX_TURN_EVIDENCE_BYTES};
use super::*;
use garcon_contract::workflows::{
    WorkflowDelivery, WorkflowSettings, WorkflowTurnKind, WorkflowTurnReceipt as Receipt,
    WorkflowTurnResult as ResultRecord, WorkflowTurnStatus,
};

type Key<'a> = (&'a str, &'a str, u32);

fn key(a: &AttemptRef) -> Key<'_> {
    (&a.run_id, &a.operation_id, a.number)
}

fn claimed(db: &Connection, a: &AttemptRef) -> FaultResult<()> {
    run_state(db, &a.run_id)?.require_admitting()?;
    if attempt_state(db, &a.run_id, &a.operation_id, a.number)? != AttemptStatus::Claimed
        || attempt_reservation(db, key(a))?.1 != a.reservation
    {
        return Err(conflict("Expected the current claimed reservation."));
    }
    Ok(())
}

pub(crate) fn reserve(db: &Connection, a: &AttemptRef) -> FaultResult<()> {
    claimed(db, a)?;
    if !operation_state(db, &a.run_id, &a.operation_id)?
        .kind
        .launches()
    {
        return Err(invalid("Only launches can reserve observations."));
    }
    let (reserved, subscribers, pending, stored) = db.prepare_cached(
        "WITH unresolved AS MATERIALIZED (
             SELECT chat_id,turn_id FROM turn_evidence INDEXED BY unresolved_turns
             WHERE outcome IS NULL OR uncertain=1
         )
         SELECT (SELECT count(*) FROM workflow_attempts INDEXED BY unconfirmed_turns
                 WHERE turn_reserved=1 AND receipt_json IS NULL AND status IN ('claimed','unknown')),
                (SELECT count(*) FROM unresolved t CROSS JOIN workflow_attempts a INDEXED BY turn_subscribers
                 WHERE a.chat_id=t.chat_id AND a.accepted_turn=t.turn_id),
                (SELECT count(*) FROM unresolved), settled_turn_bytes
         FROM execution_state WHERE id=?"
    )?.query_row([&a.run_id], |row| Ok((uint(row,0)?,uint(row,1)?,uint(row,2)?,uint(row,3)?)))?;
    let reserved_bytes = (reserved + pending + 1) * MAX_PAYLOAD_BYTES as u64;
    if reserved + subscribers >= MAX_RUN_TURN_OBSERVATIONS as u64
        || stored + reserved_bytes > MAX_TURN_EVIDENCE_BYTES as u64
    {
        return Err(limit_reached("The run has no available turn observations."));
    }
    let changed = db.execute(
        "UPDATE workflow_attempts SET turn_reserved=1 WHERE operation_id=? AND number=? AND turn_reserved=0",
        params![a.operation_id, a.number],
    )?;
    if changed == 0 {
        return Err(conflict("The attempt already reserved an observation."));
    }
    Ok(())
}

pub(crate) fn settings(db: &Connection, a: &AttemptRef, s: &WorkflowSettings) -> FaultResult<()> {
    claimed(db, a)?;
    let (prior, reserved):(Option<WorkflowSettings>,bool)=db.query_row(
        "SELECT settings_json,turn_reserved FROM workflow_attempts WHERE operation_id=? AND number=?",
        params![a.operation_id,a.number],
        |r|Ok((optional_json_column(r,0)?,r.get(1)?)),
    )?;
    if let Some(mut captured) = prior {
        if reserved
            || operation_state(db, &a.run_id, &a.operation_id)?.kind
                != WorkflowOperationKind::ResumeAgent
        {
            return Err(conflict("Launch settings are already recorded."));
        }
        if captured.provider_revision.is_none() {
            captured.provider_revision = s.provider_revision;
        }
        if &captured != s {
            return Err(conflict("The captured resume settings changed."));
        }
    }
    db.execute(
        "UPDATE workflow_attempts SET settings_json=? WHERE operation_id=? AND number=?",
        params![
            validation::payload("settings", s)?,
            a.operation_id,
            a.number
        ],
    )?;
    Ok(())
}

pub(crate) fn owned(db: &Connection, chat: &str) -> FaultResult<Option<WorkflowSettings>> {
    Ok(db
        .query_row(
            "SELECT settings_json FROM workflow_attempts a JOIN workflow_operations o ON
         o.id=a.operation_id WHERE a.chat_id=? AND a.chat_confirmed=1 AND o.kind IN
         ('agent','start-agent','shell','fork') AND settings_json IS NOT NULL ORDER BY
         a.sequence LIMIT 1",
            [chat],
            |row| json_column(row, 0),
        )
        .optional()?)
}

pub(crate) fn confirm(db: &Connection, a: &AttemptRef, r: &Receipt, now: &str) -> FaultResult<()> {
    let (linked, res) = attempt_reservation(db, key(a))?;
    let kind = operation_state(db, &a.run_id, &a.operation_id)?.kind;
    validation::id("turnId", &r.turn_id)?;
    if (r.kind == WorkflowTurnKind::Shell && r.delivery == WorkflowDelivery::Steered)
        || !linked
        || res.chat_id.as_ref() != Some(&r.chat_id)
        || res.request_id != r.receipt_id
        || res.executor_id != a.reservation.executor_id
        || (r.delivery == WorkflowDelivery::Started && r.turn_id != res.turn_id)
        || (r.delivery == WorkflowDelivery::Steered && kind != WorkflowOperationKind::ResumeAgent)
        || (kind == WorkflowOperationKind::Shell && r.kind != WorkflowTurnKind::Shell)
        || (kind == WorkflowOperationKind::Agent && r.kind != WorkflowTurnKind::Chat)
    {
        return Err(invalid("Receipt does not match the linked submission."));
    }
    if let Some(existing) = confirmed(db, key(a))? {
        return if existing == *r {
            Ok(())
        } else {
            Err(conflict("The submission already has a different receipt."))
        };
    }
    if attempt_state(db, &a.run_id, &a.operation_id, a.number)? == AttemptStatus::Failed {
        return Err(conflict("A refused attempt cannot receive a receipt."));
    }
    if let Some(other) = lookup(db, &r.chat_id, &r.turn_id)?
        && (other.kind != r.kind
            || (r.delivery == WorkflowDelivery::Started
                && other.delivery == WorkflowDelivery::Started))
    {
        return Err(conflict("Inconsistent shared turn."));
    }
    if db.execute(
        "UPDATE workflow_attempts SET receipt_json=?,accepted_turn=? WHERE operation_id=? AND
         number=? AND turn_reserved=1",
        params![
            validation::payload("receipt", r)?,
            r.turn_id,
            a.operation_id,
            a.number
        ],
    )? != 1
    {
        return Err(conflict("The observation was not reserved."));
    }
    db.execute(
        "INSERT OR IGNORE INTO turn_evidence(chat_id,turn_id) VALUES (?,?)",
        [&r.chat_id, &r.turn_id],
    )?;
    append_event(
        db,
        &a.run_id,
        now,
        Some(&a.operation_id),
        &JournalEventKind::TurnConfirmed {
            operation_id: a.operation_id.clone(),
            attempt: a.number,
            receipt: r.clone(),
        },
        false,
    )?;
    let status = run_state(db, &a.run_id)?.status;
    if matches!(
        status,
        RunStatus::Stopped | RunStatus::Abandoned | RunStatus::Completed | RunStatus::Failed
    ) {
        detach(db, &a.run_id, status, now)?;
    }
    Ok(())
}

pub(crate) fn detach(db: &Connection, run: &str, status: RunStatus, now: &str) -> FaultResult<()> {
    if matches!(status, RunStatus::Stopped | RunStatus::Abandoned) {
        let waits=rows(db,"SELECT operation_id,number FROM workflow_attempts
            WHERE run_id=? AND status='claimed' AND json_extract(receipt_json,'$.delivery')='steered'",
            [run],|r|Ok((r.get::<_,String>(0)?,r.get::<_,u32>(1)?)))?;
        for (id, number) in waits {
            finish_attempt(db, (run, &id, number), AttemptStatus::Succeeded, None, now)?;
            set_operation_status(db, run, &id, WorkflowOperationStatus::Stopped)?;
        }
    }
    db.execute(
        "UPDATE turn_evidence SET detached=NOT EXISTS(
            SELECT 1 FROM workflow_attempts a WHERE a.chat_id=turn_evidence.chat_id
            AND a.accepted_turn=turn_evidence.turn_id
            AND (a.status='claimed' OR (? AND json_extract(a.receipt_json,'$.delivery')='started')))
         WHERE outcome IS NULL",
        [status == RunStatus::Stopped],
    )?;
    db.execute("INSERT OR IGNORE INTO changed_attempts VALUES (?)", [run])?;
    Ok(())
}

fn lookup(db: &Connection, chat: &str, turn: &str) -> FaultResult<Option<Receipt>> {
    Ok(db
        .query_row(
            "SELECT receipt_json FROM workflow_attempts WHERE chat_id=? AND accepted_turn=? ORDER
         BY json_extract(receipt_json,'$.delivery') LIMIT 1",
            [chat, turn],
            |r| json_column(r, 0),
        )
        .optional()?)
}

pub(super) fn confirmed(db: &Connection, k: Key<'_>) -> FaultResult<Option<Receipt>> {
    Ok(db.query_row(
        "SELECT receipt_json FROM workflow_attempts WHERE run_id=? AND operation_id=? AND number=?",
        k,
        |r| optional_json_column(r, 0),
    )?)
}

pub(crate) fn cancellation_targets(db: &Connection) -> FaultResult<Vec<Receipt>> {
    rows(db,
        "SELECT a.receipt_json FROM turn_evidence t INDEXED BY unresolved_turns
         CROSS JOIN workflow_attempts a INDEXED BY turn_subscribers
         WHERE t.outcome IS NULL AND t.chat_id=a.chat_id AND t.turn_id=a.accepted_turn
           AND json_extract(a.receipt_json,'$.delivery')='started'
           AND EXISTS(SELECT 1 FROM execution_state WHERE archived=0 AND status IN ('stopped','abandoned'))
         ORDER BY a.sequence",
        [],|r|json_column(r,0))
}

pub(crate) fn pending(db: &Connection) -> FaultResult<Vec<Receipt>> {
    rows(
        db,
        "SELECT a.receipt_json FROM turn_evidence t INDEXED BY unresolved_turns
         CROSS JOIN workflow_attempts a INDEXED BY turn_subscribers
         WHERE t.outcome IS NULL AND t.detached=0 AND t.chat_id=a.chat_id
           AND t.turn_id=a.accepted_turn ORDER BY a.sequence",
        [],
        |r| json_column(r, 0),
    )
}

fn identity(db: &Connection, r: &Receipt) -> FaultResult<(String, u32, String)> {
    db.query_row(
        "SELECT operation_id,number,executor_id FROM workflow_attempts WHERE turn_reserved=1
         AND request_id=? AND receipt_json=?",
        params![r.receipt_id, serde_json::to_string(r)?],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()?
    .ok_or_else(|| invalid("Expected an exact confirmed receipt from this run."))
}

pub(crate) fn read(db: &Connection, r: &Receipt) -> FaultResult<Option<ResultRecord>> {
    identity(db, r)?;
    let mut result: Option<ResultRecord> = db.query_row(
        "SELECT outcome FROM turn_evidence WHERE chat_id=? AND turn_id=?",
        [&r.chat_id, &r.turn_id],
        |row| optional_json_column(row, 0),
    )?;
    if let Some(ResultRecord::Chat { delivery, .. } | ResultRecord::Shell { delivery, .. }) =
        &mut result
    {
        *delivery = r.delivery;
    }
    Ok(result)
}

pub(crate) fn save(
    db: &Connection,
    changes: &mut Changes,
    run: &str,
    r: &Receipt,
    mut result: ResultRecord,
    capture: Option<&CheckpointCapture>,
    now: &str,
) -> FaultResult<ResultRecord> {
    if !result.is_valid()
        || !result.matches_receipt(r)
        || result.status() == WorkflowTurnStatus::Running
    {
        return Err(invalid("Expected a terminal outcome for this receipt."));
    }
    let (op, n, executor) = identity(db, r)?;
    if let Some(saved) = read(db, r)?
        && saved.status() != WorkflowTurnStatus::Unknown
    {
        return Ok(saved);
    }
    if let ResultRecord::Chat {
        checkpoint, status, ..
    } = &mut result
    {
        if checkpoint.is_some() {
            return Err(invalid("Checkpoint identities are minted by the run."));
        }
        if let Some(c) = capture {
            if *status != WorkflowTurnStatus::Completed {
                return Err(invalid("Only completed turns have checkpoints."));
            }
            if c.chat_id != r.chat_id || c.source_turn_id != r.turn_id || c.executor_id != executor
            {
                return Err(invalid("Checkpoint does not match the observed turn."));
            }
            let target = SettlementTarget {
                key: (run, &op, n),
                kind: operation_state(db, run, &op)?.kind,
                fenced: false,
            };
            *checkpoint = Some(mint_checkpoint(db, changes, &target, c)?);
        }
    } else if capture.is_some() {
        return Err(invalid("Shell turns have no chat checkpoint."));
    }
    db.execute("INSERT OR IGNORE INTO changed_attempts VALUES (?)", [run])?;
    let encoded = validation::payload("turn", &result)?;
    db.execute(
        "UPDATE turn_evidence SET outcome=?,uncertain=? WHERE chat_id=? AND turn_id=?",
        params![
            encoded,
            result.status() == WorkflowTurnStatus::Unknown,
            r.chat_id,
            r.turn_id
        ],
    )?;
    if result.status() != WorkflowTurnStatus::Unknown {
        db.execute(
            "UPDATE execution_state SET settled_turn_bytes=settled_turn_bytes+? WHERE id=?",
            params![Int(encoded.len() as u64), run],
        )?;
        reconcile_reads(db, changes, run, r, now)?;
    }
    Ok(result)
}

fn reconcile_reads(
    db: &Connection,
    changes: &mut Changes,
    run: &str,
    receipt: &Receipt,
    now: &str,
) -> FaultResult<()> {
    let reads=rows(db,
        "SELECT o.id,a.number FROM workflow_operations o
         JOIN workflow_attempts a ON a.run_id=o.run_id AND a.operation_id=o.id AND a.number=o.attempts
         WHERE o.run_id=? AND o.kind='get_turn' AND o.status='unknown'
           AND a.status='unknown' AND a.late_outcome_json IS NULL
           AND coalesce(json_extract(o.data_json,'$.check'),1)=1
           AND json_extract(o.data_json,'$.receipt.chatId')=?
           AND json_extract(o.data_json,'$.receipt.turnId')=?
         ORDER BY o.ordinal",
        params![run,receipt.chat_id,receipt.turn_id],
        |row|Ok((row.get::<_,String>(0)?,row.get::<_,u32>(1)?))
    )?;
    for (operation_id, attempt) in reads {
        let reader = read_receipt(db, (run, &operation_id, attempt))?;
        let Some(result) = read(db, &reader)? else {
            continue;
        };
        let settlement = match result.status() {
            WorkflowTurnStatus::Completed => Settlement::Succeeded {
                result: serde_json::to_value(result)?,
                checkpoint: None,
            },
            WorkflowTurnStatus::Failed | WorkflowTurnStatus::Interrupted => Settlement::Failed {
                reason: result
                    .error()
                    .filter(|message| validation::reason(message).is_ok())
                    .unwrap_or("The turn did not complete.")
                    .to_owned(),
            },
            WorkflowTurnStatus::Running | WorkflowTurnStatus::Unknown => continue,
        };
        reconcile(
            db,
            changes,
            &ReconcileRequest {
                run_id: run.to_owned(),
                operation_id,
                attempt,
                settlement,
            },
            now,
        )?;
    }
    Ok(())
}

pub(crate) fn recover(db: &Connection) -> FaultResult<()> {
    db.execute(
        "INSERT OR IGNORE INTO changed_attempts SELECT id FROM execution_state",
        [],
    )?;
    for r in pending(db)? {
        let chat_id = r.chat_id;
        let turn_id = r.turn_id;
        let delivery = r.delivery;
        let status = WorkflowTurnStatus::Unknown;
        let error = Some("The controller restarted before saving the turn outcome.".into());
        let result = match r.kind {
            WorkflowTurnKind::Chat => ResultRecord::Chat {
                chat_id,
                turn_id,
                delivery,
                status,
                error,
                text: None,
                checkpoint: None,
            },
            WorkflowTurnKind::Shell => ResultRecord::Shell {
                chat_id,
                turn_id,
                delivery,
                status,
                error,
                exit_code: None,
                output: None,
                complete: None,
            },
        };
        db.execute(
            "UPDATE turn_evidence SET outcome=?,uncertain=1 WHERE chat_id=? AND turn_id=? AND
         outcome IS NULL",
            params![
                serde_json::to_string(&result)?,
                result.chat_id(),
                result.turn_id()
            ],
        )?;
    }
    Ok(())
}

fn read_receipt(db: &Connection, k: Key<'_>) -> FaultResult<Receipt> {
    Ok(db.query_row(
        "SELECT json_extract(data_json,'$.receipt') FROM workflow_operations WHERE run_id=?
         AND id=?",
        [k.0, k.1],
        |row| json_column(row, 0),
    )?)
}

pub(super) fn observation(
    db: &Connection,
    k: Key<'_>,
    kind: WorkflowOperationKind,
) -> FaultResult<Option<ResultRecord>> {
    let receipt = if kind == WorkflowOperationKind::GetTurn {
        Some(read_receipt(db, k)?)
    } else {
        confirmed(db, k)?
    };
    match receipt {
        Some(r) => read(db, &r),
        None => Ok(None),
    }
}

pub(crate) fn request(
    db: &Connection,
    run: &str,
    op: &str,
    s: &WorkflowSettings,
) -> FaultResult<()> {
    run_state(db, run)?.require_admitting()?;
    let operation = operation_state(db, run, op)?;
    if operation.status != WorkflowOperationStatus::Pending
        || !operation.kind.launches()
        || !db.query_row(
            "SELECT origin_kind='manual' FROM execution_state WHERE id=?",
            [run],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(conflict("Only pending manual launches can request bypass."));
    }
    let settings = validation::payload("settings", s)?;
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM bypass_scopes WHERE settings=? AND (approved=1 OR operation_id=?))",
        params![settings,op],|row|row.get::<_,bool>(0)
    )? {
        return Ok(());
    }
    if db.execute(
        "INSERT OR IGNORE INTO bypass_scopes(operation_id,settings) VALUES (?,?)",
        params![op, settings],
    )? == 0
    {
        return Err(conflict("This operation already requested bypass."));
    }
    db.execute(
        "UPDATE execution_state SET journal_version=journal_version+1 WHERE id=?",
        [run],
    )?;
    Ok(())
}

pub(super) fn approve(db: &Connection, req: &DecideRequest, now: &str) -> FaultResult<Decided> {
    if !req.choice_id.is_empty()
        || !req.fields.is_empty()
        || operation_state(db, &req.run_id, &req.operation_id)?.status
            != WorkflowOperationStatus::Pending
    {
        return Err(invalid("Expected a pending bypass decision."));
    }
    let settings = db
        .query_row(
            "UPDATE bypass_scopes SET approved=1
            WHERE operation_id=? AND approved=0 RETURNING settings",
            [&req.operation_id],
            |r| json_column(r, 0),
        )
        .optional()?
        .ok_or_else(|| conflict("No pending bypass request."))?;
    if req.bypass_settings.as_ref() != Some(&settings) {
        return Err(conflict("The bypass settings changed."));
    }
    db.execute(
        "DELETE FROM bypass_scopes WHERE approved=0 AND settings=?",
        [serde_json::to_string(&settings)?],
    )?;
    let (sequence, version) = append_event(
        db,
        &req.run_id,
        now,
        Some(&req.operation_id),
        &JournalEventKind::BypassApproved {
            operation_id: req.operation_id.clone(),
            actor: req.receipt.actor.clone(),
            settings,
        },
        true,
    )?;
    Ok(Decided { sequence, version })
}

pub(super) fn validate_success(
    db: &Connection,
    k: Key<'_>,
    kind: WorkflowOperationKind,
    value: &serde_json::Value,
    checkpoint: Option<&CheckpointCapture>,
) -> FaultResult<()> {
    let confirmed = confirmed(db, k)?;
    if confirmed.is_none()
        && !matches!(
            kind,
            WorkflowOperationKind::StartAgent
                | WorkflowOperationKind::ResumeAgent
                | WorkflowOperationKind::GetTurn
        )
    {
        return Ok(());
    }
    if checkpoint.is_some() {
        return Err(invalid(
            "Turn checkpoints must be recorded with the outcome.",
        ));
    }
    if let Ok(receipt) = serde_json::from_value::<Receipt>(value.clone()) {
        if confirmed.as_ref() == Some(&receipt) {
            return Ok(());
        }
        return Err(invalid("Admission requires a matching confirmed receipt."));
    }
    let result: ResultRecord = serde_json::from_value(value.clone())
        .map_err(|_| invalid("Expected a typed turn result."))?;
    if kind == WorkflowOperationKind::GetTurn && result.status() == WorkflowTurnStatus::Running {
        let receipt = read_receipt(db, k)?;
        identity(db, &receipt)?;
        if result.matches_receipt(&receipt) {
            return Ok(());
        }
    }
    if observation(db, k, kind)?.as_ref() != Some(&result) {
        return Err(invalid("Turn result does not match recorded evidence."));
    }
    Ok(())
}

pub(crate) fn retain_settings(
    db: &Connection,
    changes: &mut Changes,
    run: &str,
    s: &WorkflowSettings,
) -> FaultResult<()> {
    for (kind, id) in [
        ("executor", &s.executor_id),
        ("api-provider", &s.api_provider_id),
    ] {
        if let Some(id) = id {
            validation::id(kind, id)?;
            db.execute(
                "INSERT OR IGNORE INTO workflow_run_targets VALUES (?,?,?)",
                params![run, kind, id],
            )?;
        }
    }
    db.execute("INSERT OR IGNORE INTO changed_attempts VALUES (?)", [run])?;
    changes.references(db, run)
}

pub(crate) fn recover_attempt(
    db: &Connection,
    changes: &mut Changes,
    k: Key<'_>,
    now: &str,
) -> FaultResult<bool> {
    let kind = operation_state(db, k.0, k.1)?.kind;
    if kind == WorkflowOperationKind::GetTurn {
        db.execute(
            "DELETE FROM workflow_attempts WHERE operation_id=? AND number=?",
            params![k.1, k.2],
        )?;
        let active = run_state(db, k.0)?.status == RunStatus::Active;
        db.execute(
            "UPDATE workflow_operations SET attempts=attempts-1,status=? WHERE id=?",
            params![if active { "pending" } else { "stopped" }, k.1],
        )?;
        return Ok(true);
    }
    let Some(receipt) = confirmed(db, k)? else {
        return Ok(false);
    };
    let data: WorkflowData = db.query_row(
        "SELECT data_json FROM workflow_operations WHERE id=?",
        [k.1],
        |r| json_column(r, 0),
    )?;
    let admission = kind == WorkflowOperationKind::StartAgent
        || (kind == WorkflowOperationKind::ResumeAgent
            && data.get("blocking") != Some(&serde_json::Value::Bool(true)));
    let outcome = if admission {
        AttemptOutcome::Settled {
            settlement: Settlement::Succeeded {
                result: serde_json::to_value(receipt)?,
                checkpoint: None,
            },
        }
    } else {
        let Some(result) = read(db, &receipt)? else {
            return Ok(false);
        };
        let reason = result
            .error()
            .unwrap_or("Turn outcome unavailable.")
            .to_owned();
        if data.get("check") == Some(&serde_json::Value::Bool(false))
            || result.status() == WorkflowTurnStatus::Completed
        {
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: serde_json::to_value(result)?,
                    checkpoint: None,
                },
            }
        } else if result.status() == WorkflowTurnStatus::Unknown {
            AttemptOutcome::Unknown { reason }
        } else {
            AttemptOutcome::Settled {
                settlement: Settlement::Failed { reason },
            }
        }
    };
    settle(
        db,
        changes,
        &SettleRequest {
            run_id: k.0.into(),
            operation_id: k.1.into(),
            attempt: k.2,
            outcome,
        },
        now,
    )?;
    Ok(true)
}
