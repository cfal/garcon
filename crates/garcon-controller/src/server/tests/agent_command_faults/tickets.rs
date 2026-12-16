use garcon_base::{panic_containment::test_fault, path_boundary::realpath};
use garcon_stores::{
    fault_points::TICKETS_BEFORE_COMMIT,
    tickets::{service::TicketServiceOptions, setup::prepare_tickets},
};

use super::*;

mod drop_order;

#[tokio::test]
async fn held_ticket_commit_leaves_other_requests_live_and_publishes_after_disconnect() {
    use super::super::{seed_ticket_chat, ticket_exchange};
    use super::transcript_publication::Browser;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let workspace = PathBuf::from(&options.workspace_dir);
            seed_ticket_chat(&workspace).await;
            let controller =
                Controller::start_with_test_hooks(options, None, ControllerTestHooks::default())
                    .await
                    .unwrap();
            let mut commit = test_fault::hold(
                TICKETS_BEFORE_COMMIT,
                &realpath(&workspace).await.unwrap().join("tickets.sqlite"),
            );
            let mut first = Browser::connect(&controller).await;
            let mut second = Browser::connect(&controller).await;
            let address = controller.address;
            let boot = ticket_exchange(address, "GET", "/tickets/bootstrap", "").await;
            let store = garcon_js::json::parse(boot.split_once("\r\n\r\n").unwrap().1).unwrap();
            let input = json!({
                "requestId":"00000000-0000-4000-8000-000000000001",
                "expectedStoreId":store["storeId"],
                "payload":{"action":"create","input":{"title":"Held ticket","project":"sample"}},
            })
            .to_string();
            let request = tokio::task::spawn_local({
                let input = input.clone();
                async move { ticket_exchange(address, "POST", "/tickets/mutate", &input).await }
            });
            timeout(WAIT, commit.entered()).await.unwrap();
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            timeout(WAIT, async {
                let chats = ticket_exchange(address, "GET", "/chats", "").await;
                assert!(chats.starts_with("HTTP/1.1 200 "), "{chats}");
                let reviews = ticket_exchange(address, "GET", "/pull-request-reviews", "").await;
                assert!(reviews.starts_with("HTTP/1.1 200 "), "{reviews}");
                for (number, browser) in [&mut first, &mut second].into_iter().enumerate() {
                    let id = format!("during-ticket-commit-{number}");
                    browser
                        .send(json!({"type":"ws-ping","clientRequestId":id,"sentAt":0}))
                        .await;
                    let event = browser
                        .next_matching(&["ws-pong", "tickets-invalidated"])
                        .await;
                    assert_eq!(event["type"], "ws-pong", "ticket published before commit");
                    assert_eq!(event["clientRequestId"], id);
                }
            })
            .await
            .expect("unrelated HTTP and both sockets must progress while ticket SQL is held");
            commit.release();
            let revision = timeout(WAIT, async {
                for browser in [&mut first, &mut second] {
                    let event = browser.next_matching(&["tickets-invalidated"]).await;
                    assert_eq!(event["revision"].as_f64(), Some(1.0));
                }
                let retry = ticket_exchange(address, "POST", "/tickets/mutate", &input).await;
                assert!(retry.starts_with("HTTP/1.1 201 "), "{retry}");
                garcon_js::json::parse(retry.split_once("\r\n\r\n").unwrap().1).unwrap()
            })
            .await
            .unwrap();
            assert_eq!(revision["ticket"]["id"], "G-1");
            assert_eq!(revision["collectionRevision"].as_f64(), Some(1.0));
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn shutdown_keeps_the_workspace_lease_under_an_admitted_private_cli_ticket_write() {
    use super::super::{cli_endpoint, ticket_exchange};
    use garcon_base::workspace_lease::{
        AcquireWorkspaceLeaseError, WORKSPACE_LOCK_NAME, WorkspaceLeaseOptions,
        acquire_workspace_lease,
    };
    use garcon_contract::server_runtime::CLI_SERVER_INSTANCE_HEADER;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let config_dir = PathBuf::from(&options.config_dir);
            let workspace = PathBuf::from(&options.workspace_dir);
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            let controller =
                Controller::start_with_test_hooks(options, None, ControllerTestHooks::default())
                    .await
                    .unwrap();
            let mut commit = test_fault::hold(
                TICKETS_BEFORE_COMMIT,
                &realpath(&workspace).await.unwrap().join("tickets.sqlite"),
            );
            let boot = ticket_exchange(controller.address, "GET", "/tickets/bootstrap", "").await;
            let store = garcon_js::json::parse(boot.split_once("\r\n\r\n").unwrap().1).unwrap();
            let input = json!({
                "requestId":"00000000-0000-4000-8000-000000000001",
                "expectedStoreId":store["storeId"],
                "payload":{"action":"create","input":{"title":"Held private write","project":"sample"}},
            })
            .to_string();
            let endpoint = cli_endpoint(&config_dir).await;
            let mut stream = endpoint.connect(None).await.unwrap().stream;
            stream
                .write_all(
                    format!(
                        "POST /api/v1/tickets/mutate HTTP/1.1\r\nHost: localhost\r\n\
                         {CLI_SERVER_INSTANCE_HEADER}: {}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{input}",
                        controller.instance_id,
                        input.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            timeout(WAIT, commit.entered()).await.expect("private CLI never reached the transaction");

            let shutdown = tokio::task::spawn_local(controller.shutdown());
            let mut response = Vec::new();
            timeout(WAIT, stream.read_to_end(&mut response)).await.unwrap().unwrap();
            let held_lease = lock.is_dir();
            let drained = shutdown.is_finished();
            let competing = acquire_workspace_lease(
                &workspace,
                WorkspaceLeaseOptions { retries: Some(0), ..Default::default() },
            ).await;
            commit.release();
            assert!(held_lease, "private CLI disconnected after the lease was released");
            assert!(!drained, "shutdown returned while the ticket transaction was held");
            assert!(matches!(competing, Err(AcquireWorkspaceLeaseError::InUse(_))));
            timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap();
            assert!(!lock.exists());

            let db = rusqlite::Connection::open(workspace.join("tickets.sqlite")).unwrap();
            let receipts: u32 = db
                .query_row("SELECT count(*) FROM ticket_operations", [], |row| row.get(0))
                .unwrap();
            assert_eq!(receipts, 1);
        })
        .await;
}
