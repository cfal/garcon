use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::{
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    workflows::{
        WorkflowAction, WorkflowActionKind, WorkflowBundle, WorkflowCause, WorkflowChoice,
        WorkflowDiagnostic, WorkflowFieldType, WorkflowObservationKind, WorkflowOperationKind,
        WorkflowOperationStatus, WorkflowProgram, WorkflowRunOrigin, WorkflowRunStatus,
        WorkflowSettings, WorkflowSeverity, WorkflowSourceRef, WorkflowTarget,
    },
};
use garcon_js::clock::ManualClock;
use garcon_stores::workflows::{
    WorkflowJournal, WorkflowJournalOptions,
    identity::{checkpoint_id, operation_id},
    records::{
        AbandonRequest, AttemptOutcome, AttemptRecord, AttemptReservation, AttemptStatus,
        BudgetUsage, CheckpointCapture, ClaimOutcome, ClaimRequest, ConfirmLinkRequest,
        DecideRequest, DefinitionSummary, JournalCommit, JournalEvent, JournalEventKind,
        LinkedOperation, NewOperation, OperationRecord, PendingDecision, PinnedBundle,
        PublishedRevision, Receipt, RetryRequest, RunAttention, RunBudget, RunConsent, RunDetail,
        RunFilter, RunOutstanding, RunPageRecord, RunSnapshot, RunSource, RunStatus, RunSummary,
        RunTargets, RunTerminal, SettleOutcome, SettleRequest, Settlement, SidebarLink, SidebarRun,
        SidebarSnapshot, StartRunRequest,
    },
    store::WorkflowStoreOptions,
};
use serde_json::json;
use tokio::{runtime::Runtime, task::LocalSet};

use super::{
    budget_view, decode_cursor, definition_summary_view, definition_view, encode_cursor,
    run_page_view, run_view, sidebar_view,
};

const RUN: &str = "run-1";

fn program() -> WorkflowProgram {
    let action = |id: &str, kind, choices| WorkflowAction {
        id: id.into(),
        kind,
        prompt: Some("Synthetic instruction.".into()),
        script: (kind == WorkflowActionKind::Shell).then(|| "printf synthetic".into()),
        settings: WorkflowSettings::default(),
        choices,
        signals: BTreeMap::new(),
        source: None,
    };
    WorkflowProgram {
        name: "Example".into(),
        inputs: BTreeMap::new(),
        actions: vec![
            action("write", WorkflowActionKind::Agent, Vec::new()),
            action("fix", WorkflowActionKind::Agent, Vec::new()),
            action("probe", WorkflowActionKind::Agent, Vec::new()),
            action("review", WorkflowActionKind::UserDecision, review_choices()),
            action("check", WorkflowActionKind::Shell, Vec::new()),
        ],
    }
}

fn review_choices() -> Vec<WorkflowChoice> {
    vec![
        WorkflowChoice {
            id: "approved".into(),
            fields: BTreeMap::new(),
        },
        WorkflowChoice {
            id: "changes_requested".into(),
            fields: BTreeMap::from([("feedback".into(), WorkflowFieldType::Text)]),
        },
    ]
}

fn draft_bundle() -> WorkflowBundle {
    WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), "value = 1".into())]),
    }
}

fn snapshot() -> RunSnapshot {
    RunSnapshot {
        snapshot_version: 1,
        ticket_store_id: None,
        evaluator_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty
            .as_str()
            .into(),
        bundle_digest: draft_bundle().digest(),
        target: WorkflowTarget {
            model_spec: None,
            project_spec: None,
            executor_id: "remote-a".into(),
            project_path: "/synthetic/project".into(),
            agent_id: "agent-a".into(),
        },
        name: "Example".into(),
        inputs: BTreeMap::from([("topic".into(), json!("synthetic"))]),
        inputs_digest: "inputs-digest-1".into(),
        program: program(),
        consent: RunConsent {
            preview_digest: "preview-digest-1".into(),
            bypass_confirmed: false,
            confirmed_by: "user-a".into(),
            confirmed_username: None,
            confirmed_at: "2025-01-02T00:00:00.000Z".into(),
        },
        targets: RunTargets {
            selections: Vec::new(),
            executors: BTreeSet::from(["remote-a".into()]),
            api_providers: BTreeSet::new(),
        },
        budget: RunBudget {
            launches: 10,
            per_action: BTreeMap::new(),
        },
    }
}

fn diagnostic(code: &str) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: code.into(),
        message: "Synthetic diagnostic.".into(),
        source: None,
    }
}

fn summary(status: RunStatus, attention: RunAttention) -> RunSummary {
    RunSummary {
        id: RUN.into(),
        name: "Example".into(),
        status,
        origin: Default::default(),
        definition_id: None,
        revision: None,
        bundle_digest: "bundle-digest".into(),
        journal_version: 7,
        attention,
        budget: BudgetUsage {
            launches_used: 2,
            launch_limit: 10,
        },
        created_at: "2025-01-02T00:00:00.000Z".into(),
        updated_at: "2025-01-02T00:00:01.000Z".into(),
        archived_at: None,
    }
}

fn detail(summary: RunSummary) -> RunDetail {
    RunDetail {
        approved_scopes: Vec::new(),
        pending_bypass: BTreeMap::new(),
        summary,
        snapshot: snapshot(),
        terminal: None,
        stopped: None,
        abandoned: None,
        archived: None,
        outstanding: RunOutstanding {
            claimed_attempts: 2,
            unknown_attempts: 1,
            can_archive: false,
            can_abandon: true,
        },
    }
}

fn record(sequence: u32, action: &str, kind: WorkflowOperationKind) -> OperationRecord {
    OperationRecord {
        id: operation_id(RUN, &[], sequence),
        origin: garcon_stores::workflows::records::OperationOrigin::Program,
        branch_path: Vec::new(),
        sequence,
        action_id: action.into(),
        occurrence: 1,
        kind,
        status: WorkflowOperationStatus::Pending,
        intent_digest: format!("intent-{sequence}"),
        data: BTreeMap::new(),
        fork_source: None,
        causes: vec![WorkflowCause::Entry],
        source: None,
        attempts: 0,
        result_sequence: None,
        created_version: 1,
    }
}

fn empty_page(detail: RunDetail, pending: &[PendingDecision]) -> super::WorkflowRunDetail {
    run_page_view(RunPageRecord {
        detail,
        operations: Vec::new(),
        pending_decisions: pending.to_vec(),
        pending_truncated: true,
        next_cursor: None,
    })
}

#[test]
fn cursors_round_trip_canonically_and_refuse_everything_else() {
    for cursor in [1, 42, 100, JsSafeU64::MAX.get()] {
        let text = encode_cursor(cursor);
        assert_eq!(text, encode_cursor(cursor));
        assert_eq!(decode_cursor(&text).unwrap(), cursor);
    }
    for junk in [
        "",
        "0",
        "01",
        "-1",
        "+1",
        " 1",
        "1 ",
        "1e3",
        "0x10",
        "\u{ff11}",
        "9007199254740992",
        "18446744073709551616",
        "99999999999999999",
    ] {
        let error = decode_cursor(junk).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::WORKFLOW_VALIDATION_FAILED,
            "{junk:?}"
        );
        assert_eq!(error.status, 400);
        assert!(!error.message.contains(junk) || junk.is_empty());
    }
}

#[test]
fn run_status_folds_store_state_and_attention() {
    let attention = |unknown, failed, budget_limited, awaiting_decision, running| RunAttention {
        running,
        awaiting_decision,
        failed,
        unknown,
        budget_limited,
    };
    let cases = [
        (
            RunStatus::Completed,
            attention(1, 1, 1, 1, 1),
            WorkflowRunStatus::Completed,
        ),
        (
            RunStatus::Failed,
            attention(0, 0, 0, 0, 0),
            WorkflowRunStatus::Failed,
        ),
        (
            RunStatus::Stopped,
            attention(1, 0, 0, 0, 1),
            WorkflowRunStatus::Stopped,
        ),
        (
            RunStatus::Abandoned,
            attention(1, 0, 0, 0, 0),
            WorkflowRunStatus::Abandoned,
        ),
        (
            RunStatus::Blocked,
            attention(0, 0, 0, 0, 0),
            WorkflowRunStatus::NeedsAttention,
        ),
        (
            RunStatus::Active,
            attention(1, 0, 0, 1, 0),
            WorkflowRunStatus::NeedsAttention,
        ),
        (
            RunStatus::Active,
            attention(0, 1, 0, 0, 1),
            WorkflowRunStatus::NeedsAttention,
        ),
        (
            RunStatus::Active,
            attention(0, 0, 1, 0, 0),
            WorkflowRunStatus::NeedsAttention,
        ),
        (
            RunStatus::Active,
            attention(0, 0, 0, 2, 0),
            WorkflowRunStatus::AwaitingDecision,
        ),
        (
            RunStatus::Active,
            attention(0, 0, 0, 1, 1),
            WorkflowRunStatus::Running,
        ),
        (
            RunStatus::Active,
            attention(0, 0, 0, 0, 0),
            WorkflowRunStatus::Running,
        ),
    ];
    for (status, attention, expected) in cases {
        assert_eq!(
            run_view(&summary(status, attention)).status,
            expected,
            "{status:?}"
        );
    }
    let mut published = summary(RunStatus::Active, RunAttention::default());
    published.definition_id = Some("review".into());
    published.revision = Some(3);
    published.archived_at = Some("2025-01-03T00:00:00.000Z".into());
    let view = run_view(&published);
    assert!(view.archived);
    assert!(!view.is_draft_test);
    assert_eq!(
        serde_json::to_value(view.published).unwrap(),
        json!({"definitionId":"review","revision":3})
    );
    assert_eq!(view.journal_version.get(), 7);
    let draft = run_view(&summary(RunStatus::Active, RunAttention::default()));
    assert!(!draft.archived);
    assert!(draft.is_draft_test);
    assert!(draft.published.is_none());
    let mut huge = summary(RunStatus::Active, RunAttention::default());
    huge.journal_version = u64::MAX;
    assert_eq!(run_view(&huge).journal_version, JsSafeU64::MAX);
}

const SIDEBAR_RUN_A: &str = "run-0123456789abcdef0123456789abcdef";
const SIDEBAR_RUN_B: &str = "run-fedcba9876543210fedcba9876543210";
const SIDEBAR_CHAT_A: &str = "1787000000000001";
const SIDEBAR_CHAT_B: &str = "1787000000000002";

fn sidebar_link(run_id: &str, sequence: u32, chat_id: &str) -> SidebarLink {
    SidebarLink {
        operation_id: operation_id(run_id, &[], sequence),
        attempt: 1,
        chat_id: chat_id.into(),
        attempt_count: 2,
        active: false,
    }
}

fn sidebar_run(run_id: &str, links: Vec<SidebarLink>) -> SidebarRun {
    SidebarRun {
        is_archived: false,
        run_id: run_id.into(),
        name: "Synthetic run".into(),
        status: RunStatus::Active,
        origin: WorkflowRunOrigin::Manual,
        definition_id: None,
        updated_at: "2025-01-02T00:00:00.000Z".into(),
        journal_version: 3,
        attention: RunAttention::default(),
        has_unresolved_attempts: false,
        links,
        links_truncated: false,
    }
}

fn sidebar_snapshot(run: SidebarRun) -> SidebarSnapshot {
    SidebarSnapshot {
        revision: 5,
        runs: vec![run],
        has_more_terminal: false,
    }
}

#[tokio::test]
async fn sidebar_pages_join_current_membership_and_preserve_moved_descendants() {
    use garcon_chats::{
        registry_contracts::WorkflowRunEntry,
        store::{ChatRegistry, ChatRemovalReason, NewChatRegistryEntry},
    };
    use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
    use garcon_stores::settings::SettingsStore;
    use std::rc::Rc;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let run = ChatId::parse_str("1787000000000100").unwrap();
            let other = ChatId::parse_str("1787000000000101").unwrap();
            for id in [&run, &other] {
                registry
                    .register_workflow_run(
                        id.clone(),
                        WorkflowRunEntry {
                            definition_id: "definition".into(),
                            project_path: "/project".into(),
                            executor_id: "local".into(),
                            title: "Workflow".into(),
                        },
                    )
                    .await
                    .unwrap();
            }
            let direct = ChatId::parse_str(SIDEBAR_CHAT_A).unwrap();
            let moved = ChatId::parse_str(SIDEBAR_CHAT_B).unwrap();
            let entry = |id| {
                NewChatRegistryEntry::new(
                    id,
                    "synthetic".into(),
                    "model".into(),
                    "/project".into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                )
            };
            let reservation = registry
                .reserve_workflow_child(direct.clone(), &run)
                .unwrap();
            registry
                .register_chat(entry(direct.clone()), Some(&reservation))
                .unwrap();
            let mut child = entry(moved.clone());
            child.entry.parent_chat_id = Some(direct.clone());
            registry.add_delegated_chat(child).unwrap();
            let ordinary = ChatId::parse_str("1787000000000003").unwrap();
            registry.add_chat(entry(ordinary.clone())).unwrap();
            registry
                .set_delegation_parent_phased(&moved, Some(ordinary))
                .await
                .unwrap()
                .unwrap();
            let page = |offset| {
                let mut response =
                    sidebar_view(sidebar_snapshot(sidebar_run(&run, vec![]))).unwrap();
                super::decorate_sidebar_page(
                    &mut response,
                    offset,
                    &registry,
                    &settings.snapshot(),
                );
                response
            };
            let first = page(0);
            assert_eq!(first.run_ids, Some(vec![run.clone(), other.clone()]));
            assert_eq!(
                first.runs[0].child_chat_ids.as_slice(),
                std::slice::from_ref(&direct)
            );
            assert_eq!(
                first.runs[0].owned_chat_ids,
                [direct.clone(), moved.clone()]
            );
            assert!(!first.runs[0].is_pinned);
            let pins = registry.pinned_chat_ids(&settings.snapshot());
            registry
                .remove_chat(&direct, ChatRemovalReason::UserDeletion)
                .unwrap();
            let later = page(256);
            assert!(Rc::ptr_eq(
                &pins,
                &registry.pinned_chat_ids(&settings.snapshot())
            ));
            assert!(
                serde_json::to_value(&later)
                    .unwrap()
                    .get("runIds")
                    .is_none()
            );
            assert!(later.runs[0].child_chat_ids.is_empty());
            assert_eq!(later.runs[0].owned_chat_ids, [moved]);
            settings.toggle_pin(&run).await.unwrap();
            assert!(page(256).runs[0].is_pinned);
            registry.remove_workflow_run(&other).await.unwrap();
            assert_eq!(page(0).run_ids.as_deref(), Some(std::slice::from_ref(&run)));
        })
        .await;
}

#[test]
fn sidebar_projection_maps_mixed_activity_links_and_omissions() {
    let mut active = sidebar_run(
        SIDEBAR_RUN_A,
        vec![
            SidebarLink {
                operation_id: operation_id(SIDEBAR_RUN_A, &[], 1),
                attempt: 2,
                chat_id: SIDEBAR_CHAT_A.into(),
                attempt_count: 3,
                active: true,
            },
            SidebarLink {
                operation_id: operation_id(SIDEBAR_RUN_A, &[], 2),
                attempt: 1,
                chat_id: SIDEBAR_CHAT_B.into(),
                attempt_count: 1,
                active: false,
            },
        ],
    );
    active.name = "Release".into();
    active.origin = WorkflowRunOrigin::Schedule {
        schedule_id: "schedule-a".into(),
        slot_utc: "2026-12-12T17:00:00.000Z".into(),
    };
    active.definition_id = Some("review".into());
    active.updated_at = "2025-01-02T00:00:05.000Z".into();
    active.journal_version = 12;
    active.attention = RunAttention {
        running: 2,
        awaiting_decision: 1,
        failed: 1,
        unknown: 1,
        budget_limited: 1,
    };
    active.has_unresolved_attempts = true;
    active.links_truncated = true;
    let mut running = sidebar_run(SIDEBAR_RUN_B, Vec::new());
    running.name = "Draft".into();
    running.updated_at = "2025-01-02T00:00:04.000Z".into();
    running.journal_version = u64::MAX;
    running.attention = RunAttention {
        running: 1,
        awaiting_decision: 1,
        ..RunAttention::default()
    };
    let response = sidebar_view(SidebarSnapshot {
        revision: u64::MAX,
        runs: vec![active, running],
        has_more_terminal: true,
    })
    .unwrap();
    assert_eq!(response.revision, JsSafeU64::MAX);
    assert!(response.has_more_terminal);
    let first = &response.runs[0];
    assert_eq!(first.run_id, SIDEBAR_RUN_A);
    assert_eq!(first.status, WorkflowRunStatus::NeedsAttention);
    assert_eq!(
        first.origin,
        WorkflowRunOrigin::Schedule {
            schedule_id: "schedule-a".into(),
            slot_utc: "2026-12-12T17:00:00.000Z".into(),
        }
    );
    assert_eq!(first.definition_id.as_deref(), Some("review"));
    assert_eq!(first.journal_version.get(), 12);
    assert_eq!(first.attention.running, 2);
    assert_eq!(first.attention.awaiting_decision, 1);
    assert_eq!(first.attention.failed, 1);
    assert_eq!(first.attention.unknown, 1);
    assert_eq!(first.attention.budget_limited, 1);
    assert!(first.has_unresolved_attempts);
    assert!(first.links_truncated);
    assert_eq!(first.links.len(), 2);
    assert_eq!(
        first.links[0].operation_id,
        operation_id(SIDEBAR_RUN_A, &[], 1)
    );
    assert_eq!(first.links[0].attempt, 2);
    assert_eq!(first.links[0].chat_id, SIDEBAR_CHAT_A);
    assert_eq!(first.links[0].attempt_count, 3);
    assert!(first.links[0].active);
    assert!(!first.links[1].active);
    let second = &response.runs[1];
    assert_eq!(second.status, WorkflowRunStatus::Running);
    assert_eq!(second.attention.running, 1);
    assert_eq!(second.attention.awaiting_decision, 1);
    assert_eq!(second.journal_version, JsSafeU64::MAX);
    assert_eq!(second.definition_id, None);
    assert!(!second.has_unresolved_attempts);
    assert!(!second.links_truncated);
    assert!(second.links.is_empty());
    let encoded = serde_json::to_value(&response).unwrap();
    assert_eq!(
        encoded,
        json!({
            "revision": JsSafeU64::MAX.get(),
            "runs": [
                {
                    "runId": SIDEBAR_RUN_A,
                    "name": "Release",
                    "status": "needs-attention",
                    "origin": {
                        "kind": "schedule",
                        "scheduleId": "schedule-a",
                        "slotUtc": "2026-12-12T17:00:00.000Z"
                    },
                    "definitionId": "review",
                    "updatedAt": "2025-01-02T00:00:05.000Z",
                    "journalVersion": 12,
                    "attention": {
                        "running": 2,
                        "awaitingDecision": 1,
                        "failed": 1,
                        "unknown": 1,
                        "budgetLimited": 1
                    },
                    "hasUnresolvedAttempts": true,
                    "links": [
                        {
                            "operationId": operation_id(SIDEBAR_RUN_A, &[], 1),
                            "attempt": 2,
                            "chatId": SIDEBAR_CHAT_A,
                            "attemptCount": 3,
                            "active": true
                        },
                        {
                            "operationId": operation_id(SIDEBAR_RUN_A, &[], 2),
                            "attempt": 1,
                            "chatId": SIDEBAR_CHAT_B,
                            "attemptCount": 1
                        }
                    ],
                    "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
                    "linksTruncated": true
                },
                {
                    "runId": SIDEBAR_RUN_B,
                    "name": "Draft",
                    "status": "running",
                    "origin": {"kind": "manual"},
                    "updatedAt": "2025-01-02T00:00:04.000Z",
                    "journalVersion": JsSafeU64::MAX.get(),
                    "attention": {
                        "running": 1,
                        "awaitingDecision": 1,
                        "failed": 0,
                        "unknown": 0,
                        "budgetLimited": 0
                    },
                    "hasUnresolvedAttempts": false,
                    "links": [],
                    "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
                    "linksTruncated": false
                }
            ],
            "orders":{"pinned":[],"normal":[],"archived":[]},
            "hasMoreTerminal": true
        })
    );
    assert!(encoded["runs"][1].get("definitionId").is_none());
}

#[test]
fn sidebar_projection_accepts_the_same_chat_in_different_runs() {
    let first = sidebar_run(
        SIDEBAR_RUN_A,
        vec![sidebar_link(SIDEBAR_RUN_A, 1, SIDEBAR_CHAT_A)],
    );
    let second = sidebar_run(
        SIDEBAR_RUN_B,
        vec![sidebar_link(SIDEBAR_RUN_B, 1, SIDEBAR_CHAT_A)],
    );
    let response = sidebar_view(SidebarSnapshot {
        revision: 0,
        runs: vec![first, second],
        has_more_terminal: false,
    })
    .unwrap();
    assert_eq!(response.revision, JsSafeU64::ZERO);
    assert_eq!(response.runs.len(), 2);
    assert_eq!(response.runs[0].links[0].chat_id, SIDEBAR_CHAT_A);
    assert_eq!(response.runs[1].links[0].chat_id, SIDEBAR_CHAT_A);
}

#[test]
fn sidebar_projection_rejects_invalid_snapshots() {
    let valid = || {
        sidebar_run(
            SIDEBAR_RUN_A,
            vec![sidebar_link(SIDEBAR_RUN_A, 1, SIDEBAR_CHAT_A)],
        )
    };
    let assert_invalid = |snapshot: SidebarSnapshot, label: &str| {
        let error = sidebar_view(snapshot).unwrap_err();
        assert_eq!(error.code, ErrorCode::INTERNAL_ERROR, "{label}");
        assert_eq!(error.status, 500, "{label}");
        assert!(!error.retryable, "{label}");
        assert!(!error.message.is_empty(), "{label}");
    };
    let mut duplicate_run = sidebar_snapshot(valid());
    duplicate_run.runs.push(valid());
    assert_invalid(duplicate_run, "duplicate run id");

    let mut duplicate_chat = valid();
    duplicate_chat
        .links
        .push(sidebar_link(SIDEBAR_RUN_A, 2, SIDEBAR_CHAT_A));
    assert_invalid(sidebar_snapshot(duplicate_chat), "duplicate chat id");

    let mut duplicate_tuple = valid();
    duplicate_tuple.links.push(SidebarLink {
        operation_id: operation_id(SIDEBAR_RUN_A, &[], 1),
        attempt: 1,
        chat_id: SIDEBAR_CHAT_B.into(),
        attempt_count: 2,
        active: false,
    });
    assert_invalid(
        sidebar_snapshot(duplicate_tuple),
        "duplicate operation attempt",
    );

    let mut zero_attempt = valid();
    zero_attempt.links[0].attempt = 0;
    assert_invalid(sidebar_snapshot(zero_attempt), "zero attempt");

    let mut zero_attempt_count = valid();
    zero_attempt_count.links[0].attempt_count = 0;
    assert_invalid(sidebar_snapshot(zero_attempt_count), "zero attempt count");

    let mut invalid_chat = valid();
    invalid_chat.links[0].chat_id = "chat-synthetic".into();
    assert_invalid(sidebar_snapshot(invalid_chat), "invalid chat id");

    let mut invalid_timestamp = valid();
    invalid_timestamp.updated_at = "2025-01-02 00:00:00".into();
    assert_invalid(sidebar_snapshot(invalid_timestamp), "invalid timestamp");
}

#[test]
fn definitions_and_budgets_map_field_for_field() {
    let revision = PublishedRevision {
        definition_id: "review".into(),
        revision: 4,
        name: "Review".into(),
        bundle_digest: "bundle-digest".into(),
        published_at: "2025-01-02T00:00:00.000Z".into(),
        published_by: "user-a".into(),
    };
    let summary = DefinitionSummary {
        id: "review".into(),
        name: "Review".into(),
        head_revision: 4,
        bundle_digest: "bundle-digest".into(),
        updated_at: "2025-01-02T00:00:00.000Z".into(),
    };
    assert_eq!(
        definition_view(&revision),
        definition_summary_view(&summary)
    );
    assert_eq!(
        serde_json::to_value(definition_view(&revision)).unwrap(),
        json!({"definitionId":"review","name":"Review","revision":4,"bundleDigest":"bundle-digest"})
    );
    let budget = budget_view(&BudgetUsage {
        launches_used: 3,
        launch_limit: 5,
    });
    assert_eq!((budget.launches_used, budget.max_launches), (3, 5));
}

#[test]
fn run_detail_preserves_original_overrides_and_limit_after_budget_extension() {
    let mut run = detail(summary(RunStatus::Completed, RunAttention::default()));
    run.snapshot.target = serde_json::from_value(json!({
        "executorId":"remote-a","agentId":"agent-a","projectPath":"/repo",
        "projectSpec":{"kind":"project","executorId":"remote-b","projectPath":"/checkout"},
        "modelSpec":{"kind":"model","executorId":"remote-b","agentId":"agent-b","model":"review",
            "apiProviderId":"provider","modelEndpointId":"endpoint","thinkingMode":null}
    }))
    .unwrap();
    let original = run.snapshot.target.clone();
    run.summary.budget.launch_limit = 15;
    let view = empty_page(run, &[]);
    assert_eq!(view.launch_target, original);
    assert_eq!(view.launch_budget.max_launches, 10);
    assert_eq!(view.budget.max_launches, 15);
}

#[test]
fn run_only_additions_require_literal_commands_and_fixed_targets() {
    let mut run = detail(summary(RunStatus::Active, RunAttention::default()));
    let actions = &mut run.snapshot.program.actions;
    actions[0].prompt = None;
    actions[1].settings.dynamic_model = true;
    actions[2].settings.dynamic_project = true;
    actions[4].script = None;
    assert!(
        empty_page(run, &[])
            .additions
            .unwrap()
            .action_ids
            .is_empty()
    );
}

#[test]
fn pending_decisions_are_offered_only_while_the_run_admits_them() {
    let pending = |sequence: u32, action: &str| PendingDecision {
        prompt: Some("Dynamic question".into()),
        operation_id: operation_id(RUN, &[], sequence),
        branch_path: Vec::new(),
        action_id: action.into(),
        occurrence: 1,
    };
    let decision = pending(0, "review");
    let operations = [decision.clone(), pending(1, "write")];
    let attention = RunAttention {
        awaiting_decision: 1,
        ..RunAttention::default()
    };
    let mut awaiting = detail(summary(RunStatus::Active, attention));
    awaiting.pending_bypass.insert(
        operations[1].operation_id.clone(),
        WorkflowSettings::default(),
    );
    let with_bypass = empty_page(awaiting, &operations);
    assert_eq!(with_bypass.pending.len(), 2);
    assert!(with_bypass.pending[0].pending_bypass.is_none());
    assert!(with_bypass.pending[1].pending_bypass.is_some());
    assert!(with_bypass.pending[1].choices.is_empty());
    let active = empty_page(detail(summary(RunStatus::Active, attention)), &operations);
    assert_eq!(active.run.status, WorkflowRunStatus::AwaitingDecision);
    assert_eq!(active.pending.len(), 1);
    assert_eq!(
        active.pending[0].prompt.as_deref(),
        Some("Dynamic question")
    );
    assert_eq!(active.pending[0].operation_id, decision.operation_id);
    assert!(active.pending_truncated);
    assert_eq!(active.pending[0].choices, review_choices());
    assert_eq!(
        active.pending[0].accepts,
        [WorkflowObservationKind::Decision]
    );
    let additions = active.additions.unwrap();
    assert_eq!(additions.action_ids, ["write", "fix", "probe", "check"]);
    assert!(additions.open_signals.is_empty());
    for status in [
        RunStatus::Blocked,
        RunStatus::Stopped,
        RunStatus::Abandoned,
        RunStatus::Completed,
    ] {
        let view = empty_page(detail(summary(status, attention)), &operations);
        assert!(view.pending.is_empty());
        assert!(!view.pending_truncated);
        assert_eq!(view.additions, None);
    }
    let mut archived = summary(RunStatus::Active, attention);
    archived.archived_at = Some("2025-01-03T00:00:00.000Z".into());
    let view = empty_page(detail(archived), &operations);
    assert!(view.pending.is_empty());
    assert!(!view.pending_truncated);
    assert_eq!(view.additions, None);
}

#[test]
fn a_detail_page_carries_inputs_budget_cursor_and_terminal_result() {
    let mut finished = detail(summary(RunStatus::Completed, RunAttention::default()));
    finished.terminal = Some(RunTerminal::Completed {
        result: json!({"text": "final"}),
    });
    let view = run_page_view(RunPageRecord {
        detail: finished.clone(),
        operations: Vec::new(),
        pending_decisions: Vec::new(),
        pending_truncated: false,
        next_cursor: Some(101),
    });
    assert_eq!(view.next_cursor.as_deref(), Some("101"));
    assert_eq!(
        decode_cursor(view.next_cursor.as_deref().unwrap()).unwrap(),
        101
    );
    assert_eq!(view.result, Some(json!({"text": "final"})));
    assert_eq!(view.diagnostic, None);
    for (terminal, expected) in [
        (
            RunTerminal::Blocked {
                diagnostic: diagnostic("journal-mismatch"),
            },
            diagnostic("journal-mismatch"),
        ),
        (
            RunTerminal::Failed {
                diagnostic: diagnostic("runtime-error"),
            },
            diagnostic("runtime-error"),
        ),
    ] {
        let mut ended = detail(summary(RunStatus::Blocked, RunAttention::default()));
        ended.terminal = Some(terminal);
        let view = empty_page(ended, &[]);
        assert_eq!(view.diagnostic, Some(expected));
        assert_eq!(view.result, None);
    }
    assert_eq!(view.inputs, snapshot().inputs);
    assert_eq!(
        (view.budget.launches_used, view.budget.max_launches),
        (2, 10)
    );
    assert_eq!(
        (
            view.outstanding.claimed_attempts,
            view.outstanding.unknown_attempts,
            view.outstanding.can_archive,
            view.outstanding.can_abandon
        ),
        (2, 1, false, true)
    );
    let last = run_page_view(RunPageRecord {
        detail: finished,
        operations: Vec::new(),
        pending_decisions: Vec::new(),
        pending_truncated: false,
        next_cursor: None,
    });
    assert_eq!(last.next_cursor, None);
    let mut failing = record(0, "write", WorkflowOperationKind::Agent);
    failing.status = WorkflowOperationStatus::Failed;
    let mut producing = record(1, "probe", WorkflowOperationKind::Agent);
    producing.status = WorkflowOperationStatus::Running;
    let attempts = vec![
        trace_attempt(&failing, 2, AttemptStatus::Failed),
        trace_attempt(&failing, 1, AttemptStatus::Failed),
    ];
    let producing_id = producing.id.clone();
    let view = run_page_view(RunPageRecord {
        detail: detail(summary(RunStatus::Active, RunAttention::default())),
        operations: vec![
            LinkedOperation {
                record: failing,
                attempts,
                result: None,
                open_signals: Vec::new(),
            },
            LinkedOperation {
                record: producing,
                attempts: Vec::new(),
                result: None,
                open_signals: vec!["finding".into(), "question".into()],
            },
        ],
        pending_decisions: Vec::new(),
        pending_truncated: false,
        next_cursor: None,
    });
    assert_eq!(
        view.additions.unwrap().open_signals,
        BTreeMap::from([(
            producing_id,
            vec!["finding".to_owned(), "question".to_owned()]
        )])
    );
    let trace = &view.trace[0];
    assert_eq!(
        trace
            .attempts
            .iter()
            .map(|attempt| (attempt.number, attempt.chat_id.clone()))
            .collect::<Vec<_>>(),
        [(1, None), (2, Some("chat-2".to_owned()))]
    );
    assert_eq!(
        trace
            .attempts
            .iter()
            .map(|attempt| attempt.reason.clone())
            .collect::<Vec<_>>(),
        [Some("reason 1".to_owned()), Some("reason 2".to_owned())]
    );
    assert_eq!(trace.result, Some(json!({"message": "reason 2"})));
}

fn trace_attempt(operation: &OperationRecord, number: u32, status: AttemptStatus) -> AttemptRecord {
    AttemptRecord {
        can_retry: false,
        can_abandon: false,
        outstanding_unknown: false,
        turn: None,
        receipt: None,
        resolved_settings: None,
        operation_id: operation.id.clone(),
        number,
        status,
        reservation: Some(reservation(&format!("{number}"))),
        chat_confirmed: number == 2,
        claimed_at: "2025-01-02T00:00:00.000Z".into(),
        settled_at: None,
        reason: Some(format!("reason {number}")),
        late_outcome: None,
    }
}

#[test]
fn recovery_controls_follow_journal_eligibility_even_for_successful_submissions() {
    for (kind, status, uncertain) in [
        (WorkflowOperationKind::GetTurn, AttemptStatus::Failed, false),
        (
            WorkflowOperationKind::StartAgent,
            AttemptStatus::Succeeded,
            true,
        ),
    ] {
        let mut operation = record(1, "step", kind);
        operation.status = super::attempt_status(status);
        let mut attempt = trace_attempt(&operation, 1, status);
        attempt.can_abandon = true;
        attempt.outstanding_unknown = uncertain;
        let trace = super::trace_operation(LinkedOperation {
            record: operation,
            attempts: vec![attempt],
            result: None,
            open_signals: Vec::new(),
        });
        let projected = &trace.attempts[0];
        assert!(!projected.can_retry);
        assert!(projected.can_abandon);
        assert_eq!(projected.outstanding_unknown, Some(uncertain));
    }
}

#[test]
fn completed_results_require_the_exact_event_sequence_and_operation() {
    let linked = |number, kind, event_sequence, matches_id| {
        let mut record = record(number, "synthetic-action", kind);
        record.status = WorkflowOperationStatus::Completed;
        record.result_sequence = Some(7);
        let operation_id = if matches_id {
            record.id.clone()
        } else {
            "another-operation".into()
        };
        let event = match kind {
            WorkflowOperationKind::Timer => JournalEventKind::TimerFired {
                operation_id,
                due_at_ms: 123,
            },
            WorkflowOperationKind::UserDecision => JournalEventKind::Decided {
                approve_bypass: false,
                operation_id,
                choice_id: "changes_requested".into(),
                fields: BTreeMap::from([("feedback".into(), json!("synthetic feedback"))]),
                actor: "synthetic-approver".into(),
            },
            _ => JournalEventKind::Succeeded {
                operation_id,
                attempt: 1,
                result: json!({"text": "synthetic output"}),
                checkpoint_id: None,
                reconciled: false,
            },
        };
        LinkedOperation {
            record,
            attempts: Vec::new(),
            result: Some(JournalEvent {
                sequence: event_sequence,
                version: 1,
                at: "2025-01-02T00:00:00.000Z".into(),
                event,
            }),
            open_signals: Vec::new(),
        }
    };
    let view = run_page_view(RunPageRecord {
        detail: detail(summary(RunStatus::Active, RunAttention::default())),
        operations: vec![
            linked(0, WorkflowOperationKind::Agent, 8, true),
            linked(1, WorkflowOperationKind::Agent, 7, false),
            linked(2, WorkflowOperationKind::Agent, 7, true),
            linked(3, WorkflowOperationKind::Timer, 7, true),
            linked(4, WorkflowOperationKind::UserDecision, 7, true),
        ],
        pending_decisions: Vec::new(),
        pending_truncated: false,
        next_cursor: None,
    });
    assert_eq!(
        view.trace
            .into_iter()
            .map(|entry| entry.result)
            .collect::<Vec<_>>(),
        [
            None,
            None,
            Some(json!({"text": "synthetic output"})),
            Some(json!({"dueAtMs": 123})),
            Some(json!({"choice": "changes_requested", "feedback": "synthetic feedback"})),
        ]
    );
}

#[test]
fn turn_reads_only_project_the_observation_matching_the_receipt() {
    let read = |turn_id: &str| {
        let mut record = record(1, "read", WorkflowOperationKind::GetTurn);
        record.status = WorkflowOperationStatus::Completed;
        record.result_sequence = Some(2);
        record.data.insert("receipt".into(), json!({
            "kind":"chat","receiptId":"receipt-a","chatId":"chat-a","turnId":"turn-a","delivery":"steered"
        }));
        let event = JournalEventKind::Succeeded {
            operation_id: record.id.clone(),
            attempt: 1,
            result: json!({
                "kind":"chat","chatId":"chat-a","turnId":turn_id,"delivery":"steered",
                "status":"completed","text":"Synthetic answer","error":null,"checkpoint":null
            }),
            checkpoint_id: None,
            reconciled: false,
        };
        super::trace_operation(LinkedOperation {
            record,
            attempts: Vec::new(),
            result: Some(JournalEvent {
                sequence: 2,
                version: 1,
                at: "2025-01-02T00:00:00.000Z".into(),
                event,
            }),
            open_signals: Vec::new(),
        })
    };
    let exact = read("turn-a");
    assert_eq!(exact.receipt.unwrap().receipt_id, "receipt-a");
    assert_eq!(exact.turn.unwrap().turn_id(), "turn-a");
    assert!(read("turn-b").turn.is_none());
}

fn reservation(request: &str) -> AttemptReservation {
    AttemptReservation {
        executor_id: "remote-a".into(),
        chat_id: Some(format!("chat-{request}")),
        request_id: format!("request-{request}"),
        turn_id: format!("turn-{request}"),
        client_message_id: format!("message-{request}"),
    }
}

struct Live {
    journal: WorkflowJournal,
    local: LocalSet,
    runtime: Runtime,
}

impl Live {
    fn open(workspace: &std::path::Path) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let local = LocalSet::new();
        let (journal, _) = local
            .block_on(
                &runtime,
                WorkflowJournal::open(
                    workspace,
                    WorkflowJournalOptions {
                        clock: std::rc::Rc::new(ManualClock::new(1_735_776_000_000)),
                        retain_executor_references: None,
                        retain_provider_references: None,
                        store: WorkflowStoreOptions::default(),
                    },
                ),
            )
            .unwrap();
        Self {
            journal,
            local,
            runtime,
        }
    }

    fn block<F: Future>(&self, future: F) -> F::Output {
        self.local.block_on(&self.runtime, future)
    }

    fn version(&self) -> u64 {
        self.detail().summary.journal_version
    }

    fn detail(&self) -> RunDetail {
        self.block(self.journal.run(RUN.into())).unwrap().unwrap()
    }

    fn commit(&self, operations: Vec<NewOperation>) {
        self.block(self.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version: self.version(),
                operations,
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        ))
        .unwrap();
    }

    fn claim(&self, operation: &str, request: &str) -> u32 {
        match self
            .block(self.journal.claim(ClaimRequest {
                run_id: RUN.into(),
                operation_id: operation.into(),
                reservation: reservation(request),
            }))
            .unwrap()
        {
            ClaimOutcome::Claimed { attempt } => attempt.number,
            ClaimOutcome::BudgetLimited { .. } => panic!("synthetic budget is large enough"),
        }
    }

    fn confirm(&self, operation: &str, attempt: u32, request: &str) {
        self.block(self.journal.confirm_link(ConfirmLinkRequest {
            run_id: RUN.into(),
            operation_id: operation.into(),
            attempt,
            chat_id: format!("chat-{request}"),
        }))
        .unwrap();
    }

    fn settle(&self, operation: &str, attempt: u32, outcome: AttemptOutcome) -> SettleOutcome {
        self.block(self.journal.settle(SettleRequest {
            run_id: RUN.into(),
            operation_id: operation.into(),
            attempt,
            outcome,
        }))
        .unwrap()
    }

    fn agent_turn(&self, operation: &str, request: &str, text: &str) -> String {
        let attempt = self.claim(operation, request);
        self.confirm(operation, attempt, request);
        let outcome = self.settle(
            operation,
            attempt,
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: json!({ "text": text }),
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
                        executor_id: "remote-a".into(),
                        chat_id: format!("chat-{request}"),
                        view_id: "view-1".into(),
                        ordinal: 4,
                        source_turn_id: format!("turn-{request}"),
                        anchor_ordinal: 3,
                        agent_ownership_epoch: "00000000-0000-4000-8000-000000000001".into(),
                    }),
                },
            },
        );
        let SettleOutcome::Recorded {
            checkpoint_id: Some(checkpoint),
            ..
        } = outcome
        else {
            panic!("an agent success mints a checkpoint");
        };
        checkpoint
    }

    fn project(&self) -> super::WorkflowRunDetail {
        let page = self
            .block(self.journal.run_page(RUN.into(), None))
            .unwrap()
            .unwrap();
        assert_eq!(page.next_cursor, None);
        run_page_view(page)
    }
}

fn source_ref(sequence: u32) -> WorkflowSourceRef {
    WorkflowSourceRef {
        bundle_digest: draft_bundle().digest(),
        relative_file: "main.py".into(),
        line: sequence + 3,
        range: None,
    }
}

fn new_operation(
    sequence: u32,
    action: &str,
    kind: WorkflowOperationKind,
    fork_source: Option<String>,
) -> NewOperation {
    NewOperation {
        id: operation_id(RUN, &[], sequence),
        branch_path: Vec::new(),
        sequence,
        action_id: action.into(),
        occurrence: 1,
        kind,
        intent_digest: format!("intent-{sequence}"),
        data: BTreeMap::from([("topic".into(), json!("synthetic"))]),
        fork_source,
        causes: vec![WorkflowCause::Entry],
        source: Some(source_ref(sequence)),
    }
}

#[test]
fn a_live_journal_projects_exact_fork_lineage_attempts_and_unknown_outcomes() {
    let workspace = tempfile::tempdir().unwrap();
    let live = Live::open(workspace.path());
    let bundle = draft_bundle();
    live.block(live.journal.start_run(StartRunRequest {
        receipt: Receipt {
            actor: "user-a".into(),
            operation_id: "start".into(),
            intent_digest: format!("intent-{}", "start"),
        },
        run_id: RUN.into(),
        source: RunSource::Draft {
            bundle: Box::new(PinnedBundle {
                digest: bundle.digest(),
                bundle,
            }),
        },
        snapshot: snapshot(),
    }))
    .unwrap();

    let write = new_operation(0, "write", WorkflowOperationKind::Agent, None);
    live.commit(vec![write.clone()]);
    let write_checkpoint = live.agent_turn(&write.id, "a", "draft A");

    let first_fix = new_operation(
        1,
        "fix",
        WorkflowOperationKind::Fork,
        Some(write_checkpoint.clone()),
    );
    live.commit(vec![first_fix.clone()]);
    let failed = live.claim(&first_fix.id, "b1");
    live.settle(
        &first_fix.id,
        failed,
        AttemptOutcome::Settled {
            settlement: Settlement::Failed {
                reason: "The provider refused the turn.".into(),
            },
        },
    );
    let failed_view = live.project();
    let refused = failed_view
        .trace
        .iter()
        .find(|op| op.id == first_fix.id)
        .unwrap();
    assert!(refused.attempts[0].can_retry);
    live.block(live.journal.retry(RetryRequest {
        receipt: Receipt {
            actor: "user-a".into(),
            operation_id: "retry".into(),
            intent_digest: format!("intent-{}", "retry"),
        },
        run_id: RUN.into(),
        operation_id: first_fix.id.clone(),
        attempt: failed,
    }))
    .unwrap();
    let first_fix_checkpoint = live.agent_turn(&first_fix.id, "b2", "draft B");
    assert_eq!(first_fix_checkpoint, checkpoint_id(&first_fix.id, 2));

    let second_fix = new_operation(
        2,
        "fix",
        WorkflowOperationKind::Fork,
        Some(first_fix_checkpoint.clone()),
    );
    let review = new_operation(3, "review", WorkflowOperationKind::UserDecision, None);
    let probe = new_operation(4, "probe", WorkflowOperationKind::Agent, None);
    live.commit(vec![second_fix.clone(), review.clone(), probe.clone()]);
    let probe_attempt = live.claim(&probe.id, "p");
    live.settle(
        &probe.id,
        probe_attempt,
        AttemptOutcome::Unknown {
            reason: "The executor disconnected.".into(),
        },
    );

    let view = live.project();
    let trace: BTreeMap<_, _> = view
        .trace
        .iter()
        .map(|operation| (operation.id.clone(), operation))
        .collect();
    assert_eq!(view.run.status, WorkflowRunStatus::NeedsAttention);
    assert_eq!(view.run.journal_version.get(), live.version());
    assert!(view.run.is_draft_test);
    assert_eq!(trace[&write.id].fork_from, None);
    assert_eq!(trace[&write.id].source, Some(source_ref(0)));
    assert_eq!(trace[&second_fix.id].source, Some(source_ref(2)));
    assert_eq!(
        trace[&first_fix.id].fork_from.as_deref(),
        Some(write.id.as_str())
    );
    assert_eq!(
        trace[&second_fix.id].fork_from.as_deref(),
        Some(first_fix.id.as_str())
    );
    assert_ne!(
        trace[&second_fix.id].fork_from.as_deref(),
        Some(first_fix_checkpoint.as_str())
    );
    assert_eq!(
        trace[&write.id].result,
        Some(json!({"text": "draft A", "chat_id": "chat-a"}))
    );
    assert_eq!(
        trace[&first_fix.id].result,
        Some(json!({"text": "draft B", "chat_id": "chat-b2"}))
    );
    assert_eq!(trace[&first_fix.id].data, first_fix.data);
    assert_eq!(trace[&first_fix.id].causes, first_fix.causes);
    assert_eq!(
        trace[&first_fix.id]
            .attempts
            .iter()
            .map(|attempt| (attempt.number, attempt.status, attempt.chat_id.clone()))
            .collect::<Vec<_>>(),
        [
            (1, WorkflowOperationStatus::Failed, None),
            (
                2,
                WorkflowOperationStatus::Completed,
                Some("chat-b2".to_owned())
            ),
        ]
    );
    assert!(!trace[&first_fix.id].attempts[0].can_retry);
    assert!(trace[&probe.id].attempts[0].can_abandon);
    assert!(!trace[&probe.id].attempts[0].can_retry);
    assert_eq!(trace[&probe.id].status, WorkflowOperationStatus::Unknown);
    assert_eq!(
        trace[&probe.id].result,
        Some(json!({"message": "The executor disconnected."}))
    );
    assert_eq!(
        trace[&probe.id].attempts[0].status,
        WorkflowOperationStatus::Unknown
    );
    assert_eq!(
        trace[&probe.id].attempts[0].reason.as_deref(),
        Some("The executor disconnected.")
    );
    assert_eq!(
        trace[&first_fix.id].attempts[0].reason.as_deref(),
        Some("The provider refused the turn.")
    );
    assert_eq!(trace[&first_fix.id].attempts[1].reason, None);
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].operation_id, review.id);
    assert_eq!(
        view.additions
            .as_ref()
            .map(|additions| additions.action_ids.clone()),
        Some(vec![
            "write".to_owned(),
            "fix".to_owned(),
            "probe".to_owned(),
            "check".to_owned()
        ])
    );
    assert_eq!(view.pending[0].choices, review_choices());

    live.block(live.journal.decide(DecideRequest {
        selections: Vec::new(),
        bypass_settings: None,
        approve_bypass: false,
        receipt: Receipt {
            actor: "user-a".into(),
            operation_id: "decide".into(),
            intent_digest: format!("intent-{}", "decide"),
        },
        run_id: RUN.into(),
        operation_id: review.id.clone(),
        choice_id: "changes_requested".into(),
        fields: BTreeMap::from([("feedback".into(), json!("Shorten it."))]),
    }))
    .unwrap();
    let decided = live.project();
    let review_trace = decided
        .trace
        .iter()
        .find(|operation| operation.id == review.id)
        .unwrap();
    assert_eq!(
        review_trace.result,
        Some(json!({"choice": "changes_requested", "feedback": "Shorten it."}))
    );
    assert!(decided.pending.is_empty());

    let later = new_operation(5, "review", WorkflowOperationKind::UserDecision, None);
    live.commit(vec![later.clone()]);
    assert_eq!(live.project().pending.len(), 1);
    live.block(live.journal.abandon(AbandonRequest {
        receipt: Receipt {
            actor: "user-a".into(),
            operation_id: "abandon".into(),
            intent_digest: format!("intent-{}", "abandon"),
        },
        run_id: RUN.into(),
        operation_id: probe.id.clone(),
        attempt: probe_attempt,
        expected_version: live.version(),
    }))
    .unwrap();
    let abandoned = live.project();
    assert_eq!(abandoned.run.status, WorkflowRunStatus::Abandoned);
    assert!(abandoned.outstanding.can_archive);
    assert!(!abandoned.outstanding.can_abandon);
    assert_eq!(abandoned.outstanding.claimed_attempts, 0);
    assert_eq!(abandoned.additions, None);
    assert!(abandoned.pending.is_empty());
    let probe_trace = abandoned
        .trace
        .iter()
        .find(|operation| operation.id == probe.id)
        .unwrap();
    assert_eq!(probe_trace.status, WorkflowOperationStatus::Unknown);
    assert!(!probe_trace.attempts[0].can_abandon);
    let listed = live
        .block(live.journal.runs(RunFilter::Unarchived, None))
        .unwrap();
    assert_eq!(run_view(&listed.items[0]), abandoned.run);
    live.block(live.journal.close());
}

#[test]
fn repeated_wide_decisions_are_projected_within_the_pending_budget() {
    let workspace = tempfile::tempdir().unwrap();
    let live = Live::open(workspace.path());
    let wide = WorkflowChoice {
        id: "changes_requested".into(),
        fields: (0..15_000)
            .map(|field| (format!("field-{field:05}"), WorkflowFieldType::Text))
            .collect(),
    };
    let mut launch = snapshot();
    launch.program.actions = vec![WorkflowAction {
        id: "review".into(),
        kind: WorkflowActionKind::UserDecision,
        prompt: Some("Synthetic instruction.".into()),
        script: None,
        settings: WorkflowSettings::default(),
        choices: vec![wide.clone()],
        signals: BTreeMap::new(),
        source: None,
    }];
    let bundle = draft_bundle();
    live.block(live.journal.start_run(StartRunRequest {
        receipt: Receipt {
            actor: "user-a".into(),
            operation_id: "start".into(),
            intent_digest: "intent-start".into(),
        },
        run_id: RUN.into(),
        source: RunSource::Draft {
            bundle: Box::new(PinnedBundle {
                digest: bundle.digest(),
                bundle,
            }),
        },
        snapshot: launch,
    }))
    .unwrap();
    live.commit(
        (0..30)
            .map(|sequence| {
                new_operation(
                    sequence,
                    "review",
                    WorkflowOperationKind::UserDecision,
                    None,
                )
            })
            .collect(),
    );
    let view = live.project();
    assert!(!view.pending.is_empty());
    assert!(view.pending.len() < 30);
    assert!(view.pending_truncated);
    assert!(
        view.pending
            .iter()
            .all(|pending| pending.choices == [wide.clone()])
    );
    assert_eq!(view.pending[0].operation_id, operation_id(RUN, &[], 0));
    let encoded = serde_json::to_string(&view.pending).unwrap().len();
    assert!(encoded <= garcon_stores::workflows::limits::MAX_PENDING_BYTES);
    live.block(live.journal.close());
}
