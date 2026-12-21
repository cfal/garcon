use super::{Class, Receipt, WorkflowJournal, WorkflowResult};
use crate::workflows::{
    errors::{FaultResult, conflict, idempotency_conflict, not_found},
    receipts::{recorded, with_receipt},
    records::{RunDeletion, RunStatus},
    runs,
    store::{json_column, rows},
};
use rusqlite::{Connection, OptionalExtension};

fn preflight(db: &Connection, id: &str, children: Option<&[String]>) -> FaultResult<()> {
    let prior: Option<RunDeletion> = db
        .prepare_cached(
            "SELECT result_json FROM workflow_receipts
             WHERE json_extract(result_json,'$.deletionRunId')=?",
        )?
        .query_row([id], |row| json_column(row, 0))
        .optional()?;
    if let Some(prior) = prior {
        if prior.completed {
            return Err(conflict("This workflow run has already been deleted."));
        }
        db.execute(
            "UPDATE workflow_receipts SET fingerprint='superseded:' || fingerprint, result_json='{}'
             WHERE actor=? AND operation_id=?",
            [&prior.receipt.actor, &prior.receipt.operation_id],
        )?;
    }
    if let Some(children) = children
        && !children.is_empty()
        && db
            .prepare_cached(
                "SELECT 1 FROM workflow_runs AS r, json_each(r.references_json,'$.chats') AS chat
         WHERE r.archived=0 AND r.id<>? AND chat.value IN (SELECT value FROM json_each(?))",
            )?
            .exists([id, &serde_json::to_string(children)?])?
    {
        return Err(conflict("Another workflow still references a child chat."));
    }
    Ok(())
}

impl WorkflowJournal {
    pub async fn deletion(&self, receipt: Receipt) -> WorkflowResult<Option<RunDeletion>> {
        self.recorded(receipt).await
    }

    pub async fn pending_deletions(&self) -> WorkflowResult<Vec<RunDeletion>> {
        self.read(|db| {
            rows(
                db,
                "SELECT result_json FROM workflow_receipts
             WHERE json_extract(result_json,'$.deletionRunId') IS NOT NULL
               AND json_extract(result_json,'$.completed')=0 ORDER BY actor,operation_id",
                [],
                |row| json_column(row, 0),
            )
        })
        .await
    }

    pub async fn begin_deletion(
        &self,
        receipt: Receipt,
        run_id: String,
        children: Option<Vec<String>>,
    ) -> WorkflowResult<RunDeletion> {
        let pending = children
            .iter()
            .flatten()
            .any(|id| self.pending.chats.contains(id));
        self.call(Class::Normal, Vec::new(), move |store, now| {
            let prior = store.read(|db| {
                let prior = recorded::<RunDeletion>(db, &receipt)?;
                if let Some(saved) = &prior
                    && (saved.run_id != run_id || saved.children.is_some() != children.is_some())
                {
                    return Err(idempotency_conflict());
                }
                Ok(prior)
            });
            match prior {
                Err(error) => (Err(error), None),
                Ok(Some(saved)) => (Ok(saved), None),
                Ok(None) => store.write_run(&run_id, false, |db, changes| {
                    with_receipt(db, &receipt, || {
                        if pending {
                            return Err(conflict("A child chat has a pending workflow reference."));
                        }
                        preflight(db, &run_id, children.as_deref())?;
                        let state = runs::run_state(db, &run_id)?;
                        if matches!(state.status, RunStatus::Active | RunStatus::Blocked)
                            || runs::pending_stop(db, &run_id, state.status)?
                            || db.prepare_cached(&format!(
                                "SELECT 1 FROM workflow_attempts WHERE run_id=? AND (status='claimed' OR {}) LIMIT 1",
                                runs::UNRESOLVED
                            ))?.exists([&run_id])?
                        {
                            return Err(conflict(
                                "Finish the run and resolve outstanding effects before deleting it.",
                            ));
                        }
                        if !state.archived {
                            runs::mark_archived(db, changes, &run_id, &receipt.actor, now)?;
                        }
                        changes.mark_run(&run_id);
                        Ok(RunDeletion {
                            run_id: run_id.clone(),
                            receipt: receipt.clone(),
                            pending_archive: Some((run_id.clone(), children.clone().unwrap_or_default())),
                            children,
                            completed: false,
                        })
                    })
                }),
            }
        })
        .await
    }

    pub async fn finish_deletion(&self, receipt: Receipt) -> WorkflowResult<()> {
        self.call(Class::Normal, Vec::new(), move |store, _| {
            match store.read(|db| {
                recorded::<RunDeletion>(db, &receipt)?
                    .ok_or_else(|| not_found("Missing workflow deletion request."))
            }) {
                Err(error) => (Err(error), None),
                Ok(deletion) if deletion.completed => (Ok(()), None),
                Ok(deletion) => store.finish_deletion(deletion),
            }
        })
        .await
    }
}
