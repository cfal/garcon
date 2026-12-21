use garcon_chats::{
    agent_command_composition::AgentCommandLedgerNotices,
    chat_id_discovery_controller::{
        ChatIdDiscoveryController, ChatIdDiscoveryControllerOptions, ChatIdDiscoveryRequest,
    },
};
use garcon_execution::agent_command_ports::AgentCommandQueue;
use garcon_ledger::{
    contracts::{LedgerRowData, transcript_view_id},
    service::TranscriptLedgerService,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use tokio::time::timeout;
use tokio_util::task::TaskTracker;

use super::{
    AgentTurnSettlementOutcome, Duration, LocalSet, Rc, VIEW, fixture, identity, json, turn,
};

const CHAT: &str = "1111111111111111";
const EMITTER: &str = "emitter";

#[tokio::test]
async fn tlv5_chat_id_discovery_04_waits_for_the_emitter_then_fences_recursive_control() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(3), exercise_discovery()))
        .await
        .unwrap();
}

async fn exercise_discovery() {
    let (execution, ports) = fixture("control-unsupported");
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let view = transcript_view_id(VIEW).unwrap();
    store
        .seed_view_for_test(
            CHAT,
            InitializeViewInput {
                view_id: Some(view.clone()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .await
        .unwrap();
    let service = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let tasks = TaskTracker::new();
    let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
        execution: Rc::new(AgentCommandQueue(execution.clone())),
        notices: Rc::new(AgentCommandLedgerNotices {
            store: store.clone(),
            service: service.clone(),
        }),
        is_enabled: Rc::new(|| true),
        on_error: Some(Rc::new(|error, _| {
            panic!("discovery delivery failed: {error}")
        })),
        tasks: tasks.clone(),
    });
    let request = |run_id: Option<&str>| ChatIdDiscoveryRequest {
        chat_id: CHAT.into(),
        view_id: view.clone(),
        run_id: run_id.map(str::to_owned),
        at: super::TIME.into(),
    };
    let _emitter = execution
        .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity(EMITTER))
        .unwrap();
    controller.request(request(Some(EMITTER)));
    ports.steer_entered.notified().await;
    execution
        .on_agent_turn_terminal(
            CHAT,
            Some(&turn("unrelated")),
            AgentTurnSettlementOutcome::Finished,
        )
        .await
        .unwrap();
    assert!(execution.owns_execution(CHAT));
    assert_eq!(*ports.effects.borrow(), [json!(["steer"])]);
    assert!(
        store
            .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
            .await
            .unwrap()
            .is_empty()
    );

    execution
        .on_agent_turn_terminal(
            CHAT,
            Some(&turn(EMITTER)),
            AgentTurnSettlementOutcome::Finished,
        )
        .await
        .unwrap();
    ports.launched.notified().await;
    tasks.close();
    tasks.wait().await;
    assert!(tasks.reopen());
    let fallback = ports.last_turn.borrow().clone().unwrap();
    assert_ne!(fallback, EMITTER);
    let disclosure = format!("<garcon-chat-id>{CHAT}</garcon-chat-id>");
    let effects = ports.effects.borrow().clone();
    assert_eq!(
        effects,
        [json!(["steer"]), json!(["run", disclosure, fallback, VIEW])]
    );
    let rows = store
        .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
        .await
        .unwrap();
    assert!(
        matches!(rows.as_slice(), [row] if matches!(&row.data, LedgerRowData::Notice { detail, .. }
            if serde_json::to_value(detail).unwrap()["type"] == "chat-id-disclosure")),
        "{rows:?}"
    );
    assert!(
        service
            .take_prepared_input(CHAT, ports.last_client_message.borrow().as_deref())
            .is_none()
    );

    controller.request(request(Some(&fallback)));
    assert!(
        tasks.is_empty(),
        "control run must not recursively schedule discovery"
    );
    execution
        .on_agent_turn_terminal(
            CHAT,
            Some(&turn(&fallback)),
            AgentTurnSettlementOutcome::Finished,
        )
        .await
        .unwrap();
    ports.released.notify_one();
    execution.wait_for_dispatches().await.unwrap();
    controller.request(request(None));
    assert!(
        tasks.is_empty(),
        "late uncorrelated output must not schedule discovery"
    );
    assert_eq!(*ports.effects.borrow(), effects);
    let control = execution.read_chat_execution_control(CHAT).await.unwrap();
    assert!(control.entries.is_empty() && control.control_entries.is_empty());
    assert!(!execution.owns_execution(CHAT));
    service.drain_commit_notifications().await;
}
