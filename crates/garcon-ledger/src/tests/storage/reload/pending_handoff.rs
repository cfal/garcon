use std::task::Poll;

use super::*;

const PENDING_MESSAGE: &str = "Wait for the agent handoff to finish before reloading.";

fn assert_pending_handoff_refusal(result: LedgerResult<TranscriptView>) {
    let Err(error) = result else {
        panic!("reload cut over during a pending handoff");
    };
    let error = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(
        (error.code, error.status, error.retryable),
        (ErrorCode::CHAT_RUNNING, 409, true)
    );
    assert_eq!(error.to_string(), PENDING_MESSAGE);
}

fn assert_session_not_found(result: LedgerResult<TranscriptView>) {
    let Err(error) = result else {
        panic!("a missing chat was reloaded");
    };
    let error = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(
        (error.code, error.status, error.retryable),
        (ErrorCode::SESSION_NOT_FOUND, 404, false)
    );
}

async fn assert_chat_untouched(f: &Fixture, producer: &Rc<ProducerLease>, before: &str) {
    assert!(!producer.closed());
    assert_eq!(f.current_view_id().await.as_str(), SOURCE);
    assert_eq!(snapshot(&f.store).await, before);
    assert_eq!(
        (
            f.registry.flushes.get(),
            f.registry.clears.get(),
            f.history.loads.get(),
            f.reopened.get(),
            f.execution.released.get()
        ),
        (0, 0, 0, 0, 0)
    );
}

#[must_use = "dropping the hold releases the chat lock"]
struct HeldLock {
    release: Option<oneshot::Sender<()>>,
    holder: tokio::task::JoinHandle<()>,
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        drop(self.release.take());
    }
}

impl HeldLock {
    async fn release(mut self) {
        drop(self.release.take());
        timeout(Duration::from_secs(5), &mut self.holder)
            .await
            .expect("the chat lock was not released")
            .unwrap();
    }
}

async fn hold_chat_lock(f: &Fixture) -> HeldLock {
    let lock = f.mutation_lock.clone();
    let key = format!("chat:{CHAT}");
    let (entered, holding) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let holder = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &key,
            || async move {
                entered.send(()).unwrap();
                let _ = held.await;
            },
            None,
        )
        .await
        .unwrap();
    });
    timeout(Duration::from_secs(5), holding)
        .await
        .expect("the chat lock was not held")
        .unwrap();
    HeldLock {
        release: Some(release),
        holder,
    }
}

async fn reload_settling_after(
    f: &Fixture,
    while_waiting: impl FnOnce(),
) -> LedgerResult<TranscriptView> {
    let (adopted, settled) = oneshot::channel();
    f.adoption.settled.replace(Some(adopted));
    let held = hold_chat_lock(f).await;
    let reloading = tokio::task::spawn_local({
        let reload = f.reload.clone();
        async move {
            reload
                .reload(CHAT, TranscriptReloadOptions::default())
                .await
        }
    });
    timeout(Duration::from_secs(5), settled)
        .await
        .expect("reload did not reach the chat lock")
        .unwrap();
    while_waiting();
    held.release().await;
    timeout(Duration::from_secs(5), reloading)
        .await
        .expect("reload did not settle after the lock was released")
        .unwrap()
}

#[tokio::test]
async fn refuses_a_pending_handoff_before_adoption_and_the_chat_lock() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            let producer = f.ledger.open_producer(CHAT, "shell").unwrap();
            let before = snapshot(&f.store).await;
            f.transferring.set(true);
            f.pin.take();
            let held = hold_chat_lock(&f).await;
            let reload = f.reload.reload(CHAT, TranscriptReloadOptions::default());
            tokio::pin!(reload);
            let Poll::Ready(result) = futures::poll!(reload.as_mut()) else {
                held.release().await;
                panic!("a pending reload waited for the chat lock");
            };
            assert_pending_handoff_refusal(result);
            assert_eq!(f.adoption.ensured.get(), 0);
            assert_chat_untouched(&f, &producer, &before).await;
            held.release().await;
        })
        .await;
}

#[tokio::test]
async fn refuses_a_handoff_decided_while_reload_waits_for_the_chat_lock() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            let producer = f.ledger.open_producer(CHAT, "shell").unwrap();
            let before = snapshot(&f.store).await;
            f.pin.take();
            let decided = reload_settling_after(&f, || f.transferring.set(true)).await;
            assert_pending_handoff_refusal(decided);
            assert_eq!(f.adoption.ensured.get(), 1);
            assert_chat_untouched(&f, &producer, &before).await;
            f.transferring.set(false);
            let removed = reload_settling_after(&f, || {
                f.transferring.set(true);
                f.registry.hidden.set(true);
            })
            .await;
            assert_session_not_found(removed);
            assert_eq!(f.adoption.ensured.get(), 2);
            assert_chat_untouched(&f, &producer, &before).await;
            f.transferring.set(false);
            f.registry.hidden.set(false);
            let reloaded = f
                .reload
                .reload(CHAT, TranscriptReloadOptions::default())
                .await
                .unwrap();
            assert_eq!(reloaded.view_id.as_str(), REPLACEMENT);
            assert_eq!(
                (
                    f.history.loads.get(),
                    f.reopened.get(),
                    f.execution.released.get()
                ),
                (1, 1, 1)
            );
        })
        .await;
}

#[tokio::test]
async fn an_unknown_chat_still_reports_session_not_found_while_pending() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            f.transferring.set(true);
            let missing = f
                .reload
                .reload("synthetic-unknown-chat", TranscriptReloadOptions::default())
                .await;
            assert_session_not_found(missing);
            assert_eq!(f.adoption.ensured.get(), 0);
            assert_pending_handoff_refusal(
                f.reload
                    .reload(CHAT, TranscriptReloadOptions::default())
                    .await,
            );
        })
        .await;
}
