use std::{collections::BTreeMap, sync::Arc};

use garcon_chats::chat_id_allocator::ChatIdAllocator;
use garcon_contract::workflows::workflow_data_digest;
use garcon_contract::{
    chat_modes::PermissionMode,
    js_safe_u64::JsSafeU64,
    workflows::{WorkflowBundle, WorkflowData, WorkflowRunStatus},
};
use garcon_http::routes::workflows::BoundedPayload;
use garcon_js::ManualClock;
use garcon_stores::workflows::{
    WorkflowJournalOptions,
    records::{
        AttemptOutcome, AttemptReservation, CheckpointCapture, ClaimOutcome, ClaimRequest,
        ConfirmLinkRequest, DeleteDefinitionRequest, JournalCommit, NewOperation, SettleRequest,
        Settlement,
    },
    store::WorkflowStoreOptions,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::workflows::{
    driver::DriverDeps,
    launch::WorkspaceLaunchAdmission,
    program::ProgramValidator,
    test_support::{FakeLaunchContext, FixedProgramEvaluator, RefusingManagedExecution},
};

struct Harness {
    service: WorkflowRunService,
    launch: Rc<FakeLaunchContext>,
    dir: TempDir,
}

impl Harness {
    async fn open() -> Self {
        Self::open_with(
            tempfile::tempdir().unwrap(),
            WorkflowStoreOptions::default(),
        )
        .await
    }

    async fn open_with(dir: TempDir, store: WorkflowStoreOptions) -> Self {
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(1_790_000_000_000));
        let (journal, _) = WorkflowJournal::open(
            dir.path(),
            WorkflowJournalOptions {
                clock: clock.clone(),
                retain_executor_references: None,
                retain_provider_references: None,
                store,
            },
        )
        .await
        .unwrap();
        let journal = Rc::new(journal);
        let chat_ids = Rc::new(ChatIdAllocator::new(clock.clone()));
        let launch = Rc::new(FakeLaunchContext::new());
        let driver = WorkflowDriver::new(DriverDeps {
            journal: journal.clone(),
            clock: clock.clone(),
            workspace: Rc::new(RefusingManagedExecution),
            managed: Rc::new(RefusingManagedExecution),
            admission: Rc::new(WorkspaceLaunchAdmission {
                launch: launch.clone(),
            }),
            allocate_chat_id: Rc::new(move || chat_ids.allocate(|_| false)),
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        });
        driver.seal();
        Self {
            service: WorkflowRunService {
                journal,
                driver,
                programs: Rc::new(ProgramValidator::new(Arc::new(FixedProgramEvaluator))),
                launch: launch.clone(),
                clock,
                manual_live: true,
                automatic_live: true,
                emit_enabled: Rc::new(|| false),
                tickets: Rc::default(),
            },
            launch,
            dir,
        }
    }

    async fn shut(self) -> TempDir {
        self.service.programs.close().await;
        self.service.driver.drain().await;
        self.service.journal.close().await;
        self.dir
    }

    async fn close(self) {
        self.shut().await;
    }

    async fn reopen(self) -> Self {
        Self::open_with(self.shut().await, WorkflowStoreOptions::default()).await
    }
}

fn intent<T: serde::Serialize + BoundedPayload>(body: T) -> WorkflowIntent<T> {
    WorkflowIntent {
        digest: workflow_json_digest(serde_json::to_value(&body).unwrap()),
        data_digest: body.digested().map(workflow_data_digest),
        body,
    }
}

fn browser() -> WorkflowRequest {
    WorkflowRequest::new(CancellationToken::new(), WorkflowPrincipal::LocalBrowser)
}

fn source() -> WorkflowLaunchSource {
    WorkflowLaunchSource::Draft {
        bundle: WorkflowBundle {
            entry: "main.py".into(),
            semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
            files: BTreeMap::from([(
                "main.py".into(),
                "async def run(wf, inputs):\n    return 1\nworkflow(name='Example', run=run)"
                    .into(),
            )]),
        },
    }
}

fn target() -> WorkflowTarget {
    WorkflowTarget {
        executor_id: "local".into(),
        project_path: "/projects/synthetic".into(),
        agent_id: "agent-a".into(),
    }
}

fn inputs(topic: &str) -> WorkflowData {
    serde_json::from_value(json!({ "topic": topic })).unwrap()
}

fn preview_request(launches: u32) -> WorkflowPreviewRequest {
    WorkflowPreviewRequest {
        source: source(),
        target: target(),
        inputs: inputs("synthetic"),
        budget: WorkflowBudget {
            max_launches: launches,
        },
    }
}

fn start_request(request_id: &str, launches: u32, digest: &str) -> WorkflowStartRequest {
    WorkflowStartRequest {
        source: source(),
        target: target(),
        inputs: inputs("synthetic"),
        budget: WorkflowBudget {
            max_launches: launches,
        },
        request_id: request_id.into(),
        preview_digest: digest.into(),
        confirm_bypass: false,
    }
}

fn code(error: &(dyn std::error::Error + 'static)) -> ErrorCode {
    error
        .downcast_ref::<DomainError>()
        .unwrap_or_else(|| panic!("expected a domain error, got {error}"))
        .code
}

async fn run_count(service: &WorkflowRunService) -> usize {
    service
        .runs(
            &browser(),
            WorkflowRunsQuery {
                cursor: None,
                archived: false,
                origin: None,
            },
        )
        .await
        .unwrap()
        .runs
        .len()
}

#[tokio::test]
async fn producer_emission_requires_a_separate_grant_for_both_launch_modes() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            let mut producer = crate::workflows::test_support::agent_program();
            producer.actions[0]
                .signals
                .insert("finding".into(), BTreeMap::new());
            for mode in [LaunchMode::Manual, LaunchMode::Automatic] {
                assert_eq!(
                    harness.service.rollout_refusal(mode, &producer).unwrap().0,
                    "workflow-live-emit-disabled"
                );
            }
            harness.service.emit_enabled = Rc::new(|| true);
            for mode in [LaunchMode::Manual, LaunchMode::Automatic] {
                assert!(harness.service.rollout_refusal(mode, &producer).is_none());
            }
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn manual_requires_explicit_rollout_but_can_replay_a_recorded_start_receipt() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            harness.service.manual_live = false;
            let body = preview_request(1);
            let preview = harness
                .service
                .preview(&browser(), intent(body.clone()))
                .await
                .unwrap();
            assert!(preview.preview_digest.is_empty());
            assert!(
                preview
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code == "workflow-live-disabled")
            );
            let mut start = start_request("manual-start", 1, &preview.preview_digest);
            start.source = body.source.clone();
            assert!(
                harness
                    .service
                    .start(&browser(), intent(start.clone()))
                    .await
                    .is_err()
            );
            assert_eq!(run_count(&harness.service).await, 0);

            harness.service.manual_live = true;
            let preview = harness
                .service
                .preview(&browser(), intent(body))
                .await
                .unwrap();
            assert!(!preview.preview_digest.is_empty());
            start.preview_digest = preview.preview_digest;
            let run = harness
                .service
                .start(&browser(), intent(start.clone()))
                .await
                .unwrap();
            assert_eq!(run.origin, WorkflowRunOrigin::Manual);
            assert_eq!(run_count(&harness.service).await, 1);
            harness.service.manual_live = false;
            let known = harness
                .service
                .start(&browser(), intent(start))
                .await
                .unwrap();
            assert_eq!(known.run_id, run.run_id);
            assert_eq!(run_count(&harness.service).await, 1);
            harness.close().await;
        })
        .await;
}

fn assert_live_disabled(error: &(dyn std::error::Error + 'static)) {
    let refusal = error.downcast_ref::<DomainError>().unwrap();
    assert_eq!(refusal.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(refusal.message, LIVE_DISABLED);
}

#[tokio::test]
async fn automatic_enrollment_and_scheduled_starts_require_both_gates_but_replay_does_not() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            harness.service.manual_live = true;
            harness.service.automatic_live = false;
            let bundle = revision_bundle(1);
            let signal = CancellationToken::new();
            harness
                .service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "publish-automatic".into(),
                        definition_id: "definition-a".into(),
                        expected_revision: None,
                        name: "Synthetic".into(),
                        bundle,
                    }),
                )
                .await
                .unwrap();
            let preview = || TriggeredWorkflowPreview {
                definition_id: "definition-a".into(),
                revision: 1,
                target: target(),
                inputs: inputs("preview sample"),
                budget: WorkflowBudget { max_launches: 1 },
            };
            assert!(
                harness
                    .service
                    .preview_triggered(preview(), &signal)
                    .await
                    .is_err()
            );
            harness.service.automatic_live = true;
            harness.service.manual_live = false;
            let refusal = harness
                .service
                .preview_triggered(preview(), &signal)
                .await
                .unwrap_err();
            assert_live_disabled(refusal.as_ref());
            harness.service.manual_live = true;
            let approved = harness
                .service
                .preview_triggered(preview(), &signal)
                .await
                .unwrap();
            let start = || TriggeredWorkflowStart {
                launch: TriggeredWorkflowPreview {
                    inputs: inputs("captured sample"),
                    ..preview()
                },
                preview_digest: approved.preview_digest.clone(),
                actor: "browser:local".into(),
                actor_username: None,
                origin: WorkflowRunOrigin::Schedule {
                    schedule_id: "schedule-a".into(),
                    slot_utc: "2026-12-12T17:00:00.000Z".into(),
                },
                receipt: Receipt {
                    actor: "browser:local".into(),
                    operation_id: "slot-a".into(),
                    intent_digest: "sha256:synthetic-slot".into(),
                },
            };
            harness.service.manual_live = false;
            let refusal = harness
                .service
                .start_triggered(start(), &signal)
                .await
                .unwrap_err();
            assert_live_disabled(refusal.as_ref());
            assert_eq!(run_count(&harness.service).await, 0);
            harness.service.manual_live = true;
            let run = harness
                .service
                .start_triggered(start(), &signal)
                .await
                .unwrap();
            assert_eq!(run.origin, start().origin);
            harness.service.manual_live = false;
            let replay = harness
                .service
                .start_triggered(start(), &signal)
                .await
                .unwrap();
            assert_eq!(replay.run_id, run.run_id);
            harness.service.manual_live = true;
            harness.service.automatic_live = false;
            let original = harness
                .service
                .start_triggered(start(), &signal)
                .await
                .unwrap();
            assert_eq!(original.run_id, run.run_id);
            let mut next = start();
            next.origin = WorkflowRunOrigin::Schedule {
                schedule_id: "schedule-a".into(),
                slot_utc: "2026-12-12T17:01:00.000Z".into(),
            };
            next.receipt.operation_id = "slot-b".into();
            assert!(
                harness
                    .service
                    .start_triggered(next, &signal)
                    .await
                    .is_err()
            );
            assert_eq!(run_count(&harness.service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn starts_once_per_browser_intent_even_after_settings_change() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            assert!(!preview.requires_bypass_confirmation);
            let started = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            *harness.launch.permission_mode.borrow_mut() = PermissionMode::BypassPermissions;
            let replayed = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            assert_eq!(replayed.run_id, started.run_id);
            assert_eq!(run_count(service).await, 1);
            let mut changed = start_request("start-1", 2, &preview.preview_digest);
            changed.inputs = inputs("different");
            let error = service
                .start(&browser(), intent(changed))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::IDEMPOTENCY_CONFLICT);
            let error = service
                .start(
                    &browser(),
                    intent(start_request("start-2", 2, &preview.preview_digest)),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_PREVIEW_CHANGED);
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn refuses_a_start_whose_budget_or_bypass_consent_differs_from_its_preview() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let error = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 3, &preview.preview_digest)),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_PREVIEW_CHANGED);
            *harness.launch.permission_mode.borrow_mut() = PermissionMode::BypassPermissions;
            let bypass = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            assert!(bypass.requires_bypass_confirmation);
            let error = service
                .start(
                    &browser(),
                    intent(start_request("start-2", 2, &bypass.preview_digest)),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONSENT_REQUIRED);
            assert_eq!(run_count(service).await, 0);
            let mut confirmed = start_request("start-3", 2, &bypass.preview_digest);
            confirmed.confirm_bypass = true;
            service.start(&browser(), intent(confirmed)).await.unwrap();
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn extends_a_budget_only_with_consent_for_that_run_version_and_total() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let version = run.journal_version;
            let budget = |max_launches| WorkflowBudget { max_launches };
            let ask = |launches, version: JsSafeU64| WorkflowBudgetPreviewRequest {
                run_id: run.run_id.clone(),
                journal_version: version,
                budget: budget(launches),
            };
            let error = service
                .budget_preview(&browser(), ask(2, version))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_VALIDATION_FAILED);
            let stale = version.saturating_add(JsSafeU64::ONE);
            let error = service
                .budget_preview(&browser(), ask(4, stale))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            let extension = service
                .budget_preview(&browser(), ask(4, version))
                .await
                .unwrap();
            assert_ne!(extension.preview_digest, preview.preview_digest);
            let extend = |request_id: &str, launches, digest: &str| WorkflowExtendBudgetRequest {
                request_id: request_id.into(),
                run_id: run.run_id.clone(),
                journal_version: version,
                budget: budget(launches),
                preview_digest: digest.into(),
                confirm_bypass: false,
            };
            let error = service
                .extend_budget(
                    &browser(),
                    intent(extend("extend-1", 5, &extension.preview_digest)),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_PREVIEW_CHANGED);
            let extended = service
                .extend_budget(
                    &browser(),
                    intent(extend("extend-2", 4, &extension.preview_digest)),
                )
                .await
                .unwrap();
            assert!(extended.journal_version.get() > version.get());
            let replayed = service
                .extend_budget(
                    &browser(),
                    intent(extend("extend-2", 4, &extension.preview_digest)),
                )
                .await
                .unwrap();
            assert_eq!(replayed.run_id, run.run_id);
            let detail = service
                .run_detail(&browser(), run.run_id.clone(), None)
                .await
                .unwrap();
            assert_eq!(detail.budget.max_launches, 4);
            let error = service
                .extend_budget(
                    &browser(),
                    intent(extend("extend-3", 4, &extension.preview_digest)),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            harness.close().await;
        })
        .await;
}

#[derive(Clone, Default)]
struct PostCommitReadFault {
    armed: Arc<std::sync::atomic::AtomicBool>,
    failing: Arc<std::sync::atomic::AtomicBool>,
}

impl PostCommitReadFault {
    fn options(&self) -> WorkflowStoreOptions {
        let (armed, failing) = (self.armed.clone(), self.failing.clone());
        let failing_read = self.failing.clone();
        WorkflowStoreOptions {
            after_database_open: None,
            before_commit: Some(Box::new(move || {
                if armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    failing.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(())
            })),
            before_read: Some(Box::new(move || {
                if failing_read.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    Err("synthetic read failure after a commit".into())
                } else {
                    Ok(())
                }
            })),
        }
    }

    fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn pending(&self) -> bool {
        self.failing.load(std::sync::atomic::Ordering::SeqCst)
    }
}

async fn completed_operation(service: &WorkflowRunService, run_id: &str) -> String {
    let version = service
        .run_detail_record(run_id)
        .await
        .unwrap()
        .summary
        .journal_version;
    let id = operation_id(run_id, &[], 1);
    service
        .journal
        .commit(
            run_id.to_owned(),
            JournalCommit {
                expected_version: version,
                operations: vec![NewOperation {
                    id: id.clone(),
                    branch_path: Vec::new(),
                    sequence: 1,
                    action_id: "write".into(),
                    occurrence: 1,
                    kind: WorkflowOperationKind::Agent,
                    intent_digest: "sha256:synthetic".into(),
                    data: WorkflowData::new(),
                    fork_source: None,
                    causes: vec![WorkflowCause::Entry],
                    source: None,
                }],
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        )
        .await
        .unwrap();
    service
        .journal
        .claim(ClaimRequest {
            run_id: run_id.to_owned(),
            operation_id: id.clone(),
            reservation: AttemptReservation {
                executor_id: "local".into(),
                chat_id: Some("chat-synthetic".into()),
                request_id: "request-synthetic".into(),
                turn_id: "turn-synthetic".into(),
                client_message_id: "message-synthetic".into(),
            },
        })
        .await
        .unwrap();
    service
        .journal
        .confirm_link(ConfirmLinkRequest {
            run_id: run_id.to_owned(),
            operation_id: id.clone(),
            attempt: 1,
            chat_id: "chat-synthetic".into(),
        })
        .await
        .unwrap();
    service
        .journal
        .settle(SettleRequest {
            run_id: run_id.to_owned(),
            operation_id: id.clone(),
            attempt: 1,
            outcome: AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: json!({ "text": "synthetic draft" }),
                    checkpoint: Some(CheckpointCapture {
                        executor_id: "local".into(),
                        chat_id: "chat-synthetic".into(),
                        view_id: "view-synthetic".into(),
                        ordinal: 4,
                        source_turn_id: "turn-synthetic".into(),
                        anchor_ordinal: 3,
                        agent_ownership_epoch: "00000000-0000-4000-8000-000000000001".into(),
                    }),
                },
            },
        })
        .await
        .unwrap();
    id
}

fn add_operation_request(run_id: &str, cause: &str) -> WorkflowAddOperationRequest {
    WorkflowAddOperationRequest {
        request_id: "add-1".into(),
        run_id: run_id.into(),
        cause_operation_id: cause.into(),
        action_id: "write".into(),
        data: serde_json::from_value(json!({ "note": "synthetic" })).unwrap(),
    }
}

#[tokio::test]
async fn a_read_failure_after_commit_still_acknowledges_and_replays_without_a_second_effect() {
    LocalSet::new()
        .run_until(async {
            let fault = PostCommitReadFault::default();
            let harness = Harness::open_with(tempfile::tempdir().unwrap(), fault.options()).await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            fault.arm();
            let started = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .expect("a committed start is acknowledged without reading again");
            assert!(fault.pending(), "the start must not read after its commit");
            let error = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .expect_err("the store fences on the pending read failure");
            assert_eq!(
                code(error.as_ref()),
                ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE
            );

            let harness = harness.reopen().await;
            let service = &harness.service;
            let replayed = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            assert_eq!(replayed.run_id, started.run_id);
            assert_eq!(replayed.journal_version, started.journal_version);
            assert_eq!(run_count(service).await, 1);
            let dir = harness.shut().await;

            let fault = PostCommitReadFault::default();
            let harness = Harness::open_with(dir, fault.options()).await;
            let service = &harness.service;
            let cause = completed_operation(service, &started.run_id).await;
            let before = service
                .run_detail_record(&started.run_id)
                .await
                .unwrap()
                .summary
                .journal_version;
            fault.arm();
            let added = service
                .add_operation(
                    &browser(),
                    intent(add_operation_request(&started.run_id, &cause)),
                )
                .await
                .expect("a committed run-only operation is acknowledged without reading again");
            assert!(
                fault.pending(),
                "add-operation must not read after its commit"
            );
            assert!(added.journal_version.get() > before);

            let harness = harness.reopen().await;
            let service = &harness.service;
            let replayed = service
                .add_operation(
                    &browser(),
                    intent(add_operation_request(&started.run_id, &cause)),
                )
                .await
                .unwrap();
            assert_eq!(replayed.journal_version, added.journal_version);
            let operations = service
                .journal
                .operations(started.run_id.clone(), None)
                .await
                .unwrap()
                .items;
            assert_eq!(operations.len(), 2);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn refuses_run_only_work_outside_the_pinned_declarations_before_writing() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(start_request("start-1", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let operation = |request_id: &str, action_id: &str| WorkflowAddOperationRequest {
                request_id: request_id.into(),
                run_id: run.run_id.clone(),
                cause_operation_id: "run/missing/1".into(),
                action_id: action_id.into(),
                data: BTreeMap::new(),
            };
            let error = service
                .add_operation(&browser(), intent(operation("op-1", "undeclared")))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_VALIDATION_FAILED);
            let error = service
                .add_operation(&browser(), intent(operation("op-2", "write")))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_NOT_FOUND);
            let after = service
                .run_detail(&browser(), run.run_id.clone(), None)
                .await
                .unwrap();
            assert_eq!(after.run.journal_version, run.journal_version);
            assert!(after.trace.is_empty());
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn refuses_a_start_whose_folder_moved_after_preview_without_consenting() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let link = ("local".to_owned(), "/link/synthetic".to_owned());
            harness
                .launch
                .folders
                .borrow_mut()
                .insert(link.clone(), Ok("/projects/synthetic".into()));
            let mut aliased = preview_request(2);
            aliased.target.project_path = "/link/synthetic".into();
            let preview = service.preview(&browser(), intent(aliased)).await.unwrap();
            assert_eq!(
                preview.actions[0].settings.project_path.as_deref(),
                Some("/projects/synthetic")
            );
            let mut start = start_request("start-1", 2, &preview.preview_digest);
            start.target.project_path = "/link/synthetic".into();
            harness
                .launch
                .folders
                .borrow_mut()
                .insert(link.clone(), Ok("/projects/replaced".into()));
            let error = service
                .start(&browser(), intent(start.clone()))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_PREVIEW_CHANGED);
            assert_eq!(run_count(service).await, 0);
            harness
                .launch
                .folders
                .borrow_mut()
                .insert(link, Ok("/projects/synthetic".into()));
            service.start(&browser(), intent(start)).await.unwrap();
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

fn revision_bundle(revision: u32) -> WorkflowBundle {
    WorkflowBundle {
        entry: "main.py".into(),
        semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([(
            "main.py".into(),
            format!(
                "async def run(wf, inputs):\n    return {revision}\nworkflow(name='r{revision}', run=run)"
            ),
        )]),
    }
}

fn published_source(revision: u32) -> WorkflowLaunchSource {
    WorkflowLaunchSource::Published {
        definition_id: "definition-a".into(),
        revision,
    }
}

#[tokio::test]
async fn a_trigger_pins_the_launch_plan_but_journals_the_actual_captured_inputs() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            let service = &mut harness.service;
            service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "publish-1".into(),
                        definition_id: "definition-a".into(),
                        expected_revision: None,
                        name: "Synthetic".into(),
                        bundle: revision_bundle(1),
                    }),
                )
                .await
                .unwrap();
            let signal = CancellationToken::new();
            let target = target();
            let budget = WorkflowBudget { max_launches: 2 };
            let sample = inputs("synthetic sample");
            let prepared = service
                .prepare_start(
                    published_source(1),
                    &target,
                    &sample,
                    &workflow_data_digest(&sample),
                    &budget,
                    &signal,
                )
                .await
                .unwrap();
            let preview = |inputs| TriggeredWorkflowPreview {
                definition_id: "definition-a".into(),
                revision: 1,
                target: target.clone(),
                inputs,
                budget: budget.clone(),
            };
            let approved = service
                .preview_triggered(preview(sample), &signal)
                .await
                .unwrap();
            let captured = inputs("synthetic captured event");
            let new = || TriggeredWorkflowStart {
                launch: preview(captured.clone()),
                preview_digest: approved.preview_digest.clone(),
                actor: "account:synthetic".into(),
                actor_username: Some("synthetic-user".into()),
                origin: WorkflowRunOrigin::PullRequest {
                    trigger_id: "trigger-1".into(),
                    claim_id: "claim-1".into(),
                    repo_id: "connection-1".into(),
                    pr_number: 1,
                    observed_head: "a".repeat(40),
                },
                receipt: Receipt {
                    actor: "account:synthetic".into(),
                    operation_id: "receipt-1".into(),
                    intent_digest: "sha256:synthetic".into(),
                },
            };
            service.manual_live = false;
            let refusal = service.start_triggered(new(), &signal).await.unwrap_err();
            assert_live_disabled(refusal.as_ref());
            assert_eq!(run_count(service).await, 0);
            service.manual_live = true;
            let mut unapproved = new();
            unapproved.actor = "scanner".into();
            unapproved.receipt.actor = unapproved.actor.clone();
            assert!(service.start_triggered(unapproved, &signal).await.is_err());

            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let lookups = harness.launch.folder_lookups.borrow().len();
            let error = service
                .start_triggered(new(), &cancelled)
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            assert_eq!(harness.launch.folder_lookups.borrow().len(), lookups);

            let folder = (target.executor_id.clone(), target.project_path.clone());
            harness
                .launch
                .folders
                .borrow_mut()
                .insert(folder.clone(), Ok("/projects/replaced".into()));
            let error = service.start_triggered(new(), &signal).await.unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_PREVIEW_CHANGED);
            assert_eq!(run_count(service).await, 0);
            harness.launch.folders.borrow_mut().remove(&folder);

            let run = service.start_triggered(new(), &signal).await.unwrap();
            let detail = service.run_detail_record(&run.run_id).await.unwrap();
            assert_eq!(detail.snapshot.inputs, captured);
            assert_eq!(
                detail.snapshot.inputs_digest,
                workflow_data_digest(&captured)
            );
            assert_eq!(detail.snapshot.consent.confirmed_by, "account:synthetic");
            assert_eq!(
                detail.snapshot.consent.confirmed_username.as_deref(),
                Some("synthetic-user")
            );
            assert_ne!(
                detail.snapshot.consent.preview_digest,
                prepared.plan.preview_digest(&budget)
            );
            assert_ne!(
                detail.snapshot.consent.preview_digest,
                approved.preview_digest
            );
            assert_eq!(run.origin, new().origin);

            service.manual_live = false;
            let known = service.start_triggered(new(), &signal).await.unwrap();
            assert_eq!(known.run_id, run.run_id);
            signal.cancel();
            let lookups = harness.launch.folder_lookups.borrow().len();
            let replayed = service.start_triggered(new(), &signal).await.unwrap();
            assert_eq!(replayed.run_id, run.run_id);
            assert_eq!(harness.launch.folder_lookups.borrow().len(), lookups);
            let mut changed = new();
            changed.actor = "account:other".into();
            assert!(service.start_triggered(changed, &signal).await.is_err());
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn reads_published_revisions_and_replayed_runs_by_key() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            for revision in 1..=101 {
                service
                    .publish(
                        &browser(),
                        intent(WorkflowPublishRequest {
                            request_id: format!("publish-{revision}"),
                            definition_id: "definition-a".into(),
                            expected_revision: (revision > 1).then_some(revision - 1),
                            name: "Synthetic".into(),
                            bundle: revision_bundle(revision),
                        }),
                    )
                    .await
                    .unwrap();
            }
            let mut oldest = preview_request(2);
            oldest.source = published_source(1);
            let preview = service
                .preview(&browser(), intent(oldest.clone()))
                .await
                .unwrap();
            assert_eq!(preview.bundle_digest, revision_bundle(1).digest());
            let mut missing = oldest.clone();
            missing.source = published_source(102);
            let error = service
                .preview(&browser(), intent(missing))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_NOT_FOUND);
            let mut start = start_request("start-1", 2, &preview.preview_digest);
            start.source = published_source(1);
            let run = service
                .start(&browser(), intent(start.clone()))
                .await
                .unwrap();
            let extension = service
                .budget_preview(
                    &browser(),
                    WorkflowBudgetPreviewRequest {
                        run_id: run.run_id.clone(),
                        journal_version: run.journal_version,
                        budget: WorkflowBudget { max_launches: 4 },
                    },
                )
                .await
                .unwrap();
            let extended = service
                .extend_budget(
                    &browser(),
                    intent(WorkflowExtendBudgetRequest {
                        request_id: "extend-1".into(),
                        run_id: run.run_id.clone(),
                        journal_version: run.journal_version,
                        budget: WorkflowBudget { max_launches: 4 },
                        preview_digest: extension.preview_digest,
                        confirm_bypass: false,
                    }),
                )
                .await
                .unwrap();
            assert!(extended.journal_version.get() > run.journal_version.get());
            harness
                .service
                .journal
                .delete_definition(DeleteDefinitionRequest {
                    receipt: Receipt {
                        actor: "browser:local".into(),
                        operation_id: "delete-1".into(),
                        intent_digest: "sha256:delete".into(),
                    },
                    definition_id: "definition-a".into(),
                    expected_head: 101,
                })
                .await
                .unwrap();
            let replayed = service
                .start(&browser(), intent(start.clone()))
                .await
                .unwrap();
            assert_eq!(replayed.run_id, run.run_id);
            assert_eq!(replayed.journal_version, extended.journal_version);
            let after_delete = service.preview(&browser(), intent(oldest)).await.unwrap();
            assert_eq!(after_delete.preview_digest, preview.preview_digest);
            let mut fresh = start;
            fresh.request_id = "start-2".into();
            let error = service.start(&browser(), intent(fresh)).await.unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn schedule_update_head_retention_rejects_a_save_superseded_by_identical_content() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            for (request_id, revision, expected) in
                [("publish-a", 1, None), ("publish-b", 2, Some(1))]
            {
                service
                    .publish(
                        &browser(),
                        intent(WorkflowPublishRequest {
                            request_id: request_id.into(),
                            definition_id: "definition-a".into(),
                            expected_revision: expected,
                            name: "Synthetic".into(),
                            bundle: revision_bundle(revision),
                        }),
                    )
                    .await
                    .unwrap();
            }
            let identical = revision_bundle(2);
            let identical_digest = identical.digest();
            service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "publish-c".into(),
                        definition_id: "definition-a".into(),
                        expected_revision: Some(2),
                        name: "Synthetic".into(),
                        bundle: identical,
                    }),
                )
                .await
                .unwrap();
            let signal = CancellationToken::new();
            let head = service
                .retain_definition_head("definition-a".into(), 3, &signal)
                .await
                .unwrap();
            let error = match service
                .retain_definition_head("definition-a".into(), 2, &signal)
                .await
            {
                Ok(_) => panic!("a superseded save must not retain the definition head"),
                Err(error) => error,
            };
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            let preview = service
                .preview_triggered(
                    TriggeredWorkflowPreview {
                        definition_id: "definition-a".into(),
                        revision: 2,
                        target: target(),
                        inputs: inputs("synthetic"),
                        budget: WorkflowBudget { max_launches: 1 },
                    },
                    &signal,
                )
                .await
                .unwrap();
            assert_eq!(preview.bundle_digest, identical_digest);
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let error = match service
                .retain_definition_head("definition-a".into(), 3, &cancelled)
                .await
            {
                Ok(_) => panic!("a cancelled admission must not retain the definition head"),
                Err(error) => error,
            };
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            drop(head);
            harness.close().await;
        })
        .await;
}

fn sidebar_chat(suffix: u32) -> String {
    format!("178700000000000{suffix}")
}

fn sidebar_operation(
    run_id: &str,
    sequence: u32,
    action_id: &str,
    kind: WorkflowOperationKind,
) -> NewOperation {
    NewOperation {
        id: operation_id(run_id, &[], sequence),
        branch_path: Vec::new(),
        sequence,
        action_id: action_id.into(),
        occurrence: 1,
        kind,
        intent_digest: format!("sha256:sidebar-{sequence}"),
        data: WorkflowData::new(),
        fork_source: None,
        causes: vec![garcon_contract::workflows::WorkflowCause::Entry],
        source: None,
    }
}

fn sidebar_reservation(chat_id: Option<&str>, request: &str) -> AttemptReservation {
    AttemptReservation {
        executor_id: "local".into(),
        chat_id: chat_id.map(str::to_owned),
        request_id: format!("request-{request}"),
        turn_id: format!("turn-{request}"),
        client_message_id: format!("message-{request}"),
    }
}

async fn sidebar_claim(
    service: &WorkflowRunService,
    run_id: &str,
    operation: &str,
    request: &str,
    chat_id: Option<String>,
) -> u32 {
    match service
        .journal
        .claim(ClaimRequest {
            run_id: run_id.into(),
            operation_id: operation.into(),
            reservation: sidebar_reservation(chat_id.as_deref(), request),
        })
        .await
        .unwrap()
    {
        ClaimOutcome::Claimed { attempt } => attempt.number,
        ClaimOutcome::BudgetLimited { .. } => panic!("sidebar fixture has enough launch budget"),
    }
}

#[tokio::test]
async fn sidebar_read_projects_mixed_activity_and_confirmed_attempt_links() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(4)))
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(start_request("start-sidebar", 4, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let run_id = run.run_id.clone();
            let shell = operation_id(&run_id, &[], 0);
            let probe = operation_id(&run_id, &[], 2);
            let running = operation_id(&run_id, &[], 3);
            service
                .journal
                .commit(
                    run_id.clone(),
                    JournalCommit {
                        expected_version: run.journal_version.get(),
                        operations: vec![
                            sidebar_operation(&run_id, 0, "write", WorkflowOperationKind::Shell),
                            sidebar_operation(
                                &run_id,
                                1,
                                "review",
                                WorkflowOperationKind::UserDecision,
                            ),
                            sidebar_operation(&run_id, 2, "probe", WorkflowOperationKind::Agent),
                            sidebar_operation(&run_id, 3, "probe", WorkflowOperationKind::Agent),
                        ],
                        subscriptions: Vec::new(),
                        deliveries: Vec::new(),
                        terminal: None,
                    },
                )
                .await
                .unwrap();
            let first =
                sidebar_claim(service, &run_id, &shell, "shell-1", Some(sidebar_chat(1))).await;
            service
                .journal
                .confirm_link(ConfirmLinkRequest {
                    run_id: run_id.clone(),
                    operation_id: shell.clone(),
                    attempt: first,
                    chat_id: sidebar_chat(1),
                })
                .await
                .unwrap();
            service
                .journal
                .settle(SettleRequest {
                    run_id: run_id.clone(),
                    operation_id: shell.clone(),
                    attempt: first,
                    outcome: AttemptOutcome::Settled {
                        settlement: Settlement::Failed {
                            reason: "Synthetic failure.".into(),
                        },
                    },
                })
                .await
                .unwrap();
            service
                .journal
                .retry(RetryRequest {
                    receipt: Receipt {
                        actor: "browser:local".into(),
                        operation_id: "retry-sidebar".into(),
                        intent_digest: "sha256:retry-sidebar".into(),
                    },
                    run_id: run_id.clone(),
                    operation_id: shell.clone(),
                    attempt: first,
                })
                .await
                .unwrap();
            let second =
                sidebar_claim(service, &run_id, &shell, "shell-2", Some(sidebar_chat(1))).await;
            assert_eq!(second, 2);
            service
                .journal
                .confirm_link(ConfirmLinkRequest {
                    run_id: run_id.clone(),
                    operation_id: shell.clone(),
                    attempt: second,
                    chat_id: sidebar_chat(1),
                })
                .await
                .unwrap();
            service
                .journal
                .settle(SettleRequest {
                    run_id: run_id.clone(),
                    operation_id: shell.clone(),
                    attempt: second,
                    outcome: AttemptOutcome::Settled {
                        settlement: Settlement::Failed {
                            reason: "Synthetic failure.".into(),
                        },
                    },
                })
                .await
                .unwrap();
            let probe_attempt =
                sidebar_claim(service, &run_id, &probe, "probe-1", Some(sidebar_chat(2))).await;
            service
                .journal
                .settle(SettleRequest {
                    run_id: run_id.clone(),
                    operation_id: probe.clone(),
                    attempt: probe_attempt,
                    outcome: AttemptOutcome::Unknown {
                        reason: "The executor disconnected.".into(),
                    },
                })
                .await
                .unwrap();
            sidebar_claim(
                service,
                &run_id,
                &running,
                "running-1",
                Some(sidebar_chat(3)),
            )
            .await;
            let snapshot = service.sidebar_runs(&browser()).await.unwrap();
            assert_eq!(snapshot.revision.get(), service.journal.revision());
            assert!(!snapshot.has_more_terminal);
            assert_eq!(snapshot.runs.len(), 1);
            let view = &snapshot.runs[0];
            assert_eq!(view.run_id, run_id);
            assert_eq!(view.status, WorkflowRunStatus::NeedsAttention);
            assert_eq!(view.attention.running, 1);
            assert_eq!(view.attention.awaiting_decision, 1);
            assert_eq!(view.attention.failed, 1);
            assert_eq!(view.attention.unknown, 1);
            assert_eq!(view.attention.budget_limited, 0);
            assert!(view.has_unresolved_attempts);
            assert!(!view.links_truncated);
            assert_eq!(view.links.len(), 1);
            assert_eq!(view.links[0].operation_id, shell);
            assert_eq!(view.links[0].attempt, 2);
            assert_eq!(view.links[0].chat_id, sidebar_chat(1));
            assert_eq!(view.links[0].attempt_count, 2);
            assert_eq!(view.definition_id, None);
            let detail = service.journal.run(run_id.clone()).await.unwrap().unwrap();
            assert_eq!(view.journal_version.get(), detail.summary.journal_version);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn sidebar_read_rejects_a_cancelled_request_without_fencing_the_journal() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(start_request("start-cancel", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let cancelled =
                WorkflowRequest::new(CancellationToken::new(), WorkflowPrincipal::LocalBrowser);
            cancelled.signal().cancel();
            let error = service.sidebar_runs(&cancelled).await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::REQUEST_CANCELLED);
            assert_eq!(refusal.status, 499);
            assert!(!refusal.retryable);
            let snapshot = service.sidebar_runs(&browser()).await.unwrap();
            assert_eq!(snapshot.runs.len(), 1);
            assert_eq!(snapshot.runs[0].run_id, run.run_id);
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn sidebar_read_storage_failure_returns_unavailable_and_fences_the_journal() {
    LocalSet::new()
        .run_until(async {
            let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let armed = fail.clone();
            let options = WorkflowStoreOptions {
                after_database_open: None,
                before_commit: None,
                before_read: Some(Box::new(move || {
                    if armed.load(std::sync::atomic::Ordering::SeqCst) {
                        Err("synthetic sidebar read failure".into())
                    } else {
                        Ok(())
                    }
                })),
            };
            let harness = Harness::open_with(tempfile::tempdir().unwrap(), options).await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            service
                .start(
                    &browser(),
                    intent(start_request("start-fault", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            fail.store(true, std::sync::atomic::Ordering::SeqCst);
            let error = service.sidebar_runs(&browser()).await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE);
            assert_eq!(refusal.status, 503);
            assert!(refusal.retryable);
            let error = service.sidebar_runs(&browser()).await.unwrap_err();
            assert_eq!(
                code(error.as_ref()),
                ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE
            );
            harness.close().await;
        })
        .await;
}

#[derive(Clone)]
struct HeldRead {
    armed: Arc<std::sync::atomic::AtomicBool>,
    entered: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    released: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl HeldRead {
    fn new() -> Self {
        Self {
            armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            entered: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            released: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
        }
    }

    fn options(&self) -> WorkflowStoreOptions {
        let armed = self.armed.clone();
        let entered = self.entered.clone();
        let released = self.released.clone();
        WorkflowStoreOptions {
            after_database_open: None,
            before_commit: None,
            before_read: Some(Box::new(move || {
                if armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    let (entered_lock, entered_condvar) = &*entered;
                    *entered_lock.lock().unwrap() = true;
                    entered_condvar.notify_all();
                    let (lock, condvar) = &*released;
                    let mut done = lock.lock().unwrap();
                    while !*done {
                        done = condvar.wait(done).unwrap();
                    }
                }
                Ok(())
            })),
        }
    }

    fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn wait_entered(&self) {
        let (lock, condvar) = &*self.entered;
        let mut entered = lock.lock().unwrap();
        while !*entered {
            entered = condvar.wait(entered).unwrap();
        }
    }

    fn release(&self) {
        let (lock, condvar) = &*self.released;
        *lock.lock().unwrap() = true;
        condvar.notify_all();
    }
}

#[tokio::test]
async fn sidebar_read_cancelled_after_admission_leaves_the_journal_usable() {
    LocalSet::new()
        .run_until(async {
            let held = HeldRead::new();
            let harness = Harness::open_with(tempfile::tempdir().unwrap(), held.options()).await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(start_request(
                        "start-held-cancel",
                        2,
                        &preview.preview_digest,
                    )),
                )
                .await
                .unwrap();
            held.arm();
            let request =
                WorkflowRequest::new(CancellationToken::new(), WorkflowPrincipal::LocalBrowser);
            let mut read = Box::pin(service.sidebar_runs(&request));
            assert!(futures::poll!(read.as_mut()).is_pending());
            held.wait_entered();
            request.signal().cancel();
            held.release();
            let error = read.await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::REQUEST_CANCELLED);
            assert_eq!(refusal.status, 499);
            assert!(!refusal.retryable);
            let snapshot = service.sidebar_runs(&browser()).await.unwrap();
            assert_eq!(snapshot.runs.len(), 1);
            assert_eq!(snapshot.runs[0].run_id, run.run_id);
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn dropped_sidebar_read_leaves_worker_accounting_and_journal_intact() {
    LocalSet::new()
        .run_until(async {
            let held = HeldRead::new();
            let harness = Harness::open_with(tempfile::tempdir().unwrap(), held.options()).await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &browser(),
                    intent(start_request("start-drop", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            held.arm();
            let request = browser();
            let mut read = Box::pin(service.sidebar_runs(&request));
            assert!(futures::poll!(read.as_mut()).is_pending());
            held.wait_entered();
            drop(read);
            held.release();
            let snapshot = service.sidebar_runs(&browser()).await.unwrap();
            assert_eq!(snapshot.runs.len(), 1);
            assert_eq!(snapshot.runs[0].run_id, run.run_id);
            let second = service
                .start(
                    &browser(),
                    intent(start_request("start-drop-2", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            assert_ne!(second.run_id, run.run_id);
            assert_eq!(run_count(service).await, 2);
            let snapshot = service.sidebar_runs(&browser()).await.unwrap();
            assert_eq!(snapshot.runs.len(), 2);
            harness.close().await;
        })
        .await;
}
