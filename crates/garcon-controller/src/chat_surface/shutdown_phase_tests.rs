use std::{cell::RefCell, task::Poll, time::Duration};

use futures::FutureExt;
use garcon_chats::metadata_store::{MetadataIndexOptions, MetadataSnapshot, MetadataWriter};
use garcon_ledger::store::TranscriptLedgerStore;
use tokio::task::coop;
use tokio::{sync::oneshot, task::LocalSet, time};

use super::shutdown::flush_metadata_on_shutdown;
use super::*;

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.0.borrow_mut().push(message.into());
    }
    fn error(&self, _: &str) {}
}

#[tokio::test]
async fn awaits_each_disposal_and_continues_after_synchronous_and_asynchronous_failures() {
    fn close_ledger() -> ExecutorResult<()> {
        Err("ledger close refused".into())
    }

    let order = RefCell::new(Vec::new());
    let logger = Warnings::default();
    let mut error = None;
    let (release, ready) = oneshot::channel();

    {
        let pending = settle_shutdown_cleanups(
            [
                async {
                    order.borrow_mut().push("search");
                    ready.await.unwrap();
                    Err("search close refused".into())
                }
                .boxed_local(),
                async {
                    order.borrow_mut().push("ledger");
                    close_ledger()
                }
                .boxed_local(),
                async {
                    order.borrow_mut().push("registry");
                    Ok(())
                }
                .boxed_local(),
            ],
            &mut error,
            &logger,
        );
        let mut pending = std::pin::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        assert_eq!(*order.borrow(), ["search"]);
        release.send(()).unwrap();
        pending.await;
    }

    assert_eq!(*order.borrow(), ["search", "ledger", "registry"]);
    assert_eq!(error.unwrap().to_string(), "search close refused");
    assert_eq!(
        *logger.0.borrow(),
        [
            "server: shutdown cleanup error: search close refused",
            "server: shutdown cleanup error: ledger close refused",
        ]
    );
}

#[tokio::test]
async fn starts_recovery_draining_only_after_command_producers_settle() {
    let order = RefCell::new(Vec::new());
    let logger = Warnings::default();
    let mut error = None;
    let (release, ready) = oneshot::channel();
    {
        let pending = BackgroundDrain {
            commands: async {
                order.borrow_mut().push("commands");
                ready.await.unwrap();
                order.borrow_mut().push("commands settled");
                Ok(())
            }
            .boxed_local(),
            recovery: async {
                order.borrow_mut().push("recovery");
                Ok(())
            }
            .boxed_local(),
            artifacts: std::future::ready(Ok(())).boxed_local(),
        }
        .wait(SHUTDOWN_TIMEOUT, &mut error, &logger);
        let mut pending = std::pin::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
        assert_eq!(*order.borrow(), ["commands"]);
        release.send(()).unwrap();
        pending.await.unwrap();
    }
    assert_eq!(
        *order.borrow(),
        ["commands", "commands settled", "recovery"]
    );
    assert!(error.is_none());
}

struct HeldMetadataWrite {
    entered: RefCell<Option<oneshot::Sender<()>>>,
    release: RefCell<Option<oneshot::Receiver<()>>>,
}

#[async_trait(?Send)]
impl MetadataWriter for HeldMetadataWrite {
    async fn write(&self, _: &Path, _: &MetadataSnapshot) -> ExecutorResult<()> {
        self.entered.borrow_mut().take().unwrap().send(()).unwrap();
        let release = self.release.borrow_mut().take().unwrap();
        release.await.unwrap();
        Ok(())
    }
}

async fn metadata_with_writer(root: &Path, writer: HeldMetadataWrite) -> Rc<MetadataIndex> {
    let registry = ChatRegistry::open(root).await.unwrap();
    let ledger = Rc::new(
        TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap(),
    );
    let metadata = MetadataIndex::open(
        registry,
        Rc::new(LedgerMetadataSource::new(ledger)),
        MetadataIndexOptions {
            path: Some(root.join("chat-metadata.json")),
            writer: Rc::new(writer),
            ..Default::default()
        },
    )
    .await;
    metadata.close().await;
    metadata
}

async fn assert_metadata_close_budget(close_release_at: Option<Duration>) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (write_signal, mut write_entered) = oneshot::channel();
            let (write_release, writer_can_finish) = oneshot::channel();
            let metadata = metadata_with_writer(
                root.path(),
                HeldMetadataWrite {
                    entered: RefCell::new(Some(write_signal)),
                    release: RefCell::new(Some(writer_can_finish)),
                },
            )
            .await;
            let (close_release, finish_close) = oneshot::channel();
            let close = tokio::task::spawn_local(async { finish_close.await.unwrap() });
            let progress = Rc::new(ShutdownFlushProgress::new(
                ShutdownFlushPhase::JoiningMetadataClose,
            ));
            let logger = Warnings::default();
            let mut flushes = Vec::new();
            let mut close_release = Some(close_release);
            let budget = Duration::from_secs(4);
            let error = {
                let flush = flush_metadata_on_shutdown(
                    &metadata,
                    close,
                    progress,
                    &mut flushes,
                    budget,
                    &logger,
                );
                let mut flush = std::pin::pin!(flush);
                assert!(futures::poll!(&mut flush).is_pending());
                if let Some(delay) = close_release_at {
                    time::advance(delay).await;
                    close_release.take().unwrap().send(()).unwrap();
                    tokio::select! {
                        result = &mut flush => panic!("metadata ended before reaching the writer: {result:?}"),
                        entered = &mut write_entered => entered.unwrap(),
                    }
                } else {
                    time::advance(budget + Duration::from_millis(10)).await;
                }
                time::timeout(Duration::from_secs(2), flush)
                    .await
                    .expect("metadata incorrectly received a fresh budget after close")
                    .unwrap_err()
            };
            let phase = if let Some(release) = close_release {
                release.send(()).unwrap();
                time::timeout(budget, write_entered).await.unwrap().unwrap();
                "joining metadata close and repair"
            } else {
                "writing the final snapshot"
            };
            assert_eq!(error.to_string(), format!("server: metadata drain timed out ({phase})"));
            assert_eq!(flushes.len(), 1);
            assert!(!flushes[0].is_finished());
            write_release.send(()).unwrap();
            flushes.pop().unwrap().await.unwrap().unwrap();

            let warnings = logger.0.borrow();
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("store=metadata"));
            assert!(warnings[0].contains(&format!("phase=\"{phase}\"")));
            assert!(warnings[0].contains("retained=true"));
            if close_release_at.is_some() {
                assert!(warnings[0].contains("stage=writer_wait"));
                assert!(warnings[0].contains("close=joined close_wait_ms=3000 flush_budget_ms=1000"));
            } else {
                assert!(warnings[0].contains("close=elapsed"));
                assert!(warnings[0].ends_with("flush_budget_ms=0"));
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn metadata_final_snapshot_uses_what_remains_of_the_close_deadline() {
    assert_metadata_close_budget(Some(Duration::from_secs(3))).await;
}

#[tokio::test(start_paused = true)]
async fn metadata_close_timeout_is_not_mislabeled_as_a_final_snapshot_wait() {
    assert_metadata_close_budget(None).await;
}

#[tokio::test(start_paused = true)]
async fn elapsed_metadata_close_stays_fatal_when_the_flush_is_ready() {
    LocalSet::new()
        .run_until(async {
            tokio::task::spawn_local(async {
                let root = tempfile::tempdir().unwrap();
                let (write_signal, write_entered) = oneshot::channel();
                let (write_release, writer_can_finish) = oneshot::channel();
                write_release.send(()).unwrap();
                let metadata = metadata_with_writer(
                    root.path(),
                    HeldMetadataWrite {
                        entered: RefCell::new(Some(write_signal)),
                        release: RefCell::new(Some(writer_can_finish)),
                    },
                )
                .await;
                let (close_release, finish_close) = oneshot::channel();
                let (close_signal, close_finished) = oneshot::channel();
                let close = tokio::task::spawn_local(async move {
                    finish_close.await.unwrap();
                    close_signal.send(()).unwrap();
                });
                let progress = Rc::new(ShutdownFlushProgress::new(
                    ShutdownFlushPhase::JoiningMetadataClose,
                ));
                let logger = Warnings::default();
                let mut flushes = Vec::new();
                let budget = Duration::from_secs(4);
                let error = {
                    let mut flush = std::pin::pin!(flush_metadata_on_shutdown(
                        &metadata,
                        close,
                        progress.clone(),
                        &mut flushes,
                        budget,
                        &logger,
                    ));
                    assert!(futures::poll!(&mut flush).is_pending());
                    time::sleep(budget + Duration::from_millis(10)).await;
                    let poll_after_close_elapsed = std::future::poll_fn(|cx| {
                        for _ in 0..256 {
                            let Poll::Ready(permit) = coop::poll_proceed(cx) else {
                                panic!("expected one remaining cooperative permit");
                            };
                            if !coop::has_budget_remaining() {
                                drop(permit);
                                return Poll::Ready(flush.as_mut().poll(cx));
                            }
                            permit.made_progress();
                        }
                        panic!("expected a bounded cooperative budget");
                    })
                    .await;
                    assert!(poll_after_close_elapsed.is_pending());
                    assert!(logger.0.borrow().is_empty());
                    time::timeout(budget, write_entered).await.unwrap().unwrap();
                    assert_eq!(progress.sample(time::Instant::now()).stage, "result_ready");
                    time::timeout(budget, flush).await.unwrap().unwrap_err()
                };
                close_release.send(()).unwrap();
                close_finished.await.unwrap();
                assert_eq!(
                    error.to_string(),
                    "server: metadata drain timed out (joining metadata close and repair)"
                );
                assert!(flushes.is_empty());
                let warnings = logger.0.borrow();
                assert_eq!(warnings.len(), 1);
                assert!(warnings[0].starts_with(
                    "server: final snapshot timeout: store=metadata phase=\"joining metadata close and repair\" writer_phase=\"writing the final snapshot\" stage=result_ready "
                ));
                assert!(warnings[0].contains(" retained=false close=elapsed "));
                assert!(warnings[0].ends_with(" flush_budget_ms=0"));
            })
            .await
            .unwrap();
        })
        .await;
}
