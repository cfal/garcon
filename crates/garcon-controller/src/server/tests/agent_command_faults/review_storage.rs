use std::{
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
};

use garcon_base::workspace_lease::{
    AcquireWorkspaceLeaseError, WORKSPACE_LOCK_NAME, WorkspaceLeaseOptions, acquire_workspace_lease,
};
use garcon_http::routes::pull_request_reviews_worker::{PullRequestReviewRoutes, ReviewRequest};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, ReviewStoreTestOptions, use_store_options_for_next_open,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{super::ticket_exchange, transcript_publication::Browser, *};

const REVIEW_ROOT: &str = "/pull-request-reviews";
const REPOSITORY: &str = "repository-1";

struct HeldReviewWrite {
    controller: Controller,
    workspace: PathBuf,
    browsers: [Browser; 2],
    active: Arc<AtomicBool>,
    release: SyncSender<()>,
    request: tokio::task::JoinHandle<String>,
}

async fn hold_review_update(root: &Path) -> HeldReviewWrite {
    let mut options = config(root);
    options.auth_disabled = true;
    let workspace = PathBuf::from(&options.workspace_dir);
    std::fs::create_dir_all(&workspace).unwrap();
    crate::workspace_version::open_workspace(&workspace)
        .await
        .unwrap();
    let seed = Command::new("bun")
        .args([
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../garcon-stores/tests/pull_request_reviews_oracle.ts"
            ),
            "seed",
        ])
        .arg(&workspace)
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let (enter, entered) = oneshot::channel();
    let enter = Cell::new(Some(enter));
    let lock = workspace.join(WORKSPACE_LOCK_NAME);
    let active = Arc::new(AtomicBool::new(false));
    let _hook = use_store_options_for_next_open(ReviewStoreTestOptions {
        before_commit: Some(Box::new({
            let active = active.clone();
            move |tx| {
                let updated: bool = tx.query_row(
                    "SELECT json_extract(payload_json, '$.settings.autoPost') FROM review_repositories WHERE id = ?",
                    [REPOSITORY], |row| row.get(0),
                )?;
                if updated && let Some(enter) = enter.take() {
                    active.store(true, Ordering::Release);
                    let _inactive = garcon_base::panic_containment::defer(|| {
                        active.store(false, Ordering::Release)
                    });
                    enter.send(()).unwrap();
                    released.recv_timeout(WAIT)?;
                    assert!(
                        lock.is_dir(),
                        "the lease ended before the held review commit"
                    );
                }
                Ok(())
            }
        })),
        ..Default::default()
    });
    let controller = Controller::start_without_local(options).await.unwrap();
    let address = controller.address;
    // The initial scan of the seeded repository fails without a Local executor.
    // Its invalidation must precede the browsers used to witness the later update.
    let mut boot = timeout(WAIT, async {
        loop {
            let response = ticket_exchange(address, "GET", REVIEW_ROOT, "").await;
            assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
            let snapshot: Value =
                garcon_js::json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
            let status = snapshot["repositories"][0]["scan"]["status"]
                .as_str()
                .unwrap();
            if status != "ok" {
                break snapshot;
            }
        }
    })
    .await
    .expect("the initial review scan must settle before the browsers connect");
    let browsers = [
        Browser::connect(&controller).await,
        Browser::connect(&controller).await,
    ];
    let repo = &mut boot["repositories"][0];
    repo["settings"]["autoPost"] = json!(true);
    let input = json!({"id": REPOSITORY, "repository": { "target": repo["target"], "settings": repo["settings"] }}).to_string();
    let mut request = tokio::task::spawn_local(async move {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let wire = format!(
            "PUT /fixture/api/v1/pull-request-reviews/repositories HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{input}",
            input.len(),
        );
        stream.write_all(wire.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    });
    tokio::select! {
        biased;
        result = timeout(WAIT, entered) => {
            result.expect("the controller did not enter the real review transaction").unwrap();
        }
        reply = &mut request => panic!("review update answered before entering the transaction: {}", reply.unwrap()),
    }
    HeldReviewWrite {
        controller,
        workspace,
        browsers,
        active,
        release,
        request,
    }
}

fn committed(workspace: &Path) {
    let store = PullRequestReviewStore::open(workspace).unwrap();
    assert!(
        store
            .require_repository(REPOSITORY)
            .unwrap()
            .input
            .settings
            .auto_post
    );
}

#[tokio::test]
async fn a_held_review_write_leaves_both_browser_peers_and_tickets_live() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let HeldReviewWrite {
                controller,
                workspace,
                browsers: [mut first, mut second],
                active,
                release,
                request,
            } = hold_review_update(root.path()).await;
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            timeout(WAIT, async {
                let chats = ticket_exchange(controller.address, "GET", "/chats", "").await;
                assert!(chats.starts_with("HTTP/1.1 200 "), "{chats}");
                let tickets =
                    ticket_exchange(controller.address, "GET", "/tickets/bootstrap", "").await;
                assert!(tickets.starts_with("HTTP/1.1 200 "), "{tickets}");
                for (index, peer) in [&mut first, &mut second].into_iter().enumerate() {
                    let id = format!("during-review-commit-{index}");
                    peer.send(json!({"type":"ws-ping","clientRequestId":id,"sentAt":0}))
                        .await;
                    let event = peer
                        .next_matching(&["ws-pong", "pull-request-reviews-invalidated"])
                        .await;
                    assert_eq!(
                        event["clientRequestId"], id,
                        "review published before commit"
                    );
                }
            })
            .await
            .expect("both browsers and unrelated HTTP must respond before the review commit");
            assert!(
                active.load(Ordering::Acquire),
                "the hold ended before the probes answered"
            );
            release.send(()).unwrap();
            let mut revision = None;
            for peer in [&mut first, &mut second] {
                let event = timeout(
                    WAIT,
                    peer.next_matching(&["pull-request-reviews-invalidated"]),
                )
                .await
                .unwrap();
                if let Some(ref revision) = revision {
                    assert_eq!(&event["revision"], revision);
                } else {
                    revision = Some(event["revision"].clone());
                }
            }
            controller.shutdown().await.unwrap();
            committed(&workspace);
        })
        .await;
}

#[tokio::test]
async fn review_shutdown_waits_for_settlement_before_releasing_the_workspace() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let HeldReviewWrite {
                controller,
                workspace,
                release,
                request,
                ..
            } = hold_review_update(root.path()).await;
            let reviews = controller.reviews();
            let stopped = reviews.stop_observer_for_test();
            let read = ReviewRequest::testing();
            let mut queued = std::pin::pin!(reviews.snapshot(&read));
            assert!(
                futures::poll!(&mut queued).is_pending(),
                "the held update must retain the snapshot budget"
            );
            let shutdown = tokio::task::spawn_local(controller.shutdown());
            timeout(WAIT, stopped.cancelled()).await.unwrap();
            let unavailable = timeout(WAIT, queued).await.unwrap().unwrap_err();
            assert_eq!(
                garcon_base::domain_error::as_domain_error(unavailable.as_ref())
                    .unwrap()
                    .status,
                503,
            );
            assert!(
                reviews.check_database().is_ok(),
                "features.stop() must wake the waiter before sealing"
            );
            let contender = acquire_workspace_lease(
                &workspace,
                WorkspaceLeaseOptions {
                    retries: Some(0),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(
                contender,
                Err(AcquireWorkspaceLeaseError::InUse(_))
            ));
            assert!(
                !shutdown.is_finished(),
                "shutdown returned before releasing the review transaction"
            );
            release.send(()).unwrap();
            timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap();
            timeout(WAIT, request).await.unwrap().unwrap();
            assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
            committed(&workspace);
        })
        .await;
}

#[tokio::test]
async fn controller_drop_joins_the_held_review_worker_with_retained_routes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let HeldReviewWrite {
                controller,
                workspace,
                release,
                request,
                ..
            } = hold_review_update(root.path()).await;
            let reviews = controller.reviews();
            let sealed = reviews.seal_observer_for_test();
            let witness = std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap()
                    .block_on(async { timeout(WAIT, sealed.cancelled()).await.unwrap() });
                release.send(()).unwrap();
            });
            drop(controller);
            witness.join().unwrap();
            assert!(
                reviews.references_api_provider("unreferenced"),
                "retained handle did not fail closed"
            );
            assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
            committed(&workspace);
            request.abort();
            let _ = request.await;
        })
        .await;
}
