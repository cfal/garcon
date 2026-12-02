use std::{future::pending, path::Path, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::workspace_lease::WORKSPACE_LOCK_NAME;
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
use garcon_interface::resources::ExecutorResult;
use garcon_js::OptionalNullable;
use garcon_ledger::store::InitializeViewInput;
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use super::{Controller, SHUTDOWN_TIMEOUT, config};
use crate::server::unavailable_local_executor::rollback_fixture::DisposeProbe;

struct StalledReopen(Notify);

#[async_trait(?Send)]
impl HandoffRuntimePorts for StalledReopen {
    async fn reopen_producer(&self, _: &str) -> ExecutorResult<()> {
        self.0.notify_one();
        pending().await
    }

    async fn on_committed(&self, _: &str) -> ExecutorResult<()> {
        unreachable!("A stalled producer never finishes reopening")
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
    let runtime = Rc::new(StalledReopen(Notify::new()));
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
            for startup in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let lock = Path::new(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let local = Rc::new(DisposeProbe::default());
                let mut controller = Controller::start(config, local.clone())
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
                tokio::time::timeout(Duration::from_secs(3), runtime.0.notified())
                    .await
                    .expect("producer recovery did not start");
                let error = tokio::time::timeout(Duration::from_secs(6), controller.shutdown())
                    .await
                    .expect("producer recovery prevented shutdown")
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "server: shutdown background phases timed out"
                );
                assert_eq!(local.0.get(), 1);
                assert!(!lock.exists());
            }
        })
        .await;
}
