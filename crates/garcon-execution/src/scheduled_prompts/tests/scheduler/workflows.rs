use super::*;
use garcon_base::reference_retention::{ReferenceLease, ReferenceWrites};
use garcon_contract::{js_safe_u64::JsSafeU64, workflows::WorkflowPreviewResponse};
use garcon_stores::scheduled_prompts::store::WorkflowScheduleGrant;
use tokio_util::sync::CancellationToken;

const THIRD: &str = "2030-01-01T11:00:00.000Z";
const PROVIDER: &str = "synthetic-provider";

mod updates;

#[derive(Default)]
struct WorkflowDispatch {
    deleted: Cell<bool>,
    revoked: Cell<bool>,
    plan: Cell<u8>,
    calls: RefCell<Vec<(WorkflowScheduleGrant, String, String)>>,
    unknown: Cell<bool>,
    hold: Cell<bool>,
    entered: Notify,
    proceed: Notify,
    recovered: RefCell<Vec<(String, String)>>,
    recovery: Cell<Option<Option<&'static str>>>,
    missing: RefCell<Vec<&'static str>>,
    missing_fails: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl ScheduledWorkflowDispatch for WorkflowDispatch {
    fn assert_approver(&self, _: &str, _: Option<u64>) -> ExecutorResult<()> {
        if self.revoked.get() {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_CONFLICT,
                "Synthetic approver revoked",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }
    async fn missing_workflows(&self, definition_ids: Vec<String>) -> ExecutorResult<Vec<String>> {
        if self.missing_fails.get() {
            return Err("Synthetic workflow storage unavailable".into());
        }
        Ok(definition_ids
            .into_iter()
            .filter(|id| self.missing.borrow().iter().any(|missing| id == missing))
            .collect())
    }
    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        Ok(WorkflowPreviewResponse {
            preview_digest: format!("synthetic-plan-{}", self.plan.get()),
            bundle_digest: "synthetic-bundle".into(),
            inputs_digest: "synthetic-inputs".into(),
            semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty
                .as_str()
                .into(),
            actions: vec![
                serde_json::from_value(json!({
                    "actionId": "synthetic-action", "kind": "agent", "executorId": REMOTE,
                    "apiProviderId": PROVIDER, "inherited": [], "maxActivations": 1,
                }))
                .unwrap(),
            ],
            controller_actions: garcon_contract::workflows::WorkflowControllerActions::workspace(),
            requires_bypass_confirmation: false,
            budget: config.budget.clone(),
            diagnostics: vec![],
        })
    }

    async fn retain_pinned_revision(
        &self,
        _: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        if self.deleted.get() {
            return Err("Workflow deleted".into());
        }
        Ok(ReferenceLease::new(|| {}))
    }

    async fn retain_update_head(
        &self,
        _: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        Ok(ReferenceLease::new(|| {}))
    }

    async fn start(
        &self,
        grant: WorkflowScheduleGrant,
        id: String,
        slot: String,
        signal: &CancellationToken,
    ) -> ExecutorResult<String> {
        self.calls.borrow_mut().push((grant, id, slot));
        self.entered.notify_one();
        if self.deleted.get() {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_NOT_FOUND,
                "Workflow deleted",
                404,
                false,
            )
            .into());
        }
        if self.hold.get() {
            self.proceed.notified().await;
        }
        if signal.is_cancelled() {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_CONFLICT,
                "Synthetic revoked start",
                409,
                false,
            )
            .into());
        }
        if self.unknown.get() {
            return Err("Synthetic lost workflow start acknowledgement".into());
        }
        Ok("synthetic-run".into())
    }

    async fn close_interrupted(
        &self,
        _: &WorkflowScheduleGrant,
        id: &str,
        slot: &str,
    ) -> ExecutorResult<Option<String>> {
        self.recovered.borrow_mut().push((id.into(), slot.into()));
        self.recovery
            .get()
            .map(|run| run.map(str::to_owned))
            .ok_or_else(|| "Synthetic recovery unavailable".into())
    }
}

fn config(max_firings: u32) -> WorkflowScheduleConfig {
    serde_json::from_value(json!({
        "definitionId": "synthetic-workflow",
        "revision": 3,
        "target": {"executorId": REMOTE, "projectPath": "/synthetic", "agentId": "synthetic"},
        "inputs": {"key": "synthetic"},
        "budget": {"maxLaunches": 1},
        "schedule": {"type":"recurring", "firstRunAtUtc":FIRST, "intervalMinutes":60, "endAtUtc":null},
        "maxFirings": max_firings,
    })).unwrap()
}

fn approver() -> WorkflowScheduleApprover {
    WorkflowScheduleApprover {
        actor: "account:synthetic-owner".into(),
        username: Some("synthetic-user".into()),
        credential_revision: Some(7),
    }
}

impl Fixture {
    async fn create_workflow_schedule(
        &self,
        request: CreateWorkflowScheduleRequest,
        approver: WorkflowScheduleApprover,
        signal: &CancellationToken,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.scheduler
            .create_workflow_schedule_checked(request, approver, signal, || Ok(()))
            .await
    }
}

async fn try_enroll(
    f: &Fixture,
    max_firings: u32,
) -> ExecutorResult<ScheduledPromptCreationResult> {
    let config = config(max_firings);
    let signal = CancellationToken::new();
    let preview = f
        .scheduler
        .preview_workflow_schedule(config.clone(), &signal)
        .await?;
    f.create_workflow_schedule(
        CreateWorkflowScheduleRequest {
            config,
            config_digest: preview.config_digest,
            expected_revision: JsSafeU64::new(f.store.revision()).unwrap(),
        },
        approver(),
        &signal,
    )
    .await
}

async fn enroll(f: &Fixture, max_firings: u32) -> String {
    try_enroll(f, max_firings)
        .await
        .unwrap()
        .scheduled_prompt
        .id
}

async fn enroll_definition(f: &Fixture, definition_id: &str) -> String {
    let mut value = serde_json::to_value(config(2)).unwrap();
    value["definitionId"] = json!(definition_id);
    let config: WorkflowScheduleConfig = serde_json::from_value(value).unwrap();
    let signal = CancellationToken::new();
    let preview = f
        .scheduler
        .preview_workflow_schedule(config.clone(), &signal)
        .await
        .unwrap();
    f.create_workflow_schedule(
        CreateWorkflowScheduleRequest {
            config,
            config_digest: preview.config_digest,
            expected_revision: JsSafeU64::new(f.store.revision()).unwrap(),
        },
        approver(),
        &signal,
    )
    .await
    .unwrap()
    .scheduled_prompt
    .id
}

fn armed_jobs(f: &Fixture) -> usize {
    f.cron
        .jobs
        .borrow()
        .iter()
        .filter(|job| !job.stopped.get())
        .count()
}

fn bind(f: &Fixture) -> Rc<WorkflowDispatch> {
    let dispatch = Rc::new(WorkflowDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    dispatch
}

fn remaining(f: &Fixture, id: &str) -> u32 {
    match f.store.get(id).unwrap().target {
        ScheduledPromptTarget::PublishedWorkflow(target) => target.remaining_firings,
        _ => panic!("expected a workflow schedule"),
    }
}

#[tokio::test]
async fn skips_missed_workflow_slots_without_consuming_the_grant_and_dispatches_only_once_per_exact_slot()
 {
    let f = Fixture::new().await;
    let dispatch = bind(&f);
    let id = enroll(&f, 2).await;
    assert_eq!(
        *f.invalidations.borrow(),
        [ScheduledPromptsInvalidationReason::Created]
    );
    let missed = f.cron.at(FIRST);
    f.time(SECOND);
    (missed.callback)().await;
    assert!(dispatch.calls.borrow().is_empty());
    assert_eq!(remaining(&f, &id), 2);

    let second = f.cron.at(SECOND);
    (second.callback)().await;
    (second.callback)().await;
    assert_eq!(dispatch.calls.borrow().len(), 1);
    assert_eq!(remaining(&f, &id), 1);
    assert!(f.store.workflow_grant(&id).unwrap().pending_slot.is_none());
    assert!(f.store.get(&id).unwrap().enabled);
    {
        let calls = dispatch.calls.borrow();
        assert_eq!(calls[0].1, id);
        assert_eq!(calls[0].2, SECOND);
        assert_eq!(calls[0].0.pending_slot.as_deref(), Some(SECOND));
        assert_eq!(calls[0].0.actor, "account:synthetic-owner");
        assert_eq!(calls[0].0.username.as_deref(), Some("synthetic-user"));
    }

    f.time(THIRD);
    (f.cron.at(THIRD).callback)().await;
    assert_eq!(dispatch.calls.borrow().len(), 2);
    assert!(f.dispatcher.calls.borrow().is_empty());
    assert_eq!(remaining(&f, &id), 0);
    assert!(!f.store.get(&id).unwrap().enabled);
    assert!(f.store.references_workflow_executor(REMOTE));
    assert!(f.store.references_api_provider(PROVIDER));
    let last = f.scheduler.snapshot().run_log.pop().unwrap();
    assert_eq!(last.outcome, ScheduledPromptRunOutcome::StartedWorkflow);
    assert_eq!(last.workflow_run_id.as_deref(), Some("synthetic-run"));
    assert_eq!(last.chat_id, None);
    let error = f
        .scheduler
        .set_enabled_from_browser_checked(
            SetScheduledPromptEnabledRequest {
                id,
                enabled: true,
                expected_revision: f.store.revision(),
            },
            &CancellationToken::new(),
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no remaining firings"));
}

#[tokio::test]
async fn an_unknown_start_survives_restart_and_neither_enable_nor_next_slot_can_resend_it() {
    let f = Fixture::new().await;
    let dispatch = bind(&f);
    let id = enroll(&f, 3).await;
    dispatch.unknown.set(true);
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert_eq!(remaining(&f, &id), 2);
    assert!(!f.store.get(&id).unwrap().enabled);
    assert_eq!(
        f.store.workflow_grant(&id).unwrap().pending_slot.as_deref(),
        Some(FIRST)
    );
    f.scheduler.stop();

    let Fixture {
        workspace, clock, ..
    } = f;
    let store = Rc::new(ScheduledPromptStore::new(
        workspace.path().to_str().unwrap(),
        ScheduledPromptStoreOptions::default(),
        clock.clone(),
    ));
    let restarted = Fixture::with_store(workspace, store, clock);
    let dispatch = bind(&restarted);
    restarted.time(SECOND);
    restarted
        .scheduler
        .start(restarted.clock.now_ms())
        .await
        .unwrap();
    assert!(dispatch.calls.borrow().is_empty());
    assert_eq!(restarted.cron.jobs.borrow().len(), 1);
    assert_eq!(remaining(&restarted, &id), 2);
    assert!(
        restarted
            .scheduler
            .snapshot()
            .run_log
            .last()
            .unwrap()
            .message
            .contains("could not be confirmed")
    );
    let error = restarted
        .scheduler
        .set_enabled_from_browser_checked(
            SetScheduledPromptEnabledRequest {
                id,
                enabled: true,
                expected_revision: restarted.store.revision(),
            },
            &CancellationToken::new(),
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unconfirmed"));
}

#[tokio::test]
async fn published_workflow_creation_reports_uncertainty_and_rolls_back_registration_failure() {
    let now = date_parse("2030-01-01T08:00:00.000Z").unwrap();
    for fault in [
        Some(WriteFault::AfterRename),
        Some(WriteFault::BeforeRenameAfter(1)),
        None,
    ] {
        let writer = Rc::new(FaultingWriter::default());
        let (f, _) = uncertain_fixture(now, writer.clone());
        f.scheduler.start(now).await.unwrap();
        let dispatch = bind(&f);
        let jobs = f.cron.jobs.borrow().len();
        let renamed_write = matches!(fault, Some(WriteFault::AfterRename));
        writer.0.set(fault);
        f.cron.fail.set(!renamed_write);

        let error = try_enroll(&f, 2).await.unwrap_err();
        if fault.is_some() {
            let unknown = error
                .downcast::<ScheduledPromptCreationOutcomeUnknownError>()
                .unwrap();
            assert_eq!(stored_prompt_ids(&f), [unknown.schedule_id]);
            assert_eq!(f.store.revision(), u64::from(!renamed_write));
            assert!(f.store.references_workflow_executor(REMOTE));
            assert!(f.store.references_api_provider(PROVIDER));
        } else {
            assert_eq!(error.to_string(), "Synthetic cron registration failure");
            assert!(stored_prompt_ids(&f).is_empty());
            assert!(f.store.list().is_empty());
            assert_eq!(f.store.revision(), 2);
            assert!(!f.store.references_workflow_executor(REMOTE));
            assert!(!f.store.references_api_provider(PROVIDER));
        }
        assert_eq!(f.cron.jobs.borrow().len(), jobs);
        assert!(f.invalidations.borrow().is_empty());
        assert!(dispatch.calls.borrow().is_empty());
        f.scheduler.stop();
    }
}

#[tokio::test]
async fn an_uncertain_claim_cannot_dispatch_or_release_references_and_is_fenced_on_restart() {
    let writer = Rc::new(FaultingWriter(Cell::new(None)));
    let (f, _) = uncertain_fixture(
        date_parse("2030-01-01T08:00:00.000Z").unwrap(),
        writer.clone(),
    );
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let dispatch = bind(&f);
    let id = enroll(&f, 2).await;
    writer.0.set(Some(WriteFault::AfterRename));
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert!(dispatch.calls.borrow().is_empty());
    assert!(f.dispatcher.calls.borrow().is_empty());
    assert_eq!(remaining(&f, &id), 2);
    assert!(f.store.references_workflow_executor(REMOTE));
    assert!(f.store.references_api_provider(PROVIDER));
    let log = f.scheduler.snapshot().run_log.pop().unwrap();
    assert_eq!(log.outcome, ScheduledPromptRunOutcome::Failed);
    assert_eq!(log.scheduled_prompt_id.as_deref(), Some(id.as_str()));
    assert_eq!(log.prompt_label.as_deref(), Some("Published workflow"));
    assert!(log.message.starts_with("Prompt scheduler failure:"));
    f.scheduler.stop();
    let Fixture {
        workspace, clock, ..
    } = f;
    let store = Rc::new(ScheduledPromptStore::new(
        workspace.path().to_str().unwrap(),
        ScheduledPromptStoreOptions::default(),
        clock.clone(),
    ));
    let restarted = Fixture::with_store(workspace, store, clock);
    let dispatch = bind(&restarted);
    restarted.time(SECOND);
    restarted
        .scheduler
        .start(restarted.clock.now_ms())
        .await
        .unwrap();
    assert_eq!(remaining(&restarted, &id), 1);
    assert!(!restarted.store.get(&id).unwrap().enabled);
    assert_eq!(
        restarted
            .store
            .workflow_grant(&id)
            .unwrap()
            .pending_slot
            .as_deref(),
        Some(FIRST)
    );
    assert!(dispatch.calls.borrow().is_empty());
    assert_eq!(restarted.cron.jobs.borrow().len(), 1);
}

#[tokio::test]
async fn recovery_settles_only_authoritative_receipts_without_resending_the_claim() {
    for recorded in [Some("synthetic-recovered-run"), None] {
        let f = Fixture::new().await;
        bind(&f);
        let id = enroll(&f, 2).await;
        f.time(FIRST);
        f.store.claim_occurrence(&id, FIRST).await.unwrap().unwrap();
        f.scheduler.stop();
        let Fixture {
            workspace, clock, ..
        } = f;
        let store = Rc::new(ScheduledPromptStore::new(
            workspace.path().to_str().unwrap(),
            ScheduledPromptStoreOptions::default(),
            clock.clone(),
        ));
        let restarted = Fixture::with_store(workspace, store, clock);
        let dispatch = bind(&restarted);
        dispatch.recovery.set(Some(recorded));
        restarted.time(SECOND);
        restarted
            .scheduler
            .start(restarted.clock.now_ms())
            .await
            .unwrap();
        assert_eq!(*dispatch.recovered.borrow(), [(id.clone(), FIRST.into())]);
        assert!(dispatch.calls.borrow().is_empty());
        assert_eq!(remaining(&restarted, &id), 1);
        assert!(
            restarted
                .store
                .workflow_grant(&id)
                .unwrap()
                .pending_slot
                .is_none()
        );
        assert_eq!(
            restarted.store.get(&id).unwrap().enabled,
            recorded.is_some()
        );
        assert_eq!(
            restarted.scheduler.snapshot().run_log[0]
                .workflow_run_id
                .as_deref(),
            recorded
        );
        if recorded.is_some() {
            assert_eq!(
                next_run_at(&restarted.store.get(&id).unwrap().schedule),
                THIRD
            );
        }
    }
}

#[tokio::test]
async fn browser_details_restrict_only_the_prompt_with_a_workflow_grant() {
    let f = Fixture::new().await;
    let grant = workflow_prompt_grant();
    let mut request = same_chat_request();
    request.first_run = ScheduleForChatFirstRun::At {
        at_utc: FIRST.into(),
    };
    request.interval_minutes = None;
    request.end_at_utc = None;
    request.busy_behavior = ScheduledPromptBusyBehavior::Skip;
    let ordinary = f.scheduler.schedule_for_chat(&request, None).await.unwrap();
    let workflow = f
        .scheduler
        .schedule_workflow_prompt(&request, grant, || Ok(()))
        .await
        .unwrap();
    assert_eq!(
        ordinary.scheduled_prompt.target,
        workflow.scheduled_prompt.target
    );
    let details = f
        .scheduler
        .details_after_reconciliation_checked(|| Ok(()))
        .await
        .unwrap();
    assert_eq!(details.snapshot, workflow.snapshot);
    assert_eq!(details.workflow_prompt_ids, [workflow.scheduled_prompt.id]);
    let bytes = garcon_js::json::to_vec(&details).unwrap();
    let decoded: ScheduledPromptsDetails = garcon_js::json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, details);
}

fn workflow_prompt_grant() -> garcon_stores::scheduled_prompts::store::WorkflowPromptGrant {
    garcon_stores::scheduled_prompts::store::WorkflowPromptGrant {
        run_id: "run".into(),
        operation_id: "operation".into(),
        attempt: 1,
        approved_by: "browser:local".into(),
        chat_id: "123".into(),
        view_id: "synthetic-view".into(),
        ownership_epoch: "synthetic-epoch".into(),
        executor_id: REMOTE.into(),
        permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
        script_permissions: garcon_contract::script_permissions::ScriptPermissions::default(),
        policy_revision: "synthetic-policy".into(),
        api_provider_id: Some(PROVIDER.into()),
    }
}

#[tokio::test]
async fn a_workflow_prompt_stays_one_off_skip_and_never_falls_back_to_an_ordinary_dispatch_after_restart()
 {
    let f = Fixture::new().await;
    let grant = workflow_prompt_grant();
    let mut request = same_chat_request();
    request.first_run = ScheduleForChatFirstRun::At {
        at_utc: FIRST.into(),
    };
    request.interval_minutes = None;
    request.end_at_utc = None;
    request.busy_behavior = ScheduledPromptBusyBehavior::Queue;
    assert!(
        f.scheduler
            .schedule_workflow_prompt(&request, grant.clone(), || Ok(()))
            .await
            .is_err()
    );
    request.busy_behavior = ScheduledPromptBusyBehavior::Skip;
    request.interval_minutes = Some(60);
    assert!(
        f.scheduler
            .schedule_workflow_prompt(&request, grant.clone(), || Ok(()))
            .await
            .is_err()
    );
    request.interval_minutes = None;
    assert!(
        f.scheduler
            .schedule_workflow_prompt(&request, grant.clone(), || Err(
                "Synthetic stale view".into()
            ))
            .await
            .is_err()
    );
    assert_eq!(f.store.revision(), 0);
    let id = f
        .scheduler
        .schedule_workflow_prompt(&request, grant.clone(), || Ok(()))
        .await
        .unwrap()
        .scheduled_prompt
        .id;
    assert!(f.store.references_workflow_executor(REMOTE));
    assert!(f.store.references_api_provider(PROVIDER));
    f.scheduler.stop();
    let stopped = f
        .scheduler
        .schedule_workflow_prompt(&request, grant, || {
            panic!("a stopped scheduler cannot admit a new workflow prompt")
        })
        .await
        .unwrap_err();
    assert!(stopped.to_string().contains("scheduler is stopping"));
    assert_eq!(f.store.revision(), 1);
    let Fixture {
        workspace, clock, ..
    } = f;
    let store = Rc::new(ScheduledPromptStore::new(
        workspace.path().to_str().unwrap(),
        ScheduledPromptStoreOptions::default(),
        clock.clone(),
    ));
    let restarted = Fixture::with_store(workspace, store, clock);
    restarted
        .scheduler
        .start(restarted.clock.now_ms())
        .await
        .unwrap();
    assert!(restarted.store.has_workflow_prompt(&id));
    restarted.time(FIRST);
    (restarted.cron.at(FIRST).callback)().await;
    assert!(restarted.dispatcher.calls.borrow().is_empty());
    assert!(!restarted.store.has_workflow_prompt(&id));
    assert!(
        restarted
            .scheduler
            .snapshot()
            .run_log
            .last()
            .unwrap()
            .message
            .contains("workflow prompt dispatch is unavailable")
    );
}

#[tokio::test]
async fn preview_binds_the_exact_config_and_resume_needs_browser_revalidation() {
    let f = Fixture::new().await;
    let dispatch = bind(&f);
    let original = config(2);
    let signal = CancellationToken::new();
    let preview = f
        .scheduler
        .preview_workflow_schedule(original.clone(), &signal)
        .await
        .unwrap();
    for altered in [
        config(3),
        WorkflowScheduleConfig {
            name: Some("Changed".into()),
            ..original.clone()
        },
    ] {
        assert!(
            f.create_workflow_schedule(
                CreateWorkflowScheduleRequest {
                    config: altered,
                    config_digest: preview.config_digest.clone(),
                    expected_revision: JsSafeU64::ZERO,
                },
                approver(),
                &signal
            )
            .await
            .is_err()
        );
    }
    dispatch.plan.set(1);
    assert!(
        f.create_workflow_schedule(
            CreateWorkflowScheduleRequest {
                config: original,
                config_digest: preview.config_digest,
                expected_revision: JsSafeU64::ZERO,
            },
            approver(),
            &signal
        )
        .await
        .is_err()
    );
    assert_eq!(f.store.revision(), 0);

    let id = enroll(&f, 2).await;
    let enable = |enabled| SetScheduledPromptEnabledRequest {
        id: id.clone(),
        enabled,
        expected_revision: f.store.revision(),
    };
    f.scheduler.set_enabled(enable(false)).await.unwrap();
    assert!(f.scheduler.set_enabled(enable(true)).await.is_err());
    dispatch.plan.set(2);
    assert!(
        f.scheduler
            .set_enabled_from_browser_checked(enable(true), &signal, || Ok(()))
            .await
            .is_err()
    );
    assert!(!f.store.get(&id).unwrap().enabled);
    dispatch.plan.set(1);
    assert_eq!(
        f.scheduler
            .paused_workflow_schedules("synthetic-workflow")
            .await
            .unwrap(),
        Some(1)
    );
    dispatch.deleted.set(true);
    assert!(try_enroll(&f, 2).await.is_err());
    assert!(
        f.scheduler
            .set_enabled_from_browser_checked(enable(true), &signal, || Ok(()))
            .await
            .is_err()
    );
    assert!(!f.store.get(&id).unwrap().enabled);
    dispatch.deleted.set(false);
    f.scheduler
        .set_enabled_from_browser_checked(enable(true), &signal, || Ok(()))
        .await
        .unwrap();
    assert!(f.store.get(&id).unwrap().enabled);
    assert_eq!(
        f.scheduler
            .paused_workflow_schedules("synthetic-workflow")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        f.scheduler
            .paused_workflow_schedules("other")
            .await
            .unwrap(),
        Some(0)
    );
}

#[tokio::test]
async fn revoked_approver_cannot_fire_or_resume_an_enrolled_workflow() {
    let f = Fixture::new().await;
    let dispatch = bind(&f);
    let id = enroll(&f, 2).await;
    assert_eq!(
        f.store.workflow_grant(&id).unwrap().credential_revision,
        Some(7)
    );
    dispatch.revoked.set(true);
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert!(dispatch.calls.borrow().is_empty());
    assert!(!f.store.get(&id).unwrap().enabled);
    assert!(
        f.scheduler
            .snapshot()
            .run_log
            .last()
            .unwrap()
            .message
            .contains("approver revoked")
    );
    assert!(
        f.scheduler
            .set_enabled_from_browser_checked(
                SetScheduledPromptEnabledRequest {
                    id,
                    enabled: true,
                    expected_revision: f.store.revision(),
                },
                &CancellationToken::new(),
                || Ok(())
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn pause_delete_and_shutdown_cancel_an_admission_without_releasing_its_references_early() {
    for revocation in ["pause", "delete", "shutdown"] {
        let workspace = tempfile::tempdir().unwrap();
        let clock = Rc::new(ManualClock::new(
            date_parse("2030-01-01T08:00:00.000Z").unwrap(),
        ));
        let executors = Rc::new(ReferenceWrites::default());
        let providers = Rc::new(ReferenceWrites::default());
        let store = Rc::new(ScheduledPromptStore::new(
            workspace.path().to_str().unwrap(),
            ScheduledPromptStoreOptions {
                retain_executor_references: Some(Rc::new({
                    let executors = executors.clone();
                    move |next, _| Ok(executors.retain(next.iter().cloned()))
                })),
                retain_provider_references: Some(Rc::new({
                    let providers = providers.clone();
                    move |next, _| Ok(providers.retain(next.iter().cloned()))
                })),
            },
            clock.clone(),
        ));
        let f = Fixture::with_store(workspace, store, clock);
        f.scheduler.start(f.clock.now_ms()).await.unwrap();
        let dispatch = bind(&f);
        dispatch.hold.set(true);
        let id = enroll(&f, 1).await;
        f.time(FIRST);
        let fire = (f.cron.at(FIRST).callback)();
        let revoke = async {
            dispatch.entered.notified().await;
            assert_eq!(
                f.store.workflow_grant(&id).unwrap().pending_slot.as_deref(),
                Some(FIRST)
            );
            match revocation {
                "pause" => {
                    f.scheduler
                        .set_enabled(SetScheduledPromptEnabledRequest {
                            id: id.clone(),
                            enabled: false,
                            expected_revision: f.store.revision(),
                        })
                        .await
                        .unwrap();
                }
                "delete" => {
                    f.scheduler
                        .remove(RemoveScheduledPromptRequest {
                            id: id.clone(),
                            expected_revision: f.store.revision(),
                        })
                        .await
                        .unwrap();
                    assert!(!f.store.references_workflow_executor(REMOTE));
                    assert!(!f.store.references_api_provider(PROVIDER));
                }
                "shutdown" => f.scheduler.stop(),
                _ => unreachable!(),
            }
            assert!(executors.contains(REMOTE));
            assert!(providers.contains(PROVIDER));
            dispatch.proceed.notify_one();
        };
        tokio::join!(fire, revoke);
        assert!(!executors.contains(REMOTE));
        assert!(!providers.contains(PROVIDER));
        let history = f.scheduler.snapshot().run_log;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].workflow_run_id, None);
        assert!(history[0].message.contains("revoked"));
        assert!(f.dispatcher.calls.borrow().is_empty());
    }
}

#[tokio::test]
async fn start_pauses_only_schedules_whose_workflows_no_longer_exist() {
    let f = Fixture::unstarted(date_parse("2030-01-01T08:00:00.000Z").unwrap());
    let dispatch = bind(&f);
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let retired = enroll_definition(&f, "retired-workflow").await;
    let saved = enroll_definition(&f, "saved-workflow").await;
    let ordinary = f
        .scheduler
        .create(f.store.revision(), &definition(FIRST))
        .await
        .unwrap()
        .scheduled_prompt
        .id;
    assert_eq!(armed_jobs(&f), 4);

    *dispatch.missing.borrow_mut() = vec!["retired-workflow"];
    f.scheduler.stop();
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    assert!(!f.store.get(&retired).unwrap().enabled);
    assert_eq!(remaining(&f, &retired), 2);
    assert!(f.store.get(&saved).unwrap().enabled);
    assert!(f.store.get(&ordinary).unwrap().enabled);
    assert_eq!(armed_jobs(&f), 3);

    *dispatch.missing.borrow_mut() = vec!["retired-workflow", "saved-workflow"];
    dispatch.missing_fails.set(true);
    f.scheduler.stop();
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    assert!(f.store.get(&saved).unwrap().enabled);
    assert!(f.store.get(&ordinary).unwrap().enabled);
    assert_eq!(armed_jobs(&f), 3);
}

#[tokio::test]
async fn a_failed_pause_write_leaves_the_missing_workflow_to_fail_at_its_slot() {
    let writer = Rc::new(FaultingWriter::default());
    let (f, store) = uncertain_fixture(
        date_parse("2030-01-01T08:00:00.000Z").unwrap(),
        writer.clone(),
    );
    let dispatch = bind(&f);
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    let id = enroll(&f, 2).await;
    *dispatch.missing.borrow_mut() = vec!["synthetic-workflow"];

    writer.0.set(Some(WriteFault::BeforeRenameAfter(0)));
    f.scheduler.stop();
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    assert!(store.get(&id).unwrap().enabled);
    assert_eq!(armed_jobs(&f), 2);

    writer.0.set(None);
    dispatch.deleted.set(true);
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert_eq!(dispatch.calls.borrow().len(), 1);
    assert!(!store.get(&id).unwrap().enabled);
    assert_eq!(remaining(&f, &id), 1);
    assert_eq!(armed_jobs(&f), 1);
    let history = f.scheduler.snapshot().run_log;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].outcome, ScheduledPromptRunOutcome::Failed);
    assert!(history[0].message.contains("The schedule is paused"));
}

#[tokio::test]
async fn an_uncertain_pause_write_stops_scheduling_without_stopping_startup() {
    let writer = Rc::new(FaultingWriter::default());
    let (f, store) = uncertain_fixture(
        date_parse("2030-01-01T08:00:00.000Z").unwrap(),
        writer.clone(),
    );
    let dispatch = bind(&f);
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    enroll(&f, 2).await;
    *dispatch.missing.borrow_mut() = vec!["synthetic-workflow"];

    writer.0.set(Some(WriteFault::AfterRename));
    f.scheduler.stop();
    f.scheduler.start(f.clock.now_ms()).await.unwrap();
    assert_eq!(armed_jobs(&f), 0);
    assert!(f.scheduler.snapshot().run_log.is_empty());
    let error: Box<dyn std::error::Error> = store
        .has_enabled_workflow_schedule("synthetic-workflow")
        .unwrap_err()
        .into();
    assert_eq!(
        error
            .downcast_ref::<ScheduledPromptDomainError>()
            .unwrap()
            .code,
        "SCHEDULED_PROMPT_STORAGE_UNAVAILABLE"
    );
}
