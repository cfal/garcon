use garcon_base::{KeyedLock, interactive_deadline::interactive_deadline};
use garcon_chats::{
    agent_command_composition::{AgentCommandLedgerNotices, AgentTicketCommands},
    agent_command_rejections::AgentCommandRejections,
    agent_command_replies::{
        AgentCommandContext, AgentCommandNotice, AgentCommandNotices, AgentCommandReplyContext,
        AgentCommandSource, GarconCommandRejectionSource,
    },
    store::{ChatRegistryPatch, ChatRemovalReason},
};
use garcon_contract::{
    garcon_command_envelope::{escape_garcon_xml_text, garcon_envelope_command_at},
    garcon_command_rejection::{
        GarconCommandIssue, GarconCommandIssueEdge, GarconCommandIssueReason,
        parse_garcon_command_rejection,
    },
    garcon_ticket_command::{GarconTicketCommand, parse_garcon_ticket_command},
    garcon_ticket_result::parse_garcon_ticket_result,
    settings::DEFAULT_REMOTE_FEATURE_SETTINGS,
    ticket_commands::{parse_markup_ticket_mutation_payload, parse_ticket_mutation_payload},
    tickets::{
        TICKET_LIMITS, TicketProjectDefault, TicketProjectKind, TicketSource, TicketWriteResult,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::sqlite_operations::LedgerResult;
use garcon_stores::tickets::{
    contracts::{TicketAuthority, markup_ticket_context},
    service::{TicketService, TicketServiceOptions},
    setup::{TicketRuntime, prepare_tickets_with_options},
    store::TicketStoreOptions,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::task::TaskTracker;

use super::*;
use garcon_execution::ticket_commands::TicketCommandController;

mod drop_order;

const CREATE: &str =
    r#"<garcon-ticket-create ref="create">{"title":"Synthetic ticket"}</garcon-ticket-create>"#;
const EXPLICIT: &str = r#"<garcon-ticket-create ref="explicit">{"title":"Synthetic ticket","project":"Explicit project"}</garcon-ticket-create>"#;

#[tokio::test]
async fn held_ticket_commit_leaves_other_requests_live_and_publishes_after_disconnect() {
    use super::super::{seed_ticket_chat, ticket_exchange};
    use super::transcript_publication::Browser;
    use garcon_stores::tickets::store::TicketStoreOptions;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let workspace = PathBuf::from(&options.workspace_dir);
            seed_ticket_chat(&workspace).await;
            let (entered, held) = oneshot::channel();
            let (release, released) = std::sync::mpsc::sync_channel(1);
            let entered = RefCell::new(Some(entered));
            let active = Arc::new(AtomicBool::new(false));
            let ticket_store = TicketStoreOptions {
                before_commit: Some(Box::new({
                    let active = active.clone();
                    move || {
                        if let Some(entered) = entered.take() {
                            active.store(true, Ordering::Release);
                            let _inactive = garcon_base::panic_containment::defer(|| {
                                active.store(false, Ordering::Release);
                            });
                            let _ = entered.send(());
                            released
                                .recv_timeout(WAIT)
                                .map_err(Box::<dyn std::error::Error>::from)?;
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
                    ticket_store,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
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
            timeout(WAIT, held).await.unwrap().unwrap();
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
            assert!(
                active.load(Ordering::Acquire),
                "the transaction ended before the unrelated HTTP and WebSocket replies"
            );
            release.send(()).unwrap();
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
    use garcon_stores::tickets::store::TicketStoreOptions;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut options = config(root.path());
            options.auth_disabled = true;
            let config_dir = PathBuf::from(&options.config_dir);
            let workspace = PathBuf::from(&options.workspace_dir);
            let lock = workspace.join(WORKSPACE_LOCK_NAME);
            let (entered, held) = oneshot::channel();
            let (release, released) = std::sync::mpsc::sync_channel(1);
            let entered = RefCell::new(Some(entered));
            let ticket_store = TicketStoreOptions {
                before_commit: Some(Box::new({
                    let lock = lock.clone();
                    move || {
                        entered.take().unwrap().send(()).unwrap();
                        released.recv_timeout(WAIT).map_err(Box::<dyn std::error::Error>::from)?;
                        assert!(lock.is_dir(), "workspace lease released before SQLite committed");
                        Ok(())
                    }
                })),
                ..Default::default()
            };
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
            timeout(WAIT, held).await.expect("private CLI never reached the transaction").unwrap();

            let shutdown = tokio::task::spawn_local(controller.shutdown());
            let mut response = Vec::new();
            timeout(WAIT, stream.read_to_end(&mut response)).await.unwrap().unwrap();
            let held_lease = lock.is_dir();
            let drained = shutdown.is_finished();
            let competing = acquire_workspace_lease(
                &workspace,
                WorkspaceLeaseOptions { retries: Some(0), ..Default::default() },
            ).await;
            release.send(()).unwrap();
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

struct View(AgentCommandLedgerNotices);

impl View {
    fn from_fixture(fixture: &Fixture) -> Rc<Self> {
        Rc::new(Self(AgentCommandLedgerNotices {
            store: fixture.store.clone(),
            service: fixture.ledger.clone(),
        }))
    }
}

impl AgentCommandNotices for View {
    fn capture_chat_key(
        &self,
        chat: &str,
    ) -> LedgerResult<Option<garcon_ledger::store::LedgerKey>> {
        self.0.capture_chat_key(chat)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
    ) -> futures::future::LocalBoxFuture<'a, LedgerResult<Option<LedgerPin>>> {
        self.0.probe_existing_pinned(key)
    }

    fn existing_current_view(&self, chat: &str) -> LedgerResult<Option<TranscriptViewId>> {
        self.0.existing_current_view(chat)
    }

    fn append_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: AgentCommandNotice,
    ) -> LedgerResult<()> {
        panic!("the ticket controller appends ticket notices directly to the ledger")
    }
}

struct Delivery {
    lock: Rc<KeyedLock>,
    replies: mpsc::UnboundedSender<ServerControlInput>,
    hold: RefCell<Option<oneshot::Receiver<()>>>,
    entered: Notify,
    fail: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl AgentCommandControl for Delivery {
    async fn deliver_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition> {
        panic!("ticket commands queue results on the source chat")
    }

    async fn queue_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> LedgerResult<ServerControlDisposition> {
        self.lock
            .run_exclusive(&format!("chat:{chat}"), || async {}, None)
            .await?;
        let hold = self.hold.borrow_mut().take();
        if let Some(hold) = hold {
            self.entered.notify_one();
            hold.await?;
        }
        if self.fail.get() || signal.is_cancelled() {
            return Err("Synthetic lost delivery".into());
        }
        self.replies.send(input)?;
        Ok(ServerControlDisposition::Queued)
    }
}

struct Probes {
    paths: RefCell<Vec<String>>,
    unavailable: Cell<bool>,
    held: RefCell<Option<oneshot::Receiver<ExecutorResult<TicketProjectDefault>>>>,
    entered: Notify,
}

fn inferred(project: &str) -> TicketProjectDefault {
    TicketProjectDefault {
        project: project.into(),
        kind: TicketProjectKind::Repository,
    }
}

struct Tickets {
    server: Fixture,
    controller: TicketCommandController,
    runtime: Rc<TicketRuntime>,
    context: AgentCommandContext,
    enabled: Rc<Cell<bool>>,
    fail_invalidations: Rc<Cell<bool>>,
    invalidations: Rc<Cell<usize>>,
    delivery: Rc<Delivery>,
    replies: mpsc::UnboundedReceiver<ServerControlInput>,
    probes: Rc<Probes>,
}

impl Tickets {
    async fn open() -> Self {
        Self::open_with_store(TicketStoreOptions::default()).await
    }

    async fn open_with_store(store: TicketStoreOptions) -> Self {
        let server = Fixture::open(false).await;
        let enabled = Rc::new(Cell::new(true));
        let fail_invalidations = Rc::new(Cell::new(false));
        let invalidations = Rc::new(Cell::new(0));
        let clock = Rc::new(garcon_js::clock::ManualClock::new(1_900_000_000_000));
        let lock = Rc::new(KeyedLock::new());
        let (send, replies) = mpsc::unbounded_channel();
        let delivery = Rc::new(Delivery {
            lock: lock.clone(),
            replies: send,
            hold: RefCell::default(),
            entered: Notify::new(),
            fail: Cell::default(),
        });
        let registry = server.controller.chats().registry();
        let context = AgentCommandContext {
            replies: AgentCommandReplyContext {
                chat_exists: Rc::new({
                    let registry = registry.clone();
                    move |id| registry.has_chat(id)
                }),
                notices: View::from_fixture(&server),
                execution: delivery.clone(),
                chat_mutation_lock: lock,
                clock,
                tasks: TaskTracker::new(),
            },
            is_enabled: Rc::new({
                let enabled = enabled.clone();
                move || enabled.get()
            }),
        };
        let runtime = tickets_runtime(
            &server,
            &context,
            &fail_invalidations,
            &invalidations,
            store,
        )
        .await;
        let controller = bind(&server, &context, &runtime);
        let probes = Rc::new(Probes {
            paths: RefCell::default(),
            unavailable: Cell::default(),
            held: RefCell::default(),
            entered: Notify::new(),
        });
        server.provider.ticket_default.replace(Some(Rc::new({
            let probes = probes.clone();
            move |request, options| {
                let probes = probes.clone();
                async move {
                    assert!(options.and_then(|options| options.signal).is_some());
                    probes.paths.borrow_mut().push(request.project_path);
                    let hold = probes.held.borrow_mut().take();
                    if let Some(hold) = hold {
                        probes.entered.notify_one();
                        return hold.await?;
                    }
                    if probes.unavailable.get() {
                        Err("Synthetic executor offline".into())
                    } else {
                        Ok(inferred("Resolved project"))
                    }
                }
                .boxed_local()
            }
        })));
        Self {
            server,
            controller,
            runtime,
            context,
            enabled,
            fail_invalidations,
            invalidations,
            delivery,
            replies,
            probes,
        }
    }

    fn service(&self) -> &TicketService {
        self.runtime.service().unwrap()
    }

    fn source(&self, ordinal: u64) -> AgentCommandSource {
        AgentCommandSource {
            chat_id: CHAT.into(),
            view_id: self.server.view.clone(),
            request_ordinal: ordinal,
            run_id: Some("synthetic-run".into()),
            at: AT.into(),
        }
    }

    fn request(&self, command: &str, ordinal: u64) {
        self.controller
            .request(
                self.source(ordinal),
                parse_garcon_ticket_command(command).unwrap(),
            )
            .unwrap();
    }

    async fn result(&mut self) -> (Value, ServerControlInput) {
        let input = timeout(WAIT, self.replies.recv())
            .await
            .unwrap()
            .expect("ticket result");
        let result = serde_json::to_value(
            parse_garcon_ticket_result(&input.content).expect("markup ticket result"),
        )
        .unwrap();
        (result, input)
    }

    async fn send(&mut self, command: &str, ordinal: u64) -> Value {
        self.request(command, ordinal);
        self.result().await.0
    }

    fn hold_probe(&self) -> oneshot::Sender<ExecutorResult<TicketProjectDefault>> {
        let (release, hold) = oneshot::channel();
        assert!(self.probes.held.replace(Some(hold)).is_none());
        release
    }

    async fn probe_entered(&self) {
        timeout(WAIT, self.probes.entered.notified()).await.unwrap();
    }

    async fn set_target(&self, path: String, executor: Option<String>) {
        self.server
            .controller
            .chats()
            .registry()
            .install_agent_ownership(CHAT, executor, path, ChatRegistryPatch::default())
            .await
            .unwrap()
            .unwrap();
    }

    async fn reopen(&mut self) {
        self.runtime.close().await;
        self.runtime = tickets_runtime(
            &self.server,
            &self.context,
            &self.fail_invalidations,
            &self.invalidations,
            TicketStoreOptions::default(),
        )
        .await;
        self.controller = bind(&self.server, &self.context, &self.runtime);
    }

    async fn write(&self, xml: &str, ordinal: u64) -> TicketWriteResult {
        let GarconTicketCommand::Mutation(command) = parse_garcon_ticket_command(xml).unwrap()
        else {
            panic!("expected ticket mutation")
        };
        self.apply(
            &serde_json::to_value(command.payload).unwrap(),
            &command.reference,
            ordinal,
        )
        .await
    }

    async fn apply(&self, payload: &Value, reference: &str, ordinal: u64) -> TicketWriteResult {
        let ctx = markup_ticket_context(
            self.service().store_id().into(),
            TicketSource {
                chat_id: CHAT.into(),
                transcript_view_id: self.server.view.to_string(),
                ordinal,
            },
            reference,
            &parse_markup_ticket_mutation_payload(payload).unwrap(),
        )
        .unwrap();
        self.service()
            .write_or_replay(
                || parse_ticket_mutation_payload(payload).map_err(Into::into),
                ctx,
                &tokio_util::sync::CancellationToken::new(),
                || Ok(()),
            )
            .await
            .unwrap()
    }

    async fn drain(&self) {
        self.context.replies.tasks.close();
        timeout(WAIT, self.context.replies.tasks.wait())
            .await
            .unwrap();
    }

    async fn close(self) {
        self.controller.shutdown();
        self.drain().await;
        self.runtime.close().await;
        self.server.close().await;
    }
}

#[tokio::test]
async fn holds_the_source_chat_key_through_ticket_commit_and_publication() {
    use std::{future::poll_fn, task::Poll};

    LocalSet::new()
        .run_until(async {
            let (entered, held) = oneshot::channel();
            let (release, released) = std::sync::mpsc::sync_channel(1);
            let entered = Cell::new(Some(entered));
            let mut f = Tickets::open_with_store(TicketStoreOptions {
                before_commit: Some(Box::new(move || {
                    entered.take().unwrap().send(()).unwrap();
                    released
                        .recv_timeout(WAIT)
                        .map_err(Box::<dyn std::error::Error>::from)?;
                    Ok(())
                })),
                ..Default::default()
            })
            .await;
            f.request(EXPLICIT, 1);
            timeout(WAIT, held).await.unwrap().unwrap();
            let key = format!("chat:{CHAT}");
            let lock = f.context.replies.chat_mutation_lock.clone();
            let published = f.invalidations.clone();
            let mut competitor =
                std::pin::pin!(lock.run_exclusive(&key, || async { published.get() }, None,));
            poll_fn(|cx| {
                assert!(
                    competitor.as_mut().poll(cx).is_pending(),
                    "chat key released before settlement"
                );
                Poll::Ready(())
            })
            .await;
            release.send(()).unwrap();
            assert_eq!(timeout(WAIT, competitor).await.unwrap().unwrap(), 1);
            assert_eq!(f.result().await.0["status"], "ok");
            f.close().await;
        })
        .await;
}

async fn tickets_runtime(
    server: &Fixture,
    context: &AgentCommandContext,
    fail: &Rc<Cell<bool>>,
    invalidations: &Rc<Cell<usize>>,
    store: TicketStoreOptions,
) -> Rc<TicketRuntime> {
    let directory = server._root.path().join("ticket-commands");
    std::fs::create_dir_all(&directory).unwrap();
    let (fail, invalidations) = (fail.clone(), invalidations.clone());
    Rc::new(
        prepare_tickets_with_options(&directory, store)
            .await
            .bind(TicketServiceOptions {
                chat_exists: context.replies.chat_exists.clone(),
                commands_enabled: context.is_enabled.clone(),
                clock: context.replies.clock.clone(),
                on_invalidated: Some(Rc::new(move |_| {
                    invalidations.set(invalidations.get() + 1);
                    if fail.get() {
                        Err("Synthetic ticket invalidation failure".into())
                    } else {
                        Ok(())
                    }
                })),
            }),
    )
}

fn bind(
    server: &Fixture,
    context: &AgentCommandContext,
    runtime: &Rc<TicketRuntime>,
) -> TicketCommandController {
    let surface = server.controller.chats();
    TicketCommandController::new(
        context.clone(),
        surface.registry(),
        server.ledger.clone(),
        runtime.clone(),
        surface.execution.runtime.manager.clone(),
    )
}

async fn assert_ticket_feedback_waits_for_the_next_turn(rejection: bool) {
    let provider = Rc::new(Provider::default());
    provider.steering_enabled.set(true);
    provider.steer_available.set(true);
    let server = Fixture::open_using(true, provider).await;
    let (source_run, release_source) = super::http_queue::start_held_run(&server).await;
    let execution = server.execution();
    assert!(
        execution
            .capture_steer_target(CHAT, interactive_deadline())
            .await
            .unwrap()
            .is_some_and(|target| target.turn_id == source_run && target.provider_target.is_some()),
        "the active provider would accept a steer"
    );

    let surface = server.controller.chats();
    let registry = surface.registry();
    let context = AgentCommandContext {
        replies: AgentCommandReplyContext {
            chat_exists: Rc::new(move |chat| registry.has_chat(chat)),
            notices: View::from_fixture(&server),
            execution: Rc::new(AgentCommandQueue(execution.clone())),
            chat_mutation_lock: surface
                .execution
                .session_commands
                .support
                .chat_mutation_lock
                .clone(),
            clock: Rc::new(garcon_js::clock::ManualClock::new(1_900_000_000_000)),
            tasks: TaskTracker::new(),
        },
        is_enabled: Rc::new(|| true),
    };
    let runtime = tickets_runtime(
        &server,
        &context,
        &Rc::default(),
        &Rc::default(),
        TicketStoreOptions::default(),
    )
    .await;
    let commands = bind(&server, &context, &runtime);
    let rejections = AgentCommandRejections::new(
        context.replies.clone(),
        Rc::new(|| DEFAULT_REMOTE_FEATURE_SETTINGS.agent_commands),
    );
    if rejection {
        rejections.reject(
            GarconCommandRejectionSource {
                chat_id: CHAT.into(),
                view_id: server.view.clone(),
                notice_ordinal: 2,
            },
            vec![GarconCommandIssue {
                command: garcon_envelope_command_at(CREATE, 0.0).unwrap(),
                reason: GarconCommandIssueReason::Malformed,
                edge: GarconCommandIssueEdge::Leading,
            }],
        );
    } else {
        commands
            .request(
                AgentCommandSource {
                    chat_id: CHAT.into(),
                    view_id: server.view.clone(),
                    request_ordinal: 1,
                    run_id: Some(source_run.clone()),
                    at: AT.into(),
                },
                parse_garcon_ticket_command("<garcon-ticket-list />").unwrap(),
            )
            .unwrap();
    }

    context.replies.tasks.close();
    timeout(WAIT, context.replies.tasks.wait()).await.unwrap();
    assert!(
        server.provider.steers.borrow().is_empty(),
        "ticket feedback must not be sent as a steer"
    );
    assert_eq!(server.provider.resumed.borrow().len(), 1);
    let pending = execution.read_chat_execution_control(CHAT).await.unwrap();
    let [entry] = pending.control_entries.as_slice() else {
        panic!("expected exactly one queued ticket reply: {pending:?}");
    };
    assert_eq!(entry.input.transcript_view_id, server.view.as_str());
    assert!(entry.input.receipt.is_none());
    assert!(pending.entries.is_empty());
    let content = &entry.input.content;
    if rejection {
        let rejection = parse_garcon_command_rejection(content).unwrap();
        assert_eq!(rejection.source_view_id, server.view.as_str());
        assert_eq!(rejection.source_ordinal, 2);
    } else {
        let result = serde_json::to_value(parse_garcon_ticket_result(content).unwrap()).unwrap();
        assert_eq!(result["command"], "list");
        assert_eq!(result["status"], "ok");
        assert_eq!(result["requestOrdinal"], 1);
    }

    let accepted = Rc::new(Cell::new(0));
    let _accepted = execution.on_input_accepted({
        let accepted = accepted.clone();
        move |_, _| {
            accepted.set(accepted.get() + 1);
            Ok(())
        }
    });
    let (resumed, resume) = oneshot::channel();
    server
        .provider
        .before_resume
        .set(Some(Box::new(move |request| {
            resumed
                .send((
                    request.context.chat_id.clone(),
                    request.context.run_id.clone(),
                ))
                .unwrap();
        })));
    let (entered, dispatched) = oneshot::channel();
    let (release, held) = oneshot::channel();
    server.provider.resume_barrier.set(Some((entered, held)));
    release_source.send(()).unwrap();
    timeout(WAIT, dispatched).await.unwrap().unwrap();
    let (chat, run) = resume.await.unwrap();
    assert_eq!(chat, CHAT);
    assert_ne!(run, source_run);
    assert_eq!(server.provider.resumed.borrow().get(1), Some(content));
    let drained = execution.read_chat_execution_control(CHAT).await.unwrap();
    assert!(drained.control_entries.is_empty());
    assert!(drained.entries.is_empty());

    let (idle, settled) = oneshot::channel();
    let _idle = idle_once(execution, idle);
    release.send(()).unwrap();
    timeout(WAIT, settled).await.unwrap().unwrap();
    execution.wait_for_dispatches().await.unwrap();
    assert_eq!(accepted.get(), 0);
    assert_eq!(server.provider.resumed.borrow().len(), 2);
    let rows = server.rows(CHAT).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row.data, LedgerRowData::UserInput { .. }))
            .count(),
        1,
        "only the source turn is admitted as user input"
    );
    rejections.shutdown();
    commands.shutdown();
    runtime.close().await;
    server.close().await;
}

#[tokio::test]
async fn queues_ticket_rejection_even_when_the_active_turn_would_acknowledge_but_not_sample_a_steer()
 {
    LocalSet::new()
        .run_until(assert_ticket_feedback_waits_for_the_next_turn(true))
        .await;
}

#[tokio::test]
async fn queues_ticket_result_even_when_the_active_turn_would_acknowledge_but_not_sample_a_steer() {
    LocalSet::new()
        .run_until(assert_ticket_feedback_waits_for_the_next_turn(false))
        .await;
}

#[tokio::test]
async fn unavailable_executors_reject_automatic_defaults_while_permitting_explicit_projects() {
    LocalSet::new()
        .run_until(async {
            let mut f = Tickets::open().await;
            f.probes.unavailable.set(true);
            let refused = f.send(CREATE, 1).await;
            assert_eq!(refused["status"], "error");
            assert_eq!(refused["errorCode"], "TICKET_PROJECT_UNAVAILABLE");
            assert!(
                f.service()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
            let explicit = f.send(EXPLICIT, 2).await;
            assert_eq!(explicit["status"], "ok");
            assert_eq!(explicit["ticketId"], "G-1");
            assert_eq!(
                f.service()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items[0]
                    .project,
                "Explicit project"
            );
            assert_eq!(f.probes.paths.borrow().len(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn commits_attributed_writes_compact_notices_and_result_delivery_outside_the_source_lock() {
    LocalSet::new().run_until(async {
        let mut f = Tickets::open().await;
        f.request(CREATE, 1);
        let (result, reply) = f.result().await;
        assert_eq!(result["command"], "create");
        assert_eq!(result["ref"], "create");
        assert_eq!(result["ticketId"], "G-1");
        assert_eq!(result["status"], "ok");
        assert_eq!(result["requestOrdinal"], 1);
        assert_eq!(reply.transcript_view_id, f.server.view);
        assert!(reply.receipt.is_none());
        let ticket = f.service().reader(&CancellationToken::new(), || Ok(())).await.unwrap().read(&json!({"ticketId":"G-1"}), &TicketAuthority::Chat { chat_id: CHAT.into() }).await.unwrap().ticket;
        let ticket = serde_json::to_value(ticket).unwrap();
        assert_eq!(ticket["project"], "Resolved project");
        assert_eq!(ticket["createdBy"], json!({"kind":"chat", "chatId":CHAT, "provenance":"observed"}));
        let history = f.service().reader(&CancellationToken::new(), || Ok(())).await.unwrap().history(&json!({"ticketId":"G-1"})).await.unwrap();
        assert_eq!(serde_json::to_value(&history.items[0]).unwrap()["source"], json!({
            "chatId":CHAT, "transcriptViewId":f.server.view, "ordinal":1,
        }));
        let rows = f.server.rows(CHAT).unwrap();
        assert!(matches!(&rows[..], [LedgerRow { data: LedgerRowData::Notice { message, detail }, .. }]
            if message == "Created ticket G-1" && serde_json::to_value(detail).unwrap().get("title").is_none()));
        assert!(!serde_json::to_string(&rows).unwrap().contains("Synthetic ticket"));
        f.close().await;
    }).await;
}

#[tokio::test]
async fn resolves_automatic_projects_on_the_captured_executor_and_fences_same_path_executor_changes()
 {
    LocalSet::new()
        .run_until(async {
            let mut f = Tickets::open().await;
            let manager = f
                .server
                .controller
                .chats()
                .execution
                .runtime
                .manager
                .clone();
            let remote = manager
                .create(
                    json!({"direction":"executor-connects", "label":"Synthetic executor"}),
                    Some("https://synthetic.invalid".into()),
                    None,
                )
                .await
                .unwrap();
            let path = f
                .server
                .controller
                .chats()
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .project_path;
            let release = f.hold_probe();
            f.request(CREATE, 1);
            f.probe_entered().await;
            assert_eq!(
                f.probes.paths.borrow().as_slice(),
                std::slice::from_ref(&path)
            );
            f.set_target(path, Some(remote.id)).await;
            release.send(Ok(inferred("Obsolete"))).unwrap();
            assert_eq!(f.result().await.0["errorCode"], "TICKET_SOURCE_UNAVAILABLE");
            assert_eq!(
                f.send(CREATE, 2).await["errorCode"],
                "TICKET_PROJECT_UNAVAILABLE"
            );
            assert_eq!(
                f.probes.paths.borrow().len(),
                1,
                "an explicit remote never probes Local"
            );
            assert!(
                f.service()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn returns_the_original_committed_result_before_probing_a_moved_or_missing_project() {
    LocalSet::new().run_until(async {
        let mut f = Tickets::open().await;
        let created = f.send(CREATE, 1).await;
        assert_eq!(created["status"], "ok");
        f.write(r#"<garcon-ticket-update ref="edit" ticket-id="G-1" expected-revision="1">{"title":"Later title"}</garcon-ticket-update>"#, 2).await;
        let missing = f.server._root.path().join("unavailable");
        f.set_target(missing.to_str().unwrap().into(), None).await;
        f.probes.unavailable.set(true);
        f.reopen().await;
        let retry = f.send(CREATE, 7).await;
        assert_eq!(retry["requestOrdinal"], 7);
        assert_eq!(retry["data"], created["data"]);
        assert_eq!(f.probes.paths.borrow().len(), 1);
        let found = f.service().reader(&CancellationToken::new(), || Ok(())).await.unwrap().list(&json!({})).await.unwrap().items;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Later title");
        let changed = CREATE.replace("Synthetic ticket", "Different input");
        assert_eq!(f.send(&changed, 8).await["errorCode"], "TICKET_REQUEST_CONFLICT");
        f.close().await;
    }).await;
}

#[tokio::test]
async fn fences_source_loss_cancellation_and_shutdown_while_a_default_is_held() {
    LocalSet::new()
        .run_until(async {
            for fence in ["view", "delete", "cancel", "shutdown"] {
                let mut f = Tickets::open().await;
                let release = f.hold_probe();
                f.request(CREATE, 1);
                f.probe_entered().await;
                match fence {
                    "view" => {
                        let replacement =
                            garcon_ledger::contracts::transcript_view_id("replacement").unwrap();
                        f.server
                            .replace_view(garcon_ledger::store::StageViewInput {
                                view_id: replacement.clone(),
                                content_start_ordinal: 1,
                                rows: &[],
                            })
                            .await
                            .unwrap();
                    }
                    "delete" => assert!(
                        f.server
                            .controller
                            .chats()
                            .registry()
                            .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                            .unwrap()
                    ),
                    "cancel" => f.controller.discard_source(CHAT),
                    "shutdown" => f.controller.shutdown(),
                    _ => unreachable!(),
                }
                release.send(Ok(inferred("Obsolete"))).unwrap();
                f.drain().await;
                assert!(
                    f.service()
                        .reader(&CancellationToken::new(), || Ok(()))
                        .await
                        .unwrap()
                        .list(&json!({}))
                        .await
                        .unwrap()
                        .items
                        .is_empty(),
                    "{fence}"
                );
                assert!(f.replies.try_recv().is_err(), "{fence}");
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn revalidates_settings_after_the_probe_even_for_a_committed_duplicate() {
    LocalSet::new()
        .run_until(async {
            let mut f = Tickets::open().await;
            let release = f.hold_probe();
            f.request(CREATE, 1);
            f.probe_entered().await;
            assert_eq!(f.send(CREATE, 2).await["status"], "ok");
            f.enabled.set(false);
            release.send(Ok(inferred("Obsolete"))).unwrap();
            let failure = f.result().await.0;
            assert_eq!(failure["requestOrdinal"], 1);
            assert_eq!(failure["errorCode"], "TICKET_COMMANDS_DISABLED");
            assert_eq!(
                f.service()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .len(),
                1
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn gates_reads_and_writes_but_a_notice_or_invalidation_failure_does_not_hide_committed_success()
 {
    LocalSet::new().run_until(async {
        let mut f = Tickets::open().await;
        f.enabled.set(false);
        assert_eq!(f.send(CREATE, 1).await["errorCode"], "TICKET_COMMANDS_DISABLED");
        assert_eq!(f.send("<garcon-ticket-list />", 2).await["errorCode"], "TICKET_COMMANDS_DISABLED");
        assert!(f.probes.paths.borrow().is_empty());
        assert!(f.service().reader(&CancellationToken::new(), || Ok(())).await.unwrap().list(&json!({})).await.unwrap().items.is_empty());
        f.enabled.set(true);
        f.fail_invalidations.set(true);
        let db = rusqlite::Connection::open(&f.server.db).unwrap();
        db.execute_batch("CREATE TRIGGER refuse_ticket_notice BEFORE INSERT ON transcript_rows
            WHEN NEW.kind = 'notice' BEGIN SELECT RAISE(ABORT, 'Synthetic notice write failure'); END;").unwrap();
        let success = f.send(CREATE, 3).await;
        assert_eq!(success["status"], "ok");
        assert_eq!(success["ticketId"], "G-1");
        assert_eq!(f.invalidations.get(), 1);
        assert_eq!(f.service().reader(&CancellationToken::new(), || Ok(())).await.unwrap().list(&json!({})).await.unwrap().items.len(), 1);
        db.execute_batch("DROP TRIGGER refuse_ticket_notice").unwrap();
        f.close().await;
    }).await;
}

#[tokio::test]
async fn lost_delivery_and_postcommit_cancellation_preserve_durable_retry_results() {
    LocalSet::new()
        .run_until(async {
            for cancel in [false, true] {
                let mut f = Tickets::open().await;
                let (release, hold) = oneshot::channel();
                f.delivery.hold.replace(Some(hold));
                f.delivery.fail.set(!cancel);
                f.request(CREATE, 1);
                timeout(WAIT, f.delivery.entered.notified()).await.unwrap();
                let committed = f
                    .service()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap();
                assert_eq!(committed.items.len(), 1);
                assert_eq!(committed.items[0].id, "G-1");
                if cancel {
                    f.controller.discard_source(CHAT);
                }
                release.send(()).unwrap();
                f.drain().await;
                assert!(f.replies.try_recv().is_err());
                f.delivery.fail.set(false);
                f.reopen().await;
                let retry = f.send(CREATE, 3).await;
                assert_eq!(retry["status"], "ok");
                assert_eq!(retry["ticketId"], "G-1");
                assert_eq!(
                    f.service()
                        .reader(&CancellationToken::new(), || Ok(()))
                        .await
                        .unwrap()
                        .history(&json!({"ticketId":"G-1"}))
                        .await
                        .unwrap()
                        .items
                        .len(),
                    1
                );
                assert_eq!(f.probes.paths.borrow().len(), 1);
                f.close().await;
            }
        })
        .await;
}

fn query_tag(name: &str, ticket: Option<&str>, query: Value) -> String {
    let attributes = ticket
        .map(|id| format!(r#" ticket-id="{id}""#))
        .unwrap_or_default();
    format!(
        "<garcon-ticket-{name}{attributes}>{}</garcon-ticket-{name}>",
        escape_garcon_xml_text(&query.to_string())
    )
}

#[tokio::test]
async fn byte_packs_lists_and_mutable_comment_continuations_without_skipping_overflow_records() {
    LocalSet::new().run_until(async {
        let mut f = Tickets::open().await;
        let project = "&".repeat(3000);
        for index in 0..15 {
            f.apply(&json!({"action":"create", "input":{
                "title":format!("Synthetic {index}"), "project":project,
            }}), &format!("seed-{index}"), index + 1).await;
        }
        let mut numbers = Vec::new();
        let mut query = json!({"limit":100, "project":project});
        for ordinal in 20..35 {
            f.request(&query_tag("list", None, query), ordinal);
            let (response, delivered) = f.result().await;
            assert_eq!(response["status"], "ok");
            assert_eq!(response["context"], json!({"filters":{"project":project}}));
            assert!(delivered.content.len() <= TICKET_LIMITS.markup_bytes);
            numbers.extend(response["data"]["items"].as_array().unwrap().iter().map(|ticket| ticket["number"].as_u64().unwrap()));
            let before = &response["data"]["nextBeforeNumber"];
            if before.is_null() { break; }
            query = json!({"limit":100, "project":project, "beforeNumber":before,
                "expectedCollectionRevision":response["data"]["collectionRevision"],
            });
        }
        assert_eq!(numbers, (1..=15).rev().collect::<Vec<_>>());
        for index in 0..5 {
            f.write(&format!(r#"<garcon-ticket-comment ref="comment-{index}" ticket-id="G-1">Comment {index}</garcon-ticket-comment>"#), 50 + index).await;
        }
        let query = |value| query_tag("read", Some("G-1"), value);
        let first = f.send(&query(json!({"commentLimit":2})), 61).await;
        let next_query = query(json!({"commentLimit":2,
            "beforeCommentSequence":first["data"]["comments"]["nextBeforeSequence"],
            "expectedCollectionRevision":first["data"]["collectionRevision"],
        }));
        let next = f.send(&next_query, 62).await;
        let sequences = |reply: Value| reply["data"]["comments"]["items"].as_array().unwrap().iter().map(|comment| comment["sequence"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(sequences(first), [4, 5]);
        assert_eq!(sequences(next), [2, 3]);
        f.write(r#"<garcon-ticket-comment ref="later" ticket-id="G-1">Later</garcon-ticket-comment>"#, 63).await;
        assert_eq!(f.send(&next_query, 64).await["errorCode"], "TICKET_COLLECTION_CHANGED");
        f.close().await;
    }).await;
}

#[tokio::test]
async fn returns_typed_single_record_overflow_with_a_metadata_only_escape_hatch() {
    LocalSet::new()
        .run_until(async {
            let mut f = Tickets::open().await;
            f.write(EXPLICIT, 1).await;
            f.apply(
                &json!({"action":"comment", "ticketId":"G-1",
                    "body":"<".repeat(TICKET_LIMITS.body_bytes),
                }),
                "oversized-comment",
                2,
            )
            .await;
            let read = f.send(r#"<garcon-ticket-read ticket-id="G-1" />"#, 3).await;
            assert_eq!(read["errorCode"], "TICKET_RESULT_TOO_LARGE");
            let metadata = f
                .send(
                    &query_tag(
                        "read",
                        Some("G-1"),
                        json!({"includeDescription":false, "commentLimit":0}),
                    ),
                    4,
                )
                .await;
            assert_eq!(metadata["status"], "ok");
            assert!(metadata["data"]["ticket"]["description"].is_null());
            assert_eq!(metadata["data"]["comments"]["items"], json!([]));
            let history = f
                .send(r#"<garcon-ticket-history ticket-id="G-1" />"#, 5)
                .await;
            assert_eq!(history["errorCode"], "TICKET_RESULT_TOO_LARGE");
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn rejects_changed_context_for_new_work_without_committing_a_ticket() {
    LocalSet::new()
        .run_until(async {
            let mut f = Tickets::open().await;
            let release = f.hold_probe();
            f.request(CREATE, 1);
            f.probe_entered().await;
            let path = f.server._root.path().join("moved");
            f.set_target(path.to_str().unwrap().into(), None).await;
            release.send(Ok(inferred("Obsolete"))).unwrap();
            assert_eq!(f.result().await.0["errorCode"], "TICKET_SOURCE_UNAVAILABLE");
            assert!(
                f.service()
                    .reader(&CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap()
                    .list(&json!({}))
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn rechecks_a_concurrent_committed_duplicate_before_a_changed_path_or_failed_probe() {
    LocalSet::new()
        .run_until(async {
            for changed_path in [false, true] {
                let mut f = Tickets::open().await;
                let release = f.hold_probe();
                f.request(CREATE, 1);
                f.probe_entered().await;
                let winner = f.send(CREATE, 2).await;
                assert_eq!(winner["requestOrdinal"], 2);
                assert_eq!(winner["status"], "ok");
                if changed_path {
                    let path = f.server._root.path().join("moved");
                    f.set_target(path.to_str().unwrap().into(), None).await;
                    release.send(Ok(inferred("Obsolete"))).unwrap();
                } else {
                    release.send(Err("Synthetic failed probe".into())).unwrap();
                }
                let duplicate = f.result().await.0;
                assert_eq!(duplicate["requestOrdinal"], 1);
                assert_eq!(duplicate["status"], "ok");
                assert_eq!(duplicate["data"], winner["data"]);
                assert_eq!(
                    f.service()
                        .reader(&CancellationToken::new(), || Ok(()))
                        .await
                        .unwrap()
                        .list(&json!({}))
                        .await
                        .unwrap()
                        .items
                        .len(),
                    1
                );
                f.close().await;
            }
        })
        .await;
}
