use std::{future::ready, path::Path, pin::pin, time::Duration};

use async_trait::async_trait;
use futures::FutureExt;
use garcon_base::{json_file_store::JsonFileStore, reference_retention::ReferenceLease};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
    },
    registry_contracts::ChatRegistrySnapshot,
    store::{ChatMutationDurability, ChatRegistryOptions, RegistryWriteFailure, RegistryWriter},
};
use garcon_contract::{
    chat_preamble_selection_contracts::{
        PreambleSelectionCommittedState, PreambleSelectionPartialErrorCode,
        UpdateChatPreambleSelectionRequest,
    },
    error_codes::ErrorCode,
    preambles::normalize_preamble_definition_input,
};
use garcon_execution::{
    chat_selection_service::{
        ChatPreambleSelectionPartialError, ChatPreambleSelectionService,
        ChatPreambleSelectionServiceDeps,
    },
    preamble_selection::StoredPreambleSelection,
    queue_drainer::QueueSelectionAdmission,
};
use garcon_interface::domain_error::as_domain_error;
use garcon_js::{ManualClock, date_parse::date_parse};
use garcon_stores::preambles::store::PreambleStore;
use rusqlite::Connection;
use tokio::{sync::oneshot, time::timeout};

use super::*;

const NEW: &str = "3502b645-222b-49d2-ac39-1c91f9fb1175";
const WAIT: Duration = Duration::from_secs(5);

type SaveBarrier = (oneshot::Sender<()>, oneshot::Receiver<()>);

struct HeldSave {
    barrier: RefCell<Option<SaveBarrier>>,
    uncertain: bool,
}

#[async_trait(?Send)]
impl RegistryWriter for HeldSave {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        JsonFileStore::default().write(path, snapshot).await?;
        let held = self.barrier.borrow_mut().take();
        if let Some((published, settled)) = held {
            published.send(()).unwrap();
            settled.await.unwrap();
            if self.uncertain {
                return Err(RegistryWriteFailure {
                    renamed: true,
                    cause: std::io::Error::other("synthetic directory sync failure").into(),
                });
            }
        }
        Ok(())
    }
}

struct UnusedOwnership;

impl OwnershipAgentDirectory for UnusedOwnership {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for UnusedOwnership {
    async fn delete_chat(&self, _: &str) -> ExecutionOperationResult<()> {
        unreachable!("unexpected cleanup in a preamble selection test")
    }
}

#[tokio::test]
async fn tlv5_preamble_10_a_partial_or_unknown_save_serializes_the_next_direct_admission() {
    LocalSet::new()
        .run_until(async {
            for uncertain in [false, true] {
                check_interleaving(uncertain, AdmissionKind::Direct).await;
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_preamble_10_a_partial_or_unknown_save_serializes_the_next_queued_admission() {
    LocalSet::new()
        .run_until(async {
            for uncertain in [false, true] {
                check_interleaving(uncertain, AdmissionKind::Queued).await;
            }
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum AdmissionKind {
    Direct,
    Queued,
}

async fn check_interleaving(uncertain: bool, kind: AdmissionKind) {
    let writer = Rc::new(HeldSave {
        barrier: RefCell::default(),
        uncertain,
    });
    let (root, mut adapter, _, _pin) = fixture_with_registry(
        "queued",
        None,
        ChatRegistryOptions {
            writer: writer.clone(),
            ..Default::default()
        },
    )
    .await;
    adapter.chats.flush().await.unwrap();
    let preambles = PreambleStore::open(root.path().to_str().unwrap())
        .await
        .unwrap();
    preambles
        .create(
            Preamble {
                id: NEW.into(),
                kind: garcon_contract::preambles::PreambleKind::Text,
                definition: normalize_preamble_definition_input(&json!({
                    "title":"Synthetic selected preamble","enabled":false,"scope":{"type":"global"},
                    "content":"Synthetic private prefix",
                }))
                .unwrap(),
                created_at: AT.into(),
                updated_at: AT.into(),
            },
            0,
            Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))),
        )
        .await
        .unwrap();
    adapter.preambles = Rc::new(StoredPreambleSelection::new(preambles.clone()));
    let ownership = AgentOwnershipJournal::open(
        root.path(),
        adapter.chats.clone(),
        Rc::new(UnusedOwnership),
        Rc::new(UnusedOwnership),
        Rc::new(|_| true),
        Default::default(),
    )
    .await
    .unwrap();
    let selection = ChatPreambleSelectionService::new(ChatPreambleSelectionServiceDeps {
        registry: adapter.chats.clone(),
        adoption: adapter.adoption.clone(),
        ledger: adapter.service.clone(),
        transcripts: adapter.store.clone(),
        preambles,
        ownership,
        chat_mutation_lock: Rc::default(),
        selection_admission_lock: adapter.selection_admission_lock.clone(),
        on_selection_committed: Rc::new(|_, _| {}),
        clock: Rc::new(ManualClock::new(date_parse(AT).unwrap())),
    });
    let db = Connection::open(
        root.path()
            .join("ledger")
            .join(CHAT)
            .join("ledger-v4.sqlite"),
    )
    .unwrap();
    if !uncertain {
        db.execute_batch(
            "CREATE TRIGGER refuse_selection_notice BEFORE INSERT ON transcript_rows
             WHEN NEW.kind = 'notice' BEGIN
             SELECT RAISE(ABORT, 'synthetic notice refusal'); END;",
        )
        .unwrap();
    }
    let view = adapter
        .store
        .current_view(CHAT)
        .unwrap()
        .unwrap()
        .view_id
        .to_string();
    let (published, publication) = oneshot::channel();
    let (settle, settlement) = oneshot::channel();
    writer.barrier.replace(Some((published, settlement)));
    let save = tokio::task::spawn_local(async move {
        selection
            .update(UpdateChatPreambleSelectionRequest {
                chat_id: parse_chat_id(&json!(CHAT)).unwrap(),
                transcript_view_id: view,
                client_request_id: "synthetic-save-request".into(),
                client_message_id: "synthetic-save-message".into(),
                expected_revision: 0,
                ordered_preamble_ids: vec![NEW.into()],
            })
            .await
    });
    timeout(WAIT, publication).await.unwrap().unwrap();
    assert_eq!(
        adapter
            .chats
            .get_chat(CHAT)
            .unwrap()
            .preamble_selection
            .ordered_preamble_ids,
        [PREAMBLE]
    );
    let reopened = ChatRegistry::open(root.path()).await.unwrap();
    assert_eq!(
        reopened
            .get_chat(CHAT)
            .unwrap()
            .preamble_selection
            .ordered_preamble_ids,
        [NEW]
    );
    assert!(adapter.store.current_rows(CHAT).unwrap().is_empty());

    let options = UserInputAdmissionOptions {
        client_message_id: Some("synthetic-opening".into()),
        turn_id: Some("synthetic-turn".into()),
        ..Default::default()
    };
    let message = UserMessage {
        timestamp: AT.into(),
        content: "/synthetic-command".into(),
        images: None,
        metadata: None,
        presentation: None,
    };
    let mut admission = pin!(async {
        let identified = IdentifiedUserInput {
            client_request_id: "synthetic-opening-request",
            options: &options,
        };
        match kind {
            AdmissionKind::Direct => adapter
                .admit_input(CHAT, message, identified)
                .await
                .map(|_| ()),
            AdmissionKind::Queued => adapter
                .selection_admission_lock
                .run_selection_admission_exclusive(
                    CHAT,
                    Box::new(|| {
                        Box::pin(ready(
                            adapter
                                .admit_queued_input(CHAT, message, identified)
                                .map(|_| None),
                        ))
                    }),
                )
                .await
                .map(|_| ()),
        }
    });
    assert!(
        admission.as_mut().now_or_never().is_none(),
        "{kind:?} input crossed a held Save"
    );
    assert!(adapter.store.current_rows(CHAT).unwrap().is_empty());
    settle.send(()).unwrap();
    let failure = timeout(WAIT, save)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap()
        .downcast::<ChatPreambleSelectionPartialError>()
        .unwrap()
        .0;
    let (code, committed, durability) = if uncertain {
        (
            PreambleSelectionPartialErrorCode::SaveUnknown,
            PreambleSelectionCommittedState::Unknown,
            ChatMutationDurability::Unknown,
        )
    } else {
        (
            PreambleSelectionPartialErrorCode::NoticeFailed,
            PreambleSelectionCommittedState::Committed,
            ChatMutationDurability::Confirmed,
        )
    };
    assert_eq!(failure.error_code, code);
    assert_eq!(failure.selection_committed, committed);
    let saved = adapter.chats.get_chat(CHAT).unwrap().preamble_selection;
    assert_eq!(failure.selection.as_ref(), Some(&saved));
    assert_eq!(reopened.get_chat(CHAT).unwrap().preamble_selection, saved);
    assert_eq!(adapter.chats.chat_mutation_durability(CHAT), durability);

    let refused = timeout(WAIT, admission).await.unwrap().err().unwrap();
    assert_eq!(
        as_domain_error(refused.as_ref()).unwrap().code,
        ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED
    );
    assert!(adapter.store.current_rows(CHAT).unwrap().is_empty());
}
