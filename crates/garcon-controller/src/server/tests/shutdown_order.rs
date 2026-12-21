use std::{
    cell::{Cell, RefCell},
    future::pending,
    panic::AssertUnwindSafe,
    path::Path,
    rc::Rc,
};

use futures::FutureExt;
use garcon_base::workspace_lease::{
    AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease,
};
use garcon_contract::{error_codes::ErrorCode, server_runtime::CLI_SERVER_INSTANCE_HEADER};
use garcon_interface::domain_error::as_domain_error;
use garcon_stores::tickets::setup::TicketRuntime;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::oneshot,
    task::LocalSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::{
    Controller, ControllerResources, Subscription, TEST_SHUTDOWN_TIMEOUT, build_server_runtime,
    cli_endpoint, config, create_logger, workspace_write_shutdown::start_with_http_chats,
};
use garcon_pull_request_reviews::setup_worker::PullRequestReviewsRuntime;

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

            let cli_stop = std::mem::take(&mut controller.cli_listener.stop);
            let http_stop = controller.listener.stop.clone();
            let closed = controller.closed();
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
                        let _ = reply.await;
                    }
                    assert!(rest.is_empty(), "unexpected final response: {rest}");
                })
            }).await.unwrap();
            shutdown.unwrap();
            assert!(!endpoint.is_present().await.unwrap());
            let closed = closed.borrow();
            let at = |name| closed.iter().position(|phase| *phase == name).unwrap();
            for phase in ["workspace writes drain", "features", "workflows", "tickets"] {
                assert!(at("cli listener") < at(phase), "{phase} preceded private CLI join: {closed:?}");
            }
        })
        .await;
}

#[tokio::test]
async fn shutdown_closes_every_resource_in_one_recorded_order() {
    LocalSet::new()
        .run_until(async {
            let (_root, _, controller) = start_with_http_chats(&[]).await;
            let closed = controller.closed();
            controller.shutdown().await.unwrap();
            assert_eq!(
                *closed.borrow(),
                [
                    "provider observers",
                    "model_catalog_subscriptions",
                    "scheduled",
                    "browser sockets",
                    "executors",
                    "executor_changes",
                    "chats",
                    "executor_sockets",
                    "listener",
                    "cli listener drain",
                    "cli listener",
                    "transcript rendering",
                    "auth_routes",
                    "chat settings",
                    "providers",
                    "catalogs",
                    "boards",
                    "canvases",
                    "browser_policy",
                    "workspace writes drain",
                    "features",
                    "workflows",
                    "tickets",
                ]
            );
        })
        .await;
}

#[derive(Clone, Copy)]
struct DropObservation {
    lease_held: bool,
    shutting_down: bool,
    store_errors: Option<[Option<ErrorCode>; 2]>,
}

fn check_lease_on_drop(
    resources: &mut ControllerResources,
    path: &Path,
) -> Rc<Cell<Option<DropObservation>>> {
    let stores = Rc::new(RefCell::new(None));
    let observe_stores = {
        let stores = stores.clone();
        move |tickets: Rc<TicketRuntime>, reviews: Rc<PullRequestReviewsRuntime>| {
            assert!(tickets.service().is_ok());
            assert!(reviews.check_database().is_ok());
            stores.replace(Some((tickets, reviews)));
        }
    };
    if let (Some(tickets), Some(features)) = (&resources.tickets, &resources.features) {
        observe_stores(tickets.runtime_for_test(), features.reviews());
    } else {
        resources.test.startup.before_listener_bind = Some(Box::new(observe_stores));
    }
    let shutting_down = resources.shutting_down.clone();
    let refused = Rc::new(Cell::new(None));
    let result = refused.clone();
    let path = path.to_owned();
    resources.test.last_drop_probe = Some(Subscription::new(move || {
        let store_errors = stores.borrow().as_ref().map(|(tickets, reviews)| {
            let code = |error: Box<dyn std::error::Error>| {
                as_domain_error(error.as_ref()).map(|error| error.code)
            };
            let ticket_error = match tickets.service() {
                Err(error) => Some(error),
                Ok(service) => service
                    .reader(&CancellationToken::new(), || Ok(()))
                    .now_or_never()
                    .and_then(Result::err),
            };
            [
                ticket_error
                    .map(Box::<dyn std::error::Error>::from)
                    .and_then(code),
                reviews.check_database().err().and_then(code),
            ]
        });
        let lease_held = std::thread::spawn(move || {
            build_server_runtime()
                .unwrap()
                .block_on(LocalSet::new().run_until(async {
                    tokio::time::pause();
                    match acquire_workspace_lease(path, WorkspaceLeaseOptions::default()).await {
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
        .unwrap();
        result.set(Some(DropObservation {
            lease_held,
            shutting_down: shutting_down.get(),
            store_errors,
        }));
    }));
    refused
}

async fn assert_claim_after_drop(refused: Rc<Cell<Option<DropObservation>>>, workspace: &Path) {
    let observed = refused.get().expect("resource drop did not run");
    assert!(
        observed.lease_held,
        "second claimant acquired the workspace during resource drop"
    );
    assert!(observed.shutting_down, "retained routes were not quiesced");
    assert_eq!(
        observed.store_errors,
        Some([
            Some(ErrorCode::TICKET_STORAGE_UNAVAILABLE),
            Some(ErrorCode::PULL_REQUEST_REVIEW_STORAGE_UNAVAILABLE),
        ]),
        "retained ticket and review stores did not close before lease release"
    );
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
            let http_stop = controller.listener.stop.clone();
            let cli_stop = controller.cli_listener.stop.clone();
            drop(controller);
            assert_claim_after_drop(refused, &workspace).await;
            assert!(http_stop.is_cancelled());
            assert!(cli_stop.is_cancelled());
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
