use serde_json::json;

use super::{
    CancellationToken, Duration, FIXTURE_NOW_MS, FIXTURE_REVISION, Instant, LIVE_RUN_COUNT,
    LocalSet, ManualClock, OnceLock, Path, Rc, RunStatus, SidebarSnapshot, WORKFLOW_DATABASE_FILE,
    WorkflowJournal, WorkflowJournalOptions, WorkflowStoreOptions,
    index_probe::{install_candidate, verify_plan},
    insert_operation_row, run_by_id, seed_sidebar_fixture, stop_request,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Profile {
    Small,
    PendingAgents,
    WorstCase,
}

impl Profile {
    pub(super) fn live_runs(self) -> usize {
        match self {
            Self::Small => 24,
            Self::PendingAgents | Self::WorstCase => LIVE_RUN_COUNT,
        }
    }

    pub(super) fn pending_kind(self) -> &'static str {
        match self {
            Self::PendingAgents => "agent",
            Self::Small | Self::WorstCase => "user_decision",
        }
    }

    fn decisions(self) -> u32 {
        match self {
            Self::Small => 1,
            Self::PendingAgents => 0,
            Self::WorstCase => 2048,
        }
    }
}

pub(super) fn seed_small_run(statement: &mut rusqlite::Statement<'_>, run: &str) -> usize {
    for ordinal in 1..=255 {
        insert_operation_row(
            statement,
            run,
            &format!("op-{ordinal}"),
            ordinal,
            "agent",
            "completed",
        );
    }
    insert_operation_row(statement, run, "decision", 256, "user_decision", "pending");
    256
}

async fn read(journal: &WorkflowJournal) -> (SidebarSnapshot, Duration) {
    let signal = CancellationToken::new();
    let start = Instant::now();
    let snapshot = journal.sidebar_runs(&signal).await.unwrap();
    (snapshot, start.elapsed())
}

async fn stop(
    journal: &WorkflowJournal,
    index: usize,
    begin: &OnceLock<Instant>,
) -> serde_json::Value {
    let id = format!("live-{index:03}");
    let request = stop_request(&id, &format!("stop-{index}"));
    let submitted = Instant::now();
    let stopped = journal.stop(request).await.unwrap();
    let completed = Instant::now();
    let started = *begin.get().unwrap();
    assert!(submitted <= started && started <= completed);
    assert_eq!(stopped.run.id, id);
    assert_eq!(stopped.run.status, RunStatus::Stopped);
    assert_eq!(stopped.result.version, 1);
    json!({
        "run": id,
        "submission_to_begin_us": (started - submitted).as_micros(),
        "submission_to_completion_us": (completed - submitted).as_micros(),
    })
}

async fn sample(
    seed: &Path,
    profile: Profile,
    indexed: bool,
    repetition: usize,
) -> [SidebarSnapshot; 2] {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(WORKFLOW_DATABASE_FILE);
    let seed_bytes = std::fs::copy(seed, &path).unwrap();
    let (journal, opened) = WorkflowJournal::open(
        dir.path(),
        WorkflowJournalOptions {
            clock: Rc::new(ManualClock::new(FIXTURE_NOW_MS)),
            retain_executor_references: None,
            retain_provider_references: None,
            store: WorkflowStoreOptions::default(),
        },
    )
    .await
    .unwrap();
    assert_eq!(opened.revision, FIXTURE_REVISION);
    assert!(opened.recovered.is_empty());
    let (setup, bytes) = if indexed {
        install_candidate(&path)
    } else {
        (Duration::ZERO, 0)
    };
    verify_plan(&path, indexed);
    let starts = journal.trace_write_starts::<4>().await;
    let ((cold, latency), queued) =
        tokio::join!(biased; read(&journal), stop(&journal, 0, &starts[0]));
    assert_eq!(cold.revision, FIXTURE_REVISION);
    for index in 0..profile.live_runs() {
        let run = run_by_id(&cold, &format!("live-{index:03}"));
        assert_eq!(run.attention.awaiting_decision, profile.decisions());
    }
    let mut writes = Vec::new();
    for index in 1..starts.len() {
        writes.push(stop(&journal, index, &starts[index]).await);
    }
    let (dirty, refresh) = read(&journal).await;
    assert_eq!(dirty.revision, FIXTURE_REVISION + starts.len() as u64);
    for index in 0..starts.len() {
        let run = run_by_id(&dirty, &format!("live-{index:03}"));
        assert_eq!(run.status, RunStatus::Stopped);
        assert_eq!(run.attention.awaiting_decision, 0);
    }
    let mut warm = Vec::new();
    for _ in 0..3 {
        let (cached, elapsed) = read(&journal).await;
        assert_eq!(cached, dirty);
        warm.push(elapsed.as_micros());
    }
    journal.close().await;
    eprintln!(
        "{}",
        json!({
            "benchmark": "decision_index_comparison",
            "profile": format!("{profile:?}"),
            "side": if indexed { "indexed" } else { "baseline" },
            "repetition": repetition,
            "seed_bytes": seed_bytes,
            "partial_index_create_commit_us": setup.as_micros(),
            "partial_index_used_bytes": bytes,
            "cold_sidebar_us": latency.as_micros(),
            "queued_stop": queued,
            "sequential_stops": writes,
            "four_run_dirty_sidebar_us": refresh.as_micros(),
            "warm_sidebar_us": warm,
        })
    );
    [cold, dirty]
}

#[test]
#[ignore = "release comparison of pending decision indexes on disposable journal copies"]
fn decision_index_comparison() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    for profile in [Profile::Small, Profile::PendingAgents, Profile::WorstCase] {
        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join(WORKFLOW_DATABASE_FILE);
        seed_sidebar_fixture(&seed, profile);
        for repetition in 1..=3 {
            let indexed_first = repetition % 2 == 0;
            let run = |indexed| {
                LocalSet::new().block_on(&runtime, sample(&seed, profile, indexed, repetition))
            };
            assert_eq!(run(indexed_first), run(!indexed_first));
        }
    }
}
