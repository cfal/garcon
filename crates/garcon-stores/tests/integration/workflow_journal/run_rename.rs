use std::{cell::RefCell, future::Future, path::Path, rc::Rc};

use garcon_contract::workflows::workflow_json_digest;
use garcon_js::clock::ManualClock;
use garcon_stores::workflows::{
    WorkflowJournal, WorkflowJournalOptions,
    errors::WorkflowStoreErrorKind,
    limits::MAX_NAME_BYTES,
    records::{
        ArchiveRequest, JournalCommit, PublishRequest, Receipt, RunFilter, RunSource, RunStatus,
        RunSummary, SidebarSnapshot, StartRunRequest, StopRequest,
    },
    store::WorkflowStoreOptions,
};
use serde_json::json;
use tokio::{runtime::Runtime, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::{RUN, agent, bundle, snapshot};

const START_MS: i64 = 1_735_776_000_000;

struct RenameHarness {
    journal: WorkflowJournal,
    clock: Rc<ManualClock>,
    local: LocalSet,
    runtime: Runtime,
}

impl RenameHarness {
    fn open(workspace: &Path) -> Self {
        Self::open_at(workspace, START_MS)
    }

    fn open_at(workspace: &Path, now_ms: i64) -> Self {
        Self::with_clock(workspace, Rc::new(ManualClock::new(now_ms)))
    }

    fn with_clock(workspace: &Path, clock: Rc<ManualClock>) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let local = LocalSet::new();
        let (journal, _opened) = local
            .block_on(
                &runtime,
                WorkflowJournal::open(
                    workspace,
                    WorkflowJournalOptions {
                        clock: clock.clone(),
                        retain_executor_references: None,
                        retain_provider_references: None,
                        store: WorkflowStoreOptions::default(),
                    },
                ),
            )
            .unwrap();
        Self {
            journal,
            clock,
            local,
            runtime,
        }
    }

    fn block<F: Future>(&self, future: F) -> F::Output {
        self.local.block_on(&self.runtime, future)
    }

    fn close(self) {
        self.block(self.journal.close());
    }

    fn start(&self, run_id: &str) {
        self.start_from(
            run_id,
            RunSource::Draft {
                bundle: Box::new(bundle("x = 1")),
            },
        );
    }

    fn start_from(&self, run_id: &str, source: RunSource) {
        self.block(self.journal.start_run(StartRunRequest {
            receipt: super::receipt(&format!("start-{run_id}")),
            run_id: run_id.into(),
            source,
            snapshot: snapshot(2),
        }))
        .unwrap();
    }

    fn rename(&self, receipt: Receipt, run_id: &str, name: &str) -> RunSummary {
        self.block(self.journal.rename_run(receipt, run_id.into(), name.into()))
            .unwrap()
    }

    fn rename_err(&self, receipt: Receipt, run_id: &str, name: &str) -> WorkflowStoreErrorKind {
        self.block(self.journal.rename_run(receipt, run_id.into(), name.into()))
            .unwrap_err()
            .kind
    }

    fn sidebar(&self) -> SidebarSnapshot {
        self.block(self.journal.sidebar_summaries(&CancellationToken::new()))
            .unwrap()
    }
}

fn rename_receipt(run_id: &str, operation_id: &str, name: &str) -> Receipt {
    Receipt {
        actor: "user-a".into(),
        operation_id: operation_id.into(),
        intent_digest: workflow_json_digest(json!({ "runId": run_id, "name": name })),
    }
}

#[test]
fn rename_updates_read_surfaces_atomically_and_preserves_journal_snapshot_and_activity() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = RenameHarness::open(workspace.path());
    harness.start(RUN);
    harness
        .block(harness.journal.commit(
            RUN.into(),
            JournalCommit {
                expected_version: 0,
                operations: vec![agent(0, "review")],
                subscriptions: Vec::new(),
                deliveries: Vec::new(),
                terminal: None,
            },
        ))
        .unwrap();
    let warm_sidebar = harness.sidebar();
    assert_eq!(warm_sidebar.runs.len(), 1);

    let before_detail = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    let before_events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    let before_bundle = harness
        .block(
            harness
                .journal
                .bundle(before_detail.summary.bundle_digest.clone()),
        )
        .unwrap()
        .unwrap();
    let before_revision = harness.journal.revision();
    let before_sidebar_revision = warm_sidebar.revision;

    let summaries = Rc::new(RefCell::new(Vec::new()));
    let revisions = Rc::new(RefCell::new(Vec::new()));
    let summary_sub = harness.journal.subscribe_run_summary(Rc::new({
        let summaries = Rc::clone(&summaries);
        move |summary| summaries.borrow_mut().push(summary.clone())
    }));
    let revision_sub = harness.journal.subscribe_revision(Rc::new({
        let revisions = Rc::clone(&revisions);
        move |revision| revisions.borrow_mut().push(revision)
    }));

    harness.clock.advance(60_000);
    let input = "  Release candidate 2  ";
    let renamed = harness.rename(rename_receipt(RUN, "rename-1", input), RUN, input);

    assert_eq!(renamed.name, "Release candidate 2");
    assert_eq!(renamed.id, RUN);
    assert_eq!(renamed.status, RunStatus::Active);
    assert_eq!(renamed.updated_at, before_detail.summary.updated_at);
    assert_eq!(renamed.created_at, before_detail.summary.created_at);
    assert_eq!(
        renamed.journal_version,
        before_detail.summary.journal_version
    );
    assert_eq!(renamed.bundle_digest, before_detail.summary.bundle_digest);
    assert_eq!(renamed.archived_at, None);
    assert!(renamed.definition_id.is_none());

    assert_eq!(
        harness
            .block(harness.journal.run_summary(RUN.into()))
            .unwrap(),
        renamed
    );
    let after_detail = harness
        .block(harness.journal.run(RUN.into()))
        .unwrap()
        .unwrap();
    assert_eq!(after_detail.summary, renamed);
    assert_eq!(after_detail.snapshot, before_detail.snapshot);
    assert_eq!(after_detail.outstanding, before_detail.outstanding);
    assert_eq!(after_detail.stopped, before_detail.stopped);
    assert_eq!(after_detail.terminal, before_detail.terminal);

    let after_events = harness
        .block(harness.journal.events(RUN.into(), None))
        .unwrap();
    assert_eq!(after_events.version, before_events.version);
    assert_eq!(after_events.events.len(), before_events.events.len());
    assert_eq!(
        harness
            .block(harness.journal.bundle(renamed.bundle_digest.clone()))
            .unwrap()
            .unwrap(),
        before_bundle
    );

    assert_eq!(harness.journal.revision(), before_revision + 1);
    assert_eq!(revisions.borrow().as_slice(), &[before_revision + 1]);
    assert_eq!(
        summaries.borrow().as_slice(),
        std::slice::from_ref(&renamed)
    );

    let after_sidebar = harness.sidebar();
    assert_eq!(after_sidebar.revision, before_revision + 1);
    assert_eq!(after_sidebar.revision, before_sidebar_revision + 1);
    assert_eq!(after_sidebar.runs.len(), 1);
    let sidebar_run = &after_sidebar.runs[0];
    assert_eq!(sidebar_run.name, "Release candidate 2");
    assert_eq!(sidebar_run.updated_at, renamed.updated_at);
    assert_eq!(sidebar_run.journal_version, renamed.journal_version);
    assert_eq!(sidebar_run.links, warm_sidebar.runs[0].links);

    drop(summary_sub);
    drop(revision_sub);
    harness.close();
}

#[test]
fn rename_persists_across_reopen_and_stale_retries_never_overwrite_newer_titles() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = RenameHarness::open(workspace.path());
    harness.start(RUN);
    let original_updated_at = harness
        .block(harness.journal.run_summary(RUN.into()))
        .unwrap()
        .updated_at;
    let first_input = "First title";
    let first_receipt = rename_receipt(RUN, "rename-r1", first_input);
    let first = harness.rename(first_receipt.clone(), RUN, first_input);
    assert_eq!(first.name, first_input);

    let second = harness.rename(
        rename_receipt(RUN, "rename-r2", "Second title"),
        RUN,
        "Second title",
    );
    assert_eq!(second.name, "Second title");
    assert_eq!(second.updated_at, original_updated_at);
    let revision_after_second = harness.journal.revision();

    let stale_retry = harness.rename(first_receipt.clone(), RUN, first_input);
    assert_eq!(stale_retry.name, "Second title");
    assert_eq!(stale_retry, second);
    assert_eq!(harness.journal.revision(), revision_after_second);

    assert_eq!(
        harness.rename_err(
            rename_receipt(RUN, "rename-r1", "Conflicting title"),
            RUN,
            "Conflicting title",
        ),
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    assert_eq!(
        harness
            .block(harness.journal.stop(StopRequest {
                receipt: first_receipt.clone(),
                run_id: RUN.into(),
            }))
            .unwrap_err()
            .kind,
        WorkflowStoreErrorKind::IdempotencyConflict
    );
    assert_eq!(
        harness
            .block(harness.journal.run_summary(RUN.into()))
            .unwrap()
            .name,
        "Second title"
    );
    assert!(harness.journal.is_available());
    harness.close();

    let reopened = RenameHarness::open_at(workspace.path(), START_MS + 3_600_000);
    let reopened_summary = reopened
        .block(reopened.journal.run_summary(RUN.into()))
        .unwrap();
    assert_eq!(reopened_summary.name, "Second title");
    assert_eq!(reopened_summary.updated_at, original_updated_at);
    assert_eq!(
        reopened
            .block(reopened.journal.run(RUN.into()))
            .unwrap()
            .unwrap()
            .summary
            .name,
        "Second title"
    );
    let cold_sidebar = reopened.sidebar();
    assert_eq!(cold_sidebar.runs.len(), 1);
    assert_eq!(cold_sidebar.runs[0].name, "Second title");

    let revision_after_reopen = reopened.journal.revision();
    let retried_after_restart = reopened.rename(first_receipt, RUN, first_input);
    assert_eq!(retried_after_restart.name, "Second title");
    assert_eq!(reopened.journal.revision(), revision_after_reopen);
    reopened.close();
}

#[test]
fn rename_validates_trimmed_nonempty_and_512_byte_bound_without_partial_commits() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = RenameHarness::open(workspace.path());
    harness.start(RUN);
    let before = harness
        .block(harness.journal.run_summary(RUN.into()))
        .unwrap();
    let before_revision = harness.journal.revision();

    let too_long_bytes = "a".repeat(MAX_NAME_BYTES + 1);
    let too_long_multibyte = "é".repeat(MAX_NAME_BYTES / 2 + 1);
    let cases = [
        "".to_owned(),
        " \t\n\u{00a0} ".to_owned(),
        too_long_bytes.clone(),
        too_long_multibyte.clone(),
        format!("  {too_long_bytes}  "),
    ];
    for (index, input) in cases.iter().enumerate() {
        let operation_id = format!("invalid-rename-{index}");
        assert_eq!(
            harness.rename_err(rename_receipt(RUN, &operation_id, input), RUN, input,),
            WorkflowStoreErrorKind::Invalid,
            "case {index} should be rejected"
        );
        assert_eq!(harness.journal.revision(), before_revision);
        assert_eq!(
            harness
                .block(harness.journal.run_summary(RUN.into()))
                .unwrap(),
            before
        );
        assert!(harness.journal.is_available());
    }

    let max_ascii = "a".repeat(MAX_NAME_BYTES);
    let renamed_ascii = harness.rename(
        rename_receipt(RUN, "rename-max-ascii", &max_ascii),
        RUN,
        &max_ascii,
    );
    assert_eq!(renamed_ascii.name, max_ascii);

    let max_utf8 = "é".repeat(MAX_NAME_BYTES / 2);
    let renamed_utf8 = harness.rename(
        rename_receipt(RUN, "rename-max-utf8", &max_utf8),
        RUN,
        &max_utf8,
    );
    assert_eq!(renamed_utf8.name, max_utf8);
    assert_eq!(renamed_utf8.name.len(), MAX_NAME_BYTES);

    let padded = "\u{2003}Trimmed label\u{00a0}";
    let renamed_padded = harness.rename(rename_receipt(RUN, "rename-padded", padded), RUN, padded);
    assert_eq!(renamed_padded.name, "Trimmed label");
    assert_eq!(renamed_padded.updated_at, before.updated_at);
    assert_eq!(renamed_padded.journal_version, before.journal_version);
    harness.close();
}

#[test]
fn rename_rejects_missing_and_deleted_runs() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = RenameHarness::open(workspace.path());
    harness.start(RUN);

    assert_eq!(
        harness.rename_err(
            rename_receipt("run-missing", "rename-missing", "Missing"),
            "run-missing",
            "Missing",
        ),
        WorkflowStoreErrorKind::NotFound
    );

    harness.start("run-delete");
    harness
        .block(harness.journal.stop(StopRequest {
            receipt: super::receipt("stop-run-delete"),
            run_id: "run-delete".into(),
        }))
        .unwrap();
    harness
        .block(harness.journal.begin_deletion(
            super::receipt("delete-run-delete"),
            "run-delete".into(),
            None,
        ))
        .unwrap();
    harness
        .block(
            harness
                .journal
                .finish_deletion(super::receipt("delete-run-delete")),
        )
        .unwrap();

    assert_eq!(
        harness.rename_err(
            rename_receipt("run-delete", "rename-deleted", "Deleted run title"),
            "run-delete",
            "Deleted run title",
        ),
        WorkflowStoreErrorKind::NotFound
    );
    assert!(harness.journal.is_available());
    assert_eq!(
        harness
            .block(harness.journal.run_summary(RUN.into()))
            .unwrap()
            .name,
        "Example"
    );
    harness.close();
}

#[test]
fn rename_allows_archived_and_running_published_runs_without_changing_definitions() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = RenameHarness::open(workspace.path());
    harness
        .block(harness.journal.publish(PublishRequest {
            receipt: super::receipt("publish-review"),
            definition_id: "review".into(),
            name: "Saved definition".into(),
            expected_head: None,
            bundle: bundle("x = 1"),
        }))
        .unwrap();
    harness.start_from(
        RUN,
        RunSource::Published {
            definition_id: "review".into(),
            revision: 1,
        },
    );

    let running = harness.rename(
        rename_receipt(RUN, "rename-running", "Running custom title"),
        RUN,
        "Running custom title",
    );
    assert_eq!(running.name, "Running custom title");
    assert_eq!(running.status, RunStatus::Active);
    assert_eq!(running.definition_id.as_deref(), Some("review"));
    assert_eq!(running.revision, Some(1));

    harness
        .block(harness.journal.stop(StopRequest {
            receipt: super::receipt("stop-published"),
            run_id: RUN.into(),
        }))
        .unwrap();
    harness
        .block(harness.journal.archive(ArchiveRequest {
            receipt: super::receipt("archive-published"),
            run_id: RUN.into(),
        }))
        .unwrap();
    harness.clock.advance(120_000);
    let archived_before = harness
        .block(harness.journal.run_summary(RUN.into()))
        .unwrap();

    let archived = harness.rename(
        rename_receipt(RUN, "rename-archived", "Archived custom title"),
        RUN,
        "Archived custom title",
    );
    assert_eq!(archived.name, "Archived custom title");
    assert_eq!(archived.status, archived_before.status);
    assert_eq!(archived.archived_at, archived_before.archived_at);
    assert!(archived.archived_at.is_some());
    assert_eq!(archived.updated_at, archived_before.updated_at);

    let listed_archived = harness
        .block(harness.journal.runs(RunFilter::Archived, None))
        .unwrap();
    assert_eq!(listed_archived.items.len(), 1);
    assert_eq!(listed_archived.items[0].name, "Archived custom title");
    assert!(
        harness
            .block(harness.journal.runs(RunFilter::Unarchived, None))
            .unwrap()
            .items
            .is_empty()
    );
    let sidebar = harness.sidebar();
    assert_eq!(sidebar.runs[0].name, "Archived custom title");
    assert!(sidebar.runs[0].is_archived);

    let definitions = harness.block(harness.journal.definitions(None)).unwrap();
    assert_eq!(definitions.items.len(), 1);
    assert_eq!(definitions.items[0].name, "Saved definition");
    assert_eq!(definitions.items[0].head_revision, 1);
    assert_eq!(definitions.items[0].bundle_digest, archived.bundle_digest);
    let revision = harness
        .block(harness.journal.published_revision("review".into(), 1))
        .unwrap()
        .unwrap();
    assert_eq!(revision.name, "Saved definition");
    assert_eq!(revision.bundle_digest, archived.bundle_digest);
    harness.close();
}

#[test]
fn rename_on_warm_sidebar_preserves_row_order_and_other_runs() {
    let workspace = tempfile::tempdir().unwrap();
    let harness = RenameHarness::open(workspace.path());
    harness.start("run-a");
    harness.clock.advance(1_000);
    harness.start("run-b");

    let before = harness.sidebar();
    assert_eq!(before.runs.len(), 2);
    let before_order: Vec<String> = before.runs.iter().map(|run| run.run_id.clone()).collect();
    let before_times: Vec<String> = before
        .runs
        .iter()
        .map(|run| run.updated_at.clone())
        .collect();

    harness.clock.advance(3_600_000);
    harness.rename(
        rename_receipt("run-b", "rename-b", "Renamed second run"),
        "run-b",
        "Renamed second run",
    );

    let after = harness.sidebar();
    let after_order: Vec<String> = after.runs.iter().map(|run| run.run_id.clone()).collect();
    let after_times: Vec<String> = after
        .runs
        .iter()
        .map(|run| run.updated_at.clone())
        .collect();
    assert_eq!(after_order, before_order);
    assert_eq!(after_times, before_times);
    for run in &after.runs {
        if run.run_id == "run-b" {
            assert_eq!(run.name, "Renamed second run");
        } else {
            assert_eq!(run.name, "Example");
        }
    }
    harness.close();
}
