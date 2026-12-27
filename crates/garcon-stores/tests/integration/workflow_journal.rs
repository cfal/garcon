use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use garcon_base::reference_retention::{ReferenceLease, RetainReferences};
use garcon_contract::workflows::{
    WorkflowAction, WorkflowActionKind, WorkflowBundle, WorkflowCause, WorkflowChoice,
    WorkflowFieldType, WorkflowOperationKind, WorkflowOperationStatus, WorkflowProgram,
    WorkflowRunOrigin, WorkflowRunOriginKind, WorkflowSemanticsVersion, WorkflowSourceRef,
    WorkflowTarget, workflow_data_digest, workflow_json_digest,
};
use garcon_js::clock::ManualClock;
use garcon_stores::workflows::{
    WorkflowJournal, WorkflowJournalOptions,
    errors::{WorkflowResult, WorkflowStoreErrorKind},
    identity::{checkpoint_id, checkpoint_source, operation_id},
    limits::{
        JOURNAL_PAGE_BYTES, MAX_COMMIT_ENTRIES, MAX_PAYLOAD_BYTES, MAX_PENDING_BYTES,
        WORKFLOW_SCHEMA_VERSION,
    },
    records::{
        AbandonRequest, AddItemRequest, AddOperationRequest, ArchiveRequest, AttemptOutcome,
        AttemptReservation, AttemptStatus, BudgetExtended, BudgetProbe, CheckpointCapture,
        ClaimOutcome, ClaimRequest, CloseIntakeRequest, CommitOutcome, ConfirmLinkRequest,
        DecideRequest, Decided, DeleteDefinitionRequest, ExtendBudgetRequest, JournalCommit,
        JournalEventKind, NewDelivery, NewOperation, NewSubscription, OpenedJournal,
        OperationOrigin, PinnedBundle, PublishRequest, Receipt, ReconcileRequest, RetryRequest,
        RunAttention, RunBudget, RunConsent, RunFilter, RunSnapshot, RunSource, RunStatus,
        RunTargets, RunTerminal, SettleOutcome, SettleRequest, Settlement, SignalBatchItem,
        SignalBatchRequest, SignalOutcome, SignalRequest, SignalSource, StartRunRequest,
        StartedRun, StopRequest, TimerFireOutcome,
    },
    store::{WORKFLOW_DATABASE_FILE, WorkflowStoreOptions},
};
use serde_json::json;
use tokio::{runtime::Runtime, task::LocalSet};
use tokio_util::sync::CancellationToken;

const RUN: &str = "run-1";

mod run_only_shell;
mod run_rename;
mod workspace;

struct Harness {
    journal: WorkflowJournal,
    opened: OpenedJournal,
    clock: Rc<ManualClock>,
    local: LocalSet,
    runtime: Runtime,
}

impl Harness {
    fn open(workspace: &Path) -> Self {
        Self::try_open(workspace, WorkflowStoreOptions::default(), None).unwrap()
    }

    fn open_at(workspace: &Path, now_ms: i64) -> Self {
        Self::try_open_at(workspace, WorkflowStoreOptions::default(), None, now_ms).unwrap()
    }

    fn try_open(
        workspace: &Path,
        store: WorkflowStoreOptions,
        retain_executor_references: Option<RetainReferences>,
    ) -> WorkflowResult<Self> {
        Self::try_open_at(
            workspace,
            store,
            retain_executor_references,
            1_735_776_000_000,
        )
    }

    fn try_open_at(
        workspace: &Path,
        store: WorkflowStoreOptions,
        retain_executor_references: Option<RetainReferences>,
        now_ms: i64,
    ) -> WorkflowResult<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let local = LocalSet::new();
        let clock = Rc::new(ManualClock::new(now_ms));
        let (journal, opened) = local.block_on(
            &runtime,
            WorkflowJournal::open(
                workspace,
                WorkflowJournalOptions {
                    clock: clock.clone(),
                    retain_executor_references,
                    retain_provider_references: None,
                    store,
                },
            ),
        )?;
        Ok(Self {
            journal,
            opened,
            clock,
            local,
            runtime,
        })
    }

    fn block<F: Future>(&self, future: F) -> F::Output {
        self.local.block_on(&self.runtime, future)
    }

    fn close(self) {
        self.block(self.journal.close());
    }

    fn start(&self, launches: u32) {
        self.start_with(snapshot(launches));
    }

    fn start_with(&self, snapshot: RunSnapshot) {
        self.block(self.journal.start_run(unsaved_start(snapshot)))
            .unwrap();
    }

    fn version(&self) -> u64 {
        self.block(self.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .summary
            .journal_version
    }

    fn commit(&self, operations: Vec<NewOperation>) -> CommitOutcome {
        self.commit_with(JournalCommit {
            expected_version: self.version(),
            operations,
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: None,
        })
    }

    fn commit_with(&self, commit: JournalCommit) -> CommitOutcome {
        self.block(self.journal.commit(RUN.into(), commit)).unwrap()
    }

    fn claim(&self, operation: &str, request: &str) -> ClaimOutcome {
        self.block(self.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: operation.into(),
            reservation: reservation(request),
        }))
        .unwrap()
    }

    fn claim_confirmed(&self, operation: &str, request: &str) {
        let ClaimOutcome::Claimed { attempt } = self.claim(operation, request) else {
            panic!("expected a claim");
        };
        self.block(self.journal.confirm_link(ConfirmLinkRequest {
            run_id: RUN.into(),
            operation_id: operation.into(),
            attempt: attempt.number,
            chat_id: attempt.reservation.chat_id.unwrap(),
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

    fn abandon(&self, operation: &str, attempt: u32) {
        self.block(self.journal.abandon(AbandonRequest {
            receipt: receipt("abandon"),
            run_id: RUN.into(),
            operation_id: operation.into(),
            attempt,
            expected_version: self.version(),
        }))
        .unwrap();
    }

    fn first_page_event_count(&self) -> usize {
        self.block(self.journal.events(RUN.into(), None))
            .unwrap()
            .events
            .len()
    }

    fn status(&self, operation: &str) -> WorkflowOperationStatus {
        self.block(self.journal.operations(RUN.into(), None))
            .unwrap()
            .items
            .into_iter()
            .find(|record| record.id == operation)
            .unwrap()
            .status
    }
}

fn receipt(operation: &str) -> Receipt {
    receipt_for(operation, "intent")
}

fn receipt_for(operation: &str, intent: &str) -> Receipt {
    Receipt {
        actor: "user-a".into(),
        operation_id: operation.into(),
        intent_digest: workflow_json_digest(json!({ "operation": operation, "intent": intent })),
    }
}

fn bundle(source: &str) -> PinnedBundle {
    let bundle = WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), source.into())]),
    };
    PinnedBundle {
        digest: bundle.digest(),
        bundle,
    }
}

#[test]
fn unsaved_source_round_trips_the_pinned_bundle_inline() {
    let pinned = bundle("x = 1");
    let expected = json!({"kind": "unsaved", "bundle": pinned});
    let source = RunSource::Unsaved {
        bundle: Box::new(pinned),
    };
    assert_eq!(serde_json::to_value(&source).unwrap(), expected);
    assert_eq!(
        serde_json::from_value::<RunSource>(expected).unwrap(),
        source
    );
}

fn unsaved_start(snapshot: RunSnapshot) -> StartRunRequest {
    StartRunRequest {
        receipt: receipt("start"),
        run_id: RUN.into(),
        source: RunSource::Unsaved {
            bundle: Box::new(bundle("x = 1")),
        },
        snapshot,
    }
}

fn snapshot(launches: u32) -> RunSnapshot {
    RunSnapshot {
        snapshot_version: 1,
        chat_rights: None,
        ticket_store_id: None,
        evaluator_version: WorkflowSemanticsVersion::Monty.as_str().into(),
        bundle_digest: bundle("x = 1").digest,
        target: WorkflowTarget {
            executor_id: "remote-a".into(),
            project_path: "/synthetic/project".into(),
            agent_id: "agent-a".into(),
            ..Default::default()
        },
        name: "Example".into(),
        inputs: BTreeMap::from([("topic".into(), json!("synthetic"))]),
        inputs_digest: "inputs-digest-1".into(),
        program: WorkflowProgram {
            name: "Example".into(),
            inputs: BTreeMap::new(),
            actions: vec![review_action(), signal_action("research")],
        },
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
            api_providers: BTreeSet::from(["provider-a".into()]),
        },
        budget: RunBudget {
            launches,
            per_action: BTreeMap::new(),
        },
    }
}

fn review_action() -> WorkflowAction {
    let choice = |id: &str, fields: &[(&str, WorkflowFieldType)]| WorkflowChoice {
        id: id.into(),
        fields: fields
            .iter()
            .map(|(name, kind)| ((*name).into(), *kind))
            .collect(),
    };
    WorkflowAction {
        id: "review".into(),
        kind: WorkflowActionKind::UserDecision,
        prompt: Some("Synthetic instruction.".into()),
        script: None,
        source: None,
        settings: Default::default(),
        choices: vec![
            choice("approved", &[]),
            choice(
                "changes_requested",
                &[("feedback", WorkflowFieldType::Json)],
            ),
            choice(
                "rated",
                &[
                    ("note", WorkflowFieldType::Text),
                    ("score", WorkflowFieldType::Number),
                    ("urgent", WorkflowFieldType::Boolean),
                    ("details", WorkflowFieldType::Json),
                ],
            ),
        ],
        signals: BTreeMap::new(),
    }
}

fn operation(
    path: &[&str],
    sequence: u32,
    action: &str,
    kind: WorkflowOperationKind,
) -> NewOperation {
    let branch_path: Vec<String> = path.iter().map(|segment| (*segment).into()).collect();
    NewOperation {
        id: operation_id(RUN, &branch_path, sequence),
        branch_path,
        sequence,
        action_id: action.into(),
        occurrence: 1,
        kind,
        intent_digest: format!("intent-{action}-{sequence}"),
        data: BTreeMap::from([("text".into(), json!("synthetic"))]),
        fork_source: None,
        causes: vec![WorkflowCause::Entry],
        source: Some(source_ref(sequence)),
    }
}

fn source_ref(line: u32) -> WorkflowSourceRef {
    WorkflowSourceRef {
        bundle_digest: bundle("x = 1").digest,
        relative_file: "main.py".into(),
        line: line + 1,
        range: None,
    }
}

fn agent(sequence: u32, action: &str) -> NewOperation {
    operation(&[], sequence, action, WorkflowOperationKind::Agent)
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

fn capture(chat: &str) -> CheckpointCapture {
    CheckpointCapture {
        route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
            agent_id: "claude".into(),
            selection: garcon_contract::start_selection::ResolvedModelSelection {
                model: "synthetic-model".into(),
                api_provider_id: Some("provider-a".into()),
                model_endpoint_id: Some("endpoint-a".into()),
                model_protocol: Some(
                    garcon_contract::api_providers::ApiProtocol::AnthropicMessages,
                ),
            },
        }),
        executor_id: "remote-a".into(),
        chat_id: chat.into(),
        view_id: "view-1".into(),
        ordinal: 7,
        source_turn_id: chat.replacen("chat-", "turn-", 1),
        anchor_ordinal: 6,
        agent_ownership_epoch: "00000000-0000-4000-8000-000000000003".into(),
    }
}

fn succeeded(chat: &str) -> AttemptOutcome {
    AttemptOutcome::Settled {
        settlement: Settlement::Succeeded {
            result: json!({"text": "draft"}),
            checkpoint: Some(capture(chat)),
        },
    }
}

fn disconnected() -> AttemptOutcome {
    AttemptOutcome::Unknown {
        reason: "The executor disconnected.".into(),
    }
}

fn failed() -> AttemptOutcome {
    AttemptOutcome::Settled {
        settlement: Settlement::Failed {
            reason: "The provider refused the turn.".into(),
        },
    }
}

fn kind<T: std::fmt::Debug>(result: WorkflowResult<T>) -> WorkflowStoreErrorKind {
    result.unwrap_err().kind
}

#[test]
fn old_script_settings_keep_their_level_in_published_run_defaults() {
    use garcon_contract::script_permissions::{ScriptLimit, ScriptPreset};
    use garcon_contract::workflows::WorkflowRunDefaults;

    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let restriction: ScriptLimit =
        serde_json::from_value(json!({"rules":{"read_chats":"allow"}})).unwrap();
    let mut pinned = bundle("x = 1");
    pinned.bundle.run_defaults = Some(WorkflowRunDefaults {
        script_permissions: Some(restriction.clone()),
        ..Default::default()
    });
    pinned.digest = pinned.bundle.digest();
    let published = harness
        .block(harness.journal.publish(PublishRequest {
            receipt: receipt("publish"),
            definition_id: "review".into(),
            name: "Review".into(),
            expected_head: None,
            bundle: pinned,
        }))
        .unwrap();
    harness.close();
    let db = rusqlite::Connection::open(workspace.path().join(WORKFLOW_DATABASE_FILE)).unwrap();
    db.execute(
        "UPDATE workflow_bundles
         SET bundle_json = json_set(bundle_json, '$.runDefaults.scriptPermissions',
         json('{\"mode\":\"custom\",\"rules\":{\"start_chat\":\"ask\"}}'))",
        [],
    )
    .unwrap();
    drop(db);
    let reopened = Harness::open(workspace.path());
    let stored = reopened
        .block(reopened.journal.bundle(published.bundle_digest))
        .unwrap()
        .unwrap();
    assert_eq!(
        stored
            .bundle
            .run_defaults
            .as_ref()
            .unwrap()
            .script_permissions,
        Some(ScriptLimit::Preset(ScriptPreset::Standard))
    );
    let definitions = reopened.block(reopened.journal.definitions(None)).unwrap();
    assert_eq!(definitions.items[0].head_revision, 1);
    let updated = reopened
        .block(reopened.journal.publish(PublishRequest {
            receipt: receipt("republish"),
            definition_id: "review".into(),
            name: "Review".into(),
            expected_head: Some(1),
            bundle: PinnedBundle {
                digest: stored.bundle.digest(),
                bundle: stored.bundle,
            },
        }))
        .unwrap();
    reopened
        .block(reopened.journal.delete_definition(DeleteDefinitionRequest {
            receipt: receipt("delete"),
            definition_id: "review".into(),
            expected_head: updated.revision,
        }))
        .unwrap();
    reopened.close();
}

#[test]
fn publishing_is_conditional_receipted_and_content_addressed() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let publish = |operation: &str, name: &str, expected_head: Option<u32>, source: &str| {
        harness.block(harness.journal.publish(PublishRequest {
            receipt: receipt_for(operation, &format!("{name}/{source}/{expected_head:?}")),
            definition_id: "review".into(),
            name: name.into(),
            expected_head,
            bundle: bundle(source),
        }))
    };
    let first = publish("publish-1", "Review", None, "one").unwrap();
    assert_eq!(first.revision, 1);
    assert_eq!(publish("publish-1", "Review", None, "one").unwrap(), first);
    assert_eq!(
        kind(publish("publish-1", "Renamed", None, "one")),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    assert_eq!(
        publish("publish-2", "Review", Some(1), "two")
            .unwrap()
            .revision,
        2
    );
    assert_eq!(
        kind(publish("publish-3", "Review", Some(1), "three")),
        WorkflowStoreErrorKind::Conflict
    );
    let tampered = harness.block(harness.journal.publish(PublishRequest {
        receipt: receipt("publish-4"),
        definition_id: "review".into(),
        name: "Review".into(),
        expected_head: Some(2),
        bundle: PinnedBundle {
            digest: bundle("one").digest,
            ..bundle("changed")
        },
    }));
    assert_eq!(kind(tampered), WorkflowStoreErrorKind::Invalid);
    let mut escaping = bundle("one");
    escaping
        .bundle
        .files
        .insert("lib/../x.py".into(), "x = 2".into());
    escaping.digest = escaping.bundle.digest();
    let escaping = harness.block(harness.journal.publish(PublishRequest {
        receipt: receipt("publish-5"),
        definition_id: "review".into(),
        name: "Review".into(),
        expected_head: Some(2),
        bundle: escaping,
    }));
    assert_eq!(kind(escaping), WorkflowStoreErrorKind::Invalid);
    let definitions = harness.block(harness.journal.definitions(None)).unwrap();
    assert_eq!(definitions.items.len(), 1);
    assert_eq!(definitions.items[0].head_revision, 2);
    let revisions = harness
        .block(harness.journal.revisions("review".into(), None))
        .unwrap();
    assert_eq!(
        revisions
            .items
            .iter()
            .map(|revision| revision.revision)
            .collect::<Vec<_>>(),
        [2, 1]
    );
    let stored = harness
        .block(harness.journal.bundle(bundle("one").digest))
        .unwrap()
        .unwrap();
    assert_eq!(stored.bundle, bundle("one").bundle);

    harness
        .block(harness.journal.start_run(StartRunRequest {
            receipt: receipt("start"),
            run_id: RUN.into(),
            source: RunSource::Published {
                definition_id: "review".into(),
                revision: 1,
            },
            snapshot: RunSnapshot {
                bundle_digest: bundle("one").digest,
                ..snapshot(1)
            },
        }))
        .unwrap();
    harness
        .block(harness.journal.delete_definition(DeleteDefinitionRequest {
            receipt: receipt("delete"),
            definition_id: "review".into(),
            expected_head: 2,
        }))
        .unwrap();
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.bundle_digest, bundle("one").digest);
    assert_eq!(run.summary.revision, Some(1));
    assert!(
        harness
            .block(harness.journal.definitions(None))
            .unwrap()
            .items
            .is_empty()
    );
    harness.close();
}

#[test]
fn the_largest_evaluation_frontier_commits_atomically() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let producer = signal_producer(&harness, 1);
    let items: Vec<_> = (0..1_000)
        .map(|index| signal_item(format!("F-{index}"), format!("sample-{index}")))
        .collect();
    for batch in items.chunks(64) {
        let outcomes = harness
            .block(harness.journal.record_signal_batch(SignalBatchRequest {
                run_id: RUN.into(),
                producer_operation_id: producer.clone(),
                attempt: 1,
                items: batch.to_vec(),
            }))
            .unwrap();
        assert_eq!(outcomes.len(), batch.len());
    }
    let operations: Vec<_> = (0..1_000)
        .map(|index| {
            let segment = format!("0:synthetic:F-{index}");
            operation(
                &[segment.as_str()],
                0,
                "research",
                WorkflowOperationKind::Agent,
            )
        })
        .collect();
    let subscriptions: Vec<_> = (0..1_000)
        .map(|index| NewSubscription {
            producer_operation_id: operations[0].id.clone(),
            signal_id: "finding".into(),
            subscription_id: format!("consumer-{index}"),
        })
        .collect();
    let deliveries: Vec<_> = operations
        .iter()
        .enumerate()
        .map(|(index, child)| NewDelivery {
            producer_operation_id: producer.clone(),
            signal_id: "finding".into(),
            item_key: format!("F-{index}"),
            subscription_id: "synthetic".into(),
            operation_id: child.id.clone(),
        })
        .collect();
    let expected_version = harness.version();
    let outcome = harness
        .block(harness.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version,
                operations,
                subscriptions,
                deliveries,
                terminal: None,
            },
        ))
        .unwrap();
    let CommitOutcome::Committed { version, admitted } = outcome else {
        panic!("expected the largest evaluation frontier to commit");
    };
    assert_eq!(version, expected_version + 1);
    assert_eq!(admitted.len(), 1_000);
    assert_eq!(MAX_COMMIT_ENTRIES, 3_000);
    let mut stored = 0;
    let mut cursor = None;
    loop {
        let page = harness
            .block(harness.journal.operations(RUN.into(), cursor))
            .unwrap();
        stored += page.items.len();
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(stored, 1_001);
    harness.close();
}

#[test]
fn a_commit_beyond_the_evaluation_bound_admits_nothing() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(1);
    let operations: Vec<_> = (0..=MAX_COMMIT_ENTRIES)
        .map(|sequence| agent(sequence as u32, "write"))
        .collect();
    let error = harness
        .block(harness.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version: 0,
                operations,
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        ))
        .unwrap_err();
    assert_eq!(error.kind, WorkflowStoreErrorKind::LimitReached);
    assert_eq!(
        error.message,
        format!("A journal commit is limited to {MAX_COMMIT_ENTRIES} entries.")
    );
    assert!(
        harness
            .block(harness.journal.operations(RUN.into(), None))
            .unwrap()
            .items
            .is_empty()
    );
    harness.close();
}

#[test]
fn commits_compare_the_journal_version_and_block_on_a_changed_position() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let write = agent(0, "write");
    assert_eq!(
        harness.commit(vec![write.clone()]),
        CommitOutcome::Committed {
            version: 1,
            admitted: vec![write.id.clone()],
        }
    );
    let stale = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: 0,
            operations: vec![agent(1, "fix")],
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: None,
        },
    ));
    assert_eq!(kind(stale), WorkflowStoreErrorKind::StaleVersion);
    assert_eq!(
        harness.commit(vec![write.clone()]),
        CommitOutcome::Committed {
            version: 1,
            admitted: Vec::new(),
        }
    );
    let mut forged = agent(1, "fix");
    forged.id = operation_id("run-2", &[], 1);
    let forged = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: 1,
            operations: vec![forged],
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: None,
        },
    ));
    assert_eq!(kind(forged), WorkflowStoreErrorKind::Invalid);
    let mut slash = operation(&["a/b"], 0, "write", WorkflowOperationKind::Agent);
    slash.id = operation_id(RUN, &slash.branch_path, 0);
    let slash = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: 1,
            operations: vec![slash],
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: None,
        },
    ));
    assert_eq!(kind(slash), WorkflowStoreErrorKind::Invalid);

    let changed = NewOperation {
        intent_digest: "intent-changed".into(),
        ..write.clone()
    };
    let outcome = harness.commit(vec![agent(1, "fix"), changed]);
    assert_eq!(
        outcome,
        CommitOutcome::Mismatch {
            version: 2,
            operation_id: write.id.clone(),
        }
    );
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Failed);
    assert!(matches!(run.terminal, Some(RunTerminal::Failed { .. })));
    let operations = harness
        .block(harness.journal.operations(RUN.into(), None))
        .unwrap();
    assert_eq!(operations.items.len(), 1);
    assert_eq!(
        kind(harness.block(harness.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: write.id,
            reservation: reservation("a"),
        }))),
        WorkflowStoreErrorKind::Conflict
    );
    harness.close();
}

#[test]
fn each_claimed_attempt_is_charged_once_and_exhaustion_parks_the_intent() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(2);
    let fix = agent(0, "fix");
    harness.commit(vec![fix.clone()]);
    let budget = || {
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .summary
            .budget
            .launches_used
    };
    assert_eq!(budget(), 0);
    for attempt in 1..=2 {
        let ClaimOutcome::Claimed { attempt: claimed } =
            harness.claim(&fix.id, &format!("{attempt}"))
        else {
            panic!("expected a claim");
        };
        assert_eq!(claimed.number, attempt);
        assert_eq!(budget(), attempt);
        harness.settle(&fix.id, attempt, failed());
        let stale_retry = harness.block(harness.journal.retry(RetryRequest {
            receipt: receipt(&format!("stale-retry-{attempt}")),
            run_id: RUN.into(),
            operation_id: fix.id.clone(),
            attempt: attempt + 1,
        }));
        assert_eq!(kind(stale_retry), WorkflowStoreErrorKind::Conflict);
        let retry = harness
            .block(harness.journal.retry(RetryRequest {
                receipt: receipt(&format!("retry-{attempt}")),
                run_id: RUN.into(),
                operation_id: fix.id.clone(),
                attempt,
            }))
            .unwrap()
            .result;
        assert_eq!(retry.next_attempt, attempt + 1);
        assert_eq!(budget(), attempt);
    }
    assert_eq!(
        harness.claim(&fix.id, "3"),
        ClaimOutcome::BudgetLimited {
            operation_id: fix.id.clone()
        }
    );
    assert_eq!(
        harness.status(&fix.id),
        WorkflowOperationStatus::BudgetLimited
    );
    let summary = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap()
        .summary;
    assert_eq!(summary.attention.budget_limited, 1);
    let extend = |operation: &str, expected_version| {
        harness.block(harness.journal.extend_budget(ExtendBudgetRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
            expected_version,
            budget: RunBudget {
                launches: 3,
                per_action: BTreeMap::new(),
            },
            consent: RunConsent {
                preview_digest: "preview-digest-2".into(),
                bypass_confirmed: false,
                confirmed_by: "user-a".into(),
                confirmed_username: None,
                confirmed_at: "2025-01-02T00:00:00.000Z".into(),
            },
        }))
    };
    assert_eq!(
        kind(extend("extend-stale", summary.journal_version - 1)),
        WorkflowStoreErrorKind::StaleVersion
    );
    let extended = extend("extend", summary.journal_version).unwrap().result;
    assert_eq!(extended.released, std::slice::from_ref(&fix.id));
    assert_eq!(extended.budget.launch_limit, 3);
    assert!(matches!(
        harness.claim(&fix.id, "3"),
        ClaimOutcome::Claimed { attempt } if attempt.number == 3
    ));
    assert_eq!(budget(), 3);
    harness.close();
}

#[test]
fn launch_refusal_commits_with_its_charge_and_never_recovers_as_unknown() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(2);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    assert!(
        harness
            .block(harness.journal.refuse_operation(
                RUN.into(),
                write.id.clone(),
                "x".repeat(garcon_stores::workflows::limits::MAX_REASON_BYTES + 1)
            ))
            .is_err()
    );
    assert_eq!(harness.status(&write.id), WorkflowOperationStatus::Pending);
    harness
        .block(harness.journal.refuse_operation(
            RUN.into(),
            write.id.clone(),
            "Missing project".into(),
        ))
        .unwrap();
    harness.close();

    let harness = Harness::open(workspace.path());
    assert!(harness.opened.recovered.is_empty());
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.budget.launches_used, 1);
    let attempts = harness
        .block(harness.journal.attempts(RUN.into(), None))
        .unwrap()
        .items;
    assert_eq!(attempts.len(), 1);
    let refused = &attempts[0];
    assert_eq!(refused.status, AttemptStatus::Failed);
    assert_eq!(refused.reason.as_deref(), Some("Missing project"));
    assert!(refused.reservation.is_none());
    assert!(refused.can_retry);
    assert!(!refused.outstanding_unknown);
    harness.close();
}

#[test]
fn restart_turns_claimed_attempts_unknown_and_reconciles_them_once() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (write, review) = (agent(0, "write"), agent(1, "review"));
    harness.commit(vec![write.clone(), review.clone()]);
    harness.claim_confirmed(&write.id, "a");
    for run_id in ["newer-run", "stopped-run"] {
        harness
            .block(harness.journal.start_run(StartRunRequest {
                receipt: receipt(run_id),
                run_id: run_id.into(),
                ..unsaved_start(snapshot(1))
            }))
            .unwrap();
    }
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop-newest"),
            run_id: "stopped-run".into(),
        }))
        .unwrap();
    let revision = harness.journal.revision();
    harness.close();

    let harness = Harness::open(workspace.path());
    assert_eq!(harness.opened.active_run_ids, ["newer-run", RUN]);
    assert_eq!(harness.opened.revision, revision + 1);
    assert!(harness.journal.references_chat("chat-a"));
    assert_eq!(harness.opened.recovered.len(), 1);
    assert_eq!(harness.opened.recovered[0].operation_id, write.id);
    assert_eq!(harness.opened.recovered[0].reservation, reservation("a"));
    assert_eq!(harness.status(&write.id), WorkflowOperationStatus::Unknown);
    assert_eq!(harness.status(&review.id), WorkflowOperationStatus::Pending);
    let attempts = harness
        .block(harness.journal.attempts(RUN.into(), None))
        .unwrap();
    assert_eq!(attempts.items[0].status, AttemptStatus::Unknown);
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.budget.launches_used, 1);
    assert_eq!(run.summary.attention.unknown, 1);
    assert_eq!(
        kind(harness.block(harness.journal.retry(RetryRequest {
            receipt: receipt("retry"),
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
        }))),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        harness.settle(&write.id, 1, succeeded("chat-a")),
        SettleOutcome::AlreadySettled {
            status: AttemptStatus::Unknown
        }
    );
    let reconcile = || {
        harness.block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            settlement: Settlement::Succeeded {
                result: json!({"text": "draft"}),
                checkpoint: Some(capture("chat-a")),
            },
        }))
    };
    let SettleOutcome::Recorded {
        checkpoint_id: Some(checkpoint_id),
        version,
    } = reconcile().unwrap()
    else {
        panic!("expected a reconciled checkpoint");
    };
    assert_eq!(
        reconcile().unwrap(),
        SettleOutcome::AlreadySettled {
            status: AttemptStatus::Succeeded
        }
    );
    assert_eq!(
        harness.status(&write.id),
        WorkflowOperationStatus::Completed
    );
    let checkpoint = harness
        .block(
            harness
                .journal
                .checkpoint(RUN.into(), checkpoint_id.clone()),
        )
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint.capture, capture("chat-a"));
    let source = |id: &str, version| {
        harness.block(
            harness
                .journal
                .checkpoint_source(RUN.into(), id.into(), version),
        )
    };
    let linked = source(&checkpoint_id, version).unwrap().unwrap();
    assert_eq!(linked.checkpoint, checkpoint);
    let attempt = linked.attempt.unwrap();
    assert_eq!(attempt.operation_id, write.id);
    assert_eq!(attempt.number, 1);
    assert_eq!(attempt.status, AttemptStatus::Succeeded);
    assert_eq!(attempt.reservation, Some(reservation("a")));
    assert!(source("missing-checkpoint", version).unwrap().is_none());
    for id in [checkpoint_id.as_str(), "missing-checkpoint"] {
        assert_eq!(
            kind(source(id, version - 1)),
            WorkflowStoreErrorKind::StaleVersion
        );
    }
    let events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    assert!(matches!(
        events.events.last().unwrap().event,
        JournalEventKind::Succeeded {
            reconciled: true,
            ..
        }
    ));
    let fork = NewOperation {
        fork_source: Some(checkpoint_id),
        ..operation(&[], 2, "fix", WorkflowOperationKind::Fork)
    };
    let unknown_source = NewOperation {
        fork_source: Some(format!("{}/checkpoint/9", write.id)),
        ..operation(&[], 3, "fix", WorkflowOperationKind::Fork)
    };
    assert_eq!(
        kind(harness.block(harness.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version: harness.version(),
                operations: vec![unknown_source],
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        ))),
        WorkflowStoreErrorKind::Invalid
    );
    assert!(matches!(
        harness.commit(vec![fork]),
        CommitOutcome::Committed { admitted, .. } if admitted.len() == 1
    ));
    harness.close();
}

fn chat_snapshot() -> RunSnapshot {
    let mut launch = snapshot(5);
    launch.chat_rights = Some(garcon_stores::workflows::records::WorkflowChatRights {
        chat_id: garcon_contract::chat_id::ChatId::parse_str("1783725900000124").unwrap(),
        epoch: "synthetic".into(),
        source: garcon_contract::start_selection::DelegatingChat {
            agent_id: launch.target.agent_id.clone(),
            executor_id: launch.target.executor_id.clone(),
            project_path: launch.target.project_path.clone(),
            permission_mode: garcon_contract::chat_modes::PermissionMode::Default,
            route: garcon_contract::start_selection::ResolvedModelSelection {
                model: "synthetic".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
        },
        scope: Default::default(),
        permissions: Default::default(),
        reference: None,
        approved: Default::default(),
        approved_launches: Default::default(),
    });
    launch
}

#[test]
fn stall_claim_survives_restart_and_is_independent_of_retries_and_stop() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start_with(chat_snapshot());
    let write = agent(0, "write");
    h.commit(vec![write.clone()]);
    h.claim_confirmed(&write.id, "a");
    assert!(h.block(h.journal.pending_reports()).unwrap().is_empty());
    h.settle(&write.id, 1, failed());
    assert_eq!(h.block(h.journal.pending_reports()).unwrap(), [RUN]);
    let first = h.version();
    assert!(
        h.block(h.journal.claim_stall(RUN.into(), first, true))
            .unwrap()
    );
    h.close();
    let h = Harness::open(workspace.path());
    assert!(h.block(h.journal.pending_reports()).unwrap().is_empty());
    for attempt in 1..=3 {
        let mut actor = receipt(&format!("retry-{attempt}"));
        actor.actor = "chat:1700000000000001".into();
        let result = h.block(h.journal.retry(RetryRequest {
            receipt: actor,
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt,
        }));
        if attempt == 3 {
            assert_eq!(kind(result), WorkflowStoreErrorKind::Conflict);
            break;
        }
        result.unwrap();
        h.claim_confirmed(&write.id, &format!("again-{attempt}"));
        h.settle(&write.id, attempt + 1, failed());
        assert_eq!(h.block(h.journal.pending_reports()).unwrap(), [RUN]);
        assert!(
            !h.block(h.journal.claim_stall(RUN.into(), first, true))
                .unwrap()
        );
        assert!(
            h.block(h.journal.claim_stall(RUN.into(), h.version(), true))
                .unwrap()
        );
    }
    h.block(h.journal.stop(StopRequest {
        receipt: receipt("stop"),
        run_id: RUN.into(),
    }))
    .unwrap();
    assert_eq!(h.block(h.journal.pending_reports()).unwrap(), [RUN]);
    h.close();
}

#[test]
fn abandonment_is_bound_to_the_unknown_attempt_and_fences_late_outcomes() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let launch = chat_snapshot();
    harness.start_with(launch);
    let (write, later) = (agent(0, "write"), agent(1, "later"));
    harness.commit(vec![write.clone(), later.clone()]);
    harness.claim_confirmed(&write.id, "a");
    harness.settle(&write.id, 1, disconnected());
    let version = harness.version();
    let abandon = |operation: &str, expected_version| {
        harness.block(harness.journal.abandon(AbandonRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            expected_version,
        }))
    };
    assert_eq!(
        kind(abandon("abandon-stale", version - 1)),
        WorkflowStoreErrorKind::StaleVersion
    );
    let abandoned = abandon("abandon", version).unwrap();
    assert_eq!(abandon("abandon", version).unwrap(), abandoned);
    assert_eq!(
        harness.block(harness.journal.pending_reports()).unwrap(),
        [RUN]
    );
    assert!(
        harness
            .block(harness.journal.set_report_claimed(RUN.into(), true))
            .unwrap()
    );
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Abandoned);
    assert_eq!(harness.status(&later.id), WorkflowOperationStatus::Stopped);
    let late = harness
        .block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            settlement: Settlement::Succeeded {
                result: json!({"text": "late"}),
                checkpoint: None,
            },
        }))
        .unwrap();
    assert_eq!(late, SettleOutcome::RecordedLate);
    let attempt = harness
        .block(harness.journal.attempts(RUN.into(), None))
        .unwrap()
        .items
        .remove(0);
    assert_eq!(attempt.status, AttemptStatus::Unknown);
    assert!(attempt.late_outcome.is_some());
    assert_eq!(harness.status(&write.id), WorkflowOperationStatus::Unknown);
    assert_eq!(
        kind(harness.block(harness.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: later.id,
            reservation: reservation("b"),
        }))),
        WorkflowStoreErrorKind::Conflict
    );
    harness.close();
}

#[test]
fn reconciliation_refuses_a_stale_abandonment() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    harness.claim(&write.id, "a");
    harness.settle(&write.id, 1, disconnected());
    let observed = harness.version();
    harness
        .block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            settlement: Settlement::Failed {
                reason: "The turn failed.".into(),
            },
        }))
        .unwrap();
    let stale = harness.block(harness.journal.abandon(AbandonRequest {
        receipt: receipt("abandon"),
        run_id: RUN.into(),
        operation_id: write.id.clone(),
        attempt: 1,
        expected_version: observed,
    }));
    assert_eq!(kind(stale), WorkflowStoreErrorKind::StaleVersion);
    assert_eq!(harness.status(&write.id), WorkflowOperationStatus::Failed);
    harness.close();
}

#[test]
fn signal_items_are_keyed_per_producer_and_close_once() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(10);
    let research = agent(0, "research");
    let subscription = |subscriber: &str| NewSubscription {
        producer_operation_id: research.id.clone(),
        signal_id: "finding".into(),
        subscription_id: subscriber.into(),
    };
    harness.commit_with(JournalCommit {
        expected_version: 0,
        operations: vec![research.clone()],
        subscriptions: vec![subscription("verify"), subscription("audit")],
        deliveries: Vec::new(),
        terminal: None,
    });
    let manual = |operation: &str, key: &str| {
        harness.block(harness.journal.add_item(AddItemRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
            producer_operation_id: research.id.clone(),
            signal_id: "finding".into(),
            item_key: key.into(),
            data: BTreeMap::from([("text".into(), json!("manual"))]),
            digest: workflow_data_digest(&BTreeMap::from([("text".into(), json!("manual"))])),
        }))
    };
    assert_eq!(
        kind(manual("early", "F-1")),
        WorkflowStoreErrorKind::Conflict
    );
    harness.claim_confirmed(&research.id, "a");
    let signal = |key: &str, text: &str, attempt: u32| {
        let data = BTreeMap::from([("text".into(), json!(text))]);
        harness.block(harness.journal.record_signal(SignalRequest {
            run_id: RUN.into(),
            producer_operation_id: research.id.clone(),
            attempt,
            signal_id: "finding".into(),
            item_key: key.into(),
            digest: workflow_data_digest(&data),
            data,
        }))
    };
    let SignalOutcome::Recorded {
        occurrence_id,
        sequence,
        ..
    } = signal("F-7", "first", 1).unwrap()
    else {
        panic!("expected a new item");
    };
    assert_eq!(
        signal("F-7", "first", 1).unwrap(),
        SignalOutcome::Duplicate {
            occurrence_id: occurrence_id.clone(),
            sequence,
        }
    );
    assert_eq!(
        kind(signal("F-7", "changed", 1)),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        kind(signal("F-8", "other", 2)),
        WorkflowStoreErrorKind::NotFound
    );
    let forged = harness.block(harness.journal.record_signal(SignalRequest {
        run_id: RUN.into(),
        producer_operation_id: research.id.clone(),
        attempt: 1,
        signal_id: "finding".into(),
        item_key: "F-forged".into(),
        data: BTreeMap::from([("text".into(), json!("payload"))]),
        digest: workflow_data_digest(&BTreeMap::from([("text".into(), json!("other"))])),
    }));
    assert_eq!(kind(forged), WorkflowStoreErrorKind::Invalid);
    assert!(harness.journal.is_available());
    assert!(matches!(
        manual("manual", "F-9").unwrap().result,
        SignalOutcome::Recorded { .. }
    ));
    let late_subscription = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: harness.version(),
            operations: Vec::new(),
            subscriptions: vec![subscription("summary")],
            deliveries: Vec::new(),
            terminal: None,
        },
    ));
    assert_eq!(kind(late_subscription), WorkflowStoreErrorKind::Conflict);
    let children: Vec<_> = ["verify", "audit"]
        .iter()
        .map(|subscriber| {
            operation(
                &[&format!("0:{subscriber}:F-7")],
                0,
                subscriber,
                WorkflowOperationKind::Agent,
            )
        })
        .collect();
    let deliveries = children
        .iter()
        .zip(["verify", "audit"])
        .map(|(child, subscriber)| NewDelivery {
            producer_operation_id: research.id.clone(),
            signal_id: "finding".into(),
            item_key: "F-7".into(),
            subscription_id: subscriber.into(),
            operation_id: child.id.clone(),
        })
        .collect();
    assert!(matches!(
        harness.commit_with(JournalCommit {
            expected_version: harness.version(),
            operations: children,
            subscriptions: Vec::new(),
            deliveries,
            terminal: None,
        }),
        CommitOutcome::Committed { admitted, .. } if admitted.len() == 2
    ));
    let close = |attempt| {
        harness.block(harness.journal.close_intake(CloseIntakeRequest {
            run_id: RUN.into(),
            producer_operation_id: research.id.clone(),
            attempt,
            signal_id: "finding".into(),
        }))
    };
    assert_eq!(kind(close(2)), WorkflowStoreErrorKind::NotFound);
    assert_eq!(kind(close(1)), WorkflowStoreErrorKind::Conflict);
    harness.settle(&research.id, 1, succeeded("chat-a"));
    let closed = close(1).unwrap();
    assert_eq!(closed.items, 2);
    assert_eq!(close(1).unwrap(), closed);
    assert_eq!(
        kind(signal("F-10", "after", 1)),
        WorkflowStoreErrorKind::Conflict
    );
    let events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    let history: Vec<_> = events
        .events
        .iter()
        .map(|event| match &event.event {
            JournalEventKind::Signal { item_key, .. } => format!("signal {item_key}"),
            JournalEventKind::Succeeded { attempt, .. } => format!("succeeded {attempt}"),
            JournalEventKind::IntakeClosed { attempt, items, .. } => {
                format!("closed {attempt} with {items}")
            }
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        history,
        ["signal F-7", "signal F-9", "succeeded 1", "closed 1 with 2"]
    );
    let sources: Vec<_> = events
        .events
        .iter()
        .filter_map(|event| match &event.event {
            JournalEventKind::Signal { source, .. } => Some(source.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        sources,
        [
            SignalSource::Attempt { number: 1 },
            SignalSource::Manual {
                actor: "user-a".into(),
                producer_attempt: 1,
            },
        ]
    );
    let recorded = harness
        .block(harness.journal.operations(RUN.into(), None))
        .unwrap()
        .items
        .len();
    let stray = agent(9, "stray");
    let reassigned = harness.commit_with(JournalCommit {
        expected_version: harness.version(),
        operations: vec![stray.clone()],
        subscriptions: Vec::new(),
        deliveries: vec![NewDelivery {
            producer_operation_id: research.id.clone(),
            signal_id: "finding".into(),
            item_key: "F-7".into(),
            subscription_id: "verify".into(),
            operation_id: stray.id.clone(),
        }],
        terminal: None,
    });
    assert!(matches!(reassigned, CommitOutcome::Mismatch { .. }));
    assert_eq!(
        harness
            .block(harness.journal.operations(RUN.into(), None))
            .unwrap()
            .items
            .len(),
        recorded
    );
    harness.close();
}

#[test]
fn concurrent_chat_and_person_answers_record_one_decision() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(1);
    let review = operation(&[], 0, "review", WorkflowOperationKind::UserDecision);
    harness.commit(vec![review.clone()]);
    let before = harness.first_page_event_count();
    let answer = |actor: &str| {
        let mut receipt = receipt(actor);
        receipt.actor = actor.into();
        harness.journal.decide(DecideRequest {
            selections: Vec::new(),
            approve_bypass: false,
            bypass_settings: None,
            receipt,
            run_id: RUN.into(),
            operation_id: review.id.clone(),
            choice_id: "approved".into(),
            fields: BTreeMap::new(),
        })
    };
    let (person, chat) =
        harness.block(async { futures::join!(answer("person"), answer("chat:1700000000000001")) });
    assert_ne!(person.is_ok(), chat.is_ok());
    let refused = person.err().or_else(|| chat.err()).unwrap();
    assert_eq!(refused.kind, WorkflowStoreErrorKind::Conflict);
    assert!(refused.message.contains("already"));
    assert_eq!(harness.first_page_event_count(), before + 1);
    harness.close();
}

#[test]
fn a_decision_is_recorded_exactly_once() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(1);
    let review = operation(&[], 0, "review", WorkflowOperationKind::UserDecision);
    harness.commit(vec![review.clone()]);
    let decide = |operation: &str, choice: &str| {
        harness.block(harness.journal.decide(DecideRequest {
            selections: Vec::new(),
            approve_bypass: false,
            bypass_settings: None,
            receipt: receipt_for(operation, choice),
            run_id: RUN.into(),
            operation_id: review.id.clone(),
            choice_id: choice.into(),
            fields: BTreeMap::new(),
        }))
    };
    assert_eq!(
        kind(harness.block(harness.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: review.id.clone(),
            reservation: reservation("a"),
        }))),
        WorkflowStoreErrorKind::Invalid
    );
    let decided = decide("decide", "approved").unwrap();
    assert_eq!(decide("decide", "approved").unwrap(), decided);
    assert_eq!(
        kind(decide("decide", "changes_requested")),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    assert_eq!(
        kind(decide("decide-again", "approved")),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(
        harness.status(&review.id),
        WorkflowOperationStatus::Completed
    );
    harness.close();
}

#[test]
fn confirming_a_chat_keeps_or_publishes_its_reference() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(2);
    let (reserved, unbound) = (agent(0, "write"), agent(1, "review"));
    harness.commit(vec![reserved.clone(), unbound.clone()]);
    harness.claim(&reserved.id, "a");
    harness
        .block(harness.journal.claim(ClaimRequest {
            run_id: RUN.into(),
            operation_id: unbound.id.clone(),
            reservation: AttemptReservation {
                chat_id: None,
                ..reservation("b")
            },
        }))
        .unwrap();
    let confirm = |operation: &NewOperation, chat: &str| {
        harness.block(harness.journal.confirm_link(ConfirmLinkRequest {
            run_id: RUN.into(),
            operation_id: operation.id.clone(),
            attempt: 1,
            chat_id: chat.into(),
        }))
    };
    let revision = harness.journal.revision();
    assert!(harness.journal.references_chat("chat-a"));
    assert!(!harness.journal.references_chat("chat-b"));
    assert_eq!(
        kind(confirm(&reserved, "chat-b")),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(harness.journal.revision(), revision);
    confirm(&reserved, "chat-a").unwrap();
    assert_eq!(harness.journal.revision(), revision + 1);
    confirm(&unbound, "chat-b").unwrap();
    assert_eq!(harness.journal.revision(), revision + 2);
    for (operation, chat) in [(&reserved, "chat-a"), (&unbound, "chat-b")] {
        assert!(harness.journal.references_chat(chat));
        let linked = harness
            .block(harness.journal.operation(RUN.into(), operation.id.clone()))
            .unwrap()
            .unwrap();
        assert!(linked.attempts[0].chat_confirmed);
        assert_eq!(
            linked.attempts[0]
                .reservation
                .as_ref()
                .unwrap()
                .chat_id
                .as_deref(),
            Some(chat)
        );
    }
    harness.close();
}

#[test]
fn stop_fences_admission_and_archive_waits_for_settlement() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (write, review) = (agent(0, "write"), agent(1, "review"));
    harness.commit(vec![write.clone(), review.clone()]);
    harness.claim_confirmed(&write.id, "a");
    assert!(harness.journal.references_executor("remote-a"));
    assert!(harness.journal.references_api_provider("provider-a"));
    assert!(harness.journal.references_chat("chat-a"));
    assert!(!harness.journal.references_chat("chat-other"));
    let stop = |operation: &str| {
        harness.block(harness.journal.stop(StopRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
        }))
    };
    let stopped = stop("stop").unwrap().result;
    assert_eq!(stopped.claimed.len(), 1);
    assert_eq!(stopped.claimed[0].reservation, reservation("a"));
    assert_eq!(stop("stop").unwrap().result, stopped);
    assert_eq!(harness.status(&review.id), WorkflowOperationStatus::Stopped);
    assert_eq!(
        kind(harness.block(harness.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version: harness.version(),
                operations: vec![agent(2, "fix")],
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        ))),
        WorkflowStoreErrorKind::Conflict
    );
    let archive = |operation: &str| {
        harness.block(harness.journal.archive(ArchiveRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
        }))
    };
    assert_eq!(
        kind(archive("archive-early")),
        WorkflowStoreErrorKind::Conflict
    );
    assert!(matches!(
        harness.settle(&write.id, 1, succeeded("chat-a")),
        SettleOutcome::Recorded { .. }
    ));
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Stopped);
    archive("archive").unwrap();
    assert!(!harness.journal.references_executor("remote-a"));
    assert!(!harness.journal.references_api_provider("provider-a"));
    assert!(!harness.journal.references_chat("chat-a"));
    let archived = harness
        .block(harness.journal.runs(RunFilter::Archived, None))
        .unwrap();
    assert_eq!(archived.items.len(), 1);
    assert!(
        harness
            .block(harness.journal.runs(RunFilter::Unarchived, None))
            .unwrap()
            .items
            .is_empty()
    );
    let events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    assert!(!events.events.is_empty());
    harness.close();
}

#[test]
fn run_only_operations_are_marked_and_hold_completion_open() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    harness.claim_confirmed(&write.id, "a");
    harness.settle(&write.id, 1, succeeded("chat-a"));
    let mut extra = operation(&["run-only"], 0, "note", WorkflowOperationKind::Agent);
    extra.causes = vec![WorkflowCause::Completion {
        operation_id: write.id.clone(),
    }];
    let added = harness
        .block(harness.journal.add_operation(AddOperationRequest {
            receipt: receipt("add"),
            run_id: RUN.into(),
            cause_operation_id: write.id.clone(),
            operation: extra.clone(),
        }))
        .unwrap()
        .result;
    assert_eq!(added.operation_id, extra.id);
    let origin = harness
        .block(harness.journal.operations(RUN.into(), None))
        .unwrap()
        .items
        .into_iter()
        .find(|record| record.id == extra.id)
        .unwrap()
        .origin;
    assert_eq!(origin, OperationOrigin::RunOnly);
    let finish = || {
        harness.block(harness.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version: harness.version(),
                operations: Vec::new(),
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: Some(RunTerminal::Completed {
                    result: json!({"text": "draft"}),
                }),
            },
        ))
    };
    assert_eq!(kind(finish()), WorkflowStoreErrorKind::Conflict);
    harness.claim_confirmed(&extra.id, "b");
    harness.settle(&extra.id, 1, succeeded("chat-b"));
    assert!(matches!(finish().unwrap(), CommitOutcome::Committed { .. }));
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Completed);
    harness.close();
}

#[test]
fn reads_are_paged_and_payloads_are_bounded() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let operations: Vec<_> = (0..150).map(|sequence| agent(sequence, "write")).collect();
    harness.commit(operations);
    let first = harness
        .block(harness.journal.operations(RUN.into(), None))
        .unwrap();
    assert_eq!(first.items.len(), 100);
    let second = harness
        .block(harness.journal.operations(RUN.into(), first.next_cursor))
        .unwrap();
    assert_eq!(second.items.len(), 50);
    assert_eq!(second.next_cursor, None);
    assert_eq!(second.items[49].sequence, 149);

    let mut oversized = agent(150, "write");
    oversized.data = BTreeMap::from([("text".into(), json!("x".repeat(300 * 1024)))]);
    let refused = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: harness.version(),
            operations: vec![oversized],
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: None,
        },
    ));
    assert_eq!(kind(refused), WorkflowStoreErrorKind::LimitReached);

    let producer = agent(200, "research");
    harness.commit_with(JournalCommit {
        expected_version: harness.version(),
        operations: vec![producer.clone()],
        subscriptions: vec![NewSubscription {
            producer_operation_id: producer.id.clone(),
            signal_id: "finding".into(),
            subscription_id: "verify".into(),
        }],
        deliveries: Vec::new(),
        terminal: None,
    });
    harness.claim(&producer.id, "a");
    for item in 0..300 {
        let data = BTreeMap::from([("text".into(), json!(item.to_string()))]);
        harness
            .block(harness.journal.record_signal(SignalRequest {
                run_id: RUN.into(),
                producer_operation_id: producer.id.clone(),
                attempt: 1,
                signal_id: "finding".into(),
                item_key: format!("F-{item}"),
                digest: workflow_data_digest(&data),
                data,
            }))
            .unwrap();
    }
    let page = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    assert_eq!(page.events.len(), 256);
    let rest = harness
        .block(harness.journal.events(RUN.into(), page.next_cursor))
        .unwrap();
    assert_eq!(rest.events.len(), 44);
    assert_eq!(rest.next_cursor, None);
    assert_eq!(rest.version, page.version);
    let beyond = Some(u64::MAX);
    assert!(
        harness
            .block(harness.journal.events(RUN.into(), beyond))
            .unwrap()
            .events
            .is_empty()
    );
    assert!(
        harness
            .block(harness.journal.operations(RUN.into(), beyond))
            .unwrap()
            .items
            .is_empty()
    );
    assert!(
        harness
            .block(harness.journal.attempts(RUN.into(), beyond))
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        harness
            .block(harness.journal.runs(RunFilter::Unarchived, beyond))
            .unwrap()
            .items
            .len(),
        1
    );
    assert!(harness.journal.is_available());
    harness.close();
}

#[test]
fn checkpoint_keys_resolve_to_their_exact_source_operation() {
    let source = operation_id(RUN, &["0:checkpoint".into(), "checkpoint".into()], 4);
    let key = checkpoint_id(&source, 12);
    assert_eq!(checkpoint_source(&key), Some((source.as_str(), 12)));
    for junk in [
        "",
        "/checkpoint/1",
        "run/run-1/0/checkpoint/",
        "run/run-1/0/checkpoint/01",
        "run/run-1/0/checkpoint/+1",
        "run/run-1/0/checkpoint/1a",
        "run/run-1/0/checkpoint/99999999999",
        "run/run-1/0",
    ] {
        assert_eq!(checkpoint_source(junk), None, "{junk}");
    }
}

fn timer(sequence: u32, due_at_ms: i64) -> NewOperation {
    let mut next = operation(&[], sequence, "sleep_until", WorkflowOperationKind::Timer);
    next.data = BTreeMap::from([("dueAtMs".into(), json!(due_at_ms))]);
    next
}

fn signal_action(id: &str) -> WorkflowAction {
    WorkflowAction {
        id: id.into(),
        kind: WorkflowActionKind::Agent,
        prompt: Some("Emit synthetic findings.".into()),
        source: None,
        script: None,
        settings: Default::default(),
        choices: vec![],
        signals: BTreeMap::from([(
            "finding".into(),
            BTreeMap::from([("text".into(), WorkflowFieldType::Text)]),
        )]),
    }
}

fn signal_producer(harness: &Harness, launches: u32) -> String {
    let mut snapshot = snapshot(launches);
    snapshot.program.actions.push(signal_action("write"));
    harness.start_with(snapshot);
    let producer = agent(0, "write");
    harness.commit_with(JournalCommit {
        expected_version: harness.version(),
        operations: vec![producer.clone()],
        subscriptions: vec![NewSubscription {
            producer_operation_id: producer.id.clone(),
            signal_id: "finding".into(),
            subscription_id: "synthetic".into(),
        }],
        deliveries: vec![],
        terminal: None,
    });
    harness.claim(&producer.id, "signal");
    producer.id
}

fn signal_item(item_key: impl Into<String>, text: impl Into<String>) -> SignalBatchItem {
    SignalBatchItem {
        signal_id: "finding".into(),
        item_key: item_key.into(),
        data: BTreeMap::from([("text".into(), json!(text.into()))]),
    }
}

#[test]
fn signal_batches_are_atomic_with_pinned_schema_and_stable_order() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let producer = signal_producer(&harness, 1);
    let batch = |items| {
        harness.block(harness.journal.record_signal_batch(SignalBatchRequest {
            run_id: RUN.into(),
            producer_operation_id: producer.clone(),
            attempt: 1,
            items,
        }))
    };
    let first = signal_item("first", "One");
    let second = signal_item("second", "Two");
    let mut invalid = second.clone();
    invalid.data.insert("text".into(), json!(123));
    let version = harness.version();
    let revision = harness.journal.revision();
    assert_eq!(
        kind(batch(vec![first.clone(), invalid])),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(
        kind(batch(vec![first.clone(), signal_item("first", "Conflict")])),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(harness.version(), version);
    assert_eq!(harness.journal.revision(), revision);
    assert!(
        harness
            .block(harness.journal.events(RUN.into(), None))
            .unwrap()
            .events
            .is_empty()
    );
    let outcomes = batch(vec![first.clone(), first.clone(), second.clone()]).unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [
            SignalOutcome::Recorded { sequence: 1, .. },
            SignalOutcome::Duplicate { sequence: 1, .. },
            SignalOutcome::Recorded { sequence: 2, .. }
        ]
    ));
    let version = harness.version();
    let digest = workflow_data_digest(&first.data);
    let events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    assert!(
        matches!(&events.events[0].event, JournalEventKind::Signal { digest: recorded, .. } if recorded == &digest)
    );
    let single = |digest: String| {
        harness.block(harness.journal.record_signal(SignalRequest {
            run_id: RUN.into(),
            producer_operation_id: producer.clone(),
            attempt: 1,
            signal_id: first.signal_id.clone(),
            item_key: first.item_key.clone(),
            data: first.data.clone(),
            digest,
        }))
    };
    assert_eq!(
        kind(single(workflow_data_digest(&second.data))),
        WorkflowStoreErrorKind::Invalid
    );
    assert!(matches!(
        single(digest).unwrap(),
        SignalOutcome::Duplicate { sequence: 1, .. }
    ));
    assert!(
        batch(vec![first.clone(), second])
            .unwrap()
            .iter()
            .all(|outcome| matches!(outcome, SignalOutcome::Duplicate { .. }))
    );
    assert_eq!(harness.version(), version);
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    assert_eq!(kind(batch(vec![first])), WorkflowStoreErrorKind::Conflict);
    harness.close();
}

#[test]
fn a_conflicting_signal_rolls_back_the_batch_and_prior_acceptance_blocks_retry() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let producer = signal_producer(&harness, 2);
    let batch = |attempt, items| {
        harness.block(harness.journal.record_signal_batch(SignalBatchRequest {
            run_id: RUN.into(),
            producer_operation_id: producer.clone(),
            attempt,
            items,
        }))
    };
    let first = signal_item("a", "Synthetic original");
    let outcomes = batch(1, vec![first.clone()]).unwrap();
    let [
        SignalOutcome::Recorded {
            occurrence_id,
            sequence,
            ..
        },
    ] = outcomes.as_slice()
    else {
        panic!("attempt one must record the original item");
    };
    let events = || {
        harness
            .block(harness.journal.events(RUN.into(), None))
            .unwrap()
    };
    let before = events();
    let revision = harness.journal.revision();
    let second = signal_item("b", "Synthetic new item");
    let error = batch(
        1,
        vec![second.clone(), signal_item("a", "Synthetic conflict")],
    )
    .unwrap_err();
    assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
    assert_eq!(
        error.message,
        "This item key was already accepted with different content."
    );
    let after = events();
    assert_eq!(after, before);
    assert_eq!(harness.journal.revision(), revision);
    assert!(after.events.iter().any(|event| {
        event.sequence == *sequence
            && matches!(&event.event, JournalEventKind::Signal {
                item_key, data, source: SignalSource::Attempt { number: 1 }, ..
            } if item_key == "a" && data == &first.data)
    }));
    assert_eq!(
        batch(1, vec![first]).unwrap(),
        [SignalOutcome::Duplicate {
            occurrence_id: occurrence_id.clone(),
            sequence: *sequence,
        }]
    );
    assert!(matches!(
        batch(1, vec![second]).unwrap().as_slice(),
        [SignalOutcome::Recorded { .. }]
    ));
    harness.settle(&producer, 1, failed());
    let producer_record = harness
        .block(harness.journal.operation(RUN.into(), producer.clone()))
        .unwrap()
        .unwrap();
    assert!(!producer_record.attempts[0].can_retry);
    let retry = harness
        .block(harness.journal.retry(RetryRequest {
            receipt: receipt("retry-producer"),
            run_id: RUN.into(),
            operation_id: producer.clone(),
            attempt: 1,
        }))
        .unwrap_err();
    assert_eq!(retry.kind, WorkflowStoreErrorKind::Conflict);
    harness.close();
}

#[test]
fn the_producer_signal_limit_is_cumulative_across_batches_and_single_signals() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let producer = signal_producer(&harness, 1);
    let batch = |items| {
        harness.block(harness.journal.record_signal_batch(SignalBatchRequest {
            run_id: RUN.into(),
            producer_operation_id: producer.clone(),
            attempt: 1,
            items,
        }))
    };
    let body = "x".repeat(16 * 1024 - 11);
    let first: Vec<_> = (0..62)
        .map(|i| signal_item(format!("item-{i}"), body.clone()))
        .collect();
    assert_eq!(batch(first).unwrap().len(), 62);
    let single = signal_item("legacy", body.clone());
    harness
        .block(harness.journal.record_signal(SignalRequest {
            run_id: RUN.into(),
            producer_operation_id: producer.clone(),
            attempt: 1,
            signal_id: single.signal_id,
            item_key: single.item_key,
            digest: workflow_data_digest(&single.data),
            data: single.data,
        }))
        .unwrap();
    let small = signal_item("small", "Fits alone");
    let version = harness.version();
    assert_eq!(
        kind(batch(vec![small.clone(), signal_item("too-much", body)])),
        WorkflowStoreErrorKind::LimitReached
    );
    assert_eq!(harness.version(), version);
    assert!(matches!(
        batch(vec![small]).unwrap().as_slice(),
        [SignalOutcome::Recorded { sequence: 64, .. }]
    ));
    harness.close();
}

fn published_start(harness: &Harness) -> StartRunRequest {
    let published = harness
        .block(harness.journal.publish(PublishRequest {
            receipt: receipt("publish-trigger"),
            definition_id: "definition-a".into(),
            name: "Synthetic".into(),
            expected_head: None,
            bundle: bundle("x = 1"),
        }))
        .unwrap();
    let mut snapshot = snapshot(0);
    let receipt = receipt("start-trigger");
    snapshot.consent.confirmed_by = receipt.actor.clone();
    StartRunRequest {
        receipt,
        run_id: "automatic-1".into(),
        source: RunSource::Published {
            definition_id: published.definition_id,
            revision: published.revision,
        },
        snapshot,
    }
}

#[test]
fn triggered_start_pins_origin_and_recovers_ack_before_mutable_state_checks() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(0);
    let request = published_start(&harness);
    let origin = WorkflowRunOrigin::Schedule {
        schedule_id: "schedule-a".into(),
        slot_utc: "2027-01-12T14:30:00+05:30".into(),
    };
    let signal = CancellationToken::new();
    let started = harness
        .block(
            harness
                .journal
                .start_triggered_run(request.clone(), origin.clone(), &signal),
        )
        .unwrap();
    let canonical = WorkflowRunOrigin::Schedule {
        schedule_id: "schedule-a".into(),
        slot_utc: "2027-01-12T09:00:00.000Z".into(),
    };
    assert_eq!(started.run.origin, canonical);
    let page = harness
        .block(harness.journal.runs_by_origin(
            RunFilter::Unarchived,
            Some(WorkflowRunOriginKind::Schedule),
            None,
        ))
        .unwrap();
    assert_eq!(page.items, vec![started.run.clone()]);
    let page = harness
        .block(harness.journal.runs_by_origin(
            RunFilter::Unarchived,
            Some(WorkflowRunOriginKind::Manual),
            None,
        ))
        .unwrap();
    assert_eq!(page.items[0].origin, WorkflowRunOrigin::Manual);
    assert_eq!(page.items.len(), 1);
    harness
        .block(harness.journal.delete_definition(DeleteDefinitionRequest {
            receipt: receipt("delete-trigger-definition"),
            definition_id: "definition-a".into(),
            expected_head: 1,
        }))
        .unwrap();
    harness.close();

    let harness = Harness::open(workspace.path());
    assert_eq!(
        harness
            .block(harness.journal.recorded_triggered_start(
                request.receipt.clone(),
                "definition-a".into(),
                1,
                canonical.clone()
            ))
            .unwrap(),
        Some(started.result.clone())
    );
    let mut changed = request;
    changed.run_id = "unused-run-id".into();
    changed.snapshot.consent.confirmed_at = "2027-01-12T10:00:00.000Z".into();
    signal.cancel();
    assert_eq!(
        harness
            .block(
                harness
                    .journal
                    .start_triggered_run(changed.clone(), canonical.clone(), &signal)
            )
            .unwrap(),
        started
    );
    changed.receipt = receipt_for("start-trigger", "different-intent");
    assert_eq!(
        kind(
            harness.block(
                harness
                    .journal
                    .start_triggered_run(changed, canonical, &signal)
            )
        ),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    harness.close();
}

#[test]
fn closing_an_interrupted_trigger_preserves_a_commit_or_fences_late_submission() {
    for committed in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let harness = Harness::open(workspace.path());
        let request = published_start(&harness);
        let origin = |minute: u8| WorkflowRunOrigin::Schedule {
            schedule_id: "schedule-a".into(),
            slot_utc: format!("2025-01-02T00:{minute:02}:00.000Z"),
        };
        let first = origin(0);
        let signal = CancellationToken::new();
        let started = committed.then(|| {
            harness
                .block(
                    harness
                        .journal
                        .start_triggered_run(request.clone(), first.clone(), &signal),
                )
                .unwrap()
                .result
        });
        harness.close();

        let harness = Harness::open(workspace.path());
        let close = || {
            harness
                .block(harness.journal.close_triggered_start(
                    request.receipt.clone(),
                    "definition-a".into(),
                    1,
                    first.clone(),
                ))
                .unwrap()
        };
        assert_eq!(close(), started);
        assert_eq!(close(), started);
        harness.close();

        let harness = Harness::open(workspace.path());
        let late = harness.block(harness.journal.start_triggered_run(
            request.clone(),
            first,
            &signal,
        ));
        if let Some(started) = started {
            assert_eq!(late.unwrap().result, started);
        } else {
            assert_eq!(kind(late), WorkflowStoreErrorKind::Conflict);
        }
        let mut next = request;
        next.receipt = receipt("next-slot");
        next.run_id = "next-run".into();
        let second = origin(1);
        assert_eq!(
            harness
                .block(
                    harness
                        .journal
                        .start_triggered_run(next, second.clone(), &signal)
                )
                .unwrap()
                .run
                .origin,
            second
        );
        let page = harness
            .block(harness.journal.runs_by_origin(
                RunFilter::Unarchived,
                Some(WorkflowRunOriginKind::Schedule),
                None,
            ))
            .unwrap();
        assert_eq!(page.items.len(), if committed { 2 } else { 1 });
        harness.close();
    }
}

#[test]
fn trigger_revocation_at_commit_leaves_no_run_or_receipt() {
    let workspace = tempfile::tempdir().unwrap();
    let signal = CancellationToken::new();
    let armed = Arc::new(AtomicBool::new(false));
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_commit: Some(Box::new({
                let (armed, signal) = (armed.clone(), signal.clone());
                move || {
                    if armed.load(Ordering::SeqCst) {
                        signal.cancel();
                    }
                    Ok(())
                }
            })),
            ..WorkflowStoreOptions::default()
        },
        None,
    )
    .unwrap();
    let request = published_start(&harness);
    let origin = WorkflowRunOrigin::Schedule {
        schedule_id: "schedule-a".into(),
        slot_utc: "2025-01-02T00:00:00.000Z".into(),
    };
    armed.store(true, Ordering::SeqCst);
    let revision = harness.journal.revision();
    assert_eq!(
        kind(
            harness.block(harness.journal.start_triggered_run(
                request.clone(),
                origin.clone(),
                &signal
            ))
        ),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(harness.journal.revision(), revision);
    assert!(
        harness
            .block(harness.journal.run(request.run_id.clone()))
            .unwrap()
            .is_none()
    );
    assert!(
        harness
            .block(harness.journal.recorded_triggered_start(
                request.receipt.clone(),
                "definition-a".into(),
                1,
                origin.clone()
            ))
            .unwrap()
            .is_none()
    );
    let started = harness
        .block(harness.journal.start_triggered_run(
            request,
            origin.clone(),
            &CancellationToken::new(),
        ))
        .unwrap();
    assert_eq!(started.run.origin, origin);
    harness.close();
}

#[test]
fn overdue_timers_survive_restart_and_settle_once_without_an_attempt() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(0);
    let due = 1_735_776_000_000;
    let first = timer(0, due);
    let second = timer(1, due + 1);
    harness.commit(vec![second.clone(), first.clone()]);
    assert_eq!(
        harness.block(harness.journal.next_timer_due()).unwrap(),
        Some(due)
    );
    assert_eq!(
        kind(
            harness.block(
                harness
                    .journal
                    .limit_if_exhausted(RUN.into(), first.id.clone())
            )
        ),
        WorkflowStoreErrorKind::Invalid
    );
    let version = harness.version();
    harness.close();

    let harness = Harness::open(workspace.path());
    assert!(harness.opened.recovered.is_empty());
    let page = harness
        .block(harness.journal.due_timers(due, None))
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].operation_id, first.id);
    assert!(page.next_cursor.is_none());
    let fire = |operation: &str, expected, now| {
        harness
            .block(
                harness
                    .journal
                    .fire_timer(RUN.into(), operation.into(), expected, now),
            )
            .unwrap()
    };
    assert_eq!(fire(&first.id, due, due - 1), TimerFireOutcome::NotDue);
    assert_eq!(
        fire(&first.id, due + 1, due + 1),
        TimerFireOutcome::NotPending
    );
    assert_eq!(harness.version(), version);
    assert_eq!(
        fire(&first.id, due, due),
        TimerFireOutcome::Fired {
            version: version + 1
        }
    );
    assert_eq!(fire(&first.id, due, due), TimerFireOutcome::NotPending);
    let linked = harness
        .block(harness.journal.operation(RUN.into(), first.id.clone()))
        .unwrap()
        .unwrap();
    assert_eq!(linked.record.status, WorkflowOperationStatus::Completed);
    assert!(linked.attempts.is_empty());
    assert_eq!(
        linked.result.unwrap().event,
        JournalEventKind::TimerFired {
            operation_id: first.id,
            due_at_ms: due
        }
    );
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    assert_eq!(
        fire(&second.id, due + 1, due + 1),
        TimerFireOutcome::NotPending
    );
    assert_eq!(
        harness.block(harness.journal.next_timer_due()).unwrap(),
        None
    );
    assert_eq!(
        harness
            .block(harness.journal.run_summary(RUN.into()))
            .unwrap()
            .budget
            .launches_used,
        0
    );
    harness.close();
}

#[test]
fn timers_page_by_due_identity_and_reject_changed_deadline_on_replay() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(0);
    let due = 1_735_776_000_000;
    let timers: Vec<_> = (0..101).map(|sequence| timer(sequence, due)).collect();
    harness.commit(timers.clone());
    let page = harness
        .block(harness.journal.due_timers(due, None))
        .unwrap();
    assert_eq!(page.items.len(), 100);
    let next = harness
        .block(harness.journal.due_timers(due, page.next_cursor))
        .unwrap();
    assert_eq!(next.items.len(), 1);
    assert!(next.next_cursor.is_none());
    let mut ids: Vec<_> = timers.iter().map(|timer| &timer.id).collect();
    ids.sort();
    assert!(
        page.items
            .iter()
            .chain(&next.items)
            .map(|item| &item.operation_id)
            .eq(ids)
    );
    let changed = timer(0, due + 1);
    assert!(matches!(
        harness.commit(vec![changed]),
        CommitOutcome::Mismatch { .. }
    ));
    assert_eq!(
        harness.block(harness.journal.next_timer_due()).unwrap(),
        None
    );
    harness.close();
}

#[test]
fn a_failed_commit_fences_the_store_holds_references_and_keeps_evidence() {
    let workspace = tempfile::tempdir().unwrap();
    let fail = Arc::new(AtomicBool::new(false));
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            after_database_open: None,
            after_set_aside_step: None,
            before_read: None,
            before_commit: Some(Box::new({
                let fail = fail.clone();
                move || {
                    if fail.load(Ordering::SeqCst) {
                        Err("synthetic disk failure".into())
                    } else {
                        Ok(())
                    }
                }
            })),
        },
        None,
    )
    .unwrap();
    harness.start(5);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    harness.claim_confirmed(&write.id, "a");
    harness
        .block(harness.journal.archive(ArchiveRequest {
            receipt: receipt("archive-active"),
            run_id: RUN.into(),
        }))
        .unwrap_err();
    assert!(!harness.journal.references_executor("unrelated"));

    fail.store(true, Ordering::SeqCst);
    let failed = harness.block(harness.journal.settle(SettleRequest {
        run_id: RUN.into(),
        operation_id: write.id.clone(),
        attempt: 1,
        outcome: succeeded("chat-a"),
    }));
    assert_eq!(kind(failed), WorkflowStoreErrorKind::Unavailable);
    assert!(!harness.journal.is_available());
    assert!(harness.journal.references_executor("unrelated"));
    assert!(harness.journal.references_api_provider("unrelated"));
    assert!(harness.journal.references_chat("unrelated"));
    assert_eq!(
        kind(harness.block(harness.journal.run(RUN.into()))),
        WorkflowStoreErrorKind::Unavailable
    );
    harness.close();

    let harness = Harness::open(workspace.path());
    assert_eq!(harness.opened.recovered.len(), 1);
    let operations = harness
        .block(harness.journal.operations(RUN.into(), None))
        .unwrap();
    assert_eq!(operations.items[0].status, WorkflowOperationStatus::Unknown);
    assert!(harness.journal.references_executor("remote-a"));
    harness.close();
}

#[test]
fn an_unrecognized_database_is_left_untouched() {
    for version in [0, -1, WORKFLOW_SCHEMA_VERSION + 1] {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().join(WORKFLOW_DATABASE_FILE);
        {
            let database = rusqlite::Connection::open(&path).unwrap();
            database
            .execute_batch(
                &format!("CREATE TABLE workflow_runs (id TEXT PRIMARY KEY); INSERT INTO workflow_runs VALUES ('sentinel'); PRAGMA user_version = {version};"),
            )
            .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let opened = Harness::try_open(workspace.path(), WorkflowStoreOptions::default(), None);
        assert_eq!(
            kind(opened.map(|_| ())),
            WorkflowStoreErrorKind::IncompatibleSchema
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = path.clone().into_os_string();
            sidecar.push(suffix);
            assert!(!Path::new(&sidecar).exists());
        }
    }
}

#[test]
fn a_refused_external_reference_does_not_start_the_run() {
    let workspace = tempfile::tempdir().unwrap();
    let retain: RetainReferences = Rc::new(|next, _| {
        if next.iter().any(|id| id == "remote-a") {
            Err("The executor is being deleted.".into())
        } else {
            Ok(ReferenceLease::new(|| {}))
        }
    });
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions::default(),
        Some(retain),
    )
    .unwrap();
    let started = harness.block(harness.journal.start_run(unsaved_start(snapshot(1))));
    assert_eq!(kind(started), WorkflowStoreErrorKind::Conflict);
    assert_eq!(
        harness.block(harness.journal.run(RUN.into())).unwrap(),
        None
    );
    assert!(!harness.journal.references_executor("remote-a"));
    harness.close();
}

#[test]
fn a_dropped_publish_caller_still_commits_and_publishes_before_close() {
    let workspace = tempfile::tempdir().unwrap();
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let (signal_entered, entered) = tokio::sync::oneshot::channel();
    let signal_entered = Mutex::new(Some(signal_entered));
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            before_commit: Some(Box::new(move || {
                let signal = signal_entered.lock().unwrap().take().unwrap();
                signal.send(()).unwrap();
                gate.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap();
                Ok(())
            })),
            ..WorkflowStoreOptions::default()
        },
        None,
    )
    .unwrap();
    let revision = harness.journal.revision();
    harness.block(async {
        let publish = harness.journal.publish(PublishRequest {
            receipt: receipt("publish"),
            definition_id: "review".into(),
            name: "Synthetic".into(),
            expected_head: None,
            bundle: bundle("x = 1"),
        });
        tokio::pin!(publish);
        tokio::select! {
            biased;
            _ = &mut publish => panic!("the commit is gated"),
            reached = tokio::time::timeout(Duration::from_secs(30), entered) => {
                reached.unwrap().unwrap();
            }
        }
    });
    assert_eq!(harness.journal.revision(), revision);
    release.send(()).unwrap();
    harness.block(harness.journal.close());
    assert_eq!(harness.journal.revision(), revision + 1);
    drop(harness);

    let reopened = Harness::open(workspace.path());
    let definitions = reopened.block(reopened.journal.definitions(None)).unwrap();
    assert_eq!(definitions.items.len(), 1);
    assert_eq!(definitions.items[0].head_revision, 1);
    reopened.close();
}

#[test]
fn a_dropped_caller_keeps_reference_holds_until_the_commit_is_published() {
    let workspace = tempfile::tempdir().unwrap();
    let armed = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(AtomicBool::new(false));
    let (release, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let (retained, released) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let retain: RetainReferences = Rc::new({
        let (retained, released) = (retained.clone(), released.clone());
        move |next, _| {
            if next.iter().any(|id| id == "remote-a") {
                retained.set(retained.get() + 1);
                let released = released.clone();
                return Ok(ReferenceLease::new(move || {
                    released.set(released.get() + 1)
                }));
            }
            Ok(ReferenceLease::new(|| {}))
        }
    });
    let harness = Harness::try_open(
        workspace.path(),
        WorkflowStoreOptions {
            after_database_open: None,
            after_set_aside_step: None,
            before_read: None,
            before_commit: Some(Box::new({
                let (armed, entered) = (armed.clone(), entered.clone());
                move || {
                    if armed.load(Ordering::SeqCst) {
                        entered.store(true, Ordering::SeqCst);
                        let _ = gate
                            .lock()
                            .map(|gate| gate.recv_timeout(Duration::from_secs(30)));
                    }
                    Ok(())
                }
            })),
        },
        Some(retain),
    )
    .unwrap();
    armed.store(true, Ordering::SeqCst);
    harness.block(async {
        let start = harness.journal.start_run(unsaved_start(snapshot(1)));
        tokio::pin!(start);
        tokio::select! {
            biased;
            _ = &mut start => panic!("the commit is gated"),
            () = async {
                while !entered.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            } => {}
        }
    });
    assert_eq!(retained.get(), 1);
    assert_eq!(released.get(), 0);
    assert!(harness.journal.references_executor("remote-a"));
    assert!(harness.journal.references_api_provider("provider-a"));

    armed.store(false, Ordering::SeqCst);
    release.send(()).unwrap();
    harness.block(async {
        while released.get() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    assert_eq!(released.get(), 1);
    assert!(harness.journal.references_executor("remote-a"));
    assert!(harness.journal.references_api_provider("provider-a"));
    assert!(
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .is_some()
    );
    harness.close();
}

#[test]
fn receipts_ignore_nested_key_order_but_not_array_order() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(1);
    let review = operation(&[], 0, "review", WorkflowOperationKind::UserDecision);
    harness.commit(vec![review.clone()]);
    let decide = |fields: serde_json::Value| {
        harness.block(harness.journal.decide(DecideRequest {
            selections: Vec::new(),
            approve_bypass: false,
            bypass_settings: None,
            receipt: Receipt {
                actor: "user-a".into(),
                operation_id: "decide".into(),
                intent_digest: workflow_json_digest(
                    json!({"choice": "changes_requested", "fields": fields.clone()}),
                ),
            },
            run_id: RUN.into(),
            operation_id: review.id.clone(),
            choice_id: "changes_requested".into(),
            fields: serde_json::from_value(fields).unwrap(),
        }))
    };
    let first =
        decide(json!({"feedback": {"tone": "short", "items": [1, 2], "notes": {"a": 1, "b": 2}}}))
            .unwrap();
    let reordered: serde_json::Value = garcon_js::json::from_str(
        r#"{"feedback": {"notes": {"b": 2, "a": 1}, "items": [1, 2], "tone": "short"}}"#,
    )
    .unwrap();
    assert_eq!(decide(reordered).unwrap(), first);
    assert_eq!(
        kind(decide(
            json!({"feedback": {"tone": "short", "items": [2, 1], "notes": {"a": 1, "b": 2}}})
        )),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    assert_eq!(
        kind(decide(
            json!({"feedback": {"tone": "short", "items": [1, 2], "notes": {"a": 1, "b": 3}}})
        )),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    harness.close();
}

#[test]
fn an_unsupported_evaluator_cannot_start_or_recover_a_claim() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let mut stale = snapshot(1);
    stale.evaluator_version = "unknown".into();
    let refused = harness.block(harness.journal.start_run(unsaved_start(stale)));
    assert_eq!(kind(refused), WorkflowStoreErrorKind::Invalid);
    harness.start(1);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    harness.claim(&write.id, "a");
    harness.close();

    let path = workspace.path().join(WORKFLOW_DATABASE_FILE);
    let database = rusqlite::Connection::open(&path).unwrap();
    database
        .execute("UPDATE workflow_runs SET evaluator_version = 'unknown'", [])
        .unwrap();
    drop(database);
    let before = std::fs::read(&path).unwrap();
    let opened = Harness::try_open(workspace.path(), WorkflowStoreOptions::default(), None);
    assert_eq!(
        kind(opened.map(|_| ())),
        WorkflowStoreErrorKind::IncompatibleSchema
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_snapshot_must_pin_the_bundle_its_source_resolves_to() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let started = harness.block(harness.journal.start_run(StartRunRequest {
        receipt: receipt("start"),
        run_id: RUN.into(),
        source: RunSource::Unsaved {
            bundle: Box::new(bundle("x = 2")),
        },
        snapshot: snapshot(1),
    }));
    assert_eq!(kind(started), WorkflowStoreErrorKind::Invalid);
    assert_eq!(
        harness.block(harness.journal.run(RUN.into())).unwrap(),
        None
    );
    harness.start(1);
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.snapshot.bundle_digest, run.summary.bundle_digest);
    assert_eq!(run.snapshot.target.agent_id, "agent-a");
    harness.close();
}

#[test]
fn malformed_requests_are_refused_without_fencing_the_store() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let mut colliding = snapshot(1);
    colliding.budget.per_action = BTreeMap::from([(String::new(), 1)]);
    let started = harness.block(harness.journal.start_run(StartRunRequest {
        receipt: receipt("start-empty-scope"),
        ..unsaved_start(colliding)
    }));
    assert_eq!(kind(started), WorkflowStoreErrorKind::Invalid);
    assert!(harness.journal.is_available());

    let mut folded = bundle("x = 1");
    folded.bundle.files.insert("Main.py".into(), "x = 2".into());
    folded.digest = folded.bundle.digest();
    let published = harness.block(harness.journal.publish(PublishRequest {
        receipt: receipt("publish-folded"),
        definition_id: "review".into(),
        name: "Review".into(),
        expected_head: None,
        bundle: folded,
    }));
    assert_eq!(kind(published), WorkflowStoreErrorKind::Invalid);
    assert!(harness.journal.is_available());

    harness.start(5);
    let research = agent(0, "research");
    harness.commit_with(JournalCommit {
        expected_version: 0,
        operations: vec![research.clone()],
        subscriptions: vec![NewSubscription {
            producer_operation_id: research.id.clone(),
            signal_id: "finding".into(),
            subscription_id: "verify".into(),
        }],
        deliveries: Vec::new(),
        terminal: None,
    });
    harness.claim(&research.id, "a");
    let data = BTreeMap::from([("text".into(), json!("finding"))]);
    harness
        .block(harness.journal.record_signal(SignalRequest {
            run_id: RUN.into(),
            producer_operation_id: research.id.clone(),
            attempt: 1,
            signal_id: "finding".into(),
            item_key: "F-1".into(),
            digest: workflow_data_digest(&data),
            data,
        }))
        .unwrap();
    let (child, other) = (
        operation(&["0:verify:F-1"], 0, "verify", WorkflowOperationKind::Agent),
        operation(&["0:verify:F-1"], 1, "verify", WorkflowOperationKind::Agent),
    );
    let delivery = |operation: &NewOperation| NewDelivery {
        producer_operation_id: research.id.clone(),
        signal_id: "finding".into(),
        item_key: "F-1".into(),
        subscription_id: "verify".into(),
        operation_id: operation.id.clone(),
    };
    let conflicting = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: harness.version(),
            operations: vec![child.clone(), other.clone()],
            subscriptions: Vec::new(),
            deliveries: vec![delivery(&child), delivery(&other)],
            terminal: None,
        },
    ));
    assert_eq!(kind(conflicting), WorkflowStoreErrorKind::Invalid);
    assert!(harness.journal.is_available());
    assert!(matches!(
        harness.commit_with(JournalCommit {
            expected_version: harness.version(),
            operations: vec![child.clone()],
            subscriptions: Vec::new(),
            deliveries: vec![delivery(&child), delivery(&child)],
            terminal: None,
        }),
        CommitOutcome::Committed { admitted, .. } if admitted == [child.id.clone()]
    ));
    assert!(harness.journal.is_available());
    harness.close();
}

fn large(sequence: u32, bytes: usize) -> NewOperation {
    NewOperation {
        data: BTreeMap::from([("text".into(), json!("x".repeat(bytes)))]),
        ..agent(sequence, "write")
    }
}

#[test]
fn run_only_operations_are_charged_against_the_journal_cap() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let cause = agent(0, "write");
    harness.commit(vec![cause.clone()]);
    harness.claim_confirmed(&cause.id, "a");
    harness.settle(&cause.id, 1, succeeded("chat-a"));
    harness.commit((1..=83).map(|sequence| large(sequence, 200_000)).collect());
    let add = |operation: &str, sequence: u32, bytes: usize| {
        let mut extra = NewOperation {
            causes: vec![WorkflowCause::Completion {
                operation_id: cause.id.clone(),
            }],
            ..large(sequence, bytes)
        };
        extra.branch_path = vec!["run-only".into()];
        extra.id = operation_id(RUN, &extra.branch_path, sequence);
        harness.block(harness.journal.add_operation(AddOperationRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
            cause_operation_id: cause.id.clone(),
            operation: extra,
        }))
    };
    let before = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap()
        .events
        .len();
    assert_eq!(
        kind(add("add-large", 0, 200_000)),
        WorkflowStoreErrorKind::LimitReached
    );
    let count = |harness: &Harness| {
        let (mut total, mut cursor) = (0, None);
        loop {
            let page = harness
                .block(harness.journal.operations(RUN.into(), cursor))
                .unwrap();
            total += page.items.len();
            cursor = page.next_cursor;
            if cursor.is_none() {
                return total;
            }
        }
    };
    assert_eq!(count(&harness), 84);
    assert_eq!(
        harness
            .block(harness.journal.events(RUN.into(), None))
            .unwrap()
            .events
            .len(),
        before
    );
    add("add-small", 0, 10).unwrap();
    assert_eq!(count(&harness), 85);
    harness.close();
}

#[test]
fn a_run_over_its_journal_cap_still_records_its_terminal_outcome() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(100);
    let operations: Vec<_> = (0..70).map(|sequence| agent(sequence, "write")).collect();
    harness.commit(operations.clone());
    for operation in &operations {
        harness.claim_confirmed(&operation.id, "a");
        harness.settle(
            &operation.id,
            1,
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: json!({"text": "y".repeat(240_000)}),
                    checkpoint: Some(capture("chat-a")),
                },
            },
        );
    }
    let refused = harness.block(harness.journal.commit(
        RUN.into(),
        JournalCommit {
            expected_version: harness.version(),
            operations: vec![agent(70, "write")],
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: None,
        },
    ));
    assert_eq!(kind(refused), WorkflowStoreErrorKind::LimitReached);
    assert!(matches!(
        harness.commit_with(JournalCommit {
            expected_version: harness.version(),
            operations: Vec::new(),
            subscriptions: Vec::new(),
            deliveries: Vec::new(),
            terminal: Some(RunTerminal::Completed {
                result: json!({"text": "final"}),
            }),
        }),
        CommitOutcome::Committed { .. }
    ));
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Completed);
    harness.close();
}

#[test]
fn a_budget_extension_must_raise_a_limit() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(2);
    let extend = |operation: &str, launches| {
        harness.block(harness.journal.extend_budget(ExtendBudgetRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
            expected_version: harness.version(),
            budget: RunBudget {
                launches,
                per_action: BTreeMap::new(),
            },
            consent: RunConsent {
                preview_digest: "preview-digest-2".into(),
                bypass_confirmed: false,
                confirmed_by: "user-a".into(),
                confirmed_username: None,
                confirmed_at: "2025-01-02T00:00:00.000Z".into(),
            },
        }))
    };
    assert_eq!(kind(extend("same", 2)), WorkflowStoreErrorKind::Invalid);
    assert_eq!(kind(extend("lower", 1)), WorkflowStoreErrorKind::Invalid);
    assert_eq!(extend("raise", 3).unwrap().result.budget.launch_limit, 3);
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.snapshot.budget.launches, 2);
    assert_eq!(run.snapshot.consent.preview_digest, "preview-digest-1");
    harness.close();
}

#[test]
fn a_stopped_run_with_unknown_attempts_must_be_abandoned_before_archive() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    harness.claim(&write.id, "a");
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    harness.close();

    let harness = Harness::open(workspace.path());
    assert_eq!(harness.opened.recovered.len(), 1);
    assert!(harness.journal.references_chat("chat-a"));
    let archive = |operation: &str| {
        harness.block(harness.journal.archive(ArchiveRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
        }))
    };
    assert_eq!(
        kind(archive("archive-unknown")),
        WorkflowStoreErrorKind::Conflict
    );
    assert!(harness.journal.references_chat("chat-a"));
    harness.abandon(&write.id, 1);
    archive("archive").unwrap();
    assert!(!harness.journal.references_chat("chat-a"));
    let attempts = harness
        .block(harness.journal.attempts(RUN.into(), None))
        .unwrap();
    assert_eq!(attempts.items[0].status, AttemptStatus::Unknown);
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Abandoned);
    assert!(run.abandoned.is_some());
    harness.close();
}

#[test]
fn a_late_settlement_on_an_abandoned_run_records_no_evidence_but_clears_the_claim() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (lost, live) = (agent(0, "write"), agent(1, "review"));
    harness.commit(vec![lost.clone(), live.clone()]);
    harness.claim(&lost.id, "a");
    harness.claim_confirmed(&live.id, "b");
    harness.settle(&lost.id, 1, disconnected());
    harness.abandon(&lost.id, 1);
    let (before, version) = (harness.first_page_event_count(), harness.version());
    assert_eq!(
        harness.settle(&live.id, 1, succeeded("chat-b")),
        SettleOutcome::RecordedLate
    );
    assert_eq!(harness.first_page_event_count(), before);
    assert_eq!(harness.version(), version);
    assert_eq!(
        harness
            .block(
                harness
                    .journal
                    .checkpoint(RUN.into(), checkpoint_id(&live.id, 1))
            )
            .unwrap(),
        None
    );
    let attempts = harness
        .block(harness.journal.attempts(RUN.into(), None))
        .unwrap();
    let settled = attempts
        .items
        .iter()
        .find(|attempt| attempt.operation_id == live.id)
        .unwrap();
    assert_eq!(settled.status, AttemptStatus::Succeeded);
    assert!(settled.late_outcome.is_some());
    assert_eq!(harness.status(&live.id), WorkflowOperationStatus::Stopped);
    harness
        .block(harness.journal.archive(ArchiveRequest {
            receipt: receipt("archive"),
            run_id: RUN.into(),
        }))
        .unwrap();
    harness.close();
}

#[test]
fn a_mismatch_block_fences_pending_work() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (write, review) = (
        agent(0, "write"),
        operation(&[], 1, "review", WorkflowOperationKind::UserDecision),
    );
    harness.commit(vec![write.clone(), review.clone()]);
    let changed = NewOperation {
        intent_digest: "intent-changed".into(),
        ..write.clone()
    };
    assert!(matches!(
        harness.commit(vec![changed]),
        CommitOutcome::Mismatch { .. }
    ));
    assert_eq!(harness.status(&write.id), WorkflowOperationStatus::Stopped);
    assert_eq!(harness.status(&review.id), WorkflowOperationStatus::Stopped);
    let run = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(run.summary.status, RunStatus::Failed);
    assert_eq!(run.summary.attention, RunAttention::default());
    harness.close();
}

#[test]
fn operation_pages_are_bounded_by_bytes_as_well_as_rows() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    harness.commit((0..30).map(|sequence| large(sequence, 200_000)).collect());
    let first = harness
        .block(harness.journal.operations(RUN.into(), None))
        .unwrap();
    assert_eq!(first.items.len(), 20);
    let second = harness
        .block(harness.journal.operations(RUN.into(), first.next_cursor))
        .unwrap();
    assert_eq!(second.items.len(), 10);
    assert_eq!(second.next_cursor, None);
    assert_eq!(second.items[0].sequence, 20);
    harness.close();
}

#[test]
fn a_retry_returns_the_recorded_outcome_after_server_state_moves_on() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let start =
        |snapshot: RunSnapshot| harness.block(harness.journal.start_run(unsaved_start(snapshot)));
    assert_eq!(
        harness
            .block(harness.journal.recorded::<StartedRun>(receipt("start")))
            .unwrap(),
        None
    );
    let started = start(snapshot(2)).unwrap().result;
    let mut later = snapshot(2);
    later.consent.confirmed_at = "2025-01-02T00:05:00.000Z".into();
    later.inputs_digest = "inputs-digest-derived-again".into();
    assert_eq!(start(later).unwrap().result, started);
    assert_eq!(
        harness
            .block(harness.journal.recorded::<StartedRun>(receipt("start")))
            .unwrap(),
        Some(started.clone())
    );
    assert_eq!(
        kind(
            harness.block(
                harness
                    .journal
                    .recorded::<StartedRun>(receipt_for("start", "changed"))
            )
        ),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    assert_eq!(
        kind(harness.block(harness.journal.recorded::<BudgetExtended>(receipt("start")))),
        WorkflowStoreErrorKind::IdempotencyConflict
    );

    let extend = |expected_version: u64| {
        harness.block(harness.journal.extend_budget(ExtendBudgetRequest {
            receipt: receipt("extend"),
            run_id: RUN.into(),
            expected_version,
            budget: RunBudget {
                launches: 3,
                per_action: BTreeMap::new(),
            },
            consent: RunConsent {
                preview_digest: "preview-digest-2".into(),
                bypass_confirmed: false,
                confirmed_by: "user-a".into(),
                confirmed_username: None,
                confirmed_at: format!("2025-01-02T00:0{expected_version}:00.000Z"),
            },
        }))
    };
    let extended = extend(harness.version()).unwrap().result;
    harness.commit(vec![agent(0, "write")]);
    assert_eq!(extend(harness.version()).unwrap().result, extended);
    assert_eq!(
        harness
            .block(
                harness
                    .journal
                    .recorded::<BudgetExtended>(receipt("extend"))
            )
            .unwrap(),
        Some(extended)
    );
    harness.close();
}

#[test]
fn stop_and_recovery_enumerate_outstanding_unknown_reservations() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(200);
    let (lost, live) = (agent(0, "write"), agent(1, "review"));
    let many: Vec<_> = (2..103).map(|sequence| agent(sequence, "probe")).collect();
    harness.commit([vec![lost.clone(), live.clone()], many].concat());
    harness.claim(&lost.id, "a");
    harness.settle(&lost.id, 1, disconnected());
    harness.claim(&live.id, "b");
    let stopped = harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap()
        .result;
    assert_eq!(
        stopped
            .claimed
            .iter()
            .map(|attempt| attempt.operation_id.clone())
            .collect::<Vec<_>>(),
        std::slice::from_ref(&live.id)
    );
    assert_eq!(stopped.unknown.len(), 1);
    assert_eq!(stopped.unknown[0].operation_id, lost.id);
    assert_eq!(stopped.unknown[0].reservation, reservation("a"));
    assert_eq!(harness.status(&lost.id), WorkflowOperationStatus::Unknown);
    harness.close();

    let harness = Harness::open(workspace.path());
    assert_eq!(harness.opened.recovered.len(), 1);
    harness.close();
    let harness = Harness::open(workspace.path());
    assert!(harness.opened.recovered.is_empty());
    let outstanding = harness
        .block(harness.journal.outstanding_unknown_attempts(None))
        .unwrap();
    assert_eq!(
        outstanding
            .items
            .iter()
            .map(|attempt| attempt.operation_id.clone())
            .collect::<Vec<_>>(),
        [lost.id.clone(), live.id.clone()]
    );
    assert_eq!(outstanding.next_cursor, None);
    harness
        .block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: lost.id.clone(),
            attempt: 1,
            settlement: Settlement::Failed {
                reason: "The turn failed.".into(),
            },
        }))
        .unwrap();
    let outstanding = harness
        .block(harness.journal.outstanding_unknown_attempts(None))
        .unwrap();
    assert_eq!(outstanding.items.len(), 1);
    assert_eq!(outstanding.items[0].operation_id, live.id);
    harness.close();
}

#[test]
fn outstanding_unknown_reservations_are_paged() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(200);
    let many: Vec<_> = (0..101).map(|sequence| agent(sequence, "probe")).collect();
    harness.commit(many.clone());
    for operation in &many {
        harness.claim(&operation.id, "a");
    }
    harness.close();
    let harness = Harness::open(workspace.path());
    assert_eq!(harness.opened.recovered.len(), 101);
    let first = harness
        .block(harness.journal.outstanding_unknown_attempts(None))
        .unwrap();
    assert_eq!(first.items.len(), 100);
    let rest = harness
        .block(
            harness
                .journal
                .outstanding_unknown_attempts(first.next_cursor),
        )
        .unwrap();
    assert_eq!(rest.items.len(), 1);
    assert_eq!(rest.items[0].operation_id, many[100].id);
    assert_eq!(rest.next_cursor, None);
    harness.close();
}

#[test]
fn a_run_page_links_each_operation_to_its_own_evidence() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(200);
    let research = agent(0, "research");
    harness.commit_with(JournalCommit {
        expected_version: 0,
        operations: vec![research.clone()],
        subscriptions: vec![NewSubscription {
            producer_operation_id: research.id.clone(),
            signal_id: "finding".into(),
            subscription_id: "verify".into(),
        }],
        deliveries: Vec::new(),
        terminal: None,
    });
    harness.claim_confirmed(&research.id, "r");
    for item in 0..300 {
        let data = BTreeMap::from([("text".into(), json!(item.to_string()))]);
        harness
            .block(harness.journal.record_signal(SignalRequest {
                run_id: RUN.into(),
                producer_operation_id: research.id.clone(),
                attempt: 1,
                signal_id: "finding".into(),
                item_key: format!("F-{item}"),
                digest: workflow_data_digest(&data),
                data,
            }))
            .unwrap();
    }
    harness.settle(&research.id, 1, succeeded("chat-r"));
    let mut operations: Vec<_> = (1..120).map(|sequence| agent(sequence, "write")).collect();
    let early = operation(&[], 120, "review", WorkflowOperationKind::UserDecision);
    let late = operation(&[], 121, "review", WorkflowOperationKind::UserDecision);
    operations.insert(2, early.clone());
    operations.push(late.clone());
    harness.commit(operations.clone());
    harness.claim(&operations[0].id, "f");
    harness.settle(&operations[0].id, 1, failed());
    harness
        .block(harness.journal.decide(DecideRequest {
            selections: Vec::new(),
            approve_bypass: false,
            bypass_settings: None,
            receipt: receipt("decide"),
            run_id: RUN.into(),
            operation_id: early.id.clone(),
            choice_id: "approved".into(),
            fields: BTreeMap::new(),
        }))
        .unwrap();

    let page = harness
        .block(harness.journal.run_page(RUN.into(), None))
        .unwrap()
        .unwrap();
    assert_eq!(page.operations.len(), 100);
    assert!(page.next_cursor.is_some());
    assert_eq!(page.detail.summary.id, RUN);
    let by_id: BTreeMap<_, _> = page
        .operations
        .iter()
        .map(|linked| (linked.record.id.clone(), linked))
        .collect();
    let produced = by_id[&research.id];
    assert!(matches!(
        &produced.result.as_ref().unwrap().event,
        JournalEventKind::Succeeded { operation_id, .. } if *operation_id == research.id
    ));
    assert!(produced.result.as_ref().unwrap().sequence > 300);
    assert_eq!(produced.record.source, Some(source_ref(0)));
    assert_eq!(produced.attempts.len(), 1);
    assert!(matches!(
        &by_id[&early.id].result.as_ref().unwrap().event,
        JournalEventKind::Decided { choice_id, .. } if choice_id == "approved"
    ));
    let failing = by_id[&operations[0].id];
    assert_eq!(failing.result, None);
    assert_eq!(failing.attempts[0].status, AttemptStatus::Failed);
    assert!(!by_id.contains_key(&late.id));
    assert_eq!(
        page.pending_decisions
            .iter()
            .map(|pending| pending.operation_id.clone())
            .collect::<Vec<_>>(),
        std::slice::from_ref(&late.id)
    );
    let rest = harness
        .block(harness.journal.run_page(RUN.into(), page.next_cursor))
        .unwrap()
        .unwrap();
    assert_eq!(rest.operations.len(), 22);
    assert_eq!(rest.next_cursor, None);
    let single = harness
        .block(harness.journal.operation(RUN.into(), research.id.clone()))
        .unwrap()
        .unwrap();
    assert_eq!(&single, produced);
    assert_eq!(
        harness
            .block(
                harness
                    .journal
                    .operation(RUN.into(), "run/run-1/missing".into())
            )
            .unwrap(),
        None
    );
    assert_eq!(
        harness
            .block(harness.journal.run_page("run-missing".into(), None))
            .unwrap(),
        None
    );
    harness.close();
}

#[test]
fn a_run_page_is_bounded_by_linked_bytes() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    harness.commit((0..30).map(|sequence| large(sequence, 200_000)).collect());
    let first = harness
        .block(harness.journal.run_page(RUN.into(), None))
        .unwrap()
        .unwrap();
    assert_eq!(first.operations.len(), 20);
    let rest = harness
        .block(harness.journal.run_page(RUN.into(), first.next_cursor))
        .unwrap()
        .unwrap();
    assert_eq!(rest.operations.len(), 10);
    assert_eq!(rest.next_cursor, None);
    harness.close();
}

#[test]
fn workflow_pages_budget_utf8_bytes_without_skipping_operations() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let operations: Vec<_> = (0..40)
        .map(|sequence| {
            if sequence % 10 == 0 {
                large(sequence, 200_000)
            } else {
                NewOperation {
                    data: BTreeMap::from([("text".into(), json!("\u{754c}".repeat(80_000)))]),
                    ..agent(sequence, "write")
                }
            }
        })
        .collect();
    let expected: Vec<_> = operations
        .iter()
        .map(|operation| operation.id.clone())
        .collect();
    harness.commit(operations);

    let (mut seen, mut cursor) = (Vec::new(), None);
    loop {
        let detail = harness
            .block(harness.journal.run_page(RUN.into(), cursor))
            .unwrap()
            .unwrap();
        let page = harness
            .block(harness.journal.operations(RUN.into(), cursor))
            .unwrap();
        assert!(!page.items.is_empty());
        let bytes = page
            .items
            .iter()
            .map(|record| record.data["text"].as_str().unwrap().len())
            .sum::<usize>();
        assert!(bytes <= JOURNAL_PAGE_BYTES);
        assert!(
            detail
                .operations
                .iter()
                .map(|operation| &operation.record)
                .eq(&page.items)
        );
        assert_eq!(detail.next_cursor, page.next_cursor);
        assert!(serde_json::to_vec(&detail.operations).unwrap().len() < 2 * JOURNAL_PAGE_BYTES);
        seen.extend(page.items.into_iter().map(|item| item.id));
        let Some(next) = page.next_cursor else { break };
        assert!(cursor.is_none_or(|previous| next > previous));
        cursor = Some(next);
    }
    assert_eq!(seen, expected);
    harness.close();
}

#[test]
fn a_limit_sized_late_settlement_still_clears_its_claim_after_abandonment() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (lost, live, other) = (agent(0, "write"), agent(1, "review"), agent(2, "probe"));
    harness.commit(vec![lost.clone(), live.clone(), other.clone()]);
    harness.claim(&lost.id, "a");
    harness.claim_confirmed(&live.id, "b");
    harness.claim_confirmed(&other.id, "c");
    harness.settle(&lost.id, 1, disconnected());
    harness.settle(&other.id, 1, disconnected());
    harness.abandon(&lost.id, 1);
    let at_limit = || {
        let overhead = json!({"text": ""}).to_string().len();
        json!({"text": "x".repeat(MAX_PAYLOAD_BYTES - overhead)})
    };
    assert_eq!(at_limit().to_string().len(), MAX_PAYLOAD_BYTES);
    assert_eq!(
        harness.settle(
            &live.id,
            1,
            AttemptOutcome::Settled {
                settlement: Settlement::Succeeded {
                    result: at_limit(),
                    checkpoint: Some(capture("chat-b")),
                },
            },
        ),
        SettleOutcome::RecordedLate
    );
    assert_eq!(
        harness
            .block(harness.journal.reconcile(ReconcileRequest {
                run_id: RUN.into(),
                operation_id: other.id.clone(),
                attempt: 1,
                settlement: Settlement::Succeeded {
                    result: at_limit(),
                    checkpoint: Some(capture("chat-c")),
                },
            }))
            .unwrap(),
        SettleOutcome::RecordedLate
    );
    let attempts = harness
        .block(harness.journal.attempts(RUN.into(), None))
        .unwrap();
    assert!(
        attempts
            .items
            .iter()
            .all(|attempt| attempt.status != AttemptStatus::Claimed)
    );
    harness
        .block(harness.journal.archive(ArchiveRequest {
            receipt: receipt("archive"),
            run_id: RUN.into(),
        }))
        .unwrap();
    harness.close();
}

#[test]
fn linked_operations_list_open_intakes_only_while_the_producer_runs() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let research = agent(0, "research");
    let subscribe = |signal: &str| NewSubscription {
        producer_operation_id: research.id.clone(),
        signal_id: signal.into(),
        subscription_id: "verify".into(),
    };
    harness.commit_with(JournalCommit {
        expected_version: 0,
        operations: vec![research.clone()],
        subscriptions: vec![subscribe("question"), subscribe("finding")],
        deliveries: Vec::new(),
        terminal: None,
    });
    let open = |harness: &Harness| {
        harness
            .block(harness.journal.operation(RUN.into(), research.id.clone()))
            .unwrap()
            .unwrap()
            .open_signals
    };
    assert!(open(&harness).is_empty());
    harness.claim_confirmed(&research.id, "a");
    assert_eq!(open(&harness), ["finding", "question"]);
    harness.settle(&research.id, 1, succeeded("chat-a"));
    assert!(open(&harness).is_empty());
    harness.close();
}

#[test]
fn an_uncertain_late_settlement_leaves_room_for_the_exact_terminal() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (lost, producer) = (agent(0, "write"), agent(1, "research"));
    harness.commit_with(JournalCommit {
        expected_version: 0,
        operations: vec![lost.clone(), producer.clone()],
        subscriptions: vec![NewSubscription {
            producer_operation_id: producer.id.clone(),
            signal_id: "finding".into(),
            subscription_id: "verify".into(),
        }],
        deliveries: Vec::new(),
        terminal: None,
    });
    harness.claim(&lost.id, "a");
    harness.claim_confirmed(&producer.id, "b");
    harness.settle(&lost.id, 1, disconnected());
    harness.abandon(&lost.id, 1);
    let before = harness.first_page_event_count();
    assert_eq!(
        harness.settle(
            &producer.id,
            1,
            AttemptOutcome::Unknown {
                reason: "The worker restarted.".into(),
            },
        ),
        SettleOutcome::RecordedLate
    );
    let attempt = |harness: &Harness| {
        harness
            .block(harness.journal.attempts(RUN.into(), None))
            .unwrap()
            .items
            .into_iter()
            .find(|attempt| attempt.operation_id == producer.id)
            .unwrap()
    };
    let uncertain = attempt(&harness);
    assert_eq!(uncertain.status, AttemptStatus::Unknown);
    assert_eq!(uncertain.reason.as_deref(), Some("The worker restarted."));
    assert_eq!(uncertain.late_outcome, None);
    let outstanding = harness
        .block(harness.journal.outstanding_unknown_attempts(None))
        .unwrap();
    assert!(
        outstanding
            .items
            .iter()
            .any(|attempt| attempt.operation_id == producer.id)
    );
    let exact = || {
        harness.block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: producer.id.clone(),
            attempt: 1,
            settlement: Settlement::Succeeded {
                result: json!({"text": "late"}),
                checkpoint: Some(capture("chat-b")),
            },
        }))
    };
    assert_eq!(exact().unwrap(), SettleOutcome::RecordedLate);
    assert_eq!(exact().unwrap(), SettleOutcome::RecordedLate);
    let conflicting = harness.block(harness.journal.reconcile(ReconcileRequest {
        run_id: RUN.into(),
        operation_id: producer.id.clone(),
        attempt: 1,
        settlement: Settlement::Failed {
            reason: "A different ending.".into(),
        },
    }));
    assert_eq!(kind(conflicting), WorkflowStoreErrorKind::Conflict);
    let settled = attempt(&harness);
    assert!(matches!(
        settled.late_outcome,
        Some(AttemptOutcome::Settled {
            settlement: Settlement::Succeeded { .. }
        })
    ));
    assert_eq!(harness.first_page_event_count(), before);
    assert_eq!(
        harness
            .block(
                harness
                    .journal
                    .checkpoint(RUN.into(), checkpoint_id(&producer.id, 1))
            )
            .unwrap(),
        None
    );
    let data = BTreeMap::from([("text".into(), json!("finding"))]);
    let signal = harness.block(harness.journal.record_signal(SignalRequest {
        run_id: RUN.into(),
        producer_operation_id: producer.id.clone(),
        attempt: 1,
        signal_id: "finding".into(),
        item_key: "F-1".into(),
        digest: workflow_data_digest(&data),
        data,
    }));
    assert_eq!(kind(signal), WorkflowStoreErrorKind::Conflict);
    assert!(
        harness
            .block(harness.journal.outstanding_unknown_attempts(None))
            .unwrap()
            .items
            .iter()
            .all(|attempt| attempt.operation_id != producer.id)
    );
    harness.close();
}

#[test]
fn pending_decisions_are_a_byte_bounded_prefix_that_advances_as_decisions_settle() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let wide = WorkflowChoice {
        id: "changes_requested".into(),
        fields: (0..15_000)
            .map(|field| (format!("field-{field:05}"), WorkflowFieldType::Text))
            .collect(),
    };
    let choices = vec![
        WorkflowChoice {
            id: "approved".into(),
            fields: BTreeMap::new(),
        },
        wide,
    ];
    let choice_bytes = serde_json::to_string(&choices).unwrap().len();
    let mut launch = snapshot(5);
    launch.program.actions = vec![WorkflowAction {
        id: "review".into(),
        kind: WorkflowActionKind::UserDecision,
        prompt: Some("Synthetic instruction.".into()),
        script: None,
        source: None,
        settings: Default::default(),
        choices,
        signals: BTreeMap::new(),
    }];
    harness
        .block(harness.journal.start_run(unsaved_start(launch)))
        .unwrap();
    let decisions: Vec<_> = (0..30)
        .map(|sequence| NewOperation {
            data: BTreeMap::from([("text".into(), json!("d".repeat(100_000)))]),
            ..operation(&[], sequence, "review", WorkflowOperationKind::UserDecision)
        })
        .collect();
    harness.commit(decisions.clone());
    let fitting = MAX_PENDING_BYTES / choice_bytes;
    assert!((1..30).contains(&fitting));
    let pending = |harness: &Harness| {
        let page = harness
            .block(harness.journal.run_page(RUN.into(), None))
            .unwrap()
            .unwrap();
        (
            page.pending_decisions
                .iter()
                .map(|pending| pending.operation_id.clone())
                .collect::<Vec<_>>(),
            page.pending_truncated,
        )
    };
    let (first, truncated) = pending(&harness);
    assert!(truncated);
    assert_eq!(first.len(), fitting);
    assert_eq!(
        first,
        decisions[..fitting]
            .iter()
            .map(|decision| decision.id.clone())
            .collect::<Vec<_>>()
    );
    for decision in &decisions[..2] {
        harness
            .block(harness.journal.decide(DecideRequest {
                selections: Vec::new(),
                approve_bypass: false,
                bypass_settings: None,
                receipt: receipt(&format!("decide-{}", decision.sequence)),
                run_id: RUN.into(),
                operation_id: decision.id.clone(),
                choice_id: "approved".into(),
                fields: BTreeMap::new(),
            }))
            .unwrap();
    }
    let (next, truncated) = pending(&harness);
    assert!(truncated);
    assert_eq!(
        next,
        decisions[2..2 + fitting]
            .iter()
            .map(|decision| decision.id.clone())
            .collect::<Vec<_>>()
    );
    harness.close();
}

#[test]
fn a_duplicate_start_acknowledges_the_durable_run_not_its_own_generated_id() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    let start = |run_id: &str| {
        harness.block(harness.journal.start_run(StartRunRequest {
            run_id: run_id.into(),
            ..unsaved_start(snapshot(2))
        }))
    };
    let first = start(RUN).unwrap();
    assert_eq!(first.result.run_id, RUN);
    assert_eq!(first.run.id, RUN);
    let duplicate = start("run-generated-by-a-racing-request").unwrap();
    assert_eq!(duplicate.result, first.result);
    assert_eq!(duplicate.run.id, RUN);
    assert_eq!(duplicate.run.journal_version, first.run.journal_version);
    assert_eq!(
        harness
            .block(
                harness
                    .journal
                    .run("run-generated-by-a-racing-request".into())
            )
            .unwrap(),
        None
    );
    let runs = harness
        .block(harness.journal.runs(RunFilter::Unarchived, None))
        .unwrap();
    assert_eq!(runs.items.len(), 1);
    let stop = || {
        harness.block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
    };
    let stopped = stop().unwrap();
    assert_eq!(stopped.run.id, RUN);
    assert_eq!(stopped.run.status, RunStatus::Stopped);
    let readback = stop().unwrap();
    assert_eq!(readback.result, stopped.result);
    assert_eq!(readback.run, stopped.run);
    harness.close();
}

#[test]
fn a_budget_probe_marks_only_still_exhausted_work_and_never_charges() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(1);
    let (first, second, third) = (agent(0, "write"), agent(1, "review"), agent(2, "probe"));
    harness.commit(vec![first.clone(), second.clone(), third.clone()]);
    let used = |harness: &Harness| {
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .summary
            .budget
            .launches_used
    };
    let attempts = |harness: &Harness| {
        harness
            .block(harness.journal.attempts(RUN.into(), None))
            .unwrap()
            .items
            .len()
    };
    let probe = |harness: &Harness, operation: &NewOperation| {
        harness.block(
            harness
                .journal
                .limit_if_exhausted(RUN.into(), operation.id.clone()),
        )
    };
    assert_eq!(
        probe(&harness, &second).unwrap(),
        BudgetProbe::Available {
            operation_id: second.id.clone()
        }
    );
    assert_eq!(harness.status(&second.id), WorkflowOperationStatus::Pending);
    assert_eq!((used(&harness), attempts(&harness)), (0, 0));
    harness.claim(&first.id, "a");
    assert_eq!(used(&harness), 1);
    assert_eq!(
        probe(&harness, &first).unwrap(),
        BudgetProbe::Moved {
            operation_id: first.id.clone(),
            status: WorkflowOperationStatus::Running,
        }
    );
    for _ in 0..2 {
        assert_eq!(
            probe(&harness, &second).unwrap(),
            BudgetProbe::Limited {
                operation_id: second.id.clone()
            }
        );
    }
    assert_eq!(
        harness.status(&second.id),
        WorkflowOperationStatus::BudgetLimited
    );
    assert_eq!((used(&harness), attempts(&harness)), (1, 1));
    let version = harness.version();
    harness
        .block(harness.journal.extend_budget(ExtendBudgetRequest {
            receipt: receipt("extend"),
            run_id: RUN.into(),
            expected_version: version,
            budget: RunBudget {
                launches: 2,
                per_action: BTreeMap::new(),
            },
            consent: RunConsent {
                preview_digest: "preview-digest-2".into(),
                bypass_confirmed: false,
                confirmed_by: "user-a".into(),
                confirmed_username: None,
                confirmed_at: "2025-01-02T00:00:00.000Z".into(),
            },
        }))
        .unwrap();
    assert_eq!(
        probe(&harness, &second).unwrap(),
        BudgetProbe::Available {
            operation_id: second.id.clone()
        }
    );
    assert_eq!(harness.status(&second.id), WorkflowOperationStatus::Pending);
    assert_eq!((used(&harness), attempts(&harness)), (1, 1));
    assert!(matches!(
        harness.claim(&second.id, "b"),
        ClaimOutcome::Claimed { .. }
    ));
    assert_eq!(used(&harness), 2);
    assert_eq!(
        probe(&harness, &third).unwrap(),
        BudgetProbe::Limited {
            operation_id: third.id.clone()
        }
    );
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    assert_eq!(
        kind(probe(&harness, &third)),
        WorkflowStoreErrorKind::Conflict
    );
    assert_eq!(harness.status(&third.id), WorkflowOperationStatus::Stopped);
    harness.close();
}

#[test]
fn whole_run_outstanding_counts_match_archive_and_abandon_rules() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let (lost, slow, late) = (agent(0, "write"), agent(1, "review"), agent(2, "probe"));
    harness.commit(vec![lost.clone(), slow.clone(), late.clone()]);
    let outstanding = |harness: &Harness| {
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .outstanding
    };
    let archive = |harness: &Harness, operation: &str| {
        harness.block(harness.journal.archive(ArchiveRequest {
            receipt: receipt(operation),
            run_id: RUN.into(),
        }))
    };
    let expect = |harness: &Harness, claimed, unknown, can_archive, can_abandon| {
        let current = outstanding(harness);
        assert_eq!(
            (
                current.claimed_attempts,
                current.unknown_attempts,
                current.can_archive,
                current.can_abandon
            ),
            (claimed, unknown, can_archive, can_abandon)
        );
        let page = harness
            .block(harness.journal.run_page(RUN.into(), None))
            .unwrap()
            .unwrap();
        assert_eq!(page.detail.outstanding, current);
    };
    expect(&harness, 0, 0, false, false);
    harness.claim(&lost.id, "a");
    harness.claim_confirmed(&slow.id, "b");
    harness.claim(&late.id, "c");
    expect(&harness, 3, 0, false, false);
    harness.settle(&lost.id, 1, disconnected());
    expect(&harness, 2, 1, false, true);
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    expect(&harness, 2, 1, false, true);
    assert_eq!(
        kind(archive(&harness, "archive-claimed")),
        WorkflowStoreErrorKind::Conflict
    );
    harness.settle(&slow.id, 1, succeeded("chat-b"));
    expect(&harness, 1, 1, false, true);
    harness.abandon(&lost.id, 1);
    expect(&harness, 1, 1, false, false);
    assert_eq!(
        kind(archive(&harness, "archive-late")),
        WorkflowStoreErrorKind::Conflict
    );
    harness.settle(
        &late.id,
        1,
        AttemptOutcome::Unknown {
            reason: "The worker restarted.".into(),
        },
    );
    expect(&harness, 0, 2, true, false);
    archive(&harness, "archive").unwrap();
    expect(&harness, 0, 2, false, false);
    harness.close();
}

#[test]
fn a_stopped_run_becomes_archivable_once_unknown_work_is_reconciled() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(5);
    let write = agent(0, "write");
    harness.commit(vec![write.clone()]);
    harness.claim(&write.id, "a");
    harness.settle(&write.id, 1, disconnected());
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: receipt("stop"),
            run_id: RUN.into(),
        }))
        .unwrap();
    let outstanding = || {
        harness
            .block(harness.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .outstanding
    };
    assert!(!outstanding().can_archive);
    assert!(outstanding().can_abandon);
    harness
        .block(harness.journal.reconcile(ReconcileRequest {
            run_id: RUN.into(),
            operation_id: write.id.clone(),
            attempt: 1,
            settlement: Settlement::Failed {
                reason: "The turn failed.".into(),
            },
        }))
        .unwrap();
    let settled = outstanding();
    assert_eq!(
        (
            settled.unknown_attempts,
            settled.can_archive,
            settled.can_abandon
        ),
        (0, true, false)
    );
    harness
        .block(harness.journal.archive(ArchiveRequest {
            receipt: receipt("archive"),
            run_id: RUN.into(),
        }))
        .unwrap();
    harness.close();
}

#[test]
fn an_invalid_decision_leaves_the_pending_decision_for_a_correction() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = Harness::open(workspace.path());
    harness.start(1);
    let review = operation(&[], 0, "review", WorkflowOperationKind::UserDecision);
    let ghost = operation(&[], 1, "ghost", WorkflowOperationKind::UserDecision);
    harness.commit(vec![review.clone(), ghost.clone()]);
    let decide =
        |intent: &str, operation: &NewOperation, choice: &str, fields: serde_json::Value| {
            harness.block(harness.journal.decide(DecideRequest {
                selections: Vec::new(),
                approve_bypass: false,
                bypass_settings: None,
                receipt: receipt_for("decide", intent),
                run_id: RUN.into(),
                operation_id: operation.id.clone(),
                choice_id: choice.into(),
                fields: serde_json::from_value(fields).unwrap(),
            }))
        };
    let (version, revision, recorded) = (
        harness.version(),
        harness.journal.revision(),
        harness.first_page_event_count(),
    );
    let invalid = [
        ("unknown-choice", "skipped", json!({})),
        (
            "wrong-type",
            "rated",
            json!({"note": 4, "score": 2, "urgent": true, "details": {}}),
        ),
        (
            "extra-field",
            "rated",
            json!({"note": "n", "score": 2, "urgent": true, "details": {}, "extra": 1}),
        ),
        (
            "missing-field",
            "rated",
            json!({"note": "n", "score": 2, "urgent": true}),
        ),
        ("null-json", "changes_requested", json!({"feedback": null})),
    ];
    for (intent, choice, fields) in invalid {
        assert_eq!(
            kind(decide(intent, &review, choice, fields)),
            WorkflowStoreErrorKind::Invalid,
            "{intent}"
        );
        assert_eq!(harness.status(&review.id), WorkflowOperationStatus::Pending);
        assert_eq!(harness.version(), version);
        assert_eq!(harness.journal.revision(), revision);
        assert_eq!(harness.first_page_event_count(), recorded);
        assert_eq!(
            harness
                .block(
                    harness
                        .journal
                        .recorded::<Decided>(receipt_for("decide", intent))
                )
                .unwrap(),
            None
        );
    }
    assert_eq!(
        kind(decide("undeclared", &ghost, "approved", json!({}))),
        WorkflowStoreErrorKind::Invalid
    );
    assert_eq!(harness.status(&ghost.id), WorkflowOperationStatus::Pending);

    let corrected =
        json!({"note": "n", "score": 2.5, "urgent": false, "details": {"items": [1, null]}});
    let decided = decide("corrected", &review, "rated", corrected.clone()).unwrap();
    assert_eq!(
        harness.status(&review.id),
        WorkflowOperationStatus::Completed
    );
    assert_eq!(harness.first_page_event_count(), recorded + 1);
    assert_eq!(harness.version(), version + 1);
    assert_eq!(
        decide("corrected", &review, "rated", corrected).unwrap(),
        decided
    );
    assert_eq!(
        kind(harness.block(harness.journal.decide(DecideRequest {
            selections: Vec::new(),
            approve_bypass: false,
            bypass_settings: None,
            receipt: receipt_for("decide-again", "invalid"),
            run_id: RUN.into(),
            operation_id: review.id.clone(),
            choice_id: "skipped".into(),
            fields: BTreeMap::new(),
        }))),
        WorkflowStoreErrorKind::Conflict
    );
    harness.close();
}

mod turns;

#[test]
fn version_seven_blocked_runs_can_be_stopped_and_deleted() {
    assert_eq!(WORKFLOW_SCHEMA_VERSION, 7);
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start(5);
    let write = agent(0, "write");
    h.commit(vec![write.clone()]);
    h.claim_confirmed(&write.id, "a");
    h.settle(&write.id, 1, disconnected());
    h.close();
    {
        let db = rusqlite::Connection::open(workspace.path().join(WORKFLOW_DATABASE_FILE)).unwrap();
        db.execute("UPDATE workflow_runs SET status='blocked',summary_json=json_set(summary_json,'$.status','blocked')", []).unwrap();
        let journal = workspace
            .path()
            .join("workflow-runs")
            .join(RUN)
            .join("journal.sqlite");
        let db = rusqlite::Connection::open(journal).unwrap();
        let terminal = json!({"kind":"blocked","diagnostic":{"severity":"error","code":"test","message":"Invalid source"}});
        db.execute(
            "UPDATE execution_state SET status='blocked',terminal_json=?",
            [terminal.to_string()],
        )
        .unwrap();
    }
    let h = Harness::open(workspace.path());
    assert!(h.opened.active_run_ids.is_empty());
    assert_eq!(
        h.block(h.journal.runs(RunFilter::Unarchived, None))
            .unwrap()
            .items[0]
            .status,
        RunStatus::Failed
    );
    let detail = h.block(h.journal.run(RUN.into())).unwrap().unwrap();
    assert_eq!(detail.summary.status, RunStatus::Failed);
    assert!(matches!(detail.terminal, Some(RunTerminal::Failed { .. })));
    assert_eq!(
        h.block(h.journal.sidebar_summaries(&CancellationToken::new()))
            .unwrap()
            .runs[0]
            .status,
        RunStatus::Failed
    );
    assert!(h.block(h.journal.attempts(RUN.into(), None)).unwrap().items[0].can_abandon);
    h.block(h.journal.stop(StopRequest {
        receipt: receipt("stop"),
        run_id: RUN.into(),
    }))
    .unwrap();
    h.block(h.journal.reconcile(ReconcileRequest {
        run_id: RUN.into(),
        operation_id: write.id,
        attempt: 1,
        settlement: Settlement::Succeeded {
            result: json!({"text": "finished"}),
            checkpoint: Some(capture("chat-a")),
        },
    }))
    .unwrap();
    h.block(
        h.journal
            .begin_deletion(receipt("delete"), RUN.into(), None),
    )
    .unwrap();
    h.block(h.journal.finish_deletion(receipt("delete")))
        .unwrap();
    h.close();
    let h = Harness::open(workspace.path());
    assert!(
        h.block(h.journal.runs(RunFilter::Unarchived, None))
            .unwrap()
            .items
            .is_empty()
    );
    h.close();
}

#[test]
fn sibling_dispatch_and_retry_do_not_repeat_a_stall() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start_with(chat_snapshot());
    let (a, b, c) = (agent(0, "write"), agent(1, "review"), agent(2, "later"));
    let pending = || h.block(h.journal.pending_reports()).unwrap();
    h.commit(vec![a.clone(), b.clone()]);
    h.claim_confirmed(&a.id, "a");
    h.settle(&a.id, 1, failed());
    assert!(pending().is_empty());
    h.claim_confirmed(&b.id, "b");
    h.settle(&b.id, 1, failed());
    assert_eq!(pending(), [RUN]);
    assert!(
        h.block(h.journal.claim_stall(RUN.into(), h.version(), true))
            .unwrap()
    );
    h.commit(vec![c.clone()]);
    h.claim_confirmed(&c.id, "c");
    h.settle(&c.id, 1, succeeded("chat-c"));
    assert!(pending().is_empty());
    h.block(h.journal.retry(RetryRequest {
        receipt: receipt("retry"),
        run_id: RUN.into(),
        operation_id: a.id.clone(),
        attempt: 1,
    }))
    .unwrap();
    assert!(pending().is_empty());
    h.claim_confirmed(&a.id, "again");
    h.settle(&a.id, 2, succeeded("chat-again"));
    assert!(pending().is_empty());
    h.close();
}

#[test]
fn a_command_refused_before_settings_are_saved_requires_a_person() {
    let workspace = tempfile::tempdir().unwrap();
    let h = Harness::open(workspace.path());
    h.start_with(chat_snapshot());
    let op = operation(&[], 0, "command", WorkflowOperationKind::Shell);
    h.commit(vec![op.clone()]);
    h.claim_confirmed(&op.id, "shell");
    h.settle(&op.id, 1, failed());
    assert!(h.block(h.journal.attempts(RUN.into(), None)).unwrap().items[0].can_retry);
    assert!(!h.block(h.journal.attention_steps(RUN.into())).unwrap()[0].can_retry);
    assert!(
        h.block(h.journal.check_chat_retry(RUN.into(), op.id))
            .is_err()
    );
    h.close();
}
