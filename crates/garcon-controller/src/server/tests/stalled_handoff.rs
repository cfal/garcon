use std::{
    cell::Cell,
    future::{pending, poll_fn},
    io::{self, Write},
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use garcon_base::{
    log::{Console, LogLevel, LogMethod, ScopedLogger, Sink},
    workspace_lease::WORKSPACE_LOCK_NAME,
};
use garcon_chats::{
    agent_ownership_journal::DecideHandoff,
    agent_ownership_journal_format::{
        HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
    },
    carryover::{
        compaction::{CarryOverCompaction, CarryOverCompactionInput},
        outcome::CarryOverOutcome,
    },
    store::NewChatRegistryEntry,
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_id::parse_chat_id,
    chat_modes::{PermissionMode, ThinkingMode},
    preambles::ChatPreambleSelection,
};
use garcon_execution::{
    agent_handoff_service::{AgentHandoffOptions, AgentHandoffService, HandoffRuntimePorts},
    agent_handoff_target::AgentHandoffTargetResolver,
};
use garcon_interface::{execution_runtime::ExecutionRuntimeApi, resources::ExecutorResult};
use garcon_js::OptionalNullable;
use garcon_ledger::store::{InitializeViewInput, TranscriptLedgerStore};
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use super::{
    Controller, ControllerResources, SHUTDOWN_TIMEOUT, TEST_SHUTDOWN_TIMEOUT, bind_listener, config,
};
use crate::server::rollback_fixture::DisposeProbe;

struct StalledReopen {
    entered: Notify,
    managed: bool,
}

impl StalledReopen {
    async fn stall(&self) -> ExecutorResult<()> {
        self.entered.notify_one();
        pending().await
    }
}

const BACKGROUND_TIMEOUT: &str = "server: shutdown background phases timed out";

struct ShutdownLog(Rc<Cell<Option<Instant>>>);

impl Sink for ShutdownLog {
    fn write(&self, method: LogMethod, line: &str) {
        if method == LogMethod::Warn && line.ends_with(BACKGROUND_TIMEOUT) {
            self.0.set(Some(Instant::now()));
        }
        Console.write(method, line);
    }
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for StalledReopen {
    async fn reopen_producer(&self, _: &str) -> ExecutorResult<()> {
        if self.managed {
            Ok(())
        } else {
            self.stall().await
        }
    }

    async fn on_committed(&self, _: &str) -> ExecutorResult<()> {
        assert!(self.managed, "A stalled producer never finishes reopening");
        // The real reopen is synchronous; a managed stall must not invent a live writer pin.
        self.stall().await
    }
}

#[async_trait(?Send)]
impl CarryOverCompaction for StalledReopen {
    async fn plan_for(&self, _: CarryOverCompactionInput<'_>) -> ExecutorResult<CarryOverOutcome> {
        unreachable!("Recovery only reopens the producer")
    }
}

async fn pending_handoff(controller: &Controller) -> (Rc<AgentHandoffService>, Rc<StalledReopen>) {
    seed_handoff(controller, "1795810498301000").await;
    let runtime = Rc::new(StalledReopen {
        entered: Notify::new(),
        managed: controller
            .chats()
            .execution
            .start_commands
            .transcript_store
            .uses_managed_residency(),
    });
    (handoff_service(controller, &runtime), runtime)
}

async fn seed_handoff(controller: &Controller, chat: &str) {
    let registry = controller.chats().registry();
    let execution = &controller.chats().execution;
    let store = execution.start_commands.transcript_store.clone();
    let ownership = controller.chats().ownership.clone();
    let chat = parse_chat_id(&json!(chat)).unwrap();
    let mut entry = NewChatRegistryEntry::new(
        chat.clone(),
        "codex".into(),
        "source-model".into(),
        "/source".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.agent_ownership_epoch = "source-epoch".into();
    registry.add_chat(entry).unwrap();
    registry.flush().await.unwrap();
    let pin = if store.uses_managed_residency() {
        let key = store.register_chat_key(&chat).unwrap();
        Some(store.ensure_open_pinned(&key).await.unwrap())
    } else {
        None
    };
    store
        .initialize_current_view(
            &chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let watermark = store.high_watermark(&chat).unwrap();
    drop(pin);
    ownership
        .decide_handoff(DecideHandoff {
            operation_id: format!("fixture-handoff-{chat}"),
            client_request_id: "fixture".into(),
            submitted_target_hash: "a".repeat(64),
            chat_id: chat.to_string(),
            source: HandoffSource {
                executor_id: OptionalNullable::ABSENT,
                agent_id: "codex".into(),
                agent_ownership_epoch: "source-epoch".into(),
            },
            target: ResolvedAgentHandoffTarget {
                executor_id: OptionalNullable::ABSENT,
                project_path: None,
                agent_id: "claude".into(),
                model: "target-model".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                agent_settings: AgentSettingsEnvelope {
                    owner_id: "claude".into(),
                    schema_version: 1,
                    values: json!({}).into(),
                },
            },
            target_agent_ownership_epoch: "target-epoch".into(),
            watermark: TranscriptWatermark {
                view_id: watermark.view_id.to_string(),
                ordinal: watermark.ordinal,
            },
        })
        .await
        .unwrap();
}

fn handoff_service<T: CarryOverCompaction + HandoffRuntimePorts + 'static>(
    controller: &Controller,
    runtime: &Rc<T>,
) -> Rc<AgentHandoffService> {
    let surface = controller.chats();
    let execution = &surface.execution;
    AgentHandoffService::new(AgentHandoffOptions {
        registry: surface.registry(),
        resolver: AgentHandoffTargetResolver::new(
            execution.runtime.directory.clone(),
            Rc::new(|_, _, _| unreachable!("Recovery does not resolve the destination")),
            execution.runtime.endpoints.clone(),
            execution.runtime.catalog.clone(),
        ),
        ownership: surface.ownership.clone(),
        ledger: execution.start_commands.transcript_service.clone(),
        store: execution.start_commands.transcript_store.clone(),
        carryover: runtime.clone(),
        prepared: Rc::default(),
        runtime: runtime.clone(),
        new_ownership_epoch: None,
    })
}

const BLOCKED: &str = "1795810498301000";
const HEALTHY: &str = "1795810498301001";

struct OneBlockedProducer {
    parked: Notify,
    release: Notify,
    completions: tokio::sync::mpsc::UnboundedSender<String>,
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for OneBlockedProducer {
    async fn reopen_producer(&self, chat: &str) -> ExecutorResult<()> {
        if chat == BLOCKED {
            self.parked.notify_one();
            self.release.notified().await;
        } else {
            assert_eq!(chat, HEALTHY);
        }
        Ok(())
    }

    async fn on_committed(&self, chat: &str) -> ExecutorResult<()> {
        self.completions.send(chat.into())?;
        Ok(())
    }
}

#[async_trait(?Send)]
impl CarryOverCompaction for OneBlockedProducer {
    async fn plan_for(&self, _: CarryOverCompactionInput<'_>) -> ExecutorResult<CarryOverOutcome> {
        unreachable!("Recovery only reopens the producer")
    }
}

#[tokio::test]
async fn tlv5_handoff_05_recovers_a_peer_while_the_first_chat_is_parked_reopening_its_producer() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller =
                Controller::start(config(root.path()), Rc::new(DisposeProbe::default()))
                    .await
                    .unwrap();
            let surface = controller.chats();
            let startup = surface.startup_tasks();
            startup.close();
            startup.wait().await;
            startup.reopen();
            seed_handoff(&controller, BLOCKED).await;
            seed_handoff(&controller, HEALTHY).await;
            let ownership = &surface.ownership;
            let pending = ownership.pending_handoffs();
            assert_eq!(pending.len(), 2);
            assert_eq!(pending[0].chat_id, BLOCKED);
            let (completions, mut completed) = tokio::sync::mpsc::unbounded_channel();
            let runtime = Rc::new(OneBlockedProducer {
                parked: Notify::new(),
                release: Notify::new(),
                completions,
            });
            let service = handoff_service(&controller, &runtime);
            let scan = startup.spawn_local({
                let service = service.clone();
                async move { service.recover_pending_handoffs().await }
            });
            tokio::time::timeout(Duration::from_secs(10), async {
                runtime.parked.notified().await;
                assert_eq!(completed.recv().await.as_deref(), Some(HEALTHY));
                // Reopening publishes after the durable intents have been discharged.
                assert!(ownership.pending_handoffs().is_empty());
                assert!(!scan.is_finished());
                let healthy = surface.registry().get_chat(HEALTHY).unwrap();
                assert_eq!(healthy.agent_id, "claude");
                assert_eq!(healthy.agent_ownership_epoch, "target-epoch");
                runtime.release.notify_one();
                assert_eq!(completed.recv().await.as_deref(), Some(BLOCKED));
                scan.await.unwrap();
                assert!(ownership.pending_handoffs().is_empty());
            })
            .await
            .unwrap();
            service.drain().await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn shutdown_disposes_local_when_producer_recovery_stalls() {
    LocalSet::new()
        .run_until(async {
            for (managed, startup) in [(false, true), (false, false), (true, true), (true, false)] {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let lock = Path::new(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let local = Rc::new(DisposeProbe::default());
                let background_expired = Rc::new(Cell::new(None));
                let logger = ScopedLogger::with_sink(
                    "server",
                    LogLevel::Info,
                    ShutdownLog(background_expired.clone()),
                );
                let runtime_local = local.clone();
                let mut resources = ControllerResources::default();
                if !managed {
                    resources.startup_observer.store_constructor = Some(Box::new(TranscriptLedgerStore::new));
                }
                let mut controller = Controller::start_with_resources(
                    config,
                    async move |_| Ok(Some(runtime_local as Rc<dyn ExecutionRuntimeApi>)),
                    resources,
                    Rc::new(logger),
                    bind_listener,
                )
                .await
                .unwrap()
                .with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
                // Wait for the real startup scan before planting an intent for the fixture.
                let startup_tasks = controller.chats().startup_tasks();
                startup_tasks.close();
                startup_tasks.wait().await;
                startup_tasks.reopen();
                let (handoffs, runtime) = pending_handoff(&controller).await;
                controller
                    .resources
                    .chats
                    .as_mut()
                    .unwrap()
                    .execution
                    .handoffs = handoffs.clone();
                let recovery = async move { handoffs.recover_pending_handoffs().await };
                if startup {
                    controller.chats().startup_tasks().spawn_local(recovery);
                } else {
                    tokio::task::spawn_local(recovery);
                }
                assert_eq!(runtime.managed, managed);
                tokio::time::timeout(Duration::from_secs(3), runtime.entered.notified())
                    .await
                    .expect("producer recovery did not start");
                let orders = controller.chats().order_tasks().clone();
                let closed = controller.resources.closed.clone();
                let listener = controller.listener.task.abort_handle();
                let started = Instant::now();
                let mut shutdown = std::pin::pin!(controller.shutdown());
                let entry = tokio::time::timeout(TEST_SHUTDOWN_TIMEOUT, async {
                    tokio::select! {
                        biased;
                        result = &mut shutdown => Some(result),
                        () = async {
                            while !orders.is_closed() {
                                tokio::task::yield_now().await;
                            }
                        } => None,
                    }
                })
                .await;
                let _ = writeln!(
                    io::stderr().lock(),
                    "stalled handoff shutdown (startup={startup}): drain entry at {:?}, result={entry:?}, closed={:?}",
                    started.elapsed(),
                    closed.borrow(),
                );
                assert!(matches!(entry, Ok(None)), "shutdown did not reach the background drain");

                tokio::time::pause();
                tokio::time::advance(SHUTDOWN_TIMEOUT).await;
                tokio::time::resume();

                let mut chats_closed = None;
                let mut listener_stopped = None;
                // Guards a hung fixture, not the duration of mandatory write settlement.
                let result = tokio::time::timeout(TEST_SHUTDOWN_TIMEOUT, poll_fn(|cx| {
                    let result = shutdown.as_mut().poll(cx);
                    if chats_closed.is_none() && closed.borrow().contains(&"chats") {
                        chats_closed = Some(started.elapsed());
                    }
                    if listener_stopped.is_none() && listener.is_finished() {
                        listener_stopped = Some(started.elapsed());
                    }
                    result
                }))
                .await;
                let background_expired = background_expired.get().map(|at| at.duration_since(started));
                let _ = writeln!(
                    io::stderr().lock(),
                    "stalled handoff shutdown (startup={startup}): result={result:?} at {:?}, background_expired={background_expired:?}, chats_closed={chats_closed:?}, listener_stopped={listener_stopped:?}, closed={:?}, local_disposals={}, lease_present={}",
                    started.elapsed(),
                    closed.borrow(),
                    local.0.get(),
                    lock.exists(),
                );
                let error = result.expect("producer recovery prevented shutdown").unwrap_err();
                assert_eq!(error.to_string(), BACKGROUND_TIMEOUT);
                assert_eq!(local.0.get(), 1);
                assert!(!lock.exists());
            }
        })
        .await;
}
