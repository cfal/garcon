use garcon_contract::workflows::{
    WorkflowAction, WorkflowFieldType, WorkflowModelSpec, WorkflowProjectSpec, WorkflowSettings,
    workflow_decision_choice,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    errors::{FaultResult, conflict, invalid, limit_reached},
    limits::{MAX_SELECTIONS, MAX_SNAPSHOT_BYTES},
    records::{DecideRequest, SelectionBinding},
    store::{Changes, json_column},
    validation,
};

pub(super) fn retain(
    db: &Connection,
    changes: &mut Changes,
    run_id: &str,
    selections: &[SelectionBinding],
) -> FaultResult<()> {
    if selections.is_empty() {
        return Ok(());
    }
    let (mut count, mut bytes): (i64, i64) = db.query_row(
        "SELECT count(*),coalesce(sum(length(CAST(binding AS BLOB))+1),0) FROM workflow_selections",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut targets_changed = false;
    for selection in selections {
        let spec = match selection {
            SelectionBinding::Model { spec, .. } => validation::payload("model", spec)?,
            SelectionBinding::Project { spec, .. } => validation::payload("project", spec)?,
        };
        let previous: Option<SelectionBinding> = db
            .query_row(
                "SELECT binding FROM workflow_selections WHERE spec=?",
                [&spec],
                |row| json_column(row, 0),
            )
            .optional()?;
        let binding = validation::payload("selection", selection)?;
        if let Some(previous) = previous {
            if &previous == selection {
                continue;
            }
            if !matches!((&previous,selection),
                (SelectionBinding::Project{canonical_path:None,..},SelectionBinding::Project{canonical_path:Some(path),..}) if !path.is_empty()
            ) {
                return Err(conflict(
                    "The selected provider revision or project destination changed.",
                ));
            }
            bytes -= serde_json::to_string(&previous)?.len() as i64;
        } else {
            count += 1;
            bytes += 1;
        }
        bytes += binding.len() as i64;
        if count > MAX_SELECTIONS as i64 || bytes + 1 > MAX_SNAPSHOT_BYTES as i64 {
            return Err(limit_reached("The run has too many bound selections."));
        }
        db.execute(
            "INSERT INTO workflow_selections(spec,binding) VALUES (?,?)
             ON CONFLICT(spec) DO UPDATE SET binding=excluded.binding",
            params![spec, binding],
        )?;
        for (kind, target) in [
            ("executor", Some(selection.executor_id())),
            ("api-provider", selection.provider_id()),
        ] {
            if let Some(id) = target {
                validation::id(kind, id)?;
                targets_changed |= db.execute(
                    "INSERT OR IGNORE INTO workflow_run_targets VALUES (?,?,?)",
                    params![run_id, kind, id],
                )? != 0;
            }
        }
    }
    if targets_changed {
        changes.references(db, run_id)?;
    }
    Ok(())
}

pub(super) fn bind_project(
    db: &Connection,
    changes: &mut Changes,
    run: &str,
    settings: &WorkflowSettings,
    requested: String,
) -> FaultResult<()> {
    let (Some(executor), Some(path)) = (&settings.executor_id, &settings.project_path) else {
        return Ok(());
    };
    let spec = WorkflowProjectSpec {
        executor_id: executor.clone(),
        project_path: requested,
    };
    if db
        .prepare_cached("SELECT 1 FROM workflow_selections WHERE spec=?")?
        .exists([serde_json::to_string(&spec)?])?
    {
        retain(
            db,
            changes,
            run,
            &[SelectionBinding::Project {
                spec,
                canonical_path: Some(path.clone()),
            }],
        )?;
    }
    Ok(())
}

pub(super) fn validate_decision(
    action: &WorkflowAction,
    request: &DecideRequest,
) -> FaultResult<()> {
    let mismatch = || invalid("Selection bindings must match the submitted fields.");
    let choice = workflow_decision_choice(action, &request.choice_id).ok_or_else(mismatch)?;
    let mut submitted = std::collections::BTreeSet::new();
    for (id, kind) in &choice.fields {
        let value = request.fields.get(id).ok_or_else(mismatch)?;
        let spec = match kind {
            WorkflowFieldType::Model => serde_json::to_string(
                &serde_json::from_value::<WorkflowModelSpec>(value.clone())
                    .map_err(|_| mismatch())?,
            )?,
            WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew => {
                serde_json::to_string(
                    &serde_json::from_value::<WorkflowProjectSpec>(value.clone())
                        .map_err(|_| mismatch())?,
                )?
            }
            _ => continue,
        };
        submitted.insert(spec);
    }
    let mut bound = std::collections::BTreeSet::new();
    for selection in &request.selections {
        bound.insert(match selection {
            SelectionBinding::Model { spec, .. } => serde_json::to_string(spec)?,
            SelectionBinding::Project { spec, .. } => serde_json::to_string(spec)?,
        });
    }
    if submitted != bound {
        return Err(mismatch());
    }
    Ok(())
}

pub(super) fn accumulated(
    db: &Connection,
    original: Vec<SelectionBinding>,
) -> FaultResult<Vec<SelectionBinding>> {
    let current: Vec<SelectionBinding> = super::store::rows(
        db,
        "SELECT binding FROM workflow_selections ORDER BY rowid",
        [],
        |r| json_column(r, 0),
    )?;
    let mut bound = current
        .iter()
        .filter_map(|binding| match binding {
            SelectionBinding::Project {
                spec,
                canonical_path: Some(_),
            } => Some((spec.executor_id.clone(), spec.project_path.clone())),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut result = Vec::new();
    for binding in original {
        if let SelectionBinding::Project {
            spec,
            canonical_path: None,
        } = &binding
            && bound.remove(&(spec.executor_id.clone(), spec.project_path.clone()))
        {
            result.push(binding);
        }
    }
    result.extend(current);
    Ok(result)
}
