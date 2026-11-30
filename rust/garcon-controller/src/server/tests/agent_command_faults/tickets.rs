use garcon_base::{KeyedLock, interactive_deadline::interactive_deadline};
use garcon_chats::{
    agent_command_composition::AgentTicketCommands,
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
    setup::{TicketRuntime, initialize_tickets},
};
use tokio::sync::{Notify, mpsc};
use tokio_util::task::TaskTracker;

use super::*;
use crate::ticket_commands::TicketCommandController;

const CREATE: &str =
    r#"<garcon-ticket-create ref="create">{"title":"Synthetic ticket"}</garcon-ticket-create>"#;
const EXPLICIT: &str = r#"<garcon-ticket-create ref="explicit">{"title":"Synthetic ticket","project":"Explicit project"}</garcon-ticket-create>"#;

struct View(Rc<TranscriptLedgerStore>);

impl AgentCommandNotices for View {
    fn existing_current_view(&self, chat: &str) -> LedgerResult<Option<TranscriptViewId>> {
        Ok(self.0.current_view(chat)?.map(|view| view.view_id))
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
                notices: Rc::new(View(server.store.clone())),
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
        let runtime = tickets_runtime(&server, &context, &fail_invalidations, &invalidations);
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

    fn reopen(&mut self) {
        self.runtime.close();
        self.runtime = tickets_runtime(
            &self.server,
            &self.context,
            &self.fail_invalidations,
            &self.invalidations,
        );
        self.controller = bind(&self.server, &self.context, &self.runtime);
    }

    fn write(&self, xml: &str, ordinal: u64) -> TicketWriteResult {
        let GarconTicketCommand::Mutation(command) = parse_garcon_ticket_command(xml).unwrap()
        else {
            panic!("expected ticket mutation")
        };
        self.apply(
            &serde_json::to_value(command.payload).unwrap(),
            &command.reference,
            ordinal,
        )
    }

    fn apply(&self, payload: &Value, reference: &str, ordinal: u64) -> TicketWriteResult {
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
            .execute(parse_ticket_mutation_payload(payload).unwrap(), ctx)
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
        self.runtime.close();
        self.server.close().await;
    }
}

fn tickets_runtime(
    server: &Fixture,
    context: &AgentCommandContext,
    fail: &Rc<Cell<bool>>,
    invalidations: &Rc<Cell<usize>>,
) -> Rc<TicketRuntime> {
    let directory = server._root.path().join("ticket-commands");
    std::fs::create_dir_all(&directory).unwrap();
    let (fail, invalidations) = (fail.clone(), invalidations.clone());
    Rc::new(initialize_tickets(
        &directory,
        TicketServiceOptions {
            chat_exists: Some(context.replies.chat_exists.clone()),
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
        },
    ))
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
            notices: Rc::new(View(server.store.clone())),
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
    let runtime = tickets_runtime(&server, &context, &Rc::default(), &Rc::default());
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
    let rows = server.store.current_rows(CHAT).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row.data, LedgerRowData::UserInput { .. }))
            .count(),
        1,
        "only the source turn is admitted as user input"
    );
    rejections.shutdown();
    commands.shutdown();
    runtime.close();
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
            assert!(f.service().list(&json!({})).unwrap().items.is_empty());
            let explicit = f.send(EXPLICIT, 2).await;
            assert_eq!(explicit["status"], "ok");
            assert_eq!(explicit["ticketId"], "G-1");
            assert_eq!(
                f.service().list(&json!({})).unwrap().items[0].project,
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
        let ticket = f.service().read(&json!({"ticketId":"G-1"}), &TicketAuthority::Chat { chat_id: CHAT.into() }).unwrap().ticket;
        let ticket = serde_json::to_value(ticket).unwrap();
        assert_eq!(ticket["project"], "Resolved project");
        assert_eq!(ticket["createdBy"], json!({"kind":"chat", "chatId":CHAT, "provenance":"observed"}));
        let history = f.service().history(&json!({"ticketId":"G-1"})).unwrap();
        assert_eq!(serde_json::to_value(&history.items[0]).unwrap()["source"], json!({
            "chatId":CHAT, "transcriptViewId":f.server.view, "ordinal":1,
        }));
        let rows = f.server.store.current_rows(CHAT).unwrap();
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
            assert!(f.service().list(&json!({})).unwrap().items.is_empty());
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
        f.write(r#"<garcon-ticket-update ref="edit" ticket-id="G-1" expected-revision="1">{"title":"Later title"}</garcon-ticket-update>"#, 2);
        let missing = f.server._root.path().join("unavailable");
        f.set_target(missing.to_str().unwrap().into(), None).await;
        f.probes.unavailable.set(true);
        f.reopen();
        let retry = f.send(CREATE, 7).await;
        assert_eq!(retry["requestOrdinal"], 7);
        assert_eq!(retry["data"], created["data"]);
        assert_eq!(f.probes.paths.borrow().len(), 1);
        let found = f.service().list(&json!({})).unwrap().items;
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
                            .store
                            .stage_view(
                                CHAT,
                                garcon_ledger::store::StageViewInput {
                                    view_id: replacement.clone(),
                                    content_start_ordinal: 1,
                                    rows: &[],
                                },
                            )
                            .await
                            .unwrap();
                        f.server
                            .store
                            .replace_current_view(CHAT, &f.server.view, &replacement)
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
                    f.service().list(&json!({})).unwrap().items.is_empty(),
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
            assert_eq!(f.service().list(&json!({})).unwrap().items.len(), 1);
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
        assert!(f.service().list(&json!({})).unwrap().items.is_empty());
        f.enabled.set(true);
        f.fail_invalidations.set(true);
        let db = rusqlite::Connection::open(&f.server.db).unwrap();
        db.execute_batch("CREATE TRIGGER refuse_ticket_notice BEFORE INSERT ON transcript_rows
            WHEN NEW.kind = 'notice' BEGIN SELECT RAISE(ABORT, 'Synthetic notice write failure'); END;").unwrap();
        let success = f.send(CREATE, 3).await;
        assert_eq!(success["status"], "ok");
        assert_eq!(success["ticketId"], "G-1");
        assert_eq!(f.invalidations.get(), 1);
        assert_eq!(f.service().list(&json!({})).unwrap().items.len(), 1);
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
                let committed = f.service().list(&json!({})).unwrap();
                assert_eq!(committed.items.len(), 1);
                assert_eq!(committed.items[0].id, "G-1");
                if cancel {
                    f.controller.discard_source(CHAT);
                }
                release.send(()).unwrap();
                f.drain().await;
                assert!(f.replies.try_recv().is_err());
                f.delivery.fail.set(false);
                f.reopen();
                let retry = f.send(CREATE, 3).await;
                assert_eq!(retry["status"], "ok");
                assert_eq!(retry["ticketId"], "G-1");
                assert_eq!(
                    f.service()
                        .history(&json!({"ticketId":"G-1"}))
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
            }}), &format!("seed-{index}"), index + 1);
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
            f.write(&format!(r#"<garcon-ticket-comment ref="comment-{index}" ticket-id="G-1">Comment {index}</garcon-ticket-comment>"#), 50 + index);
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
        f.write(r#"<garcon-ticket-comment ref="later" ticket-id="G-1">Later</garcon-ticket-comment>"#, 63);
        assert_eq!(f.send(&next_query, 64).await["errorCode"], "TICKET_COLLECTION_CHANGED");
        f.close().await;
    }).await;
}

#[tokio::test]
async fn returns_typed_single_record_overflow_with_a_metadata_only_escape_hatch() {
    LocalSet::new()
        .run_until(async {
            let mut f = Tickets::open().await;
            f.write(EXPLICIT, 1);
            f.apply(
                &json!({"action":"comment", "ticketId":"G-1",
                    "body":"<".repeat(TICKET_LIMITS.body_bytes),
                }),
                "oversized-comment",
                2,
            );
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
            assert!(f.service().list(&json!({})).unwrap().items.is_empty());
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
                assert_eq!(f.service().list(&json!({})).unwrap().items.len(), 1);
                f.close().await;
            }
        })
        .await;
}
