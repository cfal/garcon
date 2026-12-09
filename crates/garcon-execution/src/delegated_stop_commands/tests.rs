use std::{
    cell::{Cell, RefCell},
    path::Path,
};

use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    chat_id::parse_chat_id, chat_stop::ChatStopOutcome, preambles::ChatPreambleSelection,
};
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    store::InitializeViewInput,
};
use serde_json::json;
use tokio::task::LocalSet;

use super::*;
use crate::{
    command_validation_error::CommandValidationError,
    control_state::empty_stored_chat_execution_control,
};

const PARENT: &str = "1000000000000001";
const CHILD: &str = "1000000000000002";
const VIEW: &str = "01010101-0101-4101-8101-010101010101";
const STALE_VIEW: &str = "02020202-0202-4202-8202-020202020202";

struct Effects {
    calls: RefCell<Vec<&'static str>>,
    outcome: Cell<ChatStopOutcome>,
    cancel_on_handoff: Cell<bool>,
    signal: CancellationToken,
}

#[async_trait(?Send)]
impl DelegatedStopLifecycle for Effects {
    fn cancel_handoff_preparation(&self, chat_id: &str) {
        assert_eq!(chat_id, CHILD);
        self.calls.borrow_mut().push("cancel-preparation");
        if self.cancel_on_handoff.get() {
            self.signal.cancel();
        }
    }

    async fn delete_chat_locked(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        assert_eq!(chat_id, CHILD);
        self.calls.borrow_mut().push("delete-locked");
        Ok(())
    }
}

async fn fixture(
    path: &Path,
    delegated: bool,
) -> (
    DelegatedStopCommands,
    Rc<Effects>,
    TranscriptViewId,
    garcon_ledger::store::LedgerPin,
) {
    let chats = ChatRegistry::open(path).await.unwrap();
    for chat_id in [PARENT, CHILD] {
        let mut entry = NewChatRegistryEntry::new(
            parse_chat_id(&json!(chat_id)).unwrap(),
            "codex".into(),
            "fixture-model".into(),
            "/fixture".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: Vec::new(),
            },
        );
        if chat_id == CHILD && delegated {
            entry.entry.parent_chat_id = Some(parse_chat_id(&json!(PARENT)).unwrap());
        }
        chats.add_chat(entry).unwrap();
    }
    let transcripts = Rc::new(
        TranscriptLedgerStore::new_managed(path.to_str().unwrap(), Default::default()).unwrap(),
    );
    let pin = transcripts.pin_chat_for_test(PARENT).await.unwrap();
    let parent = transcripts
        .initialize_current_view(
            PARENT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let effects = Rc::new(Effects {
        calls: RefCell::default(),
        outcome: Cell::new(ChatStopOutcome::AlreadyIdle),
        cancel_on_handoff: Cell::new(false),
        signal: CancellationToken::new(),
    });
    let commands = DelegatedStopCommands {
        chats,
        transcripts,
        lifecycle: effects.clone(),
        stop_active_turn: Rc::new({
            let effects = effects.clone();
            move |chat_id| {
                let effects = effects.clone();
                Box::pin(async move {
                    assert_eq!(chat_id, CHILD);
                    effects.calls.borrow_mut().push("stop-active-turn");
                    Ok(StopActiveTurnResult {
                        outcome: effects.outcome.get(),
                        control: empty_stored_chat_execution_control("fixture-instance"),
                    })
                })
            }
        }),
    };
    (commands, effects, parent.view_id, pin)
}

fn request<'a>(
    view: &'a TranscriptViewId,
    chat_id: &'static str,
    remove: bool,
) -> AgentStopRequest<'a> {
    AgentStopRequest {
        source_chat_id: PARENT,
        source_view_id: view,
        chat_id,
        remove,
    }
}

#[tokio::test]
async fn refuses_delegated_stop_before_side_effects() {
    LocalSet::new()
        .run_until(async {
            for (delegated, target, stale, aborted, expected) in [
                (
                    true,
                    PARENT,
                    true,
                    false,
                    Some(ErrorCode::AGENT_STOP_NOT_DELEGATED),
                ),
                (
                    false,
                    CHILD,
                    true,
                    false,
                    Some(ErrorCode::AGENT_STOP_NOT_DELEGATED),
                ),
                (
                    true,
                    CHILD,
                    true,
                    false,
                    Some(ErrorCode::STALE_TRANSCRIPT_VIEW),
                ),
                (true, CHILD, false, true, None),
            ] {
                let root = tempfile::tempdir().unwrap();
                let (commands, effects, view, _pin) = fixture(root.path(), delegated).await;
                let stale_view = transcript_view_id(STALE_VIEW).unwrap();
                if aborted {
                    effects.signal.cancel();
                }
                let error = commands
                    .submit_agent_command_stop_locked(
                        request(if stale { &stale_view } else { &view }, target, true),
                        &effects.signal,
                    )
                    .await
                    .unwrap_err();
                match expected {
                    Some(code) => assert_eq!(
                        error.downcast_ref::<CommandValidationError>().unwrap().code,
                        code
                    ),
                    None => assert!(error.is::<LockAborted>()),
                }
                assert!(effects.calls.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn stops_through_the_existing_lifecycle_and_keeps_admitted_removal_alive() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (commands, effects, view, _pin) = fixture(root.path(), true).await;
            commands
                .submit_agent_command_stop_locked(request(&view, CHILD, false), &effects.signal)
                .await
                .unwrap();
            assert_eq!(
                effects.calls.take(),
                ["cancel-preparation", "stop-active-turn"]
            );

            effects.outcome.set(ChatStopOutcome::Failed);
            let error = commands
                .submit_agent_command_stop_locked(request(&view, CHILD, false), &effects.signal)
                .await
                .unwrap_err();
            let error = error.downcast_ref::<CommandValidationError>().unwrap();
            assert_eq!(
                (error.code, error.status, error.retryable),
                (ErrorCode::SESSION_BUSY, 409, false)
            );
            assert_eq!(error.message, "The delegated child could not be stopped");
            assert_eq!(
                effects.calls.take(),
                ["cancel-preparation", "stop-active-turn"]
            );
            assert!(commands.chats.has_chat(CHILD));

            effects.cancel_on_handoff.set(true);
            commands
                .submit_agent_command_stop_locked(request(&view, CHILD, true), &effects.signal)
                .await
                .unwrap();
            assert!(effects.signal.is_cancelled());
            assert_eq!(
                effects.calls.take(),
                ["cancel-preparation", "delete-locked"]
            );
        })
        .await;
}
