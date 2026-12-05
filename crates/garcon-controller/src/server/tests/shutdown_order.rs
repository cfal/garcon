use std::{cell::Cell, future::pending, panic::AssertUnwindSafe, path::Path, rc::Rc};

use futures::FutureExt;
use garcon_base::workspace_lease::{
    AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease,
};
use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::oneshot,
    task::LocalSet,
    time::timeout,
};

use super::{
    Controller, ControllerResources, Subscription, TEST_SHUTDOWN_TIMEOUT, build_server_runtime,
    cli_endpoint, config, create_logger, workspace_write_shutdown::start_with_http_chats,
};

#[tokio::test]
async fn shutdown_joins_the_private_cli_request_before_closing_stores() {
    LocalSet::new()
        .run_until(async {
            let (root, _, mut controller) = start_with_http_chats(&[]).await;
            let endpoint = cli_endpoint(Path::new(&config(root.path()).config_dir)).await;
            let mut client = BufReader::new(endpoint.connect(None).await.unwrap().stream);
            client.write_all(format!(
                "POST /api/v1/tickets/mutate HTTP/1.1\r\nHost: localhost\r\n{CLI_SERVER_INSTANCE_HEADER}: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n",
                controller.instance_id,
            ).as_bytes()).await.unwrap();
            let mut response = String::new();
            timeout(TEST_SHUTDOWN_TIMEOUT, async {
                client.read_line(&mut response).await.unwrap();
                client.read_line(&mut response).await.unwrap();
            }).await.unwrap();
            assert_eq!(response, "HTTP/1.1 100 Continue\r\n\r\n");

            // Hold the real CLI listener's stop signal through public shutdown entry.
            let cli_stop = std::mem::take(&mut controller.cli_stop);
            let http_stop = controller.listener.stop.clone();
            let closed = controller.resources.closed.clone();
            let (shutdown, ()) = timeout(TEST_SHUTDOWN_TIMEOUT, async {
                tokio::join!(controller.shutdown(), async {
                    http_stop.cancelled().await;
                    loop {
                        {
                            let closed = closed.borrow();
                            assert!(!closed.contains(&"tickets"), "tickets closed under an in-flight private CLI request");
                            if closed.contains(&"cli listener drain") { break; }
                        }
                        tokio::task::yield_now().await;
                    }
                    let mut rest = String::new();
                    {
                        let mut reply = std::pin::pin!(client.read_to_string(&mut rest));
                        assert!(futures::poll!(&mut reply).is_pending());
                        cli_stop.cancel();
                        // The existing connection shutdown cancels the unfinished request.
                        let _ = reply.await;
                    }
                    assert!(rest.is_empty(), "unexpected final response: {rest}");
                })
            }).await.unwrap();
            shutdown.unwrap();
            assert!(!endpoint.is_present().await.unwrap());
            let closed = closed.borrow();
            let at = |name| closed.iter().position(|phase| *phase == name).unwrap();
            for phase in ["workspace writes drain", "features", "tickets"] {
                assert!(at("cli listener") < at(phase), "{phase} preceded private CLI join: {closed:?}");
            }
        })
        .await;
}

fn check_lease_on_drop(resources: &mut ControllerResources, path: &Path) -> Rc<Cell<Option<bool>>> {
    let refused = Rc::new(Cell::new(None));
    let result = refused.clone();
    let path = path.to_owned();
    resources._last_drop_probe = Some(Subscription::new(move || {
        result.set(Some(
            std::thread::spawn(move || {
                build_server_runtime()
                    .unwrap()
                    .block_on(LocalSet::new().run_until(async {
                        // Run the production retry policy without holding the
                        // dropping thread until its lease could go stale.
                        tokio::time::pause();
                        match acquire_workspace_lease(path, WorkspaceLeaseOptions::default()).await
                        {
                            Err(AcquireWorkspaceLeaseError::InUse(_)) => true,
                            Ok(lease) => {
                                lease.release().await.unwrap();
                                false
                            }
                            Err(error) => panic!("unexpected lease result: {error}"),
                        }
                    }))
            })
            .join()
            .unwrap(),
        ));
    }));
    refused
}

async fn assert_claim_after_drop(refused: Rc<Cell<Option<bool>>>, workspace: &Path) {
    assert_eq!(
        refused.get(),
        Some(true),
        "second claimant acquired the workspace during resource drop"
    );
    // A Windows heartbeat may still have the deleted lock directory open.
    acquire_workspace_lease(workspace, WorkspaceLeaseOptions::default())
        .await
        .unwrap()
        .release()
        .await
        .unwrap();
}

#[tokio::test]
async fn dropping_the_controller_keeps_the_lease_through_resource_drop() {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, mut controller) = start_with_http_chats(&[]).await;
            let refused = check_lease_on_drop(&mut controller.resources, &workspace);
            drop(controller);
            assert_claim_after_drop(refused, &workspace).await;
        })
        .await;
}

#[tokio::test]
async fn cancelling_startup_keeps_the_lease_through_resource_drop() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path());
            let workspace = Path::new(&config.workspace_dir).to_owned();
            let mut resources = ControllerResources::default();
            let refused = check_lease_on_drop(&mut resources, &workspace);
            let (binding, entered) = oneshot::channel();
            let mut startup = Box::pin(Controller::start_with_resources(
                config,
                async |_| Ok(None),
                resources,
                Rc::new(create_logger("server")),
                async move |_| {
                    binding.send(()).unwrap();
                    pending().await
                },
            ));
            timeout(TEST_SHUTDOWN_TIMEOUT, async {
                tokio::select! {
                    _ = &mut startup => panic!("startup returned before the held bind"),
                    result = entered => result.unwrap(),
                }
            })
            .await
            .unwrap();
            drop(startup);
            assert_claim_after_drop(refused, &workspace).await;
        })
        .await;
}

#[tokio::test]
async fn unwinding_startup_keeps_the_lease_through_resource_drop() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path());
            let workspace = Path::new(&config.workspace_dir).to_owned();
            let mut resources = ControllerResources::default();
            let refused = check_lease_on_drop(&mut resources, &workspace);
            let startup = AssertUnwindSafe(Controller::start_with_resources(
                config,
                async |_| Ok(None),
                resources,
                Rc::new(create_logger("server")),
                async |_| panic!("synthetic panic at listener bind"),
            ));
            let result = timeout(TEST_SHUTDOWN_TIMEOUT, startup.catch_unwind())
                .await
                .expect("startup did not reach bind");
            let Err(panic) = result else {
                panic!("startup returned before the bind panic");
            };
            assert_eq!(
                panic.downcast_ref::<&str>(),
                Some(&"synthetic panic at listener bind")
            );
            assert_claim_after_drop(refused, &workspace).await;
        })
        .await;
}
