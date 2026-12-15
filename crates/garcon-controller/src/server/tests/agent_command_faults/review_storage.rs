use std::{
    path::Path,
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
use garcon_stores::pull_request_reviews::{
    database::NormalPayload,
    store::{PullRequestReviewStore, ReviewStoreTestOptions, StoredRepository},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{
    super::ticket_exchange,
    http_runs::{request_json_at as review_http, request_response_at},
    provider::HeldRun,
    transcript_publication::Browser,
    *,
};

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
    seed_reviews(&workspace);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let (enter, entered) = oneshot::channel();
    let enter = Cell::new(Some(enter));
    let lock = workspace.join(WORKSPACE_LOCK_NAME);
    let active = Arc::new(AtomicBool::new(false));
    let review_store = ReviewStoreTestOptions {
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
                    released
                        .recv_timeout(WAIT)
                        .map_err(Box::<dyn std::error::Error>::from)?;
                    assert!(
                        lock.is_dir(),
                        "the lease ended before the held review commit"
                    );
                }
                Ok(())
            }
        })),
        ..Default::default()
    };
    let controller = Controller::start_with_test_hooks(
        options,
        None,
        ControllerTestHooks {
            review_store,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let address = controller.address;
    let mut boot = wait_for_boot_scan(&controller).await;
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

use garcon_pull_request_reviews::test_seeds::seed_queued_review as seed_reviews;

async fn wait_for_boot_scan(controller: &Controller) -> Value {
    timeout(WAIT, async {
        loop {
            let response = ticket_exchange(controller.address, "GET", REVIEW_ROOT, "").await;
            assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
            let snapshot: Value =
                garcon_js::json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
            if snapshot["repositories"]
                .as_array()
                .unwrap()
                .iter()
                .all(|repository| repository["scan"]["status"] != "ok")
            {
                break snapshot;
            }
        }
    })
    .await
    .expect("the initial review scan must settle before the browsers connect")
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

fn seed_two_review_repositories(workspace: &Path, project: &str) -> String {
    use garcon_contract::pull_request_reviews::PullRequestReviewNewChatTarget;

    seed_reviews(workspace);
    let store = PullRequestReviewStore::open(workspace).unwrap();
    let seeded = store.require_repository(REPOSITORY).unwrap();
    let mut repo = StoredRepository::from_repository(seeded.clone());
    let PullRequestReviewNewChatTarget::NewChat(target) = &mut repo.input.target;
    target.agent_id = AGENT.into();
    target.model = MODEL.into();
    target.permission_mode = garcon_contract::chat_modes::PermissionMode::Default;
    target.project_path = project.into();
    target.agent_settings_by_id = json!({(AGENT): settings()}).into();
    store.update_repository(&repo).unwrap();
    let pulls = store.pulls(REPOSITORY).unwrap();
    repo.id = "repository-2".into();
    repo.name_with_owner = "example/other".into();
    repo.url = "https://github.com/example/other".into();
    store
        .insert_repository(&repo, &seeded.scan, &pulls)
        .unwrap();
    pulls[0].head_ref_oid.clone()
}

async fn launch_review(
    controller: &Controller,
    provider: &Provider,
    repository: &str,
) -> (String, HeldRun) {
    let (start, started) = oneshot::channel();
    provider.started_review.set(Some(start));
    let (status, _, body) = request_response_at(
        controller,
        "POST",
        "/fixture/api/v1/pull-request-reviews/runs",
        &json!({"repositoryId": repository, "number": 7}).to_string(),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let response: Value = garcon_js::json::from_str(&body).unwrap();
    let run = timeout(WAIT, started).await.unwrap().unwrap();
    assert_eq!(response["run"]["chatId"], run.chat_id());
    (response["run"]["id"].as_str().unwrap().to_owned(), run)
}

#[tokio::test]
async fn review_connect_and_target_update_reject_invalid_persistent_without_saving() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let project = root.path().to_str().unwrap().to_owned();
            let mut options = config(root.path());
            options.auth_disabled = true;
            options.project_base_path.clone_from(&project);
            let workspace = PathBuf::from(&options.workspace_dir);
            http_settings::seed_endpoint(&options.config_dir, &workspace);
            seed_two_review_repositories(&workspace, &project);
            let local = Rc::new(Local::new(project, &http_settings::persistent_provider()));
            let controller = Controller::start_with_test_local(options, local)
                .await
                .unwrap();
            let boot = wait_for_boot_scan(&controller).await;
            let repo = &boot["repositories"][0];
            let mut target = repo["target"].clone();
            target["model"] = json!("gpt-6.2-astra");
            target["thinkingMode"] = json!("persistent");
            let route = "/pull-request-reviews/repositories";
            let read = async || {
                controller
                    .reviews()
                    .snapshot(&ReviewRequest::testing())
                    .await
                    .unwrap()
                    .repositories
                    .into_iter()
                    .map(StoredRepository::from_repository)
                    .collect::<Vec<_>>()
            };
            let before = read().await;
            let connect = json!({"target":target,"settings":repo["settings"]});
            let (status, reply) = review_http(&controller, "POST", route, &connect).await;
            assert_eq!(status, 422, "{reply}");
            assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("Persistent reasoning requires")
            );
            assert_eq!(read().await, before);

            target["apiProviderId"] = json!(http_settings::PROFILE);
            target["modelEndpointId"] = json!(http_settings::ENDPOINT);
            target["modelProtocol"] = json!("openai-compatible");
            target["model"] = json!(http_settings::LITERAL_ASTRA);
            let update = |target: &Value| {
                json!({
                    "id":REPOSITORY,"repository":{"target":target,"settings":repo["settings"]},
                })
            };
            let (status, reply) = review_http(&controller, "PUT", route, &update(&target)).await;
            assert_eq!(status, 422, "{reply}");
            assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("Persistent reasoning requires")
            );
            assert_eq!(read().await, before);

            target["model"] = json!("unexposed-model");
            let (status, _, body) = request_response_at(
                &controller,
                "PUT",
                &format!("/fixture/api/v1{route}"),
                &update(&target).to_string(),
            )
            .await;
            assert_eq!(
                (status, body.as_str()),
                (
                    422,
                    r#"{"success":false,"error":"Model is not exposed by endpoint fixture_endpoint: unexposed-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
                )
            );
            assert_eq!(read().await, before);

            target["model"] = json!(http_settings::ASTRA);
            let (status, reply) = review_http(&controller, "PUT", route, &update(&target)).await;
            assert_eq!(status, 200, "{reply}");
            controller.shutdown().await.unwrap();
            let store = PullRequestReviewStore::open(&workspace).unwrap();
            let saved = store.require_repository(REPOSITORY).unwrap();
            assert_eq!(serde_json::to_value(saved.input.target).unwrap(), target);
        })
        .await;
}

#[tokio::test]
async fn provider_deletion_checks_both_review_references_until_a_detached_update_publishes() {
    use garcon_contract::pull_request_reviews::PullRequestReviewNewChatTarget;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let project = root.path().to_str().unwrap().to_owned();
            let options = || {
                let mut options = config(root.path());
                options.auth_disabled = true;
                options.project_base_path.clone_from(&project);
                options
            };
            let workspace = PathBuf::from(&options().workspace_dir);
            let make_local = || Rc::new(Local::new(project.clone(), &Rc::new(Provider::default())));
            let controller = Controller::start_with_test_local(options(), make_local())
                .await.unwrap();
            let mut profiles = Vec::new();
            for label in ["Old review provider", "New review provider", "Unrelated provider"] {
                let (status, reply) = review_http(&controller, "POST", "/api-providers", &json!({
                    "templateId":"custom", "label":label,
                    "endpoint":{"protocol":"openai-compatible","baseUrl":"https://example.invalid/v1",
                        "capabilities":{"chatCompletions":false,"responses":true},
                        "defaultModel":"synthetic-model","models":[],"apiKey":"synthetic-key"}
                })).await;
                assert_eq!(status, 201, "{reply}");
                profiles.push(reply["id"].as_str().unwrap().to_owned());
            }
            controller.shutdown().await.unwrap();
            let [old, new, unrelated]: [String; 3] = profiles.try_into().unwrap();
            seed_two_review_repositories(&workspace, &project);
            {
                let store = PullRequestReviewStore::open(&workspace).unwrap();
                for id in [REPOSITORY, "repository-2"] {
                    let mut repo = StoredRepository::from_repository(store.require_repository(id).unwrap());
                    let PullRequestReviewNewChatTarget::NewChat(target) = &mut repo.input.target;
                    target.api_provider_id = Some(old.clone());
                    store.update_repository(&repo).unwrap();
                }
            }

            let (release, released) = std::sync::mpsc::sync_channel(1);
            let (enter, entered) = oneshot::channel();
            let enter = Cell::new(Some(enter));
            let review_store = ReviewStoreTestOptions {
                before_commit: Some(Box::new({
                    let new = new.clone();
                    move |tx| {
                        let provider: Option<String> = tx.query_row(
                            "SELECT json_extract(payload_json, '$.target.apiProviderId') FROM review_repositories WHERE id = ?",
                            [REPOSITORY], |row| row.get(0),
                        )?;
                        if provider.as_deref() == Some(new.as_str()) && let Some(enter) = enter.take() {
                            enter.send(()).unwrap();
                            released.recv_timeout(WAIT).map_err(Box::<dyn std::error::Error>::from)?;
                        }
                        Ok(())
                    }
                })),
                ..Default::default()
            };
            let controller = Controller::start_with_test_hooks(
                options(),
                Some(make_local()),
                ControllerTestHooks {
                    review_store,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let boot = wait_for_boot_scan(&controller).await;
            let repo = &boot["repositories"][0];
            let mut target = repo["target"].clone();
            target["apiProviderId"] = json!(new);
            let input = json!({"id":REPOSITORY, "repository":{"target":target,"settings":repo["settings"]}}).to_string();
            let address = controller.address;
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
                    result.expect("the review update must reach its real commit").unwrap();
                }
                reply = &mut request => panic!("provider update answered before entering the transaction: {}", reply.unwrap()),
            }
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            let delete = async |id: &str| {
                review_http(
                    &controller, "DELETE",
                    &format!("/api-providers?id={id}&acknowledgeSharedImpact=true"),
                    &Value::Null,
                ).await
            };
            for id in [&old, &new] {
                let (status, reply) = delete(id).await;
                assert_eq!(status, 409, "{reply}");
                assert_eq!(reply["errorCode"], "API_PROVIDER_IN_USE");
            }
            assert_eq!(delete(&unrelated).await.0, 200);
            release.send(()).unwrap();
            let (status, settled) = review_http(&controller, "GET", REVIEW_ROOT, &Value::Null).await;
            assert_eq!(status, 200, "{settled}");
            assert_eq!(settled["repositories"][0]["target"]["apiProviderId"], new);
            assert_eq!(delete(&old).await.0, 409, "the second repository still owns the old reference");
            assert_eq!(delete(&new).await.0, 409, "the first repository committed the new reference");
            let (status, reply) = review_http(
                &controller, "DELETE", "/pull-request-reviews/repositories", &json!({"id":"repository-2"}),
            ).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(delete(&old).await.0, 200);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn two_review_permissions_and_the_attention_listener_progress_while_storage_is_held() {
    use garcon_execution::listener_dispatch::ListenerWork;
    use garcon_interface::producer::{
        AgentFinalResponse, AgentProducerPermission, AgentTerminalPermission,
    };
    use garcon_ledger::service::TranscriptCommitEvent;

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let project = root.path().to_str().unwrap().to_owned();
            options.project_base_path.clone_from(&project);
            let workspace = PathBuf::from(&options.workspace_dir);
            std::fs::create_dir_all(&workspace).unwrap();
            crate::workspace_version::open_workspace(&workspace).await.unwrap();
            let head = seed_two_review_repositories(&workspace, &project);
            let (release, released) = std::sync::mpsc::sync_channel(1);
            let (enter, entered) = oneshot::channel();
            let entry = Cell::new(Some(enter));
            let review_store = ReviewStoreTestOptions {
                before_commit: Some(Box::new(move |tx| {
                    if tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM review_runs WHERE state = 'needs-input')",
                        [], |row| row.get::<_, bool>(0),
                    )? && let Some(enter) = entry.take() {
                        enter.send(()).unwrap();
                        released.recv_timeout(WAIT).map_err(Box::<dyn std::error::Error>::from)?;
                    }
                    Ok(())
                })),
                ..Default::default()
            };
            let provider = Rc::new(Provider::default());
            let controller = Controller::start_with_test_hooks(
                options,
                Some(Rc::new(Local::new(project, &provider))),
                ControllerTestHooks {
                    review_store,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            wait_for_boot_scan(&controller).await;
            let mut first = Browser::connect(&controller).await;
            let mut second = Browser::connect(&controller).await;
            let (run_a, a) = launch_review(&controller, &provider, REPOSITORY).await;
            let (run_b, b) = launch_review(&controller, &provider, "repository-2").await;
            assert_eq!(provider.start_count.get(), 2);
            let instance = http_runs::request(
                &controller, "GET", &format!("queue?chatId={}", a.chat_id()), Value::Null,
            ).await.2["control"]["serverInstanceId"].clone();

            let chats = controller.chats();
            let runtime = &chats.execution.runtime;
            let attention = crate::attention_tracker::startup_probe::StartupAttentionProbe::attach(
                true, &runtime.registry, &runtime.coordinator, &chats.registry(),
            );
            let observed = Rc::new(RefCell::new(Vec::new()));
            let _audit = runtime.registry.subscribe_transcript_commits(Rc::new({
                let (observed, a, b) = (observed.clone(), a.chat_id().to_owned(), b.chat_id().to_owned());
                move |event| {
                    let (chat_id, kind) = match event.as_ref() {
                        TranscriptCommitEvent::Permission { chat_id, row, .. } => {
                            (chat_id, row.data.kind())
                        }
                        TranscriptCommitEvent::RunEnded { chat_id, .. } => (chat_id, "run-ended"),
                        _ => return ListenerWork::Synchronous(Ok(())),
                    };
                    if chat_id == &a || chat_id == &b {
                        observed.borrow_mut().push((chat_id.clone(), kind));
                    }
                    ListenerWork::Synchronous(Ok(()))
                }
            }));
            let reviews = controller.reviews();
            let db = reviews.db_for_test();
            let mut normal = Vec::new();
            for _ in 0..28 {
                normal.push(db.reserve_settlement(NormalPayload::Small).await.unwrap());
            }
            let mut queued = std::pin::pin!(db.reserve_settlement(NormalPayload::Small));
            assert!(futures::poll!(&mut queued).is_pending());
            let occurrence = "synthetic-permission";
            a.request_permission(occurrence).unwrap();
            timeout(WAIT, entered).await.expect("the lifecycle write did not enter SQLite with all normal slots held").unwrap();
            let ledger = &chats.execution.start_commands.transcript_service;
            let chat_a = a.chat_id().to_owned();
            let chat_b = b.chat_id().to_owned();
            timeout(Duration::from_secs(4), async {
                let (status, _, reply) = http_runs::request(
                    &controller, "POST", "permissions/decision",
                    json!({"clientRequestId":"review-decision","chatId":a.chat_id(),
                        "permissionOccurrenceId":occurrence,"allow":true,"alwaysAllow":false,
                        "control":{"serverInstanceId":instance,"chatId":a.chat_id(),"runId":a.run_id(),
                            "permissionOccurrenceId":occurrence}
                    }),
                ).await;
                assert_eq!(status, 200, "{reply}");
                assert_eq!(reply["status"], "accepted");
                b.request_permission(occurrence).unwrap();
                b.permission(AgentProducerPermission::Terminal {
                    lifecycle: AgentTerminalPermission::Expired { permission_occurrence_id: occurrence.into() },
                }).unwrap();
                ledger.drain_commit_notifications().await;
                assert_eq!(attention.counts().1, 2, "Telegram did not observe both requested permissions");
                for run in [a, b] {
                    run.finish_with(Some(AgentFinalResponse::Text {
                        text: format!("Reviewed commit: {head}"),
                    })).unwrap();
                }
                ledger.drain_commit_notifications().await;
                assert_eq!(observed.borrow().as_slice(), [
                    (chat_a.clone(), "permission-requested"),
                    (chat_a.clone(), "permission-resolved"),
                    (chat_b.clone(), "permission-requested"),
                    (chat_b.clone(), "permission-expired"),
                    (chat_a.clone(), "run-ended"),
                    (chat_b.clone(), "run-ended"),
                ]);
                let tickets = ticket_exchange(controller.address, "GET", "/tickets/bootstrap", "").await;
                assert!(tickets.starts_with("HTTP/1.1 200 "), "{tickets}");
                for (id, peer) in [("review-peer-a", &mut first), ("review-peer-b", &mut second)] {
                    peer.send(json!({"type":"ws-ping","clientRequestId":id,"sentAt":0})).await;
                    assert_eq!(peer.next_matching(&["ws-pong"]).await["clientRequestId"], id);
                }
            }).await.expect("the sequential transcript listeners and unrelated serving must finish before the review commit");
            release.send(()).unwrap();
            drop(normal);
            timeout(WAIT, async {
                loop {
                    let req = ReviewRequest::testing();
                    let a = reviews.run_detail(&req, &run_a).await.unwrap();
                    let b = reviews.run_detail(&req, &run_b).await.unwrap();
                    if a.run.state == garcon_contract::pull_request_reviews::PullRequestReviewRunState::Completed
                        && b.run.state == a.run.state {
                        break;
                    }
                }
            }).await.expect("both held reviews must settle after release");
            attention.stop_and_counts().await;
            controller.shutdown().await.unwrap();
        })
        .await;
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
                garcon_interface::domain_error::as_domain_error(unavailable.as_ref())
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
            timeout(WAIT, async {
                while workspace.join(WORKSPACE_LOCK_NAME).exists() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            committed(&workspace);
            request.abort();
            let _ = request.await;
        })
        .await;
}
