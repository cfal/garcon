use std::{
    cell::{Cell, RefCell},
    io,
    path::Path,
    rc::Rc,
    time::Duration,
};

use garcon_base::{
    json_file_store::testing::{fail_directory_sync, hold_rename},
    log::Logger,
    workspace_lease::{AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease},
};
use garcon_contract::chat_id::ChatId;
use garcon_ledger::store::InitializeViewInput;
use tokio::{
    sync::{Notify, oneshot},
    task::LocalSet,
    time::{Instant, timeout},
};

use super::{
    Controller, ControllerResources, SHUTDOWN_TIMEOUT, add_controller_chat, bind_listener, config,
    hold_metadata_repair, start_with_chats,
};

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
            tokio::select! {
                biased;
                _ = reply => unreachable!("the chat lock is held"),
                () = std::future::ready(()) => {}
            }

            let closed = controller.closed();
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
                local.disposal_count(),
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

const SNAPSHOT_WARNING: &str = "server: final snapshot timeout: ";
const WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct SnapshotWarnings {
    lines: RefCell<Vec<String>>,
    reported: Notify,
}

impl Logger for SnapshotWarnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        if let Some(fields) = message.strip_prefix(SNAPSHOT_WARNING) {
            self.lines.borrow_mut().push(fields.to_owned());
            self.reported.notify_one();
        }
    }
    fn error(&self, _: &str) {}
}

async fn snapshot_controller(root: &Path, logger: Rc<SnapshotWarnings>) -> Controller {
    Controller::start_with_resources(
        config(root),
        async |_| Ok(None),
        ControllerResources::default(),
        logger,
        bind_listener,
    )
    .await
    .unwrap()
}

async fn assert_final_snapshot_timeout(file: &str, store: &str, error: &str) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let logger = Rc::new(SnapshotWarnings::default());
            let controller = snapshot_controller(root.path(), logger.clone())
                .await
                .with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            let workspace = controller.lease.workspace_dir().to_owned();
            let rename = hold_rename(&workspace.join(file), 0);
            let shutdown_started = Instant::now();
            let mut shutdown = tokio::task::spawn_local(controller.shutdown());
            tokio::select! {
                result = &mut shutdown => panic!("shutdown completed before the final rename: {result:?}"),
                entered = timeout(WAIT, rename.entered) => entered.unwrap().unwrap(),
            }
            assert!(logger.lines.borrow().is_empty());
            tokio::time::pause();
            tokio::time::advance(SHUTDOWN_TIMEOUT + Duration::from_millis(10)).await;
            tokio::time::resume();
            timeout(WAIT, logger.reported.notified()).await.unwrap();
            let warning_received = Instant::now();

            let options = || WorkspaceLeaseOptions { retries: Some(0), ..Default::default() };
            assert!(!shutdown.is_finished());
            assert!(matches!(
                acquire_workspace_lease(&workspace, options()).await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));
            rename.release.send(Ok(())).unwrap();
            let actual = timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap_err();
            assert_eq!(actual.to_string(), error);
            acquire_workspace_lease(&workspace, options()).await.unwrap().release().await.unwrap();

            let lines = logger.lines.borrow();
            assert_eq!(lines.len(), 1);
            let prefix = format!(
                "store={store} phase=\"writing the final snapshot\" writer_phase=\"writing the final snapshot\" stage=rename_wait "
            );
            let fields = lines[0].strip_prefix(&prefix).unwrap();
            let mut fields = fields.split_ascii_whitespace();
            let [stage_ms, final_ms, budget_ms, observed_ms] =
                ["stage_ms=", "final_ms=", "budget_ms=", "observed_ms="].map(|name| {
                    fields.next().unwrap().strip_prefix(name).unwrap().parse::<u128>().unwrap()
                });
            assert_eq!(budget_ms, SHUTDOWN_TIMEOUT.as_millis());
            assert!(observed_ms >= budget_ms);
            assert!(stage_ms > 0 && stage_ms <= final_ms && final_ms <= observed_ms);
            assert!(observed_ms <= warning_received.duration_since(shutdown_started).as_millis());
            assert_eq!(fields.next(), Some("retained=true"));
            if store == "metadata" {
                assert_eq!(fields.next(), Some("close=joined"));
                let [close_wait_ms, flush_budget_ms] =
                    ["close_wait_ms=", "flush_budget_ms="].map(|name| {
                        fields.next().unwrap().strip_prefix(name).unwrap().parse::<u128>().unwrap()
                    });
                assert!(close_wait_ms <= observed_ms - final_ms);
                assert!(flush_budget_ms <= budget_ms.saturating_sub(close_wait_ms));
            }
            assert_eq!(fields.next(), None);
        })
        .await;
}

#[tokio::test]
async fn registry_final_snapshot_timeout_names_the_held_stage_and_keeps_the_lease() {
    assert_final_snapshot_timeout(
        "chats.json",
        "registry",
        "server: chat registry drain timed out (writing the final snapshot)",
    )
    .await;
}

#[tokio::test]
async fn metadata_final_snapshot_timeout_names_the_held_stage_and_keeps_the_lease() {
    assert_final_snapshot_timeout(
        "chat-metadata.json",
        "metadata",
        "server: metadata drain timed out (writing the final snapshot)",
    )
    .await;
}

#[tokio::test]
async fn elapsed_metadata_close_retains_the_final_snapshot_and_keeps_the_lease() {
    const CHAT: &str = "1787000000000002";

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let logger = Rc::new(SnapshotWarnings::default());
            let controller = snapshot_controller(root.path(), logger.clone()).await;
            add_controller_chat(&controller, CHAT);
            {
                let store = &controller.chats().execution.start_commands.transcript_store;
                let key = store.capture_chat_key(CHAT).unwrap();
                let _pin = store.ensure_open_pinned(&key).await.unwrap();
                store
                    .initialize_current_view(
                        CHAT,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
            }
            controller.shutdown().await.unwrap();

            let mut repair = hold_metadata_repair(root.path()).await;
            let controller = snapshot_controller(root.path(), logger.clone())
                .await
                .with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
            timeout(WAIT, repair.entered())
                .await
                .expect("startup metadata repair did not reach its gate");
            let mut open = {
                let store = &controller.chats().execution.start_commands.transcript_store;
                store
                    .evict_if_idle(&store.capture_chat_key(CHAT).unwrap())
                    .await
                    .unwrap();
                store.hold_next_cold_open_for_test(CHAT).unwrap()
            };
            repair.release();
            timeout(WAIT, open.entered())
                .await
                .expect("startup metadata repair did not reach the cold ledger open")
                .unwrap();
            let workspace = controller.lease.workspace_dir().to_owned();
            let rename = hold_rename(&workspace.join("chat-metadata.json"), 0);
            let closed = controller.closed();
            let mut shutdown = tokio::task::spawn_local(controller.shutdown());
            tokio::select! {
                result = &mut shutdown => panic!("shutdown completed before the final metadata rename: {result:?}"),
                entered = timeout(WAIT, rename.entered) => entered.unwrap().unwrap(),
            }
            {
                let lines = logger.lines.borrow();
                assert_eq!(lines.len(), 1);
                let fields = lines[0]
                    .strip_prefix("store=metadata phase=\"joining metadata close and repair\" ")
                    .unwrap();
                assert!(fields.contains(" retained=true close=elapsed "), "{fields}");
                assert!(fields.ends_with(" flush_budget_ms=0"), "{fields}");
            }

            let options = || WorkspaceLeaseOptions { retries: Some(0), ..Default::default() };
            open.release();
            timeout(WAIT, async {
                while !closed.borrow().contains(&"tickets") {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("shutdown did not reach the phase before settling retained flushes");
            assert!(
                timeout(Duration::from_secs(1), &mut shutdown).await.is_err(),
                "shutdown finished while the retained final snapshot was held"
            );
            assert!(matches!(
                acquire_workspace_lease(&workspace, options()).await,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));
            rename.release.send(Ok(())).unwrap();
            let error = timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap_err();
            assert_eq!(error.to_string(), "server: shutdown background phases timed out");
            acquire_workspace_lease(&workspace, options()).await.unwrap().release().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn final_snapshot_timeout_warning_is_absent_on_success_and_completed_write_errors() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let logger = Rc::new(SnapshotWarnings::default());
            let controller = snapshot_controller(root.path(), logger.clone()).await;
            controller.shutdown().await.unwrap();
            assert!(logger.lines.borrow().is_empty());

            let controller = snapshot_controller(root.path(), logger.clone()).await;
            let path = controller.lease.workspace_dir().to_owned();
            let rename = hold_rename(&path.join("chats.json"), 0);
            let mut shutdown = tokio::task::spawn_local(controller.shutdown());
            tokio::select! {
                result = &mut shutdown => panic!("shutdown completed before the final rename: {result:?}"),
                entered = timeout(WAIT, rename.entered) => entered.unwrap().unwrap(),
            }
            rename.release.send(Err(io::Error::other("Synthetic rename refusal"))).unwrap();
            let error = timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap_err();
            assert!(error.to_string().contains("Synthetic rename refusal"));
            assert!(logger.lines.borrow().is_empty());

            let controller = snapshot_controller(root.path(), logger.clone()).await;
            let path = controller.lease.workspace_dir().to_owned();
            let _failure = fail_directory_sync(&path);
            let error = controller.shutdown().await.unwrap_err();
            assert!(error.to_string().contains("could not confirm directory durability"));
            assert!(logger.lines.borrow().is_empty());
        })
        .await;
}
