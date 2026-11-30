use std::cell::RefCell;

use futures::FutureExt;
use tokio::sync::oneshot;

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
