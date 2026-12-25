use std::{cell::RefCell, rc::Rc};

use garcon_base::reference_retention::{ReferenceLease, RetainReferences};
use garcon_contract::{
    scheduled_prompts::{
        OneOffScheduleInput, RecurringScheduleInput, ScheduledPromptScheduleInput,
        WorkflowScheduleConfig,
    },
    workflows::{WorkflowBudget, WorkflowData, WorkflowTarget},
};
use tempfile::TempDir;

use super::*;

const ID: &str = "workflow-schedule";
const ORDINARY: &str = "ordinary-prompt";
const NEXT: &str = "2030-01-02T00:59:00.000Z";
const THIRD: &str = "2030-01-02T01:59:00.000Z";
const PAST: &str = "2020-01-01T00:00:00.000Z";
const CURRENT: &str = "2030-01-01T12:00:00.000Z";
const DEFINITION: &str = "synthetic-definition";
const SCHEDULE_NAME: &str = "Synthetic schedule";

fn recurring_saved(next_run_at: &str, interval_minutes: u64, end_at: Option<&str>) -> Value {
    json!({
        "type": "recurring",
        "nextRunAt": next_run_at,
        "intervalMinutes": interval_minutes,
        "endAt": end_at,
    })
}

fn once_saved(next_run_at: &str) -> Value {
    json!({"type": "once", "nextRunAt": next_run_at})
}

fn saved_schedule(config: &WorkflowScheduleConfig) -> Value {
    match &config.schedule {
        ScheduledPromptScheduleInput::Once(schedule) => once_saved(&schedule.run_at_utc),
        ScheduledPromptScheduleInput::Recurring(schedule) => recurring_saved(
            &schedule.first_run_at_utc,
            schedule.interval_minutes,
            schedule.end_at_utc.as_deref(),
        ),
    }
}

fn recurring_approved(
    first_run_at: &str,
    interval_minutes: u64,
    end_at: Option<&str>,
) -> ScheduledPromptScheduleInput {
    ScheduledPromptScheduleInput::Recurring(RecurringScheduleInput {
        first_run_at_utc: first_run_at.into(),
        interval_minutes,
        end_at_utc: end_at.map(str::to_owned),
    })
}

fn once_approved(run_at: &str) -> ScheduledPromptScheduleInput {
    ScheduledPromptScheduleInput::Once(OneOffScheduleInput {
        run_at_utc: run_at.into(),
    })
}

fn inputs(text: &str) -> WorkflowData {
    [("text".to_owned(), json!(text))].into_iter().collect()
}

fn target(executor_id: &str, agent_id: &str, project_path: &str) -> WorkflowTarget {
    WorkflowTarget {
        permission_mode: None,
        script_permissions: None,
        model_spec: None,
        project_spec: None,
        executor_id: executor_id.into(),
        project_path: project_path.into(),
        agent_id: agent_id.into(),
    }
}

fn approved_recurring_config() -> WorkflowScheduleConfig {
    WorkflowScheduleConfig {
        definition_id: DEFINITION.into(),
        revision: 2,
        target: target("local", "shell", "/synthetic"),
        inputs: inputs("approved"),
        budget: WorkflowBudget { max_launches: 1 },
        schedule: recurring_approved(FIRST, 60, None),
        name: None,
        max_firings: 2,
    }
}

fn approved_once_config() -> WorkflowScheduleConfig {
    WorkflowScheduleConfig {
        schedule: once_approved(FIRST),
        max_firings: 1,
        ..approved_recurring_config()
    }
}

fn changed_recurring_config() -> WorkflowScheduleConfig {
    WorkflowScheduleConfig {
        definition_id: DEFINITION.into(),
        revision: 3,
        target: target("remote-a", "claude", "/remote"),
        inputs: inputs("changed"),
        budget: WorkflowBudget { max_launches: 2 },
        schedule: recurring_approved(FIRST, 60, None),
        name: Some(SCHEDULE_NAME.into()),
        max_firings: 5,
    }
}

fn changed_local_config() -> WorkflowScheduleConfig {
    WorkflowScheduleConfig {
        revision: 3,
        inputs: inputs("changed"),
        ..approved_recurring_config()
    }
}

fn changed_once_config() -> WorkflowScheduleConfig {
    WorkflowScheduleConfig {
        revision: 3,
        inputs: inputs("changed"),
        ..approved_once_config()
    }
}

async fn fresh_store() -> (TempDir, ScheduledPromptStore) {
    let workspace = tempfile::tempdir().unwrap();
    let store = super::store(&workspace);
    store.init().await.unwrap();
    (workspace, store)
}

async fn seed_workflow(
    store: &ScheduledPromptStore,
    expected_revision: u64,
    prompt: &ScheduledPrompt,
    grant: &WorkflowScheduleGrant,
) {
    store
        .create_workflow(prompt.clone(), expected_revision, grant.clone(), || Ok(()))
        .await
        .unwrap();
}

fn workflow_prompt(
    id: &str,
    config: &WorkflowScheduleConfig,
    remaining_firings: u32,
) -> ScheduledPrompt {
    let mut prompt = scheduled_prompt(id, saved_schedule(config));
    prompt.name = config.name.clone();
    prompt.target = ScheduledPromptTarget::PublishedWorkflow(Box::new(
        PublishedWorkflowScheduledPromptTarget {
            definition_id: config.definition_id.clone(),
            revision: config.revision,
            target: config.target.clone(),
            inputs: config.inputs.clone(),
            budget: config.budget.clone(),
            remaining_firings,
        },
    ));
    prompt
}

fn workflow_grant(
    config: &WorkflowScheduleConfig,
    plan_digest: &str,
    executors: &[&str],
    providers: &[&str],
) -> WorkflowScheduleGrant {
    WorkflowScheduleGrant {
        config_digest: WorkflowScheduleGrant::digest(config, plan_digest),
        plan_digest: plan_digest.into(),
        actor: "browser:local".into(),
        username: None,
        credential_revision: None,
        executors: executors.iter().map(|id| (*id).to_owned()).collect(),
        providers: providers.iter().map(|id| (*id).to_owned()).collect(),
        pending_slot: None,
        config: config.clone(),
    }
}

fn updated_prompt(stored: &ScheduledPrompt, config: &WorkflowScheduleConfig) -> ScheduledPrompt {
    let mut prompt = stored.clone();
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut prompt.target {
        target.revision = config.revision;
        target.target = config.target.clone();
        target.inputs = config.inputs.clone();
        target.budget = config.budget.clone();
    }
    prompt.updated_at = SECOND.into();
    prompt
}

fn update_error(error: StoreError) -> (String, String, u16, bool) {
    let error: Box<dyn std::error::Error> = error.into();
    let domain = domain(error.as_ref());
    (
        domain.code.clone(),
        domain.message.clone(),
        domain.status,
        domain.retryable,
    )
}

#[tokio::test]
async fn update_workflow_replaces_program_fields_and_persists_across_restart() {
    let (workspace, store) = fresh_store().await;
    let ordinary = prompt(ORDINARY, SECOND);
    store.create(ordinary.clone(), 0).await.unwrap();
    let old_config = WorkflowScheduleConfig {
        name: Some(SCHEDULE_NAME.into()),
        max_firings: 3,
        ..approved_recurring_config()
    };
    let stored_prompt = workflow_prompt(ID, &old_config, 3);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &["provider-a"]);
    seed_workflow(&store, 1, &stored_prompt, &old_grant).await;
    assert_eq!(store.revision(), 2);

    let new_config = WorkflowScheduleConfig {
        revision: 4,
        target: target("remote-a", "claude", "/remote/project"),
        max_firings: 3,
        ..changed_recurring_config()
    };
    let proposed = updated_prompt(&stored_prompt, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["remote-a"], &["provider-b"]);
    let admissions = Cell::new(0);
    store
        .update_workflow(proposed.clone(), 2, 2, new_grant.clone(), || {
            admissions.set(admissions.get() + 1);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(admissions.get(), 1);
    assert_eq!(store.revision(), 3);
    assert_eq!(ids(&store), [ORDINARY, ID]);
    assert_eq!(store.get(ORDINARY), Some(ordinary.clone()));
    assert_eq!(store.get(ID), Some(proposed.clone()));
    assert_eq!(store.workflow_grant(ID), Some(new_grant.clone()));
    assert_eq!(proposed.created_at, FIRST);
    assert_eq!(proposed.updated_at, SECOND);
    assert_eq!(proposed.prompt, stored_prompt.prompt);
    assert_eq!(proposed.schedule, stored_prompt.schedule);
    assert_eq!(proposed.enabled, stored_prompt.enabled);
    assert!(store.references_workflow_executor("remote-a"));
    assert!(!store.references_workflow_executor("local"));
    assert!(store.references_api_provider("provider-b"));
    assert!(!store.references_api_provider("provider-a"));
    let disk = read_json(&store.file_path).await;
    assert_eq!(disk["version"], FILE_VERSION);
    assert_eq!(disk["revision"], 3);
    assert_eq!(disk["prompts"][1]["target"]["revision"], 4);
    assert_eq!(
        disk["prompts"][1]["target"]["target"]["executorId"],
        "remote-a"
    );
    assert_eq!(disk["prompts"][1]["target"]["inputs"]["text"], "changed");
    assert_eq!(disk["workflowGrants"][ID]["planDigest"], "plan-b");
    assert_eq!(
        disk["workflowGrants"][ID]["configDigest"],
        new_grant.config_digest
    );
    assert!(disk["workflowGrants"][ID].get("pendingSlot").is_none());
    let reopened = super::store(&workspace);
    reopened.init().await.unwrap();
    assert_eq!(reopened.revision(), 3);
    assert_eq!(reopened.get(ID), Some(proposed));
    assert_eq!(reopened.workflow_grant(ID), Some(new_grant));
    assert_eq!(reopened.get(ORDINARY), Some(ordinary));
}

#[tokio::test]
async fn update_workflow_refuses_admission_without_mutating_or_writing() {
    let (_workspace, store) = fresh_store().await;
    let old_config = approved_recurring_config();
    let stored_prompt = workflow_prompt(ID, &old_config, 2);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &stored_prompt, &old_grant).await;
    let new_config = changed_local_config();
    let proposed = updated_prompt(&stored_prompt, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["local"], &[]);
    let disk = fs::read(&store.file_path).await.unwrap();
    let error = store
        .update_workflow(proposed.clone(), 1, 2, new_grant.clone(), || {
            Err(
                ScheduledPromptDomainError::new("SYNTHETIC_REFUSAL", "Synthetic refusal", 409)
                    .into(),
            )
        })
        .await
        .unwrap_err();
    let (code, message, status, retryable) = update_error(error);
    assert_eq!(
        (code.as_str(), message.as_str(), status, retryable),
        ("SYNTHETIC_REFUSAL", "Synthetic refusal", 409, false)
    );
    assert_eq!(store.revision(), 1);
    assert_eq!(store.get(ID), Some(stored_prompt));
    assert_eq!(store.workflow_grant(ID), Some(old_grant));
    assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
    store
        .update_workflow(proposed.clone(), 1, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap();
    assert_eq!(store.revision(), 2);
    assert_eq!(store.get(ID), Some(proposed));
    assert_eq!(store.workflow_grant(ID), Some(new_grant));
}

#[tokio::test]
async fn update_workflow_rejects_stale_revisions_missing_prompts_and_unmatched_grants() {
    let (_workspace, store) = fresh_store().await;
    let ordinary = prompt(ORDINARY, SECOND);
    store.create(ordinary.clone(), 0).await.unwrap();
    let old_config = approved_recurring_config();
    let stored_prompt = workflow_prompt(ID, &old_config, 2);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 1, &stored_prompt, &old_grant).await;
    let new_config = changed_local_config();
    let proposed = updated_prompt(&stored_prompt, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["local"], &[]);
    let mut missing = proposed.clone();
    missing.id = "missing-schedule".into();
    let cases = [
        (
            proposed.clone(),
            1,
            2,
            new_grant.clone(),
            "SCHEDULED_PROMPT_REVISION_CONFLICT",
            409,
            true,
        ),
        (
            proposed.clone(),
            2,
            1,
            new_grant.clone(),
            "SCHEDULED_PROMPT_REVISION_CONFLICT",
            409,
            true,
        ),
        (
            missing,
            2,
            2,
            new_grant.clone(),
            "SCHEDULED_PROMPT_NOT_FOUND",
            404,
            false,
        ),
        (
            ordinary.clone(),
            2,
            2,
            new_grant.clone(),
            "WORKFLOW_VALIDATION_FAILED",
            400,
            false,
        ),
    ];
    let before = snapshot(&store);
    let disk = fs::read(&store.file_path).await.unwrap();
    let admissions = Cell::new(0);
    for (
        prompt_value,
        expected_revision,
        expected_workflow_revision,
        grant,
        code,
        status,
        retryable,
    ) in cases
    {
        let error = store
            .update_workflow(
                prompt_value,
                expected_revision,
                expected_workflow_revision,
                grant,
                || {
                    admissions.set(admissions.get() + 1);
                    Ok(())
                },
            )
            .await
            .unwrap_err();
        let (actual_code, _, actual_status, actual_retryable) = update_error(error);
        assert_eq!(
            (actual_code.as_str(), actual_status, actual_retryable),
            (code, status, retryable)
        );
        assert_eq!(store.revision(), 2);
        assert_eq!(snapshot(&store), before);
        assert_eq!(store.workflow_grant(ID), Some(old_grant.clone()));
        assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
    }
    assert_eq!(admissions.get(), 0);

    store.file.borrow_mut().workflow_grants.remove(ID);
    let error = store
        .update_workflow(proposed.clone(), 2, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), 2);
    store
        .file
        .borrow_mut()
        .workflow_grants
        .insert(ID.into(), old_grant.clone());
    if let ScheduledPromptTarget::PublishedWorkflow(target) =
        &mut store.file.borrow_mut().prompts[1].target
    {
        target.inputs.insert("text".into(), json!("drifted"));
    }
    let error = store
        .update_workflow(proposed, 2, 2, new_grant, || Ok(()))
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), 2);
    assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
}

#[tokio::test]
async fn update_workflow_refuses_pending_and_spent_schedules() {
    let (_workspace, store) = fresh_store().await;
    let old_config = WorkflowScheduleConfig {
        max_firings: 3,
        ..approved_recurring_config()
    };
    let stored_prompt = workflow_prompt(ID, &old_config, 3);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &stored_prompt, &old_grant).await;
    let claim = store.claim_occurrence(ID, FIRST).await.unwrap().unwrap();
    let pending = store.get(ID).unwrap();
    assert_eq!(next_run_at(&pending.schedule), NEXT);
    let pending_config = WorkflowScheduleConfig {
        revision: 3,
        schedule: recurring_approved(NEXT, 60, None),
        ..approved_recurring_config()
    };
    let pending_proposal = updated_prompt(&pending, &pending_config);
    let pending_grant = workflow_grant(&pending_config, "plan-b", &["local"], &[]);
    let revision = store.revision();
    let error = store
        .update_workflow(
            pending_proposal.clone(),
            revision,
            2,
            pending_grant.clone(),
            || Ok(()),
        )
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_CONFLICT", 409));
    assert_eq!(store.revision(), revision);
    assert_eq!(store.get(ID), Some(pending));
    assert_eq!(store.workflow_grant(ID), claim.workflow_grant);
    store
        .settle_workflow_occurrence(ID, FIRST, WorkflowOccurrenceSettlement::Committed)
        .await
        .unwrap();
    let settled_revision = store.revision();
    store
        .update_workflow(
            pending_proposal.clone(),
            settled_revision,
            2,
            pending_grant.clone(),
            || Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(store.get(ID), Some(pending_proposal));
    assert_eq!(store.workflow_grant(ID), Some(pending_grant));

    let (_workspace, store) = fresh_store().await;
    let once_config = approved_once_config();
    let once_prompt = workflow_prompt(ID, &once_config, 1);
    let once_grant = workflow_grant(&once_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &once_prompt, &once_grant).await;
    store.claim_occurrence(ID, FIRST).await.unwrap().unwrap();
    store
        .settle_workflow_occurrence(ID, FIRST, WorkflowOccurrenceSettlement::Committed)
        .await
        .unwrap();
    let spent = store.get(ID).unwrap();
    assert!(!spent.enabled);
    let spent_grant = store.workflow_grant(ID).unwrap();
    let spent_config = WorkflowScheduleConfig {
        revision: 3,
        ..approved_once_config()
    };
    let spent_proposal = updated_prompt(&spent, &spent_config);
    let spent_update_grant = workflow_grant(&spent_config, "plan-b", &["local"], &[]);
    let revision = store.revision();
    let error = store
        .update_workflow(spent_proposal, revision, 2, spent_update_grant, || Ok(()))
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), revision);
    assert_eq!(store.get(ID), Some(spent));
    assert_eq!(store.workflow_grant(ID), Some(spent_grant));
}

#[tokio::test]
async fn update_workflow_allows_paused_past_due_and_current_minute_anchors() {
    let (_workspace, store) = fresh_store().await;
    let paused_config = WorkflowScheduleConfig {
        schedule: recurring_approved(PAST, 60, None),
        ..approved_recurring_config()
    };
    let mut paused_prompt = workflow_prompt(ID, &paused_config, 2);
    paused_prompt.enabled = false;
    let paused_initial_grant = workflow_grant(&paused_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &paused_prompt, &paused_initial_grant).await;
    let paused_update = WorkflowScheduleConfig {
        revision: 5,
        schedule: recurring_approved(PAST, 60, None),
        name: None,
        max_firings: 2,
        ..changed_recurring_config()
    };
    let paused_proposal = updated_prompt(&paused_prompt, &paused_update);
    let paused_grant = workflow_grant(&paused_update, "plan-b", &["remote-a"], &[]);
    store
        .update_workflow(paused_proposal.clone(), 1, 2, paused_grant.clone(), || {
            Ok(())
        })
        .await
        .unwrap();
    let stored = store.get(ID).unwrap();
    assert!(!stored.enabled);
    assert_eq!(next_run_at(&stored.schedule), PAST);
    assert_eq!(stored.created_at, FIRST);
    assert_eq!(store.workflow_grant(ID), Some(paused_grant));

    let (_workspace, store) = fresh_store().await;
    let current_config = WorkflowScheduleConfig {
        schedule: once_approved(CURRENT),
        ..approved_once_config()
    };
    let current_prompt = workflow_prompt(ID, &current_config, 1);
    let current_initial_grant = workflow_grant(&current_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &current_prompt, &current_initial_grant).await;
    let current_update = WorkflowScheduleConfig {
        revision: 3,
        inputs: inputs("changed"),
        schedule: once_approved(CURRENT),
        ..approved_once_config()
    };
    let current_proposal = updated_prompt(&current_prompt, &current_update);
    let current_grant = workflow_grant(&current_update, "plan-b", &["local"], &[]);
    store
        .update_workflow(
            current_proposal.clone(),
            1,
            2,
            current_grant.clone(),
            || Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(store.get(ID), Some(current_proposal));
    assert_eq!(store.workflow_grant(ID), Some(current_grant));
}

#[tokio::test]
async fn update_workflow_rejects_changed_locked_fields_and_quotas() {
    let (_workspace, store) = fresh_store().await;
    let old_config = WorkflowScheduleConfig {
        name: Some(SCHEDULE_NAME.into()),
        max_firings: 5,
        ..approved_recurring_config()
    };
    let stored = workflow_prompt(ID, &old_config, 5);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &stored, &old_grant).await;
    let base_config = changed_recurring_config();
    let base_proposal = updated_prompt(&stored, &base_config);
    let base_grant = workflow_grant(&base_config, "plan-b", &["remote-a"], &[]);
    let mut changed = base_proposal.clone();
    changed.created_at = SECOND.into();
    let mut cases = vec![("created_at", changed, base_grant.clone())];

    let mut changed = base_proposal.clone();
    changed.enabled = false;
    cases.push(("enabled", changed, base_grant.clone()));

    let mut changed = base_proposal.clone();
    changed.prompt = "Different synthetic prompt".into();
    cases.push(("prompt text", changed, base_grant.clone()));

    let named_config = WorkflowScheduleConfig {
        name: Some("Other schedule".into()),
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &named_config);
    changed.name = Some("Other schedule".into());
    cases.push((
        "name",
        changed,
        workflow_grant(&named_config, "plan-b", &["remote-a"], &[]),
    ));

    let rescheduled_config = WorkflowScheduleConfig {
        schedule: recurring_approved(SECOND, 60, None),
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &rescheduled_config);
    if let ScheduledPromptSchedule::Recurring(schedule) = &mut changed.schedule {
        schedule.next_run_at = SECOND.into();
    }
    cases.push((
        "outstanding anchor",
        changed,
        workflow_grant(&rescheduled_config, "plan-b", &["remote-a"], &[]),
    ));

    let interval_config = WorkflowScheduleConfig {
        schedule: recurring_approved(FIRST, 120, None),
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &interval_config);
    if let ScheduledPromptSchedule::Recurring(schedule) = &mut changed.schedule {
        schedule.interval_minutes = 120;
    }
    cases.push((
        "interval",
        changed,
        workflow_grant(&interval_config, "plan-b", &["remote-a"], &[]),
    ));

    let end_config = WorkflowScheduleConfig {
        schedule: recurring_approved(FIRST, 60, Some("2030-02-01T00:00:00.000Z")),
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &end_config);
    if let ScheduledPromptSchedule::Recurring(schedule) = &mut changed.schedule {
        schedule.end_at = Some("2030-02-01T00:00:00.000Z".into());
    }
    cases.push((
        "end",
        changed,
        workflow_grant(&end_config, "plan-b", &["remote-a"], &[]),
    ));

    let kind_config = WorkflowScheduleConfig {
        schedule: once_approved(FIRST),
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &kind_config);
    changed.schedule = scheduled_prompt("synthetic", once_saved(FIRST)).schedule;
    cases.push((
        "schedule kind",
        changed,
        workflow_grant(&kind_config, "plan-b", &["remote-a"], &[]),
    ));

    let definition_config = WorkflowScheduleConfig {
        definition_id: "other-definition".into(),
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &definition_config);
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut changed.target {
        target.definition_id = "other-definition".into();
    }
    cases.push((
        "definition",
        changed,
        workflow_grant(&definition_config, "plan-b", &["remote-a"], &[]),
    ));

    let raised_config = WorkflowScheduleConfig {
        max_firings: 6,
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &raised_config);
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut changed.target {
        target.remaining_firings = 6;
    }
    cases.push((
        "extra firing",
        changed,
        workflow_grant(&raised_config, "plan-b", &["remote-a"], &[]),
    ));

    let lowered_config = WorkflowScheduleConfig {
        max_firings: 4,
        ..changed_recurring_config()
    };
    let mut changed = updated_prompt(&stored, &lowered_config);
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut changed.target {
        target.remaining_firings = 4;
    }
    cases.push((
        "reduced firing",
        changed,
        workflow_grant(&lowered_config, "plan-b", &["remote-a"], &[]),
    ));

    let inflated_config = WorkflowScheduleConfig {
        max_firings: 6,
        ..changed_recurring_config()
    };
    cases.push((
        "inflated max firings",
        updated_prompt(&stored, &inflated_config),
        workflow_grant(&inflated_config, "plan-b", &["remote-a"], &[]),
    ));

    let earlier_anchor_config = WorkflowScheduleConfig {
        schedule: recurring_approved("2030-01-01T22:59:00.000Z", 60, None),
        ..changed_recurring_config()
    };
    cases.push((
        "earlier anchor",
        updated_prompt(&stored, &earlier_anchor_config),
        workflow_grant(&earlier_anchor_config, "plan-b", &["remote-a"], &[]),
    ));

    let mismatched_config = WorkflowScheduleConfig {
        inputs: inputs("different"),
        ..changed_recurring_config()
    };
    cases.push((
        "grant mismatch",
        base_proposal.clone(),
        workflow_grant(&mismatched_config, "plan-b", &["remote-a"], &[]),
    ));

    let mut bad_digest = base_grant.clone();
    bad_digest.config_digest = "synthetic-bad-digest".into();
    cases.push(("digest", base_proposal.clone(), bad_digest));

    let mut missing_executor = base_grant.clone();
    missing_executor.executors.clear();
    cases.push(("executor", base_proposal.clone(), missing_executor));

    let mut bad_actor = base_grant.clone();
    bad_actor.actor = "synthetic-actor".into();
    cases.push(("actor", base_proposal.clone(), bad_actor));

    let mut pending_grant = base_grant.clone();
    pending_grant.pending_slot = Some(FIRST.into());
    cases.push(("pending grant", base_proposal.clone(), pending_grant));

    let before = snapshot(&store);
    let disk = fs::read(&store.file_path).await.unwrap();
    let admissions = Cell::new(0);
    for (label, prompt_value, grant) in cases {
        let error = store
            .update_workflow(prompt_value, 1, 2, grant, || {
                admissions.set(admissions.get() + 1);
                Ok(())
            })
            .await
            .unwrap_err();
        let (code, _, status, _) = update_error(error);
        assert_eq!(
            (code.as_str(), status),
            ("WORKFLOW_VALIDATION_FAILED", 400),
            "{label}"
        );
        assert_eq!(store.revision(), 1, "{label}");
        assert_eq!(snapshot(&store), before, "{label}");
        assert_eq!(store.workflow_grant(ID), Some(old_grant.clone()), "{label}");
        assert_eq!(fs::read(&store.file_path).await.unwrap(), disk, "{label}");
    }
    assert_eq!(admissions.get(), 0);

    let (_workspace, store) = fresh_store().await;
    let once_config = approved_once_config();
    let once_prompt = workflow_prompt(ID, &once_config, 1);
    let once_grant = workflow_grant(&once_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &once_prompt, &once_grant).await;
    let inflated_once = WorkflowScheduleConfig {
        max_firings: 2,
        ..changed_once_config()
    };
    let error = store
        .update_workflow(
            updated_prompt(&once_prompt, &inflated_once),
            1,
            2,
            workflow_grant(&inflated_once, "plan-b", &["local"], &[]),
            || Ok(()),
        )
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), 1);
    assert_eq!(store.get(ID), Some(once_prompt.clone()));
    assert_eq!(store.workflow_grant(ID), Some(once_grant.clone()));
    let extra_once = changed_once_config();
    let mut extra_prompt = updated_prompt(&once_prompt, &extra_once);
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut extra_prompt.target {
        target.remaining_firings = 2;
    }
    let error = store
        .update_workflow(
            extra_prompt,
            1,
            2,
            workflow_grant(&extra_once, "plan-b", &["local"], &[]),
            || Ok(()),
        )
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), 1);
    assert_eq!(store.get(ID), Some(once_prompt));
    assert_eq!(store.workflow_grant(ID), Some(once_grant));
}

#[tokio::test]
async fn update_workflow_preserves_remaining_quota_and_outstanding_anchor_after_firings() {
    let (workspace, store) = fresh_store().await;
    let old_config = WorkflowScheduleConfig {
        max_firings: 5,
        ..approved_recurring_config()
    };
    let stored_prompt = workflow_prompt(ID, &old_config, 5);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &["provider-a"]);
    seed_workflow(&store, 0, &stored_prompt, &old_grant).await;
    for (slot, next) in [(FIRST, NEXT), (NEXT, THIRD)] {
        store.claim_occurrence(ID, slot).await.unwrap().unwrap();
        store
            .settle_workflow_occurrence(ID, slot, WorkflowOccurrenceSettlement::Committed)
            .await
            .unwrap();
        assert_eq!(next_run_at(&store.get(ID).unwrap().schedule), next);
    }
    let current = store.get(ID).unwrap();
    assert!(current.enabled);
    let new_config = WorkflowScheduleConfig {
        revision: 7,
        target: target("remote-b", "claude", "/remote"),
        budget: WorkflowBudget { max_launches: 3 },
        schedule: recurring_approved(THIRD, 60, None),
        name: None,
        max_firings: 3,
        ..changed_recurring_config()
    };
    let proposed = updated_prompt(&current, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["remote-b"], &["provider-b"]);
    let revision = store.revision();
    store
        .update_workflow(proposed.clone(), revision, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap();
    assert_eq!(store.revision(), revision + 1);
    assert_eq!(store.get(ID), Some(proposed.clone()));
    assert_eq!(store.workflow_grant(ID), Some(new_grant.clone()));
    assert_eq!(next_run_at(&proposed.schedule), THIRD);
    assert_eq!(proposed.created_at, FIRST);
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &proposed.target {
        assert_eq!(target.remaining_firings, 3);
    } else {
        unreachable!()
    }
    assert!(store.references_workflow_executor("remote-b"));
    assert!(!store.references_workflow_executor("local"));
    assert!(store.references_api_provider("provider-b"));
    assert!(!store.references_api_provider("provider-a"));
    let inflated_config = WorkflowScheduleConfig {
        revision: 8,
        max_firings: 5,
        ..new_config.clone()
    };
    let before = store.revision();
    let error = store
        .update_workflow(
            updated_prompt(&proposed, &inflated_config),
            before,
            7,
            workflow_grant(&inflated_config, "plan-c", &["remote-b"], &["provider-b"]),
            || Ok(()),
        )
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), before);
    let extra_config = WorkflowScheduleConfig {
        revision: 8,
        max_firings: 4,
        ..new_config.clone()
    };
    let mut extra_proposal = updated_prompt(&proposed, &extra_config);
    if let ScheduledPromptTarget::PublishedWorkflow(target) = &mut extra_proposal.target {
        target.remaining_firings = 4;
    }
    let error = store
        .update_workflow(
            extra_proposal,
            before,
            7,
            workflow_grant(&extra_config, "plan-c", &["remote-b"], &["provider-b"]),
            || Ok(()),
        )
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), before);
    let reopened = super::store(&workspace);
    reopened.init().await.unwrap();
    assert_eq!(reopened.revision(), before);
    assert_eq!(reopened.get(ID), Some(proposed));
    assert_eq!(reopened.workflow_grant(ID), Some(new_grant));
}

#[tokio::test]
async fn update_workflow_holds_reference_guards_and_refuses_removed_resources() {
    let workspace = tempfile::tempdir().unwrap();
    let executor_calls = Rc::new(RefCell::new(Vec::new()));
    let retain_executors: RetainReferences = Rc::new({
        let calls = executor_calls.clone();
        move |next, previous| {
            calls.borrow_mut().push((next.to_vec(), previous.to_vec()));
            if next.iter().any(|id| id == "remote-b") {
                return Err("The executor is being deleted.".into());
            }
            Ok(ReferenceLease::new(|| {}))
        }
    });
    let provider_calls = Rc::new(RefCell::new(Vec::new()));
    let retain_providers: RetainReferences = Rc::new({
        let calls = provider_calls.clone();
        move |next, previous| {
            calls.borrow_mut().push((next.to_vec(), previous.to_vec()));
            if next.iter().any(|id| id == "provider-b") {
                return Err("The provider is being deleted.".into());
            }
            Ok(ReferenceLease::new(|| {}))
        }
    });
    let store = ScheduledPromptStore::new(
        workspace.path(),
        ScheduledPromptStoreOptions {
            retain_executor_references: Some(retain_executors),
            retain_provider_references: Some(retain_providers),
        },
        Rc::new(ManualClock::new(CLAIM_TIME)),
    );
    store.init().await.unwrap();
    let old_config = approved_recurring_config();
    let stored_prompt = workflow_prompt(ID, &old_config, 2);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &["provider-a"]);
    seed_workflow(&store, 0, &stored_prompt, &old_grant).await;
    let new_config = WorkflowScheduleConfig {
        target: target("remote-b", "shell", "/synthetic"),
        ..changed_local_config()
    };
    let proposed = updated_prompt(&stored_prompt, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["remote-b"], &["provider-b"]);
    let disk = fs::read(&store.file_path).await.unwrap();
    let error = store
        .update_workflow(proposed.clone(), 1, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap_err();
    let error: Box<dyn std::error::Error> = error.into();
    assert_eq!(error.to_string(), "The executor is being deleted.");
    assert_eq!(store.revision(), 1);
    assert_eq!(store.get(ID), Some(stored_prompt.clone()));
    assert_eq!(store.workflow_grant(ID), Some(old_grant.clone()));
    assert!(store.references_workflow_executor("local"));
    assert!(!store.references_workflow_executor("remote-b"));
    assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
    {
        let calls = executor_calls.borrow();
        let (next, previous) = calls.last().unwrap();
        assert!(next.contains(&"remote-b".to_owned()));
        assert!(previous.contains(&"local".to_owned()));
    }
    let local_config = changed_local_config();
    let local_proposed = updated_prompt(&stored_prompt, &local_config);
    let provider_grant = workflow_grant(&local_config, "plan-b", &["local"], &["provider-b"]);
    let error = store
        .update_workflow(local_proposed, 1, 2, provider_grant, || Ok(()))
        .await
        .unwrap_err();
    let error: Box<dyn std::error::Error> = error.into();
    assert_eq!(error.to_string(), "The provider is being deleted.");
    assert_eq!(store.revision(), 1);
    assert_eq!(store.get(ID), Some(stored_prompt.clone()));
    assert_eq!(store.workflow_grant(ID), Some(old_grant.clone()));
    assert!(store.references_api_provider("provider-a"));
    assert!(!store.references_api_provider("provider-b"));
    {
        let calls = provider_calls.borrow();
        let (next, previous) = calls.last().unwrap();
        assert!(next.contains(&"provider-b".to_owned()));
        assert!(previous.contains(&"provider-a".to_owned()));
    }
    let success_config = WorkflowScheduleConfig {
        revision: 4,
        budget: WorkflowBudget { max_launches: 2 },
        ..changed_local_config()
    };
    let success_proposal = updated_prompt(&stored_prompt, &success_config);
    let success_grant = workflow_grant(&success_config, "plan-c", &["local"], &["provider-a"]);
    store
        .update_workflow(
            success_proposal.clone(),
            1,
            2,
            success_grant.clone(),
            || Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(store.get(ID), Some(success_proposal));
    assert_eq!(store.workflow_grant(ID), Some(success_grant));
}

struct RejectedWrite;

#[async_trait::async_trait(?Send)]
impl ScheduledPromptWriter for RejectedWrite {
    async fn write(
        &self,
        _path: &std::path::Path,
        _file: &ScheduledPromptsFile,
    ) -> std::result::Result<(), ScheduledPromptWriteError> {
        Err(ScheduledPromptWriteError {
            renamed: false,
            cause: std::io::Error::other("Synthetic write failure").into(),
        })
    }
}

#[tokio::test]
async fn update_workflow_rolls_back_definite_write_failures_and_fences_unknown_ones() {
    let (workspace, mut store) = fresh_store().await;
    let old_config = approved_recurring_config();
    let stored_prompt = workflow_prompt(ID, &old_config, 2);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &["provider-a"]);
    seed_workflow(&store, 0, &stored_prompt, &old_grant).await;
    let new_config = WorkflowScheduleConfig {
        target: target("remote-b", "shell", "/synthetic"),
        ..changed_local_config()
    };
    let proposed = updated_prompt(&stored_prompt, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["remote-b"], &["provider-b"]);
    let disk = fs::read(&store.file_path).await.unwrap();
    store.writer = Rc::new(RejectedWrite);
    let error = store
        .update_workflow(proposed.clone(), 1, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap_err();
    let error: Box<dyn std::error::Error> = error.into();
    assert!(
        !error
            .downcast_ref::<ScheduledPromptWriteError>()
            .unwrap()
            .renamed
    );
    assert_eq!(store.revision(), 1);
    assert_eq!(store.get(ID), Some(stored_prompt));
    assert_eq!(store.workflow_grant(ID), Some(old_grant));
    assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
    assert!(store.references_workflow_executor("local"));
    assert!(!store.references_workflow_executor("remote-b"));
    assert!(store.references_api_provider("provider-a"));
    assert!(!store.references_api_provider("provider-b"));
    store.writer = Rc::new(JsonFileStore::default());
    store
        .update_workflow(proposed.clone(), 1, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap();
    assert_eq!(store.revision(), 2);
    let next_config = WorkflowScheduleConfig {
        revision: 4,
        inputs: inputs("later"),
        target: target("remote-c", "shell", "/synthetic"),
        ..changed_local_config()
    };
    let next_proposal = updated_prompt(&proposed, &next_config);
    let next_grant = workflow_grant(&next_config, "plan-c", &["remote-c"], &["provider-c"]);
    store.writer = Rc::new(UnconfirmedWrite);
    let error = store
        .update_workflow(next_proposal.clone(), 2, 3, next_grant.clone(), || Ok(()))
        .await
        .unwrap_err();
    let error: Box<dyn std::error::Error> = error.into();
    assert!(
        error
            .downcast_ref::<ScheduledPromptWriteError>()
            .unwrap()
            .renamed
    );
    assert_eq!(store.revision(), 2);
    assert_eq!(store.get(ID), Some(proposed));
    assert_eq!(store.workflow_grant(ID), Some(new_grant));
    assert!(store.references_workflow_executor("remote-b"));
    assert!(store.references_workflow_executor("remote-c"));
    assert!(store.references_api_provider("provider-b"));
    assert!(store.references_api_provider("provider-c"));
    let error = store
        .update_workflow(next_proposal.clone(), 2, 3, next_grant.clone(), || Ok(()))
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!(
        (code.as_str(), status),
        ("SCHEDULED_PROMPT_STORAGE_UNAVAILABLE", 503)
    );
    let reopened = super::store(&workspace);
    reopened.init().await.unwrap();
    assert_eq!(reopened.revision(), 3);
    assert_eq!(reopened.get(ID), Some(next_proposal));
    assert_eq!(reopened.workflow_grant(ID), Some(next_grant));
    assert!(reopened.references_workflow_executor("remote-c"));
    assert!(!reopened.references_workflow_executor("remote-b"));
    assert!(reopened.references_api_provider("provider-c"));
    assert!(!reopened.references_api_provider("provider-b"));
}

#[tokio::test]
async fn update_workflow_rejects_inconsistent_stored_consent() {
    let (_workspace, store) = fresh_store().await;
    let old_config = approved_recurring_config();
    let stored_prompt = workflow_prompt(ID, &old_config, 2);
    let old_grant = workflow_grant(&old_config, "plan-a", &["local"], &[]);
    seed_workflow(&store, 0, &stored_prompt, &old_grant).await;
    let new_config = changed_local_config();
    let proposed = updated_prompt(&stored_prompt, &new_config);
    let new_grant = workflow_grant(&new_config, "plan-b", &["local"], &[]);
    let disk = fs::read(&store.file_path).await.unwrap();
    store.file.borrow_mut().workflow_grants.remove(ID);
    let error = store
        .update_workflow(proposed.clone(), 1, 2, new_grant.clone(), || Ok(()))
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), 1);
    assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
    store
        .file
        .borrow_mut()
        .workflow_grants
        .insert(ID.into(), old_grant);
    if let ScheduledPromptTarget::PublishedWorkflow(target) =
        &mut store.file.borrow_mut().prompts[0].target
    {
        target.inputs.insert("text".into(), json!("drifted"));
    }
    let error = store
        .update_workflow(proposed, 1, 2, new_grant, || Ok(()))
        .await
        .unwrap_err();
    let (code, _, status, _) = update_error(error);
    assert_eq!((code.as_str(), status), ("WORKFLOW_VALIDATION_FAILED", 400));
    assert_eq!(store.revision(), 1);
    assert_eq!(fs::read(&store.file_path).await.unwrap(), disk);
}
