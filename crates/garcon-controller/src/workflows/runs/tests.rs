use std::{collections::BTreeMap, sync::Arc};

use garcon_chats::chat_id_allocator::ChatIdAllocator;
use garcon_contract::workflows::workflow_data_digest;
use garcon_contract::{
    chat_modes::PermissionMode,
    js_safe_u64::JsSafeU64,
    workflows::{WorkflowBundle, WorkflowData, WorkflowRunStatus, WorkflowSidebarRun},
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

mod run_only;

struct Harness {
    clock: Rc<ManualClock>,
    service: WorkflowRunService,
    launch: Rc<FakeLaunchContext>,
    workspace: Rc<crate::workflows::driver::tests::FakeWorkspace>,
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
        let clock = Rc::new(ManualClock::new(1_790_000_000_000));
        let (journal, opened) = WorkflowJournal::open(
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
        let registry = garcon_chats::store::ChatRegistry::open(dir.path())
            .await
            .unwrap();
        let settings = garcon_stores::settings::SettingsStore::open(dir.path(), Default::default())
            .await
            .unwrap();
        let chat_ids = Rc::new(ChatIdAllocator::for_registry(
            clock.clone(),
            registry.clone(),
        ));
        chat_ids.observe_committed_run(opened.highest_run_id);
        let launch = Rc::new(FakeLaunchContext::new());
        let workspace = Rc::new(crate::workflows::driver::tests::FakeWorkspace::default());
        let driver = WorkflowDriver::new(DriverDeps {
            sessions: Default::default(),
            journal: journal.clone(),
            clock: clock.clone(),
            workspace: workspace.clone(),
            managed: Rc::new(RefusingManagedExecution),
            admission: Rc::new(WorkspaceLaunchAdmission {
                launch: launch.clone(),
            }),
            registry: registry.clone(),
            allocate_chat_id: Rc::new(move || chat_ids.allocate(|_| false)),
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        });
        driver.seal();
        let harness = Self {
            clock: clock.clone(),
            service: WorkflowRunService {
                metadata: None,
                lifecycle: Default::default(),
                registry,
                settings,
                journal,
                driver,
                programs: Rc::new(ProgramValidator::new(Arc::new(FixedProgramEvaluator))),
                launch: launch.clone(),
                clock,
                tickets: Rc::default(),
            },
            launch,
            workspace,
            dir,
        };
        harness
            .service
            .publish(
                &browser(),
                intent(WorkflowPublishRequest {
                    request_id: "save-example".into(),
                    definition_id: "example".into(),
                    expected_revision: None,
                    name: "Example".into(),
                    bundle: revision_bundle(1),
                }),
            )
            .await
            .unwrap();
        harness
    }

    async fn use_monty(&mut self) {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        self.service.programs.close().await;
        self.service.programs = Rc::new(ProgramValidator::new(Arc::new(
            super::super::evaluator::MontyWorkflowEvaluator,
        )));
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

async fn sidebar(
    service: &WorkflowRunService,
    request: &WorkflowRequest,
) -> ExecutorResult<Vec<WorkflowSidebarRun>> {
    let reader = crate::workflows::projection::WorkflowSidebarReader {
        journal: Some(service.journal.clone()),
        unavailable: ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE,
        registry: service.registry.clone(),
        settings: service.settings.clone(),
    };
    garcon_http::routes::chats::WorkflowSidebarSummaries::sidebar_summaries(
        &reader,
        request.signal(),
    )
    .await
}

fn source() -> WorkflowLaunchSource {
    WorkflowLaunchSource::Published {
        definition_id: "example".into(),
        revision: 1,
    }
}

fn target() -> WorkflowTarget {
    WorkflowTarget {
        executor_id: "local".into(),
        project_path: "/projects/synthetic".into(),
        agent_id: "agent-a".into(),
        ..Default::default()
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
async fn a_saved_source_that_no_longer_validates_can_be_read_for_repair() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            let mut bundle = revision_bundle(2);
            bundle.files.insert("main.py".into(), "invalid !".into());
            let mut defaults =
                WorkflowData::from([("keep".into(), json!("ok")), ("wrong".into(), json!(1))]);
            for n in 0..210 {
                defaults.insert(format!("gone_{n:059}"), json!(true));
            }
            bundle.run_defaults = Some(garcon_contract::workflows::WorkflowRunDefaults {
                input_defaults: defaults,
                ..Default::default()
            });
            harness
                .service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "old-save".into(),
                        definition_id: "example".into(),
                        expected_revision: Some(1),
                        name: "Example".into(),
                        bundle,
                    }),
                )
                .await
                .unwrap();
            harness.use_monty().await;
            let (saved, _, _) = harness
                .service
                .read_saved("example", &CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(saved.source, "invalid !");
            assert!(saved.workflow.error.unwrap().starts_with("source:1:"));
            use garcon_contract::script::{ScriptCall, ScriptUpdateSavedWorkflow};
            let update = ScriptCall::UpdateSavedWorkflow(ScriptUpdateSavedWorkflow {
                workflow_id: "example".into(),
                expected_revision: Some(2),
                source: r#"async def run(wf, inputs):
    return inputs["keep"]
workflow(name="Fixed", inputs={"keep":"text","wrong":"text"}, run=run)"#
                    .into(),
            });
            let (change, presentation) = harness
                .service
                .plan_saved_change(&update, &CancellationToken::new())
                .await
                .unwrap();
            let saved::SavedChange::Save {
                summary, bundle, ..
            } = change
            else {
                panic!("expected update")
            };
            let defaults = bundle.bundle.run_defaults.unwrap();
            assert_eq!(
                defaults.input_defaults,
                WorkflowData::from([("keep".into(), json!("ok"))])
            );
            assert_eq!(summary.dropped_defaults.len(), 211);
            assert!(presentation.details[0].contains(" more"));
            assert!(presentation.details[0].len() < 12 * 1024);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn schedule_preview_accepts_standard_permissions_and_forbids_bypass() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = || TriggeredWorkflowPreview {
                definition_id: "example".into(),
                revision: 1,
                target: target(),
                inputs: inputs("sample"),
                budget: WorkflowBudget { max_launches: 1 },
            };
            let signal = CancellationToken::new();
            service.preview_triggered(preview(), &signal).await.unwrap();
            *harness.launch.permission_mode.borrow_mut() = PermissionMode::BypassPermissions;
            assert!(service.preview_triggered(preview(), &signal).await.is_err());
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn chat_runs_keep_source_and_origin_after_parent_deletion() {
    use garcon_chats::store::{ChatRemovalReason, NewChatRegistryEntry};
    use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
    use garcon_stores::workflows::records::PinnedBundle;

    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let registry = &service.registry;
            let chat = |id: &ChatId| {
                NewChatRegistryEntry::new(
                    id.clone(),
                    "synthetic".into(),
                    "model".into(),
                    "/repo".into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                )
            };
            let [parent, child, descendant] =
                [1, 2, 3].map(|n| ChatId::parse_str(&sidebar_chat(n)).unwrap());
            registry.add_chat(chat(&parent)).unwrap();
            let request = browser();
            let launch = preview_request(2);
            let prepared = service
                .prepare_start(
                    launch.source,
                    &launch.target,
                    (&launch.inputs, &workflow_data_digest(&launch.inputs)),
                    &launch.budget,
                    request.signal(),
                    false,
                )
                .await
                .unwrap();
            let digest = prepared.plan.preview_digest(&launch.budget);
            let consent = service.consent(&request, digest.clone(), false).unwrap();
            let (mut start, _reservation) = prepared
                .request(
                    receipt(&request, "saved", digest),
                    launch.target,
                    launch.inputs,
                    launch.budget,
                    consent,
                    service,
                )
                .unwrap();
            let from_chat = |mut request: StartRunRequest, id: &ChatId| {
                request.snapshot.chat_rights = Some(service.driver.workflow_ceiling(id).unwrap());
                request
            };
            let saved = service
                .start_registered(from_chat(start.clone(), &parent))
                .await
                .unwrap();
            assert!(saved.published.is_some());
            let reservation = registry
                .reserve_workflow_child(child.clone(), &saved.run_id)
                .unwrap();
            registry
                .register_chat(chat(&child), Some(&reservation))
                .unwrap();
            let outsider = ChatId::parse_str(&sidebar_chat(4)).unwrap();
            registry.add_chat(chat(&outsider)).unwrap();
            registry
                .set_delegation_parent_phased(&outsider, Some(child.clone()))
                .await
                .unwrap()
                .unwrap();
            let mut cli = chat(&ChatId::parse_str(&sidebar_chat(5)).unwrap());
            cli.entry.parent_chat_id = Some(outsider.clone());
            let cli_id = cli.id.clone();
            registry.add_chat(cli).unwrap();
            assert!(!registry.snapshot().can_start_workflow(&cli_id));
            assert!(
                registry
                    .set_delegation_parent_phased(&parent, Some(cli_id.clone()))
                    .await
                    .is_err()
            );
            registry
                .set_delegation_parent_phased(&outsider, None)
                .await
                .unwrap()
                .unwrap();
            assert!(registry.snapshot().can_start_workflow(&cli_id));
            let mut nested = chat(&descendant);
            nested.entry.parent_chat_id = Some(child.clone());
            registry.add_delegated_chat(nested).unwrap();
            registry
                .set_delegation_parent_phased(&descendant, None)
                .await
                .unwrap()
                .unwrap();

            let bundle = revision_bundle(2);
            start.run_id = service.driver.allocate_run_id().unwrap().to_string();
            start.receipt.operation_id = "unsaved".into();
            start.snapshot.bundle_digest = bundle.digest();
            start.snapshot.name = "Review".into();
            start.source = RunSource::Unsaved {
                bundle: Box::new(PinnedBundle {
                    digest: bundle.digest(),
                    bundle: bundle.clone(),
                }),
            };
            registry
                .set_delegation_parent_phased(&child, Some(outsider.clone()))
                .await
                .unwrap()
                .unwrap();
            registry
                .set_delegation_parent_phased(&parent, Some(child.clone()))
                .await
                .unwrap()
                .unwrap();
            registry
                .set_delegation_parent_phased(&parent, None)
                .await
                .unwrap()
                .unwrap();
            for owner in [child, descendant] {
                assert!(
                    service
                        .start_registered(from_chat(start.clone(), &owner))
                        .await
                        .is_err()
                );
            }
            assert_eq!(run_count(service).await, 1);
            let run = service
                .start_registered(from_chat(start.clone(), &parent))
                .await
                .unwrap();
            assert!(run.is_unsaved && run.published.is_none());
            let id = ChatId::parse_str(&run.run_id).unwrap();
            assert!(service.journal.pending_reports().await.unwrap().is_empty());
            service
                .journal
                .stop(garcon_stores::workflows::records::StopRequest {
                    receipt: receipt(&request, "stop-report", start.receipt.intent_digest.clone()),
                    run_id: run.run_id.clone(),
                })
                .await
                .unwrap();
            registry.remove_workflow_run(&id).await.unwrap();
            let harness = harness.reopen().await;
            let service = &harness.service;
            service.recover_registry().await.unwrap();
            let runs = sidebar(service, &request).await.unwrap();
            assert_eq!(runs.len(), 2);
            assert!(
                runs.iter()
                    .all(|r| r.parent_chat_id.as_ref() == Some(&parent))
            );
            assert_eq!(
                service
                    .bundle(&request, run.bundle_digest)
                    .await
                    .unwrap()
                    .bundle,
                bundle
            );
            assert_eq!(service.run_view(&run.run_id).await.unwrap().name, "Review");
            assert_eq!(
                service.journal.pending_reports().await.unwrap(),
                vec![run.run_id.clone()]
            );
            let claim = |value| {
                service
                    .journal
                    .set_report_claimed(run.run_id.clone(), value)
            };
            assert!(claim(true).await.unwrap());
            assert!(!claim(true).await.unwrap());
            assert!(claim(false).await.unwrap());
            assert!(claim(true).await.unwrap());
            rusqlite::Connection::open(harness.dir.path().join("workflows.sqlite"))
                .unwrap()
                .execute(
                    "UPDATE workflow_runs SET report_claimed=0 WHERE id=?",
                    [&run.run_id],
                )
                .unwrap();
            service
                .rename_run(
                    &request,
                    intent(WorkflowRenameRunRequest {
                        request_id: "reproject".into(),
                        run_id: run.run_id.clone(),
                        name: "Renamed".into(),
                    }),
                )
                .await
                .unwrap();
            assert!(service.journal.pending_reports().await.unwrap().is_empty());
            service
                .registry
                .remove_chat(&parent, ChatRemovalReason::UserDeletion)
                .unwrap();
            service
                .registry
                .remove_workflow_run(&ChatId::parse_str(&run.run_id).unwrap())
                .await
                .unwrap();
            service.registry.flush().await.unwrap();
            let harness = harness.reopen().await;
            let service = &harness.service;
            service.registry.add_chat(chat(&parent)).unwrap();
            service.recover_registry().await.unwrap();
            let runs = sidebar(service, &request).await.unwrap();
            assert_eq!(runs.len(), 2);
            service.registry.remove_workflow_run(&id).await.unwrap();
            start.snapshot.chat_rights = Some(service.driver.workflow_ceiling(&parent).unwrap());
            let replay = service.start_registered(start).await.unwrap();
            assert_eq!(replay.run_id, run.run_id);
            assert!(service.journal.pending_reports().await.unwrap().is_empty());
            assert_eq!(
                service.registry.snapshot().workflow_runs[&id].parent_chat_id,
                None
            );
            for row in runs {
                assert_eq!(row.parent_chat_id, None);
                assert_eq!(
                    row.origin,
                    WorkflowRunOrigin::Chat {
                        chat_id: parent.clone()
                    }
                );
            }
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
            service
                .settings
                .set_transcript_search_enabled(true)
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
async fn manual_preview_binds_saved_identity_inputs_and_optional_limit() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "copy".into(),
                        definition_id: "definition-a".into(),
                        expected_revision: None,
                        name: "Copy".into(),
                        bundle: revision_bundle(1),
                    }),
                )
                .await
                .unwrap();
            let unlimited: WorkflowBudget = serde_json::from_value(json!({})).unwrap();
            assert_eq!(serde_json::to_value(&unlimited).unwrap(), json!({}));
            assert!(check_budget(&WorkflowBudget { max_launches: 0 }).is_err());
            assert!(
                check_budget(&WorkflowBudget {
                    max_launches: 10_001
                })
                .is_ok()
            );
            let preview = service
                .preview(&browser(), intent(preview_request(unlimited.max_launches)))
                .await
                .unwrap();
            let start = start_request("unlimited", unlimited.max_launches, &preview.preview_digest);
            let mut copy = start.clone();
            copy.source = published_source(1);
            let mut changed = start.clone();
            changed.inputs = inputs("different");
            for invalid in [copy, changed] {
                let error = service
                    .start(&browser(), intent(invalid))
                    .await
                    .unwrap_err();
                assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_PREVIEW_CHANGED);
            }
            service.start(&browser(), intent(start)).await.unwrap();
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
async fn workflow_activity_order_reflects_commits_before_any_sidebar_read() {
    use garcon_chats::{
        chat_order_ranking::build_entry_order_comparator,
        metadata_store::{ExistingTranscriptPreview, MetadataIndex, MetadataTranscriptSource},
        registry_contracts::ChatRegistryEntry,
    };
    use garcon_contract::{chat_id::ChatId, chat_order_sort::ChatOrderSortKey};

    struct NoChats;

    impl MetadataTranscriptSource for NoChats {
        fn existing_view_id(
            &self,
            _: &ChatId,
        ) -> Result<Option<String>, Box<dyn std::error::Error>> {
            panic!("workflow ordering must not read chat transcripts")
        }

        fn existing_preview(
            &self,
            _: &ChatRegistryEntry,
            _: &ChatId,
        ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn std::error::Error>> {
            panic!("workflow ordering must not read chat previews")
        }
    }

    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            let service = &mut harness.service;
            let metadata = MetadataIndex::open(
                service.registry.clone(),
                Rc::new(NoChats),
                Default::default(),
            )
            .await;
            let _subscription = publish_metadata(&service.journal, metadata.clone());
            service.metadata = Some(metadata.clone());
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let start = |id| intent(start_request(id, 2, &preview.preview_digest));
            let first = service
                .start(&browser(), start("start-first"))
                .await
                .unwrap();
            harness.clock.advance(1000);
            let second = service
                .start(&browser(), start("start-second"))
                .await
                .unwrap();
            let compare = || {
                let snapshot = metadata.validated_metadata();
                let order = build_entry_order_comparator(ChatOrderSortKey::Activity, &snapshot);
                order(&first.run_id, &second.run_id)
            };
            assert!(compare() > 0.0);
            harness.clock.advance(1000);
            service
                .journal
                .commit(
                    first.run_id.clone(),
                    JournalCommit {
                        expected_version: first.journal_version.get(),
                        operations: vec![sidebar_operation(
                            &first.run_id,
                            0,
                            "write",
                            WorkflowOperationKind::Shell,
                        )],
                        subscriptions: Vec::new(),
                        deliveries: Vec::new(),
                        terminal: None,
                    },
                )
                .await
                .unwrap();
            assert!(compare() < 0.0);
            sidebar(service, &browser()).await.unwrap();
            assert!(compare() < 0.0);
            metadata.close().await;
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
            after_set_aside_step: None,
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
                        route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
                            agent_id: "claude".into(),
                            selection: garcon_contract::start_selection::ResolvedModelSelection {
                                model: "synthetic-model".into(),
                                api_provider_id: None,
                                model_endpoint_id: None,
                                model_protocol: None,
                            },
                        }),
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
        run_defaults: None,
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
async fn scheduled_starts_validate_the_approved_plan_and_replay_the_same_slot() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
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
            let captured = inputs("scheduled topic");
            let preview = |inputs| TriggeredWorkflowPreview {
                definition_id: "definition-a".into(),
                revision: 1,
                target: target.clone(),
                inputs,
                budget: budget.clone(),
            };
            let approved = service
                .preview_triggered(preview(captured.clone()), &signal)
                .await
                .unwrap();
            let new = || TriggeredWorkflowStart {
                launch: preview(captured.clone()),
                preview_digest: approved.preview_digest.clone(),
                actor: "account:synthetic".into(),
                actor_username: Some("synthetic-user".into()),
                origin: WorkflowRunOrigin::Schedule {
                    schedule_id: "schedule-1".into(),
                    slot_utc: "2026-12-12T00:00:00.000Z".into(),
                },
                receipt: Receipt {
                    actor: "account:synthetic".into(),
                    operation_id: "receipt-1".into(),
                    intent_digest: "sha256:synthetic".into(),
                },
            };
            let mut unapproved = new();
            unapproved.actor = "unapproved".into();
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
                approved.preview_digest
            );
            assert_eq!(run.origin, new().origin);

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

async fn pending_operation(
    service: &WorkflowRunService,
    source: WorkflowLaunchSource,
    action: &str,
    kind: WorkflowOperationKind,
) -> (String, String) {
    let preview = service
        .preview(
            &browser(),
            intent(WorkflowPreviewRequest {
                source: source.clone(),
                ..preview_request(4)
            }),
        )
        .await
        .unwrap();
    let run = service
        .start(
            &browser(),
            intent(WorkflowStartRequest {
                source,
                ..start_request("start-late", 4, &preview.preview_digest)
            }),
        )
        .await
        .unwrap();
    let run_id = run.run_id;
    let operation = sidebar_operation(&run_id, 0, action, kind);
    let operation_id = operation.id.clone();
    service
        .journal
        .commit(
            run_id.clone(),
            JournalCommit {
                expected_version: run.journal_version.get(),
                operations: vec![operation],
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        )
        .await
        .unwrap();
    (run_id, operation_id)
}

#[tokio::test]
async fn a_decision_pins_the_provider_revision_and_canonical_project_across_replay() {
    use garcon_stores::workflows::records::SelectionBinding;
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            harness.use_monty().await;
            let service = &harness.service;
            let mut bundle = revision_bundle(2);
            bundle.files.insert(
                "main.py".into(),
                r#"
async def run(wf, inputs):
    return await wf.ask("Choose a folder and model", name="pick", fields={"folder": "project", "reviewer": "model"})

workflow(name="Folder", inputs={"topic": "text"}, run=run)
"#
                .into(),
            );
            service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "publish-question".into(),
                        definition_id: "example".into(),
                        expected_revision: Some(1),
                        name: "Folder".into(),
                        bundle,
                    }),
                )
                .await
                .unwrap();
            let (run_id, operation_id) = pending_operation(
                service,
                WorkflowLaunchSource::Published {
                    definition_id: "example".into(),
                    revision: 2,
                },
                "pick",
                WorkflowOperationKind::UserDecision,
            )
            .await;
            let answer = |executor: &str| {
                intent(WorkflowDecideRequest {
                    request_id: "choose".into(),
                    run_id: run_id.clone(),
                    operation_id: operation_id.clone(),
                    choice: String::new(),
                    fields: WorkflowData::from([(
                        "folder".into(),
                        json!({"kind":"project","executorId":executor,"projectPath":"/selected"}),
                    ), ("reviewer".into(), json!({
                        "kind":"model","executorId":"local","agentId":"agent-a","model":"remote-a",
                        "apiProviderId":"provider-a","modelEndpointId":"endpoint-a","thinkingMode":null
                    }))]),
                    approve_bypass: false,
                    bypass_settings: None,
                })
            };
            assert!(service.decide(&browser(), answer("offline")).await.is_err());
            harness.launch.folders.borrow_mut().insert(
                ("local".into(), "/selected".into()),
                Ok("/canonical".into()),
            );
            let accepted = service.decide(&browser(), answer("local")).await.unwrap();
            *harness.launch.provider_revision.borrow_mut() = 2;
            harness.launch.folders.borrow_mut().insert(
                ("local".into(), "/selected".into()),
                Err("not-found".into()),
            );
            let replay = service.decide(&browser(), answer("local")).await.unwrap();
            assert_eq!(accepted.journal_version, replay.journal_version);
            let targets = service.run_detail_record(&run_id).await.unwrap().snapshot.targets;
            assert!(targets.selections.iter().any(|binding| matches!(binding,
                SelectionBinding::Model { spec, provider_revision: Some(1) }
                    if spec.api_provider_id.as_deref() == Some("provider-a") && spec.model == "remote-a")));
            assert!(targets.selections.iter().any(|binding| matches!(binding,
                SelectionBinding::Project { spec, canonical_path: Some(path) }
                    if spec.project_path == "/selected" && path == "/canonical")));
            let view = service
                .run_detail(&browser(), run_id.clone(), None)
                .await
                .unwrap();
            assert_eq!(
                view.trace[0].result,
                Some(json!(answer("local").body.fields))
            );
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn late_bypass_approves_the_pending_scope_once_and_replays_the_receipt() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let (run_id, operation_id) =
                pending_operation(service, source(), "write", WorkflowOperationKind::Agent).await;
            let scope = garcon_contract::workflows::WorkflowSettings {
                permission_mode: Some(PermissionMode::BypassPermissions),
                executor_id: Some("local".into()),
                project_path: Some("/synthetic".into()),
                agent_id: Some("writer".into()),
                model: Some("native-a".into()),
                ..Default::default()
            };
            let approval = |id: &str| {
                intent(WorkflowDecideRequest {
                    request_id: id.into(),
                    run_id: run_id.clone(),
                    operation_id: operation_id.clone(),
                    choice: String::new(),
                    fields: WorkflowData::new(),
                    approve_bypass: true,
                    bypass_settings: Some(scope.clone()),
                })
            };
            assert!(
                service
                    .decide(&browser(), approval("premature"))
                    .await
                    .is_err()
            );
            service
                .journal
                .request_bypass(run_id.clone(), operation_id.clone(), scope.clone())
                .await
                .unwrap();
            let view = service
                .run_detail(&browser(), run_id.clone(), None)
                .await
                .unwrap();
            assert_eq!(view.pending.len(), 1);
            assert_eq!(view.pending[0].pending_bypass.as_ref(), Some(&scope));
            let mut stale = approval("stale").body;
            stale.bypass_settings.as_mut().unwrap().project_path = Some("/different".into());
            assert!(service.decide(&browser(), intent(stale)).await.is_err());
            let accepted = service
                .decide(&browser(), approval("approve"))
                .await
                .unwrap();
            let replay = service
                .decide(&browser(), approval("approve"))
                .await
                .unwrap();
            assert_eq!(accepted.journal_version, replay.journal_version);
            assert!(
                service
                    .decide(&browser(), approval("duplicate"))
                    .await
                    .is_err()
            );
            let detail = service.run_detail_record(&run_id).await.unwrap();
            assert!(detail.pending_bypass.is_empty());
            assert_eq!(detail.approved_scopes, [scope]);
            harness.close().await;
        })
        .await;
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
            let snapshot = sidebar(service, &browser()).await.unwrap();
            assert_eq!(snapshot.len(), 1);
            let view = &snapshot[0];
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
            assert_eq!(view.definition_id.as_deref(), Some("example"));
            assert_eq!(view.project_path, target().project_path);
            assert_eq!(view.executor_id, target().executor_id);
            assert!(view.child_chat_ids.is_empty());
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
            let error = sidebar(service, &cancelled).await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::REQUEST_CANCELLED);
            assert_eq!(refusal.status, 499);
            assert!(!refusal.retryable);
            let snapshot = sidebar(service, &browser()).await.unwrap();
            assert_eq!(snapshot.len(), 1);
            assert_eq!(snapshot[0].run_id, run.run_id);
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
                after_set_aside_step: None,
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
            let error = sidebar(service, &browser()).await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE);
            assert_eq!(refusal.status, 503);
            assert!(refusal.retryable);
            let error = sidebar(service, &browser()).await.unwrap_err();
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
            after_set_aside_step: None,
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
            let mut read = Box::pin(sidebar(service, &request));
            assert!(futures::poll!(read.as_mut()).is_pending());
            held.wait_entered();
            request.signal().cancel();
            held.release();
            let error = read.await.unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::REQUEST_CANCELLED);
            assert_eq!(refusal.status, 499);
            assert!(!refusal.retryable);
            let snapshot = sidebar(service, &browser()).await.unwrap();
            assert_eq!(snapshot.len(), 1);
            assert_eq!(snapshot[0].run_id, run.run_id);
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
            let mut read = Box::pin(sidebar(service, &request));
            assert!(futures::poll!(read.as_mut()).is_pending());
            held.wait_entered();
            drop(read);
            held.release();
            let snapshot = sidebar(service, &browser()).await.unwrap();
            assert_eq!(snapshot.len(), 1);
            assert_eq!(snapshot[0].run_id, run.run_id);
            let second = service
                .start(
                    &browser(),
                    intent(start_request("start-drop-2", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            assert_ne!(second.run_id, run.run_id);
            assert_eq!(run_count(service).await, 2);
            let snapshot = sidebar(service, &browser()).await.unwrap();
            assert_eq!(snapshot.len(), 2);
            harness.close().await;
        })
        .await;
}

#[test]
fn sidebar_group_uses_only_unambiguous_launch_projects_or_the_effective_default() {
    let mut program = crate::workflows::test_support::agent_program();
    let mut target = target();
    let mut values = inputs("synthetic");
    let group = |executor: &str, path: &str| SidebarGroup {
        executor_id: executor.to_owned(),
        project_path: path.to_owned(),
    };
    assert_eq!(
        SidebarGroup::resolve(&target, &program, &values),
        group("local", "/projects/synthetic")
    );
    let settings = &mut program.actions[0].settings;
    settings.inherits_project = true;
    settings.executor_id = Some("saved".into());
    settings.project_path = Some("/saved".into());
    assert_eq!(
        SidebarGroup::resolve(&target, &program, &values),
        group("saved", "/saved")
    );
    target.project_spec = Some(WorkflowProjectSpec {
        executor_id: "temporary".into(),
        project_path: "/override".into(),
    });
    assert_eq!(
        SidebarGroup::resolve(&target, &program, &values),
        group("temporary", "/override")
    );
    let project =
        |executor: &str| json!({"kind":"project","executorId":executor,"projectPath":"/chosen"});
    values.insert("other".into(), project("ignored"));
    program
        .inputs
        .insert("other".into(), WorkflowFieldType::Json);
    program
        .inputs
        .insert("primary".into(), WorkflowFieldType::Project);
    values.insert("primary".into(), project("remote"));
    assert_eq!(
        SidebarGroup::resolve(&target, &program, &values),
        group("remote", "/chosen")
    );
    program
        .inputs
        .insert("second".into(), WorkflowFieldType::ProjectAllowNew);
    values.insert("second".into(), project("remote"));
    assert_eq!(
        SidebarGroup::resolve(&target, &program, &values),
        group("remote", "/chosen")
    );
    values.insert("second".into(), project("other"));
    assert_eq!(
        SidebarGroup::resolve(&target, &program, &values),
        SidebarGroup::default()
    );
}

#[tokio::test]
async fn simultaneous_starts_replay_one_registry_entry_and_repair_partial_writes() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let preview = service
                .preview(&browser(), intent(preview_request(2)))
                .await
                .unwrap();
            let request = browser();
            let start = || {
                service.start(
                    &request,
                    intent(start_request("same-launch", 2, &preview.preview_digest)),
                )
            };
            let (first, second) = tokio::join!(start(), start());
            let run = first.unwrap();
            assert_eq!(second.unwrap().run_id, run.run_id);
            let id = garcon_contract::chat_id::ChatId::parse_str(&run.run_id).unwrap();
            assert_eq!(service.registry.snapshot().workflow_runs.len(), 1);
            assert!(!service.registry.has_chat(&id));
            service.registry.remove_workflow_run(&id).await.unwrap();
            service
                .settings
                .remove_from_all_order_lists(&id)
                .await
                .unwrap();
            let harness = harness.reopen().await;
            let service = &harness.service;
            service.recover_registry().await.unwrap();
            assert_eq!(
                service.registry.snapshot().workflow_runs[&id]
                    .definition_id
                    .as_deref(),
                Some("example")
            );
            assert_eq!(
                service.settings.snapshot().normal_chat_ids,
                std::slice::from_ref(&run.run_id)
            );
            let replay = service
                .start(
                    &request,
                    intent(start_request("same-launch", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            assert_eq!(replay.run_id, run.run_id);
            let orphan = service.driver.allocate_run_id().unwrap();
            let record = service.registry.snapshot().workflow_runs[&id].clone();
            service
                .registry
                .register_workflow_run(orphan.clone(), record)
                .await
                .unwrap();
            service
                .settings
                .ensure_workflow_order(&orphan, false)
                .await
                .unwrap();
            service.recover_registry().await.unwrap();
            assert!(!service.registry.has_entry(&orphan));
            assert_eq!(service.settings.snapshot().normal_chat_ids, [run.run_id]);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn a_deleted_launch_receipt_cannot_alias_a_new_run_after_restart() {
    use garcon_contract::workflows::WorkflowDeleteRunRequest;
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let request = browser();
            let service = &harness.service;
            let preview = service
                .preview(&request, intent(preview_request(2)))
                .await
                .unwrap();
            let start = |key| intent(start_request(key, 2, &preview.preview_digest));
            let deleted = service.start(&request, start("original")).await.unwrap();
            service
                .stop(
                    &request,
                    intent(WorkflowRunCommand {
                        request_id: "stop-original".into(),
                        run_id: deleted.run_id.clone(),
                    }),
                )
                .await
                .unwrap();
            let delete = |run_id: String| {
                intent(WorkflowDeleteRunRequest {
                    request_id: "delete-original".into(),
                    run_id,
                    expected_child_chat_ids: Vec::new(),
                })
            };
            service
                .delete_run(&request, delete(deleted.run_id.clone()))
                .await
                .unwrap();
            let harness = harness.reopen().await;
            let service = &harness.service;
            service.recover_registry().await.unwrap();
            let next = service.start(&request, start("next")).await.unwrap();
            assert!(next.run_id > deleted.run_id);
            service
                .delete_run(&request, delete(deleted.run_id.clone()))
                .await
                .unwrap();
            service
                .stop(
                    &request,
                    intent(WorkflowRunCommand {
                        request_id: "stop-next".into(),
                        run_id: next.run_id.clone(),
                    }),
                )
                .await
                .unwrap();
            assert!(
                service
                    .delete_run(&request, delete(next.run_id.clone()))
                    .await
                    .is_err()
            );
            assert!(service.registry.has_entry(&next.run_id));
            assert!(service.start(&request, start("original")).await.is_err());
            assert_eq!(run_count(service).await, 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn retirement_and_automation_grants_exclude_each_other_for_the_same_definition() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let signal = CancellationToken::new();
            assert_eq!(
                service
                    .missing_workflows(vec!["example".into(), "missing".into()])
                    .await
                    .unwrap(),
                ["missing"]
            );
            service
                .publish(
                    &browser(),
                    intent(WorkflowPublishRequest {
                        request_id: "update-example".into(),
                        definition_id: "example".into(),
                        expected_revision: Some(1),
                        name: "Example".into(),
                        bundle: revision_bundle(2),
                    }),
                )
                .await
                .unwrap();
            let pin = service
                .retain_pinned_revision("example".into(), 1, &signal)
                .await
                .unwrap();
            assert!(
                service
                    .journal
                    .begin_definition_retirement("example".into())
                    .is_err()
            );
            assert!(
                service
                    .journal
                    .begin_definition_retirement("other".into())
                    .is_ok()
            );
            drop(pin);
            let retirement = service
                .journal
                .begin_definition_retirement("example".into())
                .unwrap();
            assert!(
                service
                    .retain_pinned_revision("example".into(), 1, &signal)
                    .await
                    .is_err()
            );
            assert!(
                service
                    .retain_definition_head("example".into(), 2, &signal)
                    .await
                    .is_err()
            );
            drop(retirement);
            let delete = |expected_head| {
                intent(
                    garcon_contract::workflows::WorkflowDeleteDefinitionRequest {
                        definition_id: "example".into(),
                        request_id: "delete-example".into(),
                        expected_head,
                    },
                )
            };
            assert!(
                service
                    .delete_definition(&browser(), delete(1))
                    .await
                    .is_err()
            );
            drop(
                service
                    .retain_definition_head("example".into(), 2, &signal)
                    .await
                    .unwrap(),
            );
            service
                .delete_definition(&browser(), delete(2))
                .await
                .unwrap();
            assert_eq!(
                service
                    .missing_workflows(vec!["example".into(), "missing".into()])
                    .await
                    .unwrap(),
                ["example", "missing"]
            );
            service
                .delete_definition(&browser(), delete(2))
                .await
                .unwrap();
            assert!(
                service
                    .delete_definition(&browser(), delete(1))
                    .await
                    .is_err()
            );
            assert!(
                service
                    .retain_pinned_revision("example".into(), 1, &signal)
                    .await
                    .is_err()
            );
            assert!(
                service
                    .retain_definition_head("example".into(), 2, &signal)
                    .await
                    .is_err()
            );
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn abandoned_unknown_attempt_allows_branch_archive_but_prevents_deletion() {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        chat_id::ChatId, preambles::ChatPreambleSelection, workflows::WorkflowDeleteRunRequest,
    };
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let request = browser();
            let preview = service
                .preview(&request, intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &request,
                    intent(start_request("start-abandon", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let id = run.run_id;
            let child = ChatId::parse_str(&sidebar_chat(1)).unwrap();
            let op = sidebar_operation(&id, 0, "probe", WorkflowOperationKind::Agent);
            let operation_id = op.id.clone();
            service
                .journal
                .commit(
                    id.clone(),
                    JournalCommit {
                        expected_version: run.journal_version.get(),
                        operations: vec![op],
                        subscriptions: vec![],
                        deliveries: vec![],
                        terminal: None,
                    },
                )
                .await
                .unwrap();
            let attempt = sidebar_claim(
                service,
                &id,
                &operation_id,
                "abandon",
                Some(child.to_string()),
            )
            .await;
            let archive = || {
                intent(WorkflowRunCommand {
                    request_id: "archive-abandon".into(),
                    run_id: id.clone(),
                })
            };
            assert!(service.archive(&request, archive()).await.is_err());
            service
                .journal
                .settle(SettleRequest {
                    run_id: id.clone(),
                    operation_id: operation_id.clone(),
                    attempt,
                    outcome: AttemptOutcome::Unknown {
                        reason: "Executor disconnected".into(),
                    },
                })
                .await
                .unwrap();
            assert!(service.archive(&request, archive()).await.is_err());
            let journal_version = service.run_view(&id).await.unwrap().journal_version;
            service
                .abandon(
                    &request,
                    intent(WorkflowAbandonRequest {
                        request_id: "abandon".into(),
                        run_id: id.clone(),
                        operation_id,
                        attempt,
                        journal_version,
                        confirm: true,
                    }),
                )
                .await
                .unwrap();
            let outstanding = service.run_detail_record(&id).await.unwrap().outstanding;
            assert_eq!(outstanding.unknown_attempts, 1);
            assert_eq!(outstanding.claimed_attempts, 0);
            assert!(outstanding.can_archive);
            let delete = |expected: Vec<ChatId>| {
                intent(WorkflowDeleteRunRequest {
                    request_id: "delete".into(),
                    run_id: id.clone(),
                    expected_child_chat_ids: expected,
                })
            };
            let error = service
                .delete_run(&request, delete(Vec::new()))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            assert!(!service.run_view(&id).await.unwrap().archived);
            let reservation = service
                .registry
                .reserve_workflow_child(child.clone(), &id)
                .unwrap();
            service
                .registry
                .register_chat(
                    NewChatRegistryEntry::new(
                        child.clone(),
                        "synthetic".into(),
                        "model".into(),
                        "/repo".into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    ),
                    Some(&reservation),
                )
                .unwrap();
            drop(reservation);
            service.settings.ensure_in_normal(&child).await.unwrap();
            assert!(service.archive(&request, archive()).await.unwrap().archived);
            assert!(service.archive(&request, archive()).await.unwrap().archived);
            assert!(service.settings.is_archived(&id));
            assert!(service.settings.is_archived(&child));
            let error = service
                .delete_run(&request, delete(vec![child.clone()]))
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            assert!(
                service
                    .journal
                    .pending_deletions()
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(service.registry.has_chat(&child));
            assert!(service.registry.has_entry(&id));
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn archive_and_delete_preserve_contacted_chats_and_refuse_an_incomplete_owned_set() {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        chat_id::ChatId,
        preambles::ChatPreambleSelection,
        workflows::{WorkflowDeleteDefinitionRequest, WorkflowDeleteRunRequest},
    };

    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let request = browser();
            let preview = service
                .preview(&request, intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &request,
                    intent(start_request("start-branch", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let id = run.run_id;
            let command = |request_id: &str| {
                intent(WorkflowRunCommand {
                    request_id: request_id.into(),
                    run_id: id.clone(),
                })
            };
            let delete = |expected: Vec<ChatId>| {
                intent(WorkflowDeleteRunRequest {
                    request_id: "delete".into(),
                    run_id: id.clone(),
                    expected_child_chat_ids: expected,
                })
            };
            assert!(
                service
                    .archive(&request, command("early-archive"))
                    .await
                    .is_err()
            );
            assert!(
                service
                    .delete_run(&request, delete(Vec::new()))
                    .await
                    .is_err()
            );
            let child = ChatId::parse_str("1783725900000123").unwrap();
            let contacted = ChatId::parse_str("1783725900000456").unwrap();
            let reservation = service
                .registry
                .reserve_workflow_child(child.clone(), &id)
                .unwrap();
            for chat in [&child, &contacted] {
                service
                    .registry
                    .register_chat(
                        NewChatRegistryEntry::new(
                            chat.clone(),
                            "synthetic".into(),
                            "model".into(),
                            "/repo".into(),
                            ChatPreambleSelection {
                                revision: 0,
                                ordered_preamble_ids: vec![],
                            },
                        ),
                        (chat == &child).then_some(&reservation),
                    )
                    .unwrap();
                service.settings.ensure_in_normal(chat).await.unwrap();
            }
            drop(reservation);
            service.stop(&request, command("stop")).await.unwrap();
            let error = service
                .delete_run(
                    &request,
                    intent(WorkflowDeleteRunRequest {
                        request_id: "unavailable".into(),
                        run_id: id.clone(),
                        expected_child_chat_ids: vec![child.clone()],
                    }),
                )
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            assert!(!service.run_view(&id).await.unwrap().archived);
            assert!(!service.settings.is_archived(&id));
            assert!(
                service
                    .journal
                    .pending_deletions()
                    .await
                    .unwrap()
                    .is_empty()
            );
            service.registry.flush().await.unwrap();
            service
                .journal
                .archive_branch(
                    ArchiveRequest {
                        receipt: receipt(&request, "archive", command("archive").digest),
                        run_id: id.clone(),
                    },
                    Some(vec![child.to_string()]),
                )
                .await
                .unwrap();
            assert!(!service.settings.is_archived(&child));
            let harness = harness.reopen().await;
            let service = &harness.service;
            service.recover_registry().await.unwrap();
            assert!(service.settings.is_archived(&id));
            assert!(service.journal.pending_archives().await.unwrap().is_empty());
            service
                .delete_definition(
                    &request,
                    intent(WorkflowDeleteDefinitionRequest {
                        definition_id: "example".into(),
                        request_id: "delete-example".into(),
                        expected_head: 1,
                    }),
                )
                .await
                .unwrap();
            let history = sidebar(service, &request).await.unwrap();
            assert_eq!(history.len(), 1);
            assert!(history[0].is_archived);
            assert_eq!(history[0].child_chat_ids, std::slice::from_ref(&child));
            assert!(service.settings.is_archived(&child));
            assert!(!service.settings.is_archived(&contacted));
            service
                .settings
                .set_archived(child.to_string(), false, |_| true)
                .await
                .unwrap();
            service.archive(&request, command("archive")).await.unwrap();
            assert!(!service.settings.is_archived(&child));
            for expected in [Vec::new(), vec![child.clone()]] {
                let error = service
                    .delete_run(&request, delete(expected))
                    .await
                    .unwrap_err();
                assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_CONFLICT);
            }
            assert!(service.registry.has_chat(&child));
            assert!(service.registry.has_chat(&contacted));
            assert_eq!(
                service.registry.snapshot().workflow_parents[&child],
                ChatId::parse_str(&id).unwrap()
            );
            assert!(service.registry.has_entry(&id));
            assert_eq!(sidebar(service, &request).await.unwrap().len(), 1);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn deletion_refresh_follows_registry_detach() {
    use garcon_contract::workflows::WorkflowDeleteRunRequest;
    use std::{cell::RefCell, time::Duration};
    use tokio::sync::Notify;

    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            let request = browser();
            let preview = harness
                .service
                .preview(&request, intent(preview_request(2)))
                .await
                .unwrap();
            let run = harness
                .service
                .start(
                    &request,
                    intent(start_request(
                        "start-detach-refresh",
                        2,
                        &preview.preview_digest,
                    )),
                )
                .await
                .unwrap();
            let command = |request_id: &str| {
                intent(WorkflowRunCommand {
                    request_id: request_id.into(),
                    run_id: run.run_id.clone(),
                })
            };
            harness
                .service
                .stop(&request, command("stop-detach-refresh"))
                .await
                .unwrap();
            let published = Rc::new(RefCell::new(Vec::new()));
            let notified = Rc::new(Notify::new());
            let registry = harness.service.registry.clone();
            let run_id = Rc::new(RefCell::new(String::new()));
            let invalidations = Rc::new(
                crate::workflows::invalidation::WorkflowInvalidation::attach_to(
                    &harness.service.journal,
                    Rc::new({
                        let published = published.clone();
                        let notified = notified.clone();
                        let run_id = run_id.clone();
                        move |payload| {
                            let value: serde_json::Value =
                                garcon_js::json::from_slice(&payload).unwrap();
                            assert_eq!(value["type"], "workflows-invalidated");
                            let revision = value["revision"].as_u64().unwrap();
                            let registered = registry.has_entry(run_id.borrow().as_str());
                            published.borrow_mut().push((revision, registered));
                            if !registered {
                                notified.notify_one();
                            }
                        }
                    }),
                ),
            );
            harness.service.lifecycle.invalidations = Some(invalidations.clone());
            let service = &harness.service;
            *run_id.borrow_mut() = run.run_id.clone();
            service
                .delete_run(
                    &request,
                    intent(WorkflowDeleteRunRequest {
                        request_id: "delete-detach-refresh".into(),
                        run_id: run.run_id.clone(),
                        expected_child_chat_ids: Vec::new(),
                    }),
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), notified.notified())
                .await
                .unwrap();
            let revision = service.journal.revision();
            assert_eq!(published.borrow().last(), Some(&(revision, false)));
            assert!(!service.registry.has_entry(&run.run_id));
            assert!(
                !service
                    .settings
                    .snapshot()
                    .normal_chat_ids
                    .contains(&run.run_id)
            );
            invalidations.close().await;
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn publication_rejects_invalid_input_keys_and_preserves_unused_defaults() {
    LocalSet::new()
        .run_until(async {
            let mut harness = Harness::open().await;
            harness.use_monty().await;
            let publish = |name: &str| {
                let mut bundle = revision_bundle(2);
                bundle.run_defaults = Some(
                    serde_json::from_value(json!({
                        "inputDefaults":{(name):{"kind":"model","executorId":"local","agentId":"writer","model":"native","apiProviderId":null,"modelEndpointId":null,"thinkingMode":null}}
                    }))
                    .unwrap(),
                );
                intent(WorkflowPublishRequest {
                    request_id: "publish-defaults".into(),
                    definition_id: "example".into(),
                    expected_revision: Some(1),
                    name: "Example".into(),
                    bundle,
                })
            };
            for invalid in ["   ", "bad-name", "2reviewers"] {
                let error = harness
                    .service
                    .publish(&browser(), publish(invalid))
                    .await
                    .unwrap_err();
                assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_VALIDATION_FAILED);
            }
            let saved = harness
                .service
                .publish(&browser(), publish("_former_reviewer2"))
                .await
                .unwrap();
            assert_eq!(saved.revision, 2);
            let stored = harness
                .service
                .journal
                .bundle(saved.bundle_digest)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                stored.bundle.run_defaults.unwrap().input_defaults["_former_reviewer2"]["model"],
                "native"
            );
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn renames_active_and_archived_runs_without_touching_launch_or_definition() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::open().await;
            let service = &harness.service;
            let request = browser();
            let preview = service
                .preview(&request, intent(preview_request(2)))
                .await
                .unwrap();
            let run = service
                .start(
                    &request,
                    intent(start_request("start-rename", 2, &preview.preview_digest)),
                )
                .await
                .unwrap();
            let run_id = run.run_id.clone();
            let before = service
                .run_detail(&request, run_id.clone(), None)
                .await
                .unwrap();
            let rename = |request_id: &str, name: &str| {
                intent(WorkflowRenameRunRequest {
                    request_id: request_id.into(),
                    run_id: run_id.clone(),
                    name: name.into(),
                })
            };
            let too_long = "é".repeat(257);
            for invalid in ["", "   ", too_long.as_str()] {
                let error = service
                    .rename_run(&request, rename("bad-name", invalid))
                    .await
                    .unwrap_err();
                assert_eq!(code(error.as_ref()), ErrorCode::WORKFLOW_VALIDATION_FAILED);
            }
            assert_eq!(service.run_view(&run_id).await.unwrap().name, run.name);

            let active = service
                .rename_run(&request, rename("rename-active", "Active renamed"))
                .await
                .unwrap();
            assert_eq!(active.name, "Active renamed");
            assert!(!active.archived);
            let detail = service
                .run_detail(&request, run_id.clone(), None)
                .await
                .unwrap();
            assert_eq!(detail.run.name, "Active renamed");
            assert_eq!(detail.inputs, before.inputs);
            assert_eq!(detail.launch_target, before.launch_target);
            assert_eq!(detail.run.bundle_digest, before.run.bundle_digest);

            let command = |request_id: &str| {
                intent(WorkflowRunCommand {
                    request_id: request_id.into(),
                    run_id: run_id.clone(),
                })
            };
            service
                .stop(&request, command("stop-rename"))
                .await
                .unwrap();
            service
                .archive(&request, command("archive-rename"))
                .await
                .unwrap();

            let archived = service
                .rename_run(&request, rename("rename-archived", "Archived renamed"))
                .await
                .unwrap();
            assert_eq!(archived.name, "Archived renamed");
            assert!(archived.archived);
            let runs = sidebar(service, &request).await.unwrap();
            assert_eq!(runs.len(), 1);
            assert_eq!(runs[0].name, "Archived renamed");
            assert!(runs[0].is_archived);

            let second = service
                .rename_run(&request, rename("rename-second", "Second name"))
                .await
                .unwrap();
            assert_eq!(second.name, "Second name");
            let revision = service.journal.revision();
            let replayed = service
                .rename_run(&request, rename("rename-archived", "Archived renamed"))
                .await
                .unwrap();
            assert_eq!(replayed.name, "Second name");
            assert_eq!(service.journal.revision(), revision);

            let conflict = service
                .rename_run(&request, rename("rename-archived", "Different"))
                .await
                .unwrap_err();
            assert_eq!(code(conflict.as_ref()), ErrorCode::IDEMPOTENCY_CONFLICT);
            assert_eq!(
                service
                    .run_detail(&request, run_id.clone(), None)
                    .await
                    .unwrap()
                    .run
                    .name,
                "Second name"
            );
            assert_eq!(
                service
                    .definition(&request, "example".into(), None)
                    .await
                    .unwrap()
                    .definition
                    .name,
                "Example"
            );
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn recovery_repairs_the_other_runs_when_one_run_file_is_damaged() -> ExecutorResult<()> {
    LocalSet::new()
        .run_until(async {
            for damage in [
                "missing",
                "garbage",
                "truncated",
                "CREATE TABLE incompatible (id INTEGER)",
                "UPDATE execution_state SET snapshot_json='{}'",
            ] {
                let harness = Harness::open().await;
                let service = &harness.service;
                let request = browser();
                let preview = service
                    .preview(&request, intent(preview_request(2)))
                    .await?;
                let mut runs = Vec::new();
                for index in 0..3 {
                    let start =
                        start_request(&format!("start-{index}"), 2, &preview.preview_digest);
                    let run = service.start(&request, intent(start)).await?.run_id;
                    let id = garcon_contract::chat_id::ChatId::parse_str(&run)?;
                    service.registry.remove_workflow_run(&id).await?;
                    service.settings.remove_from_all_order_lists(&id).await?;
                    runs.push(run);
                }
                let directory = harness.dir.path().join("workflow-runs").join(&runs[1]);
                let journal = directory.join("journal.sqlite");
                match damage {
                    "missing" => std::fs::remove_file(&journal)?,
                    "garbage" => std::fs::write(&journal, [0x5a; 8192])?,
                    "truncated" => std::fs::write(&journal, &std::fs::read(&journal)?[..100])?,
                    statement => {
                        rusqlite::Connection::open(&journal)?.execute(statement, [])?;
                    }
                }
                service.recover_registry().await?;
                let listed = runs.iter().map(|run| service.registry.has_entry(run));
                assert_eq!(listed.collect::<Vec<_>>(), [true, false, true], "{damage}");
                assert_eq!(service.settings.snapshot().normal_chat_ids.len(), 2);
                assert!(service.run_detail_record(&runs[1]).await.is_err());
                assert!(service.journal.is_available(), "{damage}");
                harness.close().await;
            }
            Ok(())
        })
        .await
}

#[tokio::test]
async fn narrowing_scope_during_validation_prevents_remote_lookups() {
    use garcon_contract::script_permissions::ExecutorScope;
    LocalSet::new().run_until(async {
        let mut h = Harness::open().await;
        h.use_monty().await;
        let chat = garcon_contract::chat_id::ChatId::parse_str(&sidebar_chat(1)).unwrap();
        h.service.registry.add_chat(garcon_chats::store::NewChatRegistryEntry::new(
            chat.clone(), "agent-a".into(), "native-a".into(), "/repo".into(),
            garcon_contract::preambles::ChatPreambleSelection {
                revision: 0, ordered_preamble_ids: vec![],
            },
        )).unwrap();
        h.workspace.rules.borrow_mut().scope = ExecutorScope::AllExecutors;
        let input = serde_json::from_value(json!({
            "model":"native-a",
            "source":"async def run(wf, inputs):\n    return await wf.run_shell('pwd', project=create_project_spec(executor_id='other', project_path='/private'))\nworkflow(name='Review', run=run)"
        })).unwrap();
        let signal = CancellationToken::new();
        let error = {
            let mut planning = std::pin::pin!(h.service.plan_script(&chat, &input, &signal));
            std::future::poll_fn(|cx| {
                let result = planning.as_mut().poll(cx);
                if result.is_pending() && !h.launch.catalog_lookups.borrow().is_empty() {
                    h.workspace.rules.borrow_mut().scope = ExecutorScope::ThisExecutor;
                }
                result
            }).await.err().unwrap()
        };
        assert!(h.launch.folder_lookups.borrow().is_empty());
        assert_eq!(*h.launch.catalog_lookups.borrow(), ["local"]);
        assert_eq!(error, "source:2: The target is outside the starting chat's executor scope.");
        h.close().await;
    }).await;
}

#[test]
fn script_workflow_inputs_default_only_missing_executors_and_name_bad_fields() {
    use garcon_contract::script::ScriptStartWorkflow;
    let schema = BTreeMap::from([
        ("folder".into(), WorkflowFieldType::Project),
        ("reviewer".into(), WorkflowFieldType::Model),
    ]);
    let bundle = revision_bundle(1);
    let resolve =
        |input: &ScriptStartWorkflow| script::inputs_for(input, &bundle, &schema, "remote");
    let mut args = json!({"inputs":{"folder":{"project_path":"/project"},"reviewer":{"agent_id":"test","model":"example"}}});
    let input: ScriptStartWorkflow = serde_json::from_value(args.clone()).unwrap();
    let data = resolve(&input).unwrap();
    assert_eq!(data["folder"]["executorId"], "remote");
    assert_eq!(data["reviewer"]["executorId"], "remote");
    for (key, value, field) in [
        ("folder", json!({}), "project_path"),
        ("folder", json!({"agent_id":"test"}), "agent_id"),
        (
            "reviewer",
            json!({"project_path":"/project"}),
            "project_path",
        ),
        ("reviewer", json!({"model":"example"}), "agent_id"),
        (
            "folder",
            json!({"project_path":"/project","typo":1}),
            "typo",
        ),
    ] {
        let mut bad = args.clone();
        bad["inputs"][key] = value;
        let error = resolve(&serde_json::from_value(bad).unwrap()).unwrap_err();
        assert!(error.contains(key) && error.contains(field), "{error}");
    }
    args["inputs"]["folder"]["executor_id"] = "explicit".into();
    let data = resolve(&serde_json::from_value(args).unwrap()).unwrap();
    assert_eq!(data["folder"]["executorId"], "explicit");
}

#[tokio::test]
async fn script_workflow_pins_source_inputs_and_limit_before_start() {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        chat_id::ChatId, preambles::ChatPreambleSelection, script::ScriptStartWorkflow,
    };
    LocalSet::new().run_until(check_plan()).await;
    async fn check_plan() {
        let mut h = Harness::open().await;
        h.use_monty().await;
        let launch = FakeLaunchContext {
            ready_remote: Some("other".into()),
            ..FakeLaunchContext::new()
        };
        launch
            .folders
            .borrow_mut()
            .insert(("other".into(), "/repo".into()), Ok("/repo".into()));
        h.service.launch = Rc::new(launch);
        let service = &h.service;
        let chat = ChatId::parse_str(&sidebar_chat(1)).unwrap();
        service
            .registry
            .add_chat(NewChatRegistryEntry::new(
                chat.clone(),
                "agent-a".into(),
                "native-a".into(),
                "/repo".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            ))
            .unwrap();
        let signal = CancellationToken::new();
        let source = "async def run(wf, inputs):\n    return inputs[\"branch\"]\nworkflow(name=\"Review\", inputs={\"branch\":\"text\"}, run=run)";
        let args = json!({"source":source,"inputs":{"branch":"main"},"ref":"test"});
        let mut input: ScriptStartWorkflow = serde_json::from_value(args).unwrap();
        let plan = service.plan_script(&chat, &input, &signal).await.unwrap();
        let identity = plan.identity.clone();
        let selection_source = "async def run(wf, inputs):\n    return 1\nworkflow(name='Unused', inputs={'where':'project'}, run=run)";
        let remote:ScriptStartWorkflow=serde_json::from_value(json!({"source":selection_source, "inputs":{"where":{"executor_id":"other","project_path":"/repo"}}})).unwrap();
        let reason = service
            .plan_script(&chat, &remote, &signal)
            .await
            .err()
            .unwrap();
        assert_eq!(
            reason,
            "source:3: The target is outside the starting chat's executor scope."
        );
        let invalid_agent: ScriptStartWorkflow = serde_json::from_value(
            json!({"source":source,"inputs":{"branch":"main"},"agent_id":"shell"}),
        )
        .unwrap();
        assert!(
            service
                .plan_script(&chat, &invalid_agent, &signal)
                .await
                .is_err()
        );
        let command:ScriptStartWorkflow=serde_json::from_value(json!({"source":"async def run(wf, inputs):\n    await wf.run_shell('echo test',project=inputs['folder'])\nworkflow(name='Command',inputs={'folder':'project'}, run=run)","inputs":{"folder":{"executor_id":"local","project_path":"/repo"}}})).unwrap();
        let set_mode = |mode| {
            service
                .registry
                .update_chat(
                    &chat,
                    garcon_chats::store::ChatRegistryPatch {
                        permission_mode: Some(mode),
                        ..Default::default()
                    },
                )
                .unwrap()
        };
        set_mode(PermissionMode::BypassPermissions);
        let bypass = service.plan_script(&chat, &command, &signal).await.unwrap();
        assert!(bypass.rights.approved_launches.is_empty());
        set_mode(PermissionMode::Default);
        assert!(
            service
                .plan_script(&chat, &command, &signal)
                .await
                .unwrap()
                .exact
        );
        let mut bundle = revision_bundle(1);
        bundle.run_defaults = Some(garcon_contract::workflows::WorkflowRunDefaults {
            model_spec: Some(garcon_contract::workflows::WorkflowModelSpec {
                executor_id: "other".into(),
                agent_id: "agent-a".into(),
                model: "native-a".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                thinking_mode: None,
            }),
            ..Default::default()
        });
        service
            .publish(
                &browser(),
                intent(WorkflowPublishRequest {
                    definition_id: "move".into(),
                    request_id: "save-move".into(),
                    expected_revision: None,
                    name: "Moved".into(),
                    bundle,
                }),
            )
            .await
            .unwrap();
        let moved: ScriptStartWorkflow =
            serde_json::from_value(json!({"workflow":"move","executor_id":"local"})).unwrap();
        let moved = service.plan_script(&chat, &moved, &signal).await.unwrap();
        assert_eq!(moved.target.model_spec.unwrap().executor_id, "local");
        let mut inherit_bundle = revision_bundle(1);
        inherit_bundle.files.insert(
            "main.py".into(),
            "async def run(wf, inputs):\n    await wf.start_chat('Review', project=inputs['folder'])\nworkflow(name='Inherit', inputs={'folder':'project'}, run=run)".into(),
        );
        inherit_bundle.run_defaults = Some(garcon_contract::workflows::WorkflowRunDefaults {
            project_spec: Some(garcon_contract::workflows::WorkflowProjectSpec {
                executor_id: "other".into(),
                project_path: "/repo".into(),
            }),
            model_spec: Some(garcon_contract::workflows::WorkflowModelSpec {
                executor_id: "local".into(),
                agent_id: "agent-a".into(),
                model: "native-a".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                thinking_mode: None,
            }),
            ..Default::default()
        });
        service
            .publish(
                &browser(),
                intent(WorkflowPublishRequest {
                    definition_id: "inherit".into(),
                    request_id: "save-inherit".into(),
                    expected_revision: None,
                    name: "Inherit".into(),
                    bundle: inherit_bundle.clone(),
                }),
            )
            .await
            .unwrap();
        h.workspace.rules.borrow_mut().scope =
            garcon_contract::script_permissions::ExecutorScope::AllExecutors;
        let folder_executor = |plan: &script::ScriptPlan| {
            let inputs = &plan.presentation.workflow.as_ref().unwrap().inputs;
            garcon_js::json::from_str::<serde_json::Value>(inputs).unwrap()["folder"]["executorId"]
                .clone()
        };
        let plain: ScriptStartWorkflow = serde_json::from_value(
            json!({"workflow":"inherit","inputs":{"folder":{"project_path":"/repo"}}}),
        )
        .unwrap();
        let plain = service.plan_script(&chat, &plain, &signal).await.unwrap();
        assert_eq!(folder_executor(&plain), "other");
        let called: ScriptStartWorkflow =
            serde_json::from_value(json!({"workflow":"inherit","executor_id":"local","inputs":{"folder":{"project_path":"/repo"}}})).unwrap();
        let called = service.plan_script(&chat, &called, &signal).await.unwrap();
        assert_eq!(folder_executor(&called), "local");
        let mut model_only = inherit_bundle;
        let model = model_only.run_defaults.take().unwrap().model_spec.unwrap();
        model_only.run_defaults = Some(garcon_contract::workflows::WorkflowRunDefaults {
            project_spec: None,
            model_spec: Some(garcon_contract::workflows::WorkflowModelSpec {
                executor_id: "other".into(),
                ..model
            }),
            ..Default::default()
        });
        service
            .publish(
                &browser(),
                intent(WorkflowPublishRequest {
                    definition_id: "model-only".into(),
                    request_id: "save-model-only".into(),
                    expected_revision: None,
                    name: "ModelOnly".into(),
                    bundle: model_only,
                }),
            )
            .await
            .unwrap();
        let model_named: ScriptStartWorkflow = serde_json::from_value(
            json!({"workflow":"model-only","inputs":{"folder":{"project_path":"/repo"}}}),
        )
        .unwrap();
        let model_named = service
            .plan_script(&chat, &model_named, &signal)
            .await
            .unwrap();
        assert_eq!(folder_executor(&model_named), "other");
        h.workspace.rules.borrow_mut().scope =
            garcon_contract::script_permissions::ExecutorScope::ThisExecutor;
        let unknown:ScriptStartWorkflow=serde_json::from_value(json!({"source":"async def run(wf, inputs):\n    await wf.start_chat('Review', model=inputs['answer'])\nworkflow(name='Unknown', inputs={'answer':'text'},run=run)","inputs":{"answer":"unavailable"},"project_path":"/outside"})).unwrap();
        assert!(
            service
                .plan_script(&chat, &unknown, &signal)
                .await
                .err()
                .unwrap()
                .starts_with("source:2: The destination")
        );
        let model_source = "async def run(wf, inputs):\n    await wf.start_chat('Review', model=inputs['agent'], project=inputs['where'])\nworkflow(name='Selected', inputs={'agent':'model','where':'project'}, run=run)";
        let selected: ScriptStartWorkflow =
            serde_json::from_value(json!({"source":model_source,"inputs":{
                "agent":{"executor_id":"local","agent_id":"agent-a","model":"native-a"},
                "where":{"executor_id":"local","project_path":"/repo"}
            }}))
            .unwrap();
        let selected = service
            .plan_script(&chat, &selected, &signal)
            .await
            .unwrap();
        let helper_source = "async def helper(wf, row):\n    return await wf.start_chat('Review', project=row['where'])\nasync def main(wf, inputs):\n    return await helper(wf, inputs)\nworkflow(name='Helper', inputs={'where':'project','other':'project'}, run=main)";
        let helper:ScriptStartWorkflow=serde_json::from_value(json!({"source":helper_source,"inputs":{"where":{"executor_id":"local","project_path":"/another"},"other":{"executor_id":"local","project_path":"/repo"}}})).unwrap();
        let helper = service.plan_script(&chat, &helper, &signal).await.unwrap();
        assert_eq!(
            helper.presentation.workflow.unwrap().steps[0]
                .alternatives
                .len(),
            2
        );
        let card = selected.presentation.workflow.unwrap();
        assert_eq!(card.steps[0].model.as_deref(), Some("native-a"));
        assert_eq!(card.steps[0].folder.as_deref(), Some("/repo"));
        assert!(card.steps[0].alternatives.is_empty());
        let launch_source = "async def run(wf, inputs):\n    await wf.start_chat('Review')\n    return 'ok'\nworkflow(name='Chat', run=run)";
        let mut launch: ScriptStartWorkflow =
            serde_json::from_value(json!({"source":launch_source,"permission_mode":"plan"}))
                .unwrap();
        let preview = service.plan_script(&chat, &launch, &signal).await.unwrap();
        assert_eq!(
            preview.presentation.workflow.unwrap().steps[0].mode,
            Some(PermissionMode::Plan)
        );
        launch.permission_mode = Some(PermissionMode::Default);
        let other = service.plan_script(&chat, &launch, &signal).await.unwrap();
        assert_ne!(preview.identity, other.identity);
        assert_eq!(
            other.presentation.workflow.unwrap().steps[0].mode,
            Some(PermissionMode::Default)
        );
        let card = plan.presentation.workflow.as_ref().unwrap();
        assert_eq!(card.source.as_deref(), Some(source));
        assert!(card.inputs.contains("main"));
        let mut changed_inputs = input.inputs.clone();
        changed_inputs.insert(
            "branch".into(),
            garcon_contract::script::ScriptValue::String("dev".into()),
        );
        for changed in [
            ScriptStartWorkflow {
                max_launches: Some(2),
                ..input.clone()
            },
            ScriptStartWorkflow {
                source: Some(source.replace("return inputs", "return \"changed\" + inputs")),
                ..input.clone()
            },
            ScriptStartWorkflow {
                inputs: changed_inputs,
                ..input.clone()
            },
        ] {
            assert_ne!(
                identity,
                service
                    .plan_script(&chat, &changed, &signal)
                    .await
                    .unwrap()
                    .identity
            );
        }
        input.inputs.clear();
        assert!(
            service
                .plan_script(&chat, &input, &signal)
                .await
                .err()
                .unwrap()
                .contains("source:3:")
        );
        use garcon_contract::script_permissions::{
            ScriptPermissionKey, ScriptPermissionValue, ScriptPermissions, ScriptRules,
        };
        let policy = service.registry.script_policy(&chat).unwrap();
        service
            .registry
            .set_chat_script_permissions(
                &chat,
                policy.revision,
                ScriptPermissions::Custom(ScriptRules {
                    rules: BTreeMap::from([(
                        ScriptPermissionKey::RunChildChats,
                        ScriptPermissionValue::Ask,
                    )]),
                }),
            )
            .await
            .unwrap();
        input.inputs.insert(
            "text".into(),
            garcon_contract::script::ScriptValue::String("example".into()),
        );
        for (body, reason) in [
            (
                "await wf.read_chat(\"1700000000000001\")",
                "wf.read_chat needs read_chats, which this chat does not have.",
            ),
            (
                "await wf.tickets.update(\"x\")",
                "wf.tickets.update is not available in a workflow started by a chat.",
            ),
            (
                "await wf.schedule(\"x\")",
                "wf.schedule is not available in a workflow started by a chat.",
            ),
            (
                "await wf.checkpoint(\"x\")",
                "wf.checkpoint can only take checkpoints of chats that this workflow has started.",
            ),
            (
                "await wf.stop_chat(\"x\")",
                "wf.stop_chat can only stop chats that this workflow has started.",
            ),
            (
                "await wf.resume_chat(\"x\", \"continue\")",
                "wf.resume_chat can only continue chats that this workflow has started.",
            ),
            (
                "await wf.run_shell(inputs[\"text\"])",
                "wf.run_shell requires a literal command. Write the command out in the workflow.",
            ),
            (
                "await wf.start_chat(\"Review\", project=inputs[\"text\"])",
                "The destination is only known while the workflow runs. Declare the model or project as an input, or start from a chat that needs no approval for it.",
            ),
            (
                "await wf.resume_chat('1700000000000001','continue')",
                "wf.resume_chat can only continue chats that this workflow has started.",
            ),
            (
                "await wf.run_shell(inputs['command'])",
                "wf.run_shell requires a literal command. Write the command out in the workflow.",
            ),
            (
                "invalid syntax !",
                "Simple statements must be separated by newlines or semicolons",
            ),
        ] {
            input.source = Some(format!(
                "async def run(wf, inputs):\n    {body}\nworkflow(name='Bad', inputs={{'text':'text'}}, run=run)"
            ));
            let error = service
                .plan_script(&chat, &input, &signal)
                .await
                .err()
                .unwrap();
            assert_eq!(error, format!("source:2: {reason}"), "{body}");
        }
        assert_eq!(run_count(service).await, 0);
        service
            .registry
            .set_chat_script_permissions(
                &chat,
                service.registry.script_policy(&chat).unwrap().revision,
                policy.chat_script_permissions,
            )
            .await
            .unwrap();
        let (request, _reservation) = service
            .prepare_script_start(
                plan,
                Receipt {
                    actor: format!("chat:{chat}"),
                    operation_id: "script-1".into(),
                    intent_digest: identity,
                },
            )
            .unwrap();
        let run = service.start_registered(request).await.unwrap();
        let runs = service.list_for_chat(&chat, |_| true, 50, 0).await.unwrap();
        assert_eq!(runs.total, 1);
        assert_eq!(runs.items[0].reference.as_deref(), Some("test"));
        assert_eq!(runs.items[0].run_id.as_str(), run.run_id);
        let page = service
            .journal
            .run_page(run.run_id.clone(), None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            script::child_details(page, vec![], vec![], 0, 1024)
                .unwrap()
                .max_launches,
            100
        );
        assert_eq!(
            service
                .stop_run(
                    run.run_id,
                    Receipt {
                        actor: format!("chat:{chat}"),
                        operation_id: "stop-1".into(),
                        intent_digest: "sha256:stop-1".into()
                    }
                )
                .await
                .unwrap()
                .status,
            WorkflowRunStatus::Stopped
        );
        h.close().await;
    }
}
