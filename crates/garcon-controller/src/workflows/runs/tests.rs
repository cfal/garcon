use std::{collections::BTreeMap, sync::Arc};

use garcon_chats::chat_id_allocator::ChatIdAllocator;
use garcon_contract::workflows::workflow_data_digest;
use garcon_contract::{
    chat_modes::PermissionMode,
    js_safe_u64::JsSafeU64,
    workflows::{WorkflowBundle, WorkflowData},
};
use garcon_http::routes::workflows::BoundedPayload;
use garcon_js::ManualClock;
use garcon_stores::workflows::WorkflowJournalOptions;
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
    _dir: TempDir,
}

impl Harness {
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(1_790_000_000_000));
        let (journal, _) = WorkflowJournal::open(
            dir.path(),
            WorkflowJournalOptions {
                clock: clock.clone(),
                retain_executor_references: None,
                retain_provider_references: None,
                store: Default::default(),
            },
        )
        .await
        .unwrap();
        let journal = Rc::new(journal);
        let chat_ids = Rc::new(ChatIdAllocator::new(clock.clone()));
        let launch = Rc::new(FakeLaunchContext::new());
        let driver = WorkflowDriver::new(DriverDeps {
            journal: journal.clone(),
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
            },
            launch,
            _dir: dir,
        }
    }

    async fn close(self) {
        self.service.programs.close().await;
        self.service.driver.drain().await;
        self.service.journal.close().await;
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
            entry: "main.lua".into(),
            files: BTreeMap::from([("main.lua".into(), "return workflow {}".into())]),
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
            },
        )
        .await
        .unwrap()
        .runs
        .len()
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
