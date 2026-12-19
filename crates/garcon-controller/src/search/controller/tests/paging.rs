use garcon_search::{
    fault_points::STATE_CONTINUATION,
    schema::{close_search_database, list_chat_states, open_or_create_search_database},
    worker_protocol::MAX_FRAME_BYTES,
};
use tokio::time::timeout;

use super::*;

fn seed_index(f: &Fixture, count: usize) -> PathBuf {
    let path = f.workspace().join("transcript-search/index.sqlite");
    let db = open_or_create_search_database(&path).unwrap().db;
    db.execute(
        "WITH RECURSIVE ids(i) AS (
            VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < ?
        ) INSERT INTO search_chat_state
            SELECT printf('%016d', i), printf('%036d', i), 'indexed', 1, 1, NULL, 'synthetic' FROM ids",
        [i64::try_from(count).unwrap()],
    ).unwrap();
    let states = list_chat_states(&db).unwrap();
    assert_eq!(states.len(), count);
    assert_eq!(serde_json::to_vec(&states).unwrap().len(), 165 * count + 1);
    let scope = PathBuf::from(db.path().unwrap());
    close_search_database(db).unwrap();
    scope
}

fn tail(f: &Fixture) -> Tail {
    f.controller.state.borrow().resync_tail.clone().unwrap()
}

fn completed(log: &RecordingLogger) -> bool {
    log.has(|_, fields| fields["code"] == "SEARCH_RESYNC_COMPLETE")
}

#[tokio::test]
async fn resync_visits_every_indexed_id_once_on_both_sides_of_the_frame_limit() {
    LocalSet::new()
        .run_until(async {
            assert_eq!(MAX_FRAME_BYTES, 8_388_608);
            for count in [50_840, 50_841] {
                let log = Rc::new(RecordingLogger::default());
                let visited = Rc::new(RefCell::new(Vec::new()));
                let f =
                    Fixture::with_catalog(tempfile::tempdir().unwrap(), &[], log.clone(), |deps| {
                        let visited = visited.clone();
                        deps.has_chat = Rc::new(move |id| {
                            visited.borrow_mut().push(id.to_owned());
                            true
                        });
                    });
                let path = seed_index(&f, count);
                let pages = test_fault::count(STATE_CONTINUATION, &path);
                f.controller.initialize(true).await.unwrap();
                timeout(Duration::from_secs(60), tail(&f).wait())
                    .await
                    .unwrap();
                assert!(
                    completed(&log),
                    "resync failed for {count} rows {:?}",
                    log.warnings()
                );
                assert_eq!(pages.count(), count / 250);
                assert_eq!(visited.borrow().len(), count);
                for (offset, id) in visited.borrow().iter().enumerate() {
                    assert_eq!(id, &format!("{:016}", offset + 1));
                }
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn failed_continuation_cannot_prune_or_complete_a_partial_catalog() {
    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let f = Fixture::with_logger(tempfile::tempdir().unwrap(), &[], log.clone());
            let path = seed_index(&f, 251);
            let mut failure = test_fault::fail(STATE_CONTINUATION, &path);
            f.controller.initialize(true).await.unwrap();
            timeout(CLOSE_TIMEOUT, failure.entered()).await.unwrap();
            timeout(CLOSE_TIMEOUT, tail(&f).wait()).await.unwrap();
            assert!(!completed(&log));
            assert!(log.has(|message, _| message == "Transcript search catalog job failed"));
            assert_eq!(
                f.controller.deps.service.chat_states().await.unwrap().len(),
                251
            );
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn disable_drains_a_held_continuation_without_pruning_or_fetching_again() {
    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let checked = Rc::new(Cell::new(0));
            let f = Fixture::with_catalog(tempfile::tempdir().unwrap(), &[], log.clone(), |deps| {
                let checked = checked.clone();
                deps.has_chat = Rc::new(move |_| {
                    checked.set(checked.get() + 1);
                    false
                });
            });
            let path = seed_index(&f, 501);
            let mut held = test_fault::hold(STATE_CONTINUATION, &path);
            f.controller.initialize(true).await.unwrap();
            timeout(CLOSE_TIMEOUT, held.entered()).await.unwrap();
            let later = test_fault::count(STATE_CONTINUATION, &path);
            let resync = tail(&f);
            let mut disable = std::pin::pin!(f.controller.disable_and_delete());
            assert!(futures::poll!(&mut disable).is_pending());
            timeout(CLOSE_TIMEOUT, resync.wait()).await.unwrap();
            held.release();
            timeout(CLOSE_TIMEOUT, disable).await.unwrap().unwrap();
            assert_eq!(later.count(), 0);
            assert_eq!(checked.get(), 0);
            assert!(!completed(&log));
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_queued_prune_preserves_a_recreated_chat() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(&[]);
            let id = "0000000000000001";
            seed_index(&f, 2);
            let done = hold_first_prune(&f, id).await;
            let service = &f.controller.deps.service;
            service.delete_chat(id.into()).await.unwrap();
            f.registry.borrow_mut().push(id.into());
            f.store.register_chat_key(id).unwrap();
            service
                .mark_chat_unavailable(
                    id.into(),
                    "replacement".into(),
                    "SEARCH_INDEX_UNAVAILABLE".into(),
                )
                .await
                .unwrap();
            drop(done);
            timeout(CLOSE_TIMEOUT, tail(&f).wait()).await.unwrap();
            let states = service.chat_states().await.unwrap();
            assert_eq!(states.len(), 1);
            assert_eq!(states[0].transcript_view_id, "replacement");
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
        })
        .await;
}

async fn hold_first_prune(f: &Fixture, id: &str) -> watch::Sender<()> {
    let (prior, done) = Tail::new();
    f.controller
        .state
        .borrow_mut()
        .chat_tails
        .insert(id.into(), prior.clone());
    f.controller.initialize(true).await.unwrap();
    timeout(CLOSE_TIMEOUT, async {
        while Rc::ptr_eq(&prior.key, &f.controller.state.borrow().chat_tails[id].key) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    done
}

#[tokio::test]
async fn replacement_scan_failure_clears_interrupted_progress_without_pruning() {
    use garcon_contract::chat_search::TranscriptSearchPhase;

    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let f = Fixture::with_logger(tempfile::tempdir().unwrap(), &[], log.clone());
            let path = seed_index(&f, 251);
            let done = hold_first_prune(&f, "0000000000000001").await;
            let original = tail(&f);
            timeout(CLOSE_TIMEOUT, async {
                while f.controller.status().resync.is_none() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let service = &f.controller.deps.service;
            let mut crash = test_fault::panic(STATE_CONTINUATION, &path);
            assert!(
                timeout(CLOSE_TIMEOUT, service.chat_states())
                    .await
                    .unwrap()
                    .is_err()
            );
            assert!(crash.has_entered());
            timeout(
                Duration::from_secs(10),
                log.wait_for(|_, fields| fields["code"] == "SEARCH_INDEXER_RESTARTED"),
            )
            .await
            .unwrap();
            let replacement = tail(&f);
            assert!(!Rc::ptr_eq(&original.key, &replacement.key));
            let mut failure = test_fault::hold(STATE_CONTINUATION, &path);
            drop(done);
            timeout(CLOSE_TIMEOUT, original.wait()).await.unwrap();
            timeout(CLOSE_TIMEOUT, failure.entered()).await.unwrap();
            let interrupted = f.controller.status();
            assert!(interrupted.resync.is_none());
            assert_eq!(
                interrupted.last_error_code.as_deref(),
                Some("SEARCH_INDEX_UNAVAILABLE")
            );
            failure.release_failing();
            timeout(CLOSE_TIMEOUT, replacement.wait()).await.unwrap();
            let status = f.controller.status();
            assert_eq!(status.queued_jobs, 0);
            assert!(status.resync.is_none());
            assert_eq!(status.phase, TranscriptSearchPhase::Degraded);
            assert_eq!(
                status.last_error_code.as_deref(),
                Some("INDEXER_UNAVAILABLE")
            );
            assert!(!completed(&log));
            assert_eq!(service.chat_states().await.unwrap().len(), 251);
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn disabling_during_a_queued_prune_keeps_cancellation_quiet() {
    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let f = Fixture::with_logger(tempfile::tempdir().unwrap(), &[], log.clone());
            seed_index(&f, 2);
            let done = hold_first_prune(&f, "0000000000000001").await;
            let resync = tail(&f);
            let mut disable = std::pin::pin!(f.controller.disable_and_delete());
            assert!(futures::poll!(&mut disable).is_pending());
            drop(done);
            timeout(CLOSE_TIMEOUT, resync.wait()).await.unwrap();
            assert_eq!(f.controller.status().last_error_code, None);
            assert!(!completed(&log));
            assert_eq!(
                f.controller.deps.service.chat_states().await.unwrap().len(),
                2
            );
            timeout(CLOSE_TIMEOUT, disable).await.unwrap().unwrap();
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
        })
        .await;
}
