use std::net::Ipv4Addr;

use garcon_base::subscription::Subscription;
use garcon_chats::store::ChatRemovalReason;
use garcon_contract::chat_transient_feed::ChatTransientControlAction;
use garcon_contract::project_resolution::{ProjectResolution, ProjectUnavailableReason};
use garcon_contract::pull_request_reviews::{
    DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, PullRequestReviewRunState, PullRequestReviewScan,
    PullRequestReviewScanStatus,
};
use garcon_contract::queue_state::QueuePauseKind;
use garcon_execution::command_ledger::{InterruptionReason, LedgerAcceptInput};
use garcon_execution::{
    event_bus::TurnEventMetadata,
    listener_dispatch::ListenerWork,
    turn_identity::{TurnCommandType, TurnIdentity},
};
use garcon_ledger::{contracts::transcript_view_id, store::StageViewInput};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, StoredRepository, StoredRun,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{
    super::{
        http_queue::{enqueue, start_held_run},
        transcript_publication::Browser,
        *,
    },
    AgentExecutionContextV5, AgentProducerNotificationEvent, publish,
};
use crate::{
    attention_tracker::startup_probe::StartupAttentionProbe,
    telegram::recording_transport::RecordingTelegram,
};
use garcon_interface::producer::{
    AgentFinalResponse, AgentProducerControlEvent, AgentRunFailureDetail, AgentRunOutcome,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};

use super::{
    AgentIntegration, ApiProviderDiscoveryRequest, ApiProviderModelDiscoveryResponse,
    ExecutionFilesService, ExecutionGhService, ExecutionGitService, ExecutionProjectInspectRequest,
    ExecutionProjectInspectResponse, ExecutionProjectService, ExecutionRuntimeApi,
    ExecutionTerminalService, ExecutorAvailability, ExecutorInfo, ResolveFileMentionsRequest,
    TicketProjectDefault, TicketProjectDefaultRequest,
};

#[derive(Default)]
struct ProjectFaults {
    offline: Cell<bool>,
    missing: Cell<bool>,
    failure: Cell<Option<(&'static str, bool)>>,
    resolve_count: Cell<usize>,
    hold_resolution: Cell<Option<super::Barrier>>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionProjectService for ProjectFaults {
    async fn ticket_project_default(
        &self,
        _: TicketProjectDefaultRequest,
        _: Option<ExecutorCallOptions<garcon_interface::abort_signal::AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
        Err("Fixture does not infer ticket projects".into())
    }

    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        Ok(ExecutionProjectInspectResponse {
            resolution: if self.missing.get() {
                ProjectResolution::Unavailable {
                    reason: ProjectUnavailableReason::NotFound,
                }
            } else {
                ProjectResolution::Available {
                    effective_project_key: request.project_path,
                }
            },
            is_git_repository: Some(false),
        })
    }

    async fn resolve_file_mentions(
        &self,
        request: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        self.resolve_count.set(self.resolve_count.get() + 1);
        if let Some((entered, release)) = self.hold_resolution.take() {
            entered.send(()).unwrap();
            release.await?;
        }
        if let Some((message, offline)) = self.failure.take() {
            self.offline.set(offline);
            return Err(message.into());
        }
        Ok(request.command)
    }
}

struct ProjectFaultRuntime {
    inner: Local,
    project: Rc<ProjectFaults>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionRuntimeApi for ProjectFaultRuntime {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn availability(&self) -> ExecutorAvailability {
        if self.project.offline.get() {
            ExecutorAvailability::Offline
        } else {
            ExecutorAvailability::Ready
        }
    }

    async fn get_info(&self, options: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        self.inner.get_info(options).await
    }

    async fn get_agent_integration(
        &self,
        agent: &str,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        self.inner.get_agent_integration(agent, options).await
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Ok(self.project.clone())
    }

    async fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        self.inner
            .discover_api_provider_models(request, options)
            .await
    }

    async fn get_files_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        self.inner.get_files_service(options).await
    }

    async fn get_git_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        self.inner.get_git_service(options).await
    }

    async fn get_gh_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        self.inner.get_gh_service(options).await
    }

    async fn get_terminal_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        self.inner.get_terminal_service(options).await
    }
    async fn get_browser_service(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        self.inner.get_browser_service(options).await
    }

    fn on_availability_changed(&self, listener: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        self.inner.on_availability_changed(listener)
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        self.inner.dispose().await
    }
}

fn telegram_hooks(script: &Rc<RecordingTelegram>) -> ControllerTestHooks {
    ControllerTestHooks {
        telegram_transport: Some(script.transport()),
        ..Default::default()
    }
}

async fn project_fault_fixture(hooks: ControllerTestHooks) -> (Fixture, Rc<ProjectFaults>) {
    project_fault_fixture_in(tempfile::tempdir().unwrap(), hooks).await
}

async fn project_fault_fixture_in(
    root: tempfile::TempDir,
    hooks: ControllerTestHooks,
) -> (Fixture, Rc<ProjectFaults>) {
    let mut config = config(root.path());
    config.auth_disabled = true;
    let base = root.path().to_string_lossy().into_owned();
    config.project_base_path = base.clone();
    let db = PathBuf::from(&config.workspace_dir)
        .join("transcript-ledgers")
        .join(CHAT)
        .join("ledger-v4.sqlite");
    let provider = Rc::new(Provider::default());
    let project = Rc::new(ProjectFaults::default());
    let controller = start_with_hooks(
        config,
        Rc::new(ProjectFaultRuntime {
            inner: Local::new(base.clone(), &provider),
            project: project.clone(),
        }),
        hooks,
    )
    .await;
    let surface = controller.chats();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(CHAT).unwrap(),
        AGENT.into(),
        MODEL.into(),
        base,
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry
        .entry
        .agent_settings_by_id
        .insert(AGENT.into(), settings());
    entry.entry.agent_ownership_epoch = "synthetic-epoch".into();
    let established = session();
    entry.entry.agent_session_id = Some(established.agent_session_id);
    entry.entry.native_session = established.native_session;
    let registry = surface.registry();
    registry.add_chat(entry).unwrap();
    registry.flush().await.unwrap();
    let store = surface.execution.start_commands.transcript_store.clone();
    let ledger = surface.execution.start_commands.transcript_service.clone();
    let _pin = seed_fixture_writer(&store, CHAT).await;
    let view = store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id;
    (
        Fixture {
            controller,
            provider,
            ledger,
            store,
            view,
            db,
            _root: root,
        },
        project,
    )
}

async fn api(fixture: &Fixture, method: &str, path: &str, body: Value) -> Value {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, fixture.controller.address.port()))
        .await
        .unwrap();
    socket.write_all(format!(
        "{method} /fixture/api/v1/{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    ).as_bytes()).await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with("HTTP/1.1 200 ") || headers.starts_with("HTTP/1.1 201 "),
        "{reply}"
    );
    garcon_js::json::from_str(body).unwrap()
}

async fn browser(fixture: &Fixture) -> Browser {
    let mut browser = Browser::connect(&fixture.controller).await;
    browser
        .send(json!({"type":"ws-ping","clientRequestId":"attached","sentAt":0}))
        .await;
    assert_eq!(
        browser.next_matching(&["ws-pong"]).await["clientRequestId"],
        "attached"
    );
    browser
}

#[tokio::test]
async fn broadcasts_preamble_catalog_invalidations_without_catalog_content() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                let initial = api(&fixture, "GET", "preambles", Value::Null).await;
                let definition = |content| {
                    json!({"title":"Synthetic preamble","content":content,
                "enabled":false,"scope":{"type":"global"}})
                };
                let added = api(
                    &fixture,
                    "POST",
                    "preambles",
                    json!({
                        "expectedRevision":initial["revision"], "preamble":definition("First")
                    }),
                )
                .await;
                assert_eq!(
                    browser.next_matching(&["preambles-invalidated"]).await,
                    json!({"type":"preambles-invalidated","reason":"created"})
                );
                let entry = added["snapshot"]["preambles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["title"] == "Synthetic preamble")
                    .unwrap();
                api(
                    &fixture,
                    "PUT",
                    "preambles",
                    json!({
                        "expectedRevision":added["snapshot"]["revision"], "id":entry["id"],
                        "preamble":definition("Changed")
                    }),
                )
                .await;
                assert_eq!(
                    browser.next_matching(&["preambles-invalidated"]).await,
                    json!({"type":"preambles-invalidated","reason":"updated"})
                );
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_search_09_ws_03_broadcasts_workspace_transcript_search_status() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                let initial = api(&fixture, "GET", "chats/search/status", Value::Null).await;
                assert_eq!(initial["phase"], "disabled");
                api(
                    &fixture,
                    "PUT",
                    "app/settings",
                    json!({
                        "features":{"transcriptSearch":{"enabled":true}}
                    }),
                )
                .await;
                loop {
                    let event = browser.next_matching(&["transcript-search-status"]).await;
                    let status = &event["status"];
                    let phase = status["phase"].as_str().unwrap();
                    assert_ne!(phase, "failed", "{event}");
                    if phase == "ready" {
                        let mut snapshot =
                            api(&fixture, "GET", "chats/search/status", Value::Null).await;
                        assert!(
                            snapshot
                                .as_object_mut()
                                .unwrap()
                                .remove("queryStats")
                                .is_some()
                        );
                        assert_eq!(
                            event,
                            json!({"type":"transcript-search-status", "status":snapshot})
                        );
                        assert_eq!(event["status"]["version"], 1);
                        assert_eq!(event["status"]["chats"]["total"], 1);
                        break;
                    }
                }
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn deletes_search_state_when_the_chat_is_removed() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                fixture.publish("Synthetic indexed transcript");
                browser.next_matching(&["chat-messages"]).await;
                api(
                    &fixture,
                    "PUT",
                    "app/settings",
                    json!({
                        "features":{"transcriptSearch":{"enabled":true}}
                    }),
                )
                .await;
                loop {
                    let event = browser.next_matching(&["transcript-search-status"]).await;
                    if event["status"]["phase"] == "ready"
                        && event["status"]["chats"]["indexed"] == 1
                    {
                        break;
                    }
                }
                let registry = fixture.controller.chats().registry();
                assert!(
                    registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                let mut deleted = false;
                let mut cleared = false;
                while !deleted || !cleared {
                    let event = browser
                        .next_matching(&["chat-session-deleted", "transcript-search-status"])
                        .await;
                    if event["type"] == "chat-session-deleted" {
                        assert_eq!(event["chatId"], CHAT);
                        deleted = true;
                    } else {
                        let status = &event["status"];
                        cleared = status["chats"]["total"] == 0
                            && status["chats"]["indexed"] == 0
                            && status["queuedJobs"] == 0;
                    }
                }
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn orders_parent_invalidation_after_pending_transcript_publication_and_skips_deleted_chats() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            let registry = fixture.controller.chats().registry();
            let parent = "1111111111111112";
            registry
                .add_chat(NewChatRegistryEntry::new(
                    ChatId::parse_str(parent).unwrap(),
                    AGENT.into(),
                    MODEL.into(),
                    registry.get_chat(CHAT).unwrap().project_path,
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                ))
                .unwrap();
            registry.flush().await.unwrap();

            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                fixture.publish("Synthetic prior transcript row");
                let (status, _, body) = fixture
                    .http(
                        "PUT",
                        "parent",
                        json!({"chatId":CHAT,"parentChatId":parent}),
                    )
                    .await;
                assert_eq!(status, 200, "{body}");
                let mut row_seen = false;
                loop {
                    let event = browser
                        .next_matching(&["chat-messages", "chat-list-refresh-requested"])
                        .await;
                    if event["type"] == "chat-messages" && event["chatId"] == CHAT {
                        assert_eq!(
                            event["messages"][0]["message"]["content"],
                            "Synthetic prior transcript row"
                        );
                        row_seen = true;
                    }
                    if event["reason"] == "parent-updated" {
                        assert!(row_seen);
                        assert_eq!(event["chatId"], CHAT);
                        break;
                    }
                }
                assert!(
                    registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                let (status, _, body) = fixture
                    .http("PUT", "parent", json!({"chatId":CHAT,"parentChatId":null}))
                    .await;
                assert_eq!(status, 404, "{body}");
                assert_eq!(
                    browser.next_matching(&["chat-session-deleted"]).await["chatId"],
                    CHAT
                );
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"after-removal","sentAt":0}))
                    .await;
                loop {
                    let event = browser
                        .next_matching(&["ws-pong", "chat-list-refresh-requested"])
                        .await;
                    if event["type"] == "ws-pong" {
                        assert_eq!(event["clientRequestId"], "after-removal");
                        break;
                    }
                    assert_ne!(event["reason"], "parent-updated");
                }
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn rebuilds_preview_metadata_from_the_complete_replacement_view() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                fixture.publish("Old preview");
                browser.next_matching(&["chat-messages"]).await;
                let old = api(&fixture, "GET", "chats", Value::Null).await;
                assert_eq!(old["sessions"][0]["preview"]["lastMessage"], "Old preview");
                let first = "Replacement first prompt";
                let last = "Replacement final output";
                let row = |kind, text| LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::ProviderRow {
                        message: message(kind, AT, text),
                    },
                };
                let entries = std::iter::once(row("user-message", first))
                    .chain((0..129).map(|_| row("assistant-message", "Synthetic middle row")))
                    .chain(std::iter::once(row("assistant-message", last)))
                    .collect::<Vec<_>>();
                let view = fixture
                    .replace_view(StageViewInput {
                        view_id: transcript_view_id("synthetic-replacement").unwrap(),
                        content_start_ordinal: 1,
                        rows: &entries,
                    })
                    .await
                    .unwrap();
                let event = browser
                    .next_matching(&["chat-transcript-replaced", "chat-messages"])
                    .await;
                assert_eq!(event["type"], "chat-transcript-replaced");
                assert_eq!(event["previousTranscriptViewId"], fixture.view.as_str());
                assert_eq!(event["transcriptViewId"], view.view_id.as_str());
                let new = api(&fixture, "GET", "chats", Value::Null).await;
                let preview = &new["sessions"][0]["preview"];
                assert_eq!(preview["firstMessage"], first);
                assert_eq!(preview["lastMessage"], last);
                let activity = browser
                    .next_matching(&["chat-activity-updated", "chat-messages"])
                    .await;
                assert_eq!(
                    activity,
                    json!({"type":"chat-activity-updated","chatId":CHAT,"activityStatus":null})
                );
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn notifies_review_snapshots_when_an_idle_completed_review_chat_is_removed() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::open(false).await;
        let registry = fixture.controller.chats().registry();
        let workspace = fixture.db.parent().unwrap().parent().unwrap().parent().unwrap();
        let reviews = PullRequestReviewStore::open(workspace).unwrap();
        let repository: StoredRepository = serde_json::from_value(json!({
            "id":"review-repo",
            "target":{"type":"new-chat","agentId":AGENT,"model":MODEL,
                "projectPath":registry.get_chat(CHAT).unwrap().project_path,"apiProviderId":null,
                "modelEndpointId":null,"modelProtocol":null,"permissionMode":"default","thinkingMode":"none",
                "agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},
            "settings":DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
            "nameWithOwner":"example/app","url":"https://github.com/example/app","viewerLogin":null,
            "createdAt":AT,"updatedAt":AT,
        })).unwrap();
        reviews.insert_repository(&repository, &PullRequestReviewScan {
            status: PullRequestReviewScanStatus::Ok, scanned_at: Some(AT.into()), message: None,
        }, &[]).unwrap();
        let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        reviews.insert_run(&StoredRun {
            id: "review-run".into(), repository_id: repository.id, number: garcon_js::Number(7.0),
            head_sha: sha.into(), state: PullRequestReviewRunState::Completed, created_at: AT.into(),
            payload: serde_json::from_value(json!({
                "title":"Synthetic review","reviewedSha":sha,"trigger":"manual","message":null,
                "chatId":CHAT,"turnId":"review-turn","startedAt":AT,"finishedAt":RESULT_AT,
                "post":{"status":"none","actor":null,"commentUrl":null,"postedAt":null,"message":null},
                "chatArchived":false,
            })).unwrap(),
        }).unwrap();
        let before = reviews.revision().unwrap();
        timeout(WAIT, async {
            let mut browser = browser(&fixture).await;
            let commands = &fixture.controller.chats().execution.runtime.command_ledger;
            commands.accept(&LedgerAcceptInput {
                command_type: "agent-run".into(), chat_id: CHAT.into(), client_request_id: "review-request".into(),
                payload: json!({}).into(), turn_id: Some("review-turn".into()), entry_id: None,
            }).await.unwrap();
            let receipt = commands.wait_for_turn_terminal(CHAT, "review-turn", &CancellationToken::new(), || "canceled");
            assert!(!fixture.execution().owns_execution(CHAT));
            assert!(registry.remove_chat_prepared(CHAT, ChatRemovalReason::UserDeletion).await.unwrap());
            let event = browser.next_matching(&["pull-request-reviews-invalidated"]).await;
            assert_eq!(event, json!({"type":"pull-request-reviews-invalidated","revision":before + 1}));
            let run = reviews.get_run("review-run").unwrap().unwrap().run;
            assert_eq!(run.state, PullRequestReviewRunState::Completed);
            assert!(run.payload.chat_id.is_none());
            assert!(run.payload.chat_archived);
            assert_eq!(receipt.await.unwrap().unwrap().interruption_reason(), Some(&InterruptionReason::ChatDeleted));
            browser.send(json!({"type":"ws-ping","clientRequestId":"after-review-removal","sentAt":0})).await;
            let next = browser.next_matching(&["ws-pong","pull-request-reviews-invalidated"]).await;
            assert_eq!(next["clientRequestId"], "after-review-removal");
        }).await.unwrap();
        fixture.close().await;
    }).await;
}

async fn configure_telegram(fixture: &Fixture, script: &RecordingTelegram) {
    api(
        fixture,
        "PUT",
        "app/telegram/token",
        json!({"botToken":"123:token"}),
    )
    .await;
    let link = api(fixture, "POST", "app/telegram/recipient/link", Value::Null).await;
    let (_, code) = link["linkUrl"]
        .as_str()
        .unwrap()
        .split_once("start=")
        .unwrap();
    script.answer_updates(json!([{
        "update_id":7,
        "message":{"text":format!("/start {code}"),
            "chat":{"id":4242,"type":"private"},"from":{"username":"Someone"}},
    }]));
    api(
        fixture,
        "POST",
        "app/telegram/recipient/resolve",
        Value::Null,
    )
    .await;
    telegram_enabled(fixture, true).await;
}

async fn telegram_enabled(fixture: &Fixture, enabled: bool) {
    api(
        fixture,
        "PUT",
        "app/settings",
        json!({
            "ui":{"notifications":{"telegram":{"enabled":enabled}}}
        }),
    )
    .await;
}

#[tokio::test]
async fn startup_does_not_drain_empty_queues_or_read_transcripts_for_telegram() {
    LocalSet::new()
        .run_until(async {
            for enabled in [false, true] {
                let fixture = Fixture::open(true).await;
                let runtime = &fixture.controller.chats().execution.runtime;
                let registry = fixture.controller.chats().registry();
                let idle_events = Rc::new(Cell::new(0));
                let _listener = runtime.coordinator.on_chat_idle({
                    let idle_events = idle_events.clone();
                    move |chat| {
                        assert_eq!(chat, CHAT);
                        idle_events.set(idle_events.get() + 1);
                        Ok(())
                    }
                });
                let attention = StartupAttentionProbe::attach(
                    enabled,
                    &runtime.registry,
                    &runtime.coordinator,
                    &registry,
                );
                runtime.coordinator.wait_for_dispatches().await.unwrap();
                assert_eq!(idle_events.get(), 0);
                runtime.coordinator.trigger_drain(CHAT).await.unwrap();
                runtime.coordinator.wait_for_dispatches().await.unwrap();
                assert_eq!(idle_events.get(), 1);
                assert_eq!(attention.stop_and_counts().await, (0, 0));
                assert!(fixture.provider.resumed.borrow().is_empty());
                fixture.close().await;
            }
        })
        .await;
}

async fn submit_direct(fixture: &Fixture, content: &str) -> String {
    let (status, _, reply) = fixture
        .http(
            "POST",
            "run",
            json!({
                "chatId":CHAT, "transcriptViewId":fixture.view.as_str(), "command":content,
                "clientRequestId":"direct-request", "clientMessageId":"direct-message",
            }),
        )
        .await;
    assert_eq!(status, 202, "{reply}");
    reply["turnId"].as_str().unwrap().into()
}

async fn assert_first_failure(script: &RecordingTelegram, prompt: &str, error: &str) {
    let delivered = script.first_message().await;
    assert_eq!(delivered["chat_id"], "4242");
    assert_eq!(delivered["parse_mode"], "HTML");
    let html = delivered["text"].as_str().unwrap();
    assert!(html.contains(prompt), "{html}");
    assert!(html.contains(&format!("Failed: {error}")), "{html}");
}

fn assert_failed_before_a_ledger_run(fixture: &Fixture, content: &str) {
    assert!(fixture.ledger.active_run_id(CHAT).is_none());
    assert!(fixture.provider.resumed.borrow().is_empty());
    assert_eq!(fixture.provider.start_count.get(), 0);
    let rows = fixture.rows(CHAT).unwrap();
    assert!(
        matches!(rows.last().map(|row| &row.data),
        Some(LedgerRowData::UserInput { detail }) if detail.message.content == content),
        "{rows:?}"
    );
    assert!(
        matches!(
            &rows[..rows.len() - 1],
            [] | [LedgerRow {
                data: LedgerRowData::Session { .. },
                ..
            }]
        ),
        "{rows:?}"
    );
}

async fn assert_error_in_list_and_snapshot(fixture: &Fixture) {
    let list = api(fixture, "GET", "chats", Value::Null).await;
    let chat = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == CHAT)
        .unwrap();
    assert_eq!(chat["activityStatus"], "error", "{chat}");
    let snapshot = api(
        fixture,
        "GET",
        &format!("chats/snapshot?chatId={CHAT}"),
        Value::Null,
    )
    .await;
    assert_eq!(snapshot["chat"]["activityStatus"], "error", "{snapshot}");
}

#[tokio::test]
async fn publishes_pre_run_failures_through_list_snapshot_and_websocket_while_startup_repair_is_held()
 {
    LocalSet::new()
        .run_until(async {
            for from_agent in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let release = hold_metadata_repair(root.path()).await;
                let (fixture, project) =
                    project_fault_fixture_in(root, ControllerTestHooks::default()).await;
                timeout(WAIT, async {
                    let mut browser = browser(&fixture).await;
                    let repair = fixture.controller.chats().startup_tasks();
                    assert!(!repair.is_empty());
                    let message = "Synthetic pre-run failure";
                    if from_agent {
                        let runtime = &fixture.controller.chats().execution.runtime;
                        let turn = TurnIdentity {
                            turn_id: Some("agent-pre-run".into()),
                            client_request_id: Some("agent-pre-run-request".into()),
                        };
                        runtime
                            .coordinator
                            .reserve_direct_turn(
                                &garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(),
                                &turn,
                            )
                            .unwrap();
                        runtime
                            .registry
                            .events()
                            .track_turn(
                                CHAT,
                                &TurnEventMetadata {
                                    client_request_id: turn.client_request_id,
                                    turn_id: turn.turn_id,
                                    command_type: Some(TurnCommandType::AgentRun),
                                    ..Default::default()
                                },
                            )
                            .unwrap();
                        runtime
                            .registry
                            .events()
                            .publish_run_failed(
                                CHAT,
                                "agent-pre-run",
                                &AgentRunFailureDetail {
                                    code: "INTERNAL_ERROR".into(),
                                    message: Some(message.into()),
                                },
                                None,
                            )
                            .await;
                    } else {
                        project.failure.set(Some((message, false)));
                        submit_direct(&fixture, "Synthetic failed input").await;
                    }
                    let activity = loop {
                        let event = browser.next_matching(&["chat-activity-updated"]).await;
                        if event["activityStatus"] == "error" {
                            break event;
                        }
                    };
                    assert_eq!(activity["chatId"], CHAT);
                    assert!(
                        fixture
                            .rows(CHAT)
                            .unwrap()
                            .iter()
                            .all(|row| !matches!(row.data, LedgerRowData::RunEnded { .. }))
                    );
                    assert_error_in_list_and_snapshot(&fixture).await;
                    assert!(!repair.is_empty());
                    release.release();
                    while !repair.is_empty() {
                        tokio::task::yield_now().await;
                    }
                    assert_error_in_list_and_snapshot(&fixture).await;
                })
                .await
                .unwrap();
                fixture.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn notifies_after_a_direct_queued_or_offline_dispatch_fails_before_a_ledger_run_begins() {
    LocalSet::new()
        .run_until(async {
            for (queued, offline, resuming) in [
                (false, false, false),
                (true, false, false),
                (false, true, false),
                (false, false, true),
                (true, false, true),
            ] {
                let script = Rc::new(RecordingTelegram::default());
                let (fixture, project) = project_fault_fixture(telegram_hooks(&script)).await;
                if resuming {
                    fixture
                        .append(
                            CHAT,
                            &fixture.view,
                            &[LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: None,
                                data: LedgerRowData::Session { detail: session() },
                            }],
                        )
                        .unwrap();
                }
                timeout(WAIT, async {
                    configure_telegram(&fixture, &script).await;
                    let runtime = &fixture.controller.chats().execution.runtime;
                    let order = Rc::new(RefCell::new(Vec::new()));
                    let _input = runtime.registry.subscribe_transcript_commits(Rc::new({
                        let order = order.clone();
                        move |commit| {
                            if let garcon_ledger::service::TranscriptCommitEvent::Rows {
                                rows, ..
                            } = commit.as_ref()
                                && rows
                                    .iter()
                                    .any(|row| matches!(row.data, LedgerRowData::UserInput { .. }))
                            {
                                order.borrow_mut().push("input");
                            }
                            ListenerWork::Synchronous(Ok(()))
                        }
                    }));
                    let _failure = runtime.coordinator.on_turn_failed({
                        let order = order.clone();
                        move |_, _, _| {
                            order.borrow_mut().push("failure");
                            Ok(())
                        }
                    });
                    let error = "Synthetic source unavailable";
                    project.failure.set(Some((error, offline)));
                    if queued {
                        enqueue(&fixture, "failed input").await;
                        fixture.execution().trigger_drain(CHAT).await.unwrap();
                    } else {
                        submit_direct(&fixture, "Synthetic failed input").await;
                    }
                    fixture.execution().wait_for_dispatches().await.unwrap();
                    fixture.execution().wait_for_execution_owners().await;
                    fixture
                        .ledger
                        .capture_after_commit_dispatch(CHAT, || ())
                        .await;
                    assert_eq!(
                        *order.borrow(),
                        ["input", "failure"],
                        "queued={queued} offline={offline} resuming={resuming}"
                    );
                    assert_first_failure(&script, "Synthetic failed input", error).await;
                    assert!(!fixture.execution().owns_execution(CHAT));
                    assert_eq!(project.resolve_count.get(), 1);
                    assert_failed_before_a_ledger_run(&fixture, "Synthetic failed input");
                })
                .await
                .unwrap();
                fixture.close().await;
                assert_eq!(script.count(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn notifies_on_direct_failure_while_an_unpaused_follow_up_waits_for_its_offline_executor() {
    LocalSet::new()
        .run_until(async {
            let script = Rc::new(RecordingTelegram::default());
            let (fixture, project) = project_fault_fixture(telegram_hooks(&script)).await;
            timeout(WAIT, async {
                configure_telegram(&fixture, &script).await;
                let (entered, started) = oneshot::channel();
                let (release, held) = oneshot::channel();
                project.hold_resolution.set(Some((entered, held)));
                project.failure.set(Some(("Executor unavailable", true)));
                submit_direct(&fixture, "Synthetic failed input").await;
                started.await.unwrap();
                let queued = enqueue(&fixture, "waiting follow-up").await;
                release.send(()).unwrap();
                assert_first_failure(&script, "Synthetic failed input", "Executor unavailable")
                    .await;
                fixture.execution().trigger_drain(CHAT).await.unwrap();
                fixture.execution().wait_for_dispatches().await.unwrap();
                let state = fixture
                    .execution()
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap();
                assert!(state.pause.is_none());
                assert!(matches!(state.entries.as_slice(), [entry]
                if entry.id == queued && entry.content == "Synthetic waiting follow-up"));
                assert_eq!(project.resolve_count.get(), 1);
                assert!(!fixture.execution().owns_execution(CHAT));
                assert_failed_before_a_ledger_run(&fixture, "Synthetic failed input");
            })
            .await
            .unwrap();
            fixture.close().await;
            assert_eq!(script.count(), 1);
        })
        .await;
}

#[tokio::test]
async fn publishes_unavailable_project_queue_warnings_as_operational_notices() {
    LocalSet::new()
        .run_until(async {
            let (fixture, project) = project_fault_fixture(ControllerTestHooks::default()).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                let registry = fixture.controller.chats().registry();
                let path = registry.get_chat(CHAT).unwrap().project_path;
                let reason = ProjectUnavailableReason::NotFound;
                let error = garcon_interface::domain_error::DomainError::new_project_unavailable(
                    &path, reason,
                );
                let guard = fixture
                    .execution()
                    .reserve_direct_turn(
                        &garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(),
                        &TurnIdentity {
                            turn_id: Some("hold-dispatch".into()),
                            client_request_id: Some("guard-request".into()),
                        },
                    )
                    .unwrap();
                fixture
                    .execution()
                    .create_chat_queue_entry(CHAT, "Synthetic queued input".into(), None)
                    .await
                    .unwrap();
                project.missing.set(true);
                fixture
                    .execution()
                    .release_direct_turn(&guard)
                    .await
                    .unwrap();
                fixture.execution().trigger_drain(CHAT).await.unwrap();
                let notice = browser
                    .next_matching(&["chat-operational-notice", "chat-messages"])
                    .await;
                assert_eq!(notice["type"], "chat-operational-notice");
                assert_eq!(notice["chatId"], CHAT);
                assert_eq!(notice["noticeType"], "warning");
                assert_eq!(notice["content"], error.message);
                assert_eq!(
                    notice["detail"],
                    json!({
                        "type":"project-unavailable","projectPath":path,"reason":"not-found",
                    })
                );
                assert!(fixture.rows(CHAT).unwrap().is_empty());
                let state = fixture
                    .execution()
                    .read_chat_execution_control(CHAT)
                    .await
                    .unwrap();
                assert_eq!(state.entries.len(), 1);
                assert!(state.pause.is_some());
                assert_eq!(project.resolve_count.get(), 0);
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn removes_a_validated_permission_without_a_terminal_after_one_attention_callback() {
    LocalSet::new().run_until(async {
        let script = Rc::new(RecordingTelegram::default());
        let fixture = Fixture::open_with_hooks(true, telegram_hooks(&script)).await;
        timeout(WAIT, async {
            configure_telegram(&fixture, &script).await;
            let mut browser = browser(&fixture).await;
            fixture.provider.request_permission.set(true);
            let (turn, release_provider) = start_held_run(&fixture).await;
            let upsert = browser.next_matching(&["chat-transient-feed-mutation"]).await;
            assert_eq!(upsert["mutation"]["kind"], "upsert");
            let delivery = script.first_message().await;
            assert_eq!(delivery["chat_id"], "4242");
            assert_eq!(delivery["parse_mode"], "HTML");
            let control = ChatTransientControlAction {
                server_instance_id: fixture.controller.instance_id.clone(),
                chat_id: CHAT.into(), run_id: turn.clone(),
                permission_occurrence_id: upsert["mutation"]["row"]["permissionOccurrenceId"].as_str().unwrap().into(),
            };
            let claim = fixture.ledger.claim_permission_resolution(&control).unwrap();
            fixture.ledger.retire_permission_resolution(&claim);
            let retired = browser.next_matching(&["chat-transient-feed-mutation"]).await;
            assert_eq!(retired["mutation"], json!({"kind":"remove", "permissionOccurrenceId":control.permission_occurrence_id}));
            assert_eq!(retired["transientRevision"], upsert["transientRevision"].as_u64().unwrap() + 1);
            assert!(fixture.ledger.is_run_active(CHAT, Some(&turn)));
            assert!(fixture.rows(CHAT).unwrap().iter().all(|row|
                !matches!(row.data, LedgerRowData::RunEnded { .. })));
            telegram_enabled(&fixture, false).await;
            release_provider.send(()).unwrap();
        }).await.unwrap();
        fixture.close().await;
        assert_eq!(script.count(), 1);
    }).await;
}

fn capture_resume(fixture: &Fixture) -> oneshot::Receiver<AgentExecutionContextV5> {
    let (sent, received) = oneshot::channel();
    fixture
        .provider
        .before_resume
        .set(Some(Box::new(move |request| {
            sent.send(request.context.clone()).unwrap();
        })));
    received
}

fn finish_with_response(fixture: &Fixture, context: &AgentExecutionContextV5, text: &str) {
    publish(
        &fixture.provider.listeners,
        context,
        AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
            run_id: context.run_id.clone(),
            outcome: AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text { text: text.into() }),
            },
            working_directory: None,
        }),
    )
    .unwrap();
}

fn fail_provider(provider: &Provider, context: &AgentExecutionContextV5, message: &str) {
    publish(
        &provider.listeners,
        context,
        AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
            run_id: context.run_id.clone(),
            outcome: AgentRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "INTERNAL_ERROR".into(),
                    message: Some(message.into()),
                }),
            },
            working_directory: None,
        }),
    )
    .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailurePoint {
    BeforeRun,
    DuringDrain,
    AfterDrain,
}

#[tokio::test]
async fn notifies_on_failure_without_dispatching_a_paused_queue_tail() {
    LocalSet::new().run_until(async {
        for (point, ready) in [
            (FailurePoint::BeforeRun, true), (FailurePoint::BeforeRun, false),
            (FailurePoint::DuringDrain, true), (FailurePoint::DuringDrain, false),
            (FailurePoint::AfterDrain, true),
        ] {
            let script = Rc::new(RecordingTelegram::default());
            let (fixture, project) = project_fault_fixture(telegram_hooks(&script)).await;
            timeout(WAIT, async {
                configure_telegram(&fixture, &script).await;
                let execution = fixture.execution();
                let guard = execution.reserve_direct_turn(&garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(), &TurnIdentity {
                    turn_id: Some("hold-dispatch".into()), client_request_id: Some("guard-request".into()),
                }).unwrap();
                let failed = enqueue(&fixture, "failed input").await;
                let retained = enqueue(&fixture, "retained input").await;
                let error = "Synthetic source unavailable";
                let mut after_launch = None;
                match point {
                    FailurePoint::BeforeRun => project.failure.set(Some((error, !ready))),
                    FailurePoint::DuringDrain => {
                        let provider = Rc::downgrade(&fixture.provider);
                        let project = project.clone();
                        fixture.provider.before_start.set(Some(Box::new(move |request| {
                            let provider = provider.upgrade().unwrap();
                            provider.started(&request.context).unwrap();
                            project.offline.set(!ready);
                            fail_provider(&provider, &request.context, error);
                            Ok(())
                        })));
                    }
                    FailurePoint::AfterDrain => {
                        let (capture, context) = oneshot::channel();
                        fixture.provider.before_start.set(Some(Box::new(move |request| {
                            capture.send(request.context.clone()).unwrap();
                            Ok(())
                        })));
                        after_launch = Some(context);
                    }
                }
                execution.release_direct_turn(&guard).await.unwrap();
                execution.trigger_drain(CHAT).await.unwrap();
                if let Some(context) = after_launch {
                    let context = context.await.unwrap();
                    execution.wait_for_dispatches().await.unwrap();
                    assert!(fixture.ledger.is_run_active(CHAT, Some(&context.run_id)));
                    fail_provider(&fixture.provider, &context, error);
                }
                assert_first_failure(&script, "Synthetic failed input", error).await;
                execution.wait_for_execution_owners().await;
                execution.trigger_drain(CHAT).await.unwrap();
                execution.wait_for_dispatches().await.unwrap();
                let state = execution.read_chat_execution_control(CHAT).await.unwrap();
                assert!(matches!(state.pause.map(|pause| pause.kind),
                    Some(QueuePauseKind::QueuedTurnFailed { entry_id, .. }) if entry_id == failed
                ), "{point:?}, ready={ready}");
                assert!(matches!(state.entries.as_slice(), [entry] if entry.id == retained && entry.content == "Synthetic retained input"));
                assert_eq!(fixture.provider.start_count.get(), usize::from(point != FailurePoint::BeforeRun));
                assert!(fixture.provider.resumed.borrow().is_empty());
            }).await.unwrap_or_else(|_| panic!("{point:?}, ready={ready}: failure did not settle"));
            fixture.close().await;
            assert_eq!(script.count(), 1, "{point:?}, ready={ready}");
        }
    }).await;
}

#[tokio::test]
async fn offers_queued_steers_to_a_run_once_it_can_take_steering_input() {
    LocalSet::new().run_until(async {
        let provider = Rc::new(Provider::default());
        provider.steering_enabled.set(true);
        let fixture = Fixture::open_using(true, provider.clone()).await;
        timeout(WAIT, async {
            let mut browser = browser(&fixture).await;
            let context = capture_resume(&fixture);
            let (turn, release) = start_held_run(&fixture).await;
            let context = context.await.unwrap();
            assert_eq!(turn, context.run_id);
            let (status, _, reply) = fixture.http("POST", "steer", json!({
                "chatId":CHAT,"clientRequestId":"queued-guidance","clientMessageId":"guidance-input",
                "content":"Synthetic guidance","transcriptViewId":fixture.view.as_str(),
                "whenTurnUnavailable":"queue",
            })).await;
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["delivery"], "queued");
            fixture.execution().wait_for_dispatches().await.unwrap();
            provider.steer_available.set(true);
            publish(&provider.listeners, &context,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: message("assistant-message", AT, "Ordinary provider output"),
                        provider_meta: None,
                    }],
                })
            ).unwrap();
            loop {
                let event = browser.next_matching(&["chat-messages"]).await;
                if event["messages"][0]["message"]["content"] == "Ordinary provider output" {
                    break;
                }
            }
            fixture.execution().wait_for_dispatches().await.unwrap();
            let control = fixture.execution().read_chat_execution_control(CHAT).await.unwrap();
            assert_eq!(control.entries.len(), 1);
            assert!(provider.steers.borrow().is_empty());

            let delivered = Rc::new(tokio::sync::Notify::new());
            let _listener = fixture.execution().on_execution_control_updated({
                let delivered = delivered.clone();
                move |chat, state| {
                    if chat == CHAT && state.entries.is_empty() {
                        delivered.notify_one();
                    }
                    Ok(())
                }
            });
            publish(&provider.listeners, &context,
                AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Steerable {
                    run_id: turn,
                })
            ).unwrap();
            delivered.notified().await;
            assert_eq!(provider.steers.borrow().len(), 1);
            assert_eq!(provider.steers.borrow()[0].input, "Synthetic guidance");
            release.send(()).unwrap();
        }).await.unwrap();
        fixture.close().await;
    }).await;
}

#[tokio::test]
async fn notifies_once_after_a_direct_turn_and_its_queued_follow_up_using_committed_live_context() {
    LocalSet::new()
        .run_until(async {
            let script = Rc::new(RecordingTelegram::default());
            let fixture = Fixture::open_with_hooks(true, telegram_hooks(&script)).await;
            timeout(WAIT, async {
                configure_telegram(&fixture, &script).await;
                let direct = capture_resume(&fixture);
                let (turn, release_direct) = start_held_run(&fixture).await;
                let direct = direct.await.unwrap();
                assert_eq!(turn, direct.run_id);
                enqueue(&fixture, "queued follow-up").await;

                let queued = capture_resume(&fixture);
                let (entered, started) = oneshot::channel();
                let (release_queued, held) = oneshot::channel();
                fixture.provider.resume_barrier.set(Some((entered, held)));
                finish_with_response(&fixture, &direct, "Initial result");
                release_direct.send(()).unwrap();
                let queued = queued.await.unwrap();
                started.await.unwrap();
                assert_ne!(queued.run_id, direct.run_id);
                assert!(fixture.ledger.is_run_active(CHAT, Some(&queued.run_id)));
                assert_eq!(script.count(), 0);
                publish(
                    &fixture.provider.listeners,
                    &queued,
                    AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                        rows: vec![AgentProducedRow {
                            message: message("assistant-message", AT, "Intermediate output"),
                            provider_meta: None,
                        }],
                    }),
                )
                .unwrap();
                finish_with_response(&fixture, &queued, "Final queued result");
                release_queued.send(()).unwrap();
                let delivered = script.first_message().await;
                assert_eq!(delivered["chat_id"], "4242");
                assert_eq!(delivered["parse_mode"], "HTML");
                let html = delivered["text"].as_str().unwrap();
                assert!(html.contains("Synthetic queued follow-up"), "{html}");
                assert!(html.contains("Final queued result"), "{html}");
                assert!(!html.contains("Synthetic setup prompt"), "{html}");
                assert!(!html.contains("Intermediate output"), "{html}");
                fixture.execution().wait_for_execution_owners().await;
                assert!(!fixture.execution().owns_execution(CHAT));
                fixture.execution().trigger_drain(CHAT).await.unwrap();
            })
            .await
            .unwrap();
            fixture.close().await;
            assert_eq!(script.count(), 1);
        })
        .await;
}
