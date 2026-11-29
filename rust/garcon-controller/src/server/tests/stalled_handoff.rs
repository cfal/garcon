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

use super::{Controller, config};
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
    let registry = controller.chats().registry();
    let execution = &controller.chats().execution;
    let store = execution.start_commands.transcript_store.clone();
    let ownership = controller.chats().ownership.clone();
    let chat = parse_chat_id(&json!("1795810498301000")).unwrap();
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
            operation_id: "fixture-handoff".into(),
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
    let runtime = Rc::new(StalledReopen(Notify::new()));
    let handoff = AgentHandoffService::new(AgentHandoffOptions {
        registry,
        resolver: AgentHandoffTargetResolver::new(
            execution.runtime.directory.clone(),
            Rc::new(|_, _, _| unreachable!("Recovery does not resolve the destination")),
            execution.runtime.endpoints.clone(),
            execution.runtime.catalog.clone(),
        ),
        ownership,
        ledger: execution.start_commands.transcript_service.clone(),
        store,
        carryover: runtime.clone(),
        prepared: Rc::default(),
        runtime: runtime.clone(),
        new_ownership_epoch: None,
    });
    (handoff, runtime)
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
                let mut controller = Controller::start(config, local.clone()).await.unwrap();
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
