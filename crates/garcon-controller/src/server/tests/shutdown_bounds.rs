use std::{cell::Cell, rc::Rc, time::Duration};

use garcon_contract::chat_id::ChatId;
use tokio::{sync::oneshot, task::LocalSet, time::timeout};

use super::{SHUTDOWN_TIMEOUT, start_with_chats};

#[tokio::test]
async fn returns_earlier_failures_after_running_later_drain_phases() {
    const CHAT: &str = "1787000000000001";

    LocalSet::new()
        .run_until(async {
            let (_root, _workspace, local, controller) = start_with_chats(&[CHAT]).await;
            let controller = controller.with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            let support = controller
                .chats()
                .execution
                .session_commands
                .support
                .clone();
            let lock = support.chat_mutation_lock.clone();
            let (entered, held) = oneshot::channel();
            // Holds the chat lock for the rest of the test, so the admitted write never settles.
            let holder = tokio::task::spawn_local(async move {
                lock.run_exclusive(
                    &format!("chat:{CHAT}"),
                    || async {
                        entered.send(()).unwrap();
                        std::future::pending::<()>().await;
                    },
                    None,
                )
                .await
                .unwrap();
            });
            held.await.unwrap();
            let chat = ChatId::parse_str(CHAT).unwrap();
            let finished = Rc::new(Cell::new(false));
            let marked = finished.clone();
            let reply = support.with_chat_mutation_locks(
                std::slice::from_ref(&chat),
                move |_| async move {
                    marked.set(true);
                    Ok(())
                },
            );
            // Polls the reply once, which admits the write, then drops it as a disconnected requester does.
            tokio::select! {
                biased;
                _ = reply => unreachable!("the chat lock is held"),
                () = std::future::ready(()) => {}
            }

            // Records every resource the shutdown closes, in order.
            let closed = controller.resources.test.closed.clone();
            let error = timeout(Duration::from_secs(30), controller.shutdown())
                .await
                .expect("the bounded drain ends the wait")
                .unwrap_err();

            assert_eq!(
                error.to_string(),
                "server: shutdown background phases timed out"
            );
            assert!(!finished.get());
            assert_eq!(
                local.0.get(),
                1,
                "Local was not disposed after the failed drain phase"
            );
            let closed = closed.borrow();
            for later in ["chats", "boards"] {
                assert!(
                    closed.contains(&later),
                    "{later} was not closed after the failed drain phase: {closed:?}"
                );
            }
            drop(holder);
        })
        .await;
}
