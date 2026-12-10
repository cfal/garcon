use std::{future::Future, panic::AssertUnwindSafe, path::Path, sync::mpsc::SyncSender};

use garcon_base::workspace_lease::{
    WORKSPACE_LOCK_NAME, WorkspaceLeaseOptions, acquire_workspace_lease,
};
use garcon_contract::ticket_commands::parse_http_ticket_mutation_request;
use garcon_stores::tickets::contracts::{TicketPrincipal, derive_ticket_caller};
use tokio::runtime::Builder;

use super::*;
use crate::server::{ControllerResources, bind_listener};

struct HeldCommit {
    entered: oneshot::Receiver<()>,
    release: SyncSender<()>,
}

fn held_commit() -> (TicketStoreOptions, HeldCommit) {
    let (entered, hold) = oneshot::channel();
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let entered = Cell::new(Some(entered));
    (
        TicketStoreOptions {
            before_commit: Some(Box::new(move || {
                entered.take().unwrap().send(()).unwrap();
                released
                    .recv_timeout(WAIT)
                    .map_err(Box::<dyn std::error::Error>::from)?;
                Ok(())
            })),
            ..Default::default()
        },
        HeldCommit {
            entered: hold,
            release,
        },
    )
}

fn check_lease_when_worker_seals(
    sealed: impl Future<Output = ()> + Send + 'static,
    workspace: PathBuf,
    release: SyncSender<()>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async { timeout(WAIT, sealed).await.unwrap() });
        let held = workspace.join(WORKSPACE_LOCK_NAME).is_dir();
        release.send(()).unwrap();
        assert!(
            held,
            "workspace lease released while its ticket worker was held"
        );
    })
}

async fn assert_joined(workspace: &Path) {
    let db = rusqlite::Connection::open(workspace.join("tickets.sqlite")).unwrap();
    let receipts: u32 = db
        .query_row("SELECT count(*) FROM ticket_operations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(
        receipts, 1,
        "owner dropped before its held ticket committed"
    );
    drop(db);
    acquire_workspace_lease(workspace, WorkspaceLeaseOptions::default())
        .await
        .unwrap()
        .release()
        .await
        .unwrap();
}

fn request(store_id: &Value) -> Value {
    json!({
        "requestId":"00000000-0000-4000-8000-000000000001",
        "expectedStoreId":store_id,
        "payload":{"action":"create","input":{"title":"Held on drop","project":"sample"}},
    })
}

#[tokio::test]
async fn controller_drop_joins_held_ticket_worker_before_releasing_lease() {
    use super::super::super::ticket_exchange;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let workspace = PathBuf::from(&options.workspace_dir);
            let (ticket_store, hold) = held_commit();
            let controller = Controller::start_with_test_hooks(
                options,
                None,
                ControllerTestHooks {
                    ticket_store,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let address = controller.address;
            let boot = ticket_exchange(address, "GET", "/tickets/bootstrap", "").await;
            let boot = garcon_js::json::parse(boot.split_once("\r\n\r\n").unwrap().1).unwrap();
            let body = request(&boot["storeId"]).to_string();
            let write = tokio::task::spawn_local(async move {
                ticket_exchange(address, "POST", "/tickets/mutate", &body).await
            });
            timeout(WAIT, hold.entered).await.unwrap().unwrap();
            let sealed = controller
                .resources
                .tickets
                .as_ref()
                .unwrap()
                .seal_observer_for_test();
            let witness = check_lease_when_worker_seals(sealed, workspace.clone(), hold.release);
            drop(controller);
            witness.join().unwrap();
            assert_joined(&workspace).await;
            write.abort();
            let _ = write.await;
        })
        .await;
}

#[tokio::test]
async fn dropping_startup_joins_held_ticket_worker_before_releasing_lease() {
    assert_startup_drop_order(false).await;
}

#[tokio::test]
async fn unwinding_startup_joins_held_ticket_worker_before_releasing_lease() {
    assert_startup_drop_order(true).await;
}

async fn assert_startup_drop_order(unwind: bool) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let workspace = PathBuf::from(&options.workspace_dir);
            tokio::fs::create_dir_all(&workspace).await.unwrap();
            crate::workspace_version::open_workspace(&workspace)
                .await
                .unwrap();
            let (store, hold) = held_commit();
            let (runtime, owner) = prepare_tickets_with_options(&workspace, store)
                .await
                .bind(
                TicketServiceOptions {
                    chat_exists: Rc::new(|_| false),
                    commands_enabled: Rc::new(|| true),
                    on_invalidated: None,
                    clock: Rc::new(garcon_js::SystemClock),
                },
            )
            .into_owned();
            let sealed = owner.seal_observer_for_test();
            let mut resources = ControllerResources::default();
            resources.tickets.replace(owner);
            let (entered, binding) = oneshot::channel();
            let (fail, failed) = oneshot::channel();
            let mut start = Box::pin(
                AssertUnwindSafe(Controller::start_with_resources(
                    options,
                    async move |_| {
                        entered.send(()).unwrap();
                        failed.await.unwrap();
                        panic!("synthetic controller startup unwind");
                    },
                    resources,
                    Rc::new(garcon_base::log::create_logger("test")),
                    bind_listener,
                ))
                .catch_unwind(),
            );
            let premature = timeout(WAIT, async {
                tokio::select! {
                    biased;
                    result = &mut start => Some(result),
                    result = binding => if result.is_ok() { None } else { Some(start.as_mut().await) },
                }
            })
            .await
            .expect("controller stalled before the startup hold");
            if let Some(result) = premature {
                match result {
                    Ok(Err(error)) => panic!("controller failed before the startup hold: {error}"),
                    Ok(Ok(_)) => panic!("controller started without reaching the startup hold"),
                    Err(_) => panic!("controller unwound before reaching the startup hold"),
                }
            }

            let write = tokio::task::spawn_local(async move {
                let service = runtime.service().unwrap();
                let input = request(&json!(service.store_id()));
                service
                    .execute_http(
                        parse_http_ticket_mutation_request(&input).unwrap(),
                        derive_ticket_caller(TicketPrincipal::Local, None).unwrap(),
                        &CancellationToken::new(),
                        || Ok(()),
                    )
                    .await
            });
            timeout(WAIT, hold.entered).await.unwrap().unwrap();
            let witness = check_lease_when_worker_seals(sealed, workspace.clone(), hold.release);
            if unwind {
                fail.send(()).unwrap();
                assert!(timeout(WAIT, start).await.unwrap().is_err());
            } else {
                drop(start);
            }
            witness.join().unwrap();
            assert_joined(&workspace).await;
            assert!(timeout(WAIT, write).await.unwrap().unwrap().is_ok());
        })
        .await;
}
