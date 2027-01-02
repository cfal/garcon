use garcon_chats::store::ChatRegistry;
use garcon_contract::agents::AgentExecutionPolicy;
use garcon_ledger::contracts::transcript_view_id;

use crate::{
    control_state::StoredControlInputEntry,
    transcript_notice_writer::{AppendTranscriptNotice, TranscriptNoticeInput},
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

pub fn chat_execution_policy(
    chats: &ChatRegistry,
    directory: &AgentDirectory,
    chat_id: &str,
) -> ExecutionOperationResult<AgentExecutionPolicy> {
    let entry = chats
        .get_chat(chat_id)
        .ok_or_else(|| format!("Session not initialized: {chat_id}"))?;
    let executor = entry.executor_id.as_deref();
    let integration = match directory.get(&entry.agent_id, executor) {
        Some(integration) => integration,
        None => directory.require(&entry.agent_id, executor)?,
    };
    Ok(if integration.literal_execution.is_some() {
        AgentExecutionPolicy::Literal
    } else {
        AgentExecutionPolicy::Conversation
    })
}

pub fn append_control_receipt(
    notices: &dyn AppendTranscriptNotice,
    chat_id: &str,
    entry: &StoredControlInputEntry,
) -> ExecutionOperationResult<()> {
    let Some(receipt) = &entry.input.receipt else {
        return Ok(());
    };
    notices.append_notice(
        chat_id,
        &transcript_view_id(&entry.input.transcript_view_id)?,
        TranscriptNoticeInput {
            title: Some(&receipt.title),
            content: &receipt.content,
            detail: Some(&receipt.detail),
            at: Some(&entry.input.created_at),
        },
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;
    use garcon_ledger::{
        contracts::TranscriptViewId,
        service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
        store::{InitializeViewInput, TranscriptLedgerStore},
    };
    use serde_json::{Value, json};

    use crate::control_state::{StoredControlInput, StoredControlReceipt};

    use super::*;

    #[derive(Default)]
    struct Notices(RefCell<Vec<Value>>);

    impl AppendTranscriptNotice for Notices {
        fn append_notice(
            &self,
            chat: &str,
            view: &TranscriptViewId,
            input: TranscriptNoticeInput<'_>,
        ) -> ExecutionOperationResult<()> {
            let detail: Option<Value> = input.detail.map(|detail| {
                garcon_js::json::from_str(&serde_json::to_string(detail).unwrap()).unwrap()
            });
            self.0.borrow_mut().push(json!([
                chat,
                view,
                input.title,
                input.content,
                detail,
                input.at
            ]));
            Ok(())
        }
    }

    #[test]
    fn queued_receipt_uses_the_captured_view_and_original_creation_time() {
        let notices = Notices::default();
        let mut entry = StoredControlInputEntry {
            id: "entry".into(),
            parent_reply: None,
            script_guard: None,
            input: StoredControlInput {
                content: "input".into(),
                transcript_view_id: "".into(),
                created_at: "2026-11-28T12:34:56.000Z".into(),
                receipt: None,
            },
        };
        append_control_receipt(&notices, "chat", &entry).unwrap();
        assert!(notices.0.borrow().is_empty());
        entry.input.receipt = Some(StoredControlReceipt {
            title: "Synthetic receipt".into(),
            content: "receipt content".into(),
            detail: Box::new(TranscriptNoticeDetail::ChatIdDisclosure),
        });
        assert!(append_control_receipt(&notices, "chat", &entry).is_err());
        assert!(notices.0.borrow().is_empty());
        entry.input.transcript_view_id = "bound-view".into();
        append_control_receipt(&notices, "chat", &entry).unwrap();
        assert_eq!(
            *notices.0.borrow(),
            [
                json!(["chat","bound-view","Synthetic receipt","receipt content", {"type":"chat-id-disclosure"},"2026-11-28T12:34:56.000Z"])
            ]
        );
    }

    #[tokio::test]
    async fn queued_receipt_commits_and_reaches_ledger_fanout() {
        tokio::task::LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default()).unwrap());
            let chat = "1783725900000000";
            let view_id = transcript_view_id("captured-view").unwrap();
            let pin = store.pin_chat_for_test(chat).await.unwrap();
            store.initialize_current_view(chat, InitializeViewInput {
                view_id: Some(view_id.clone()), content_start_ordinal: 1, rows: &[],
            }).unwrap();
            let service = TranscriptLedgerService::new(store.clone(), Default::default());
            let seen = Rc::new(RefCell::new(Vec::new()));
            let stop = service.subscribe(Rc::new({
                let seen = seen.clone();
                move |event| {
                    seen.borrow_mut().push(event);
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let inputs = Rc::new(std::cell::Cell::new(0));
            let _subscription = service.subscribe_input_committed(Rc::new({
                let inputs = inputs.clone();
                move |_, _| inputs.set(inputs.get() + 1)
            }));
            let mut entry = StoredControlInputEntry {
                id: "entry".into(),
                parent_reply: None,
                script_guard: None,
                input: StoredControlInput {
                    content: "input".into(),
                    transcript_view_id: view_id.to_string(),
                    created_at: "2026-11-28T12:34:56.000Z".into(),
                    receipt: Some(StoredControlReceipt {
                        title: "Synthetic notice".into(),
                        content: "Synthetic receipt".into(),
                        detail: Box::new(TranscriptNoticeDetail::ChatIdDisclosure),
                    }),
                },
            };
            append_control_receipt(&service, chat, &entry).unwrap();
            assert_eq!(inputs.get(), 0);
            assert!(seen.borrow().is_empty());
            let rows = store.replay_rows(chat, &view_id, 0, 1, 1).unwrap();
            assert_eq!(rows[0].at, "2026-11-28T12:34:56.000Z");
            tokio::task::yield_now().await;
            assert!(matches!(&*seen.borrow()[0], TranscriptCommitEvent::Rows { rows: published, .. } if published == &rows));
            let receipt = entry.input.receipt.as_mut().unwrap();
            *receipt.detail = TranscriptNoticeDetail::InterAgentMessageReceived {
                from_chat_id: None,
                from_run_id: Some(garcon_contract::chat_id::ChatId::parse_str("1700000000000002").unwrap()),
            };
            append_control_receipt(&service, chat, &entry).unwrap();
            assert_eq!(inputs.get(), 0);
            *entry.input.receipt.as_mut().unwrap().detail = TranscriptNoticeDetail::InterAgentMessageReceived {
                from_chat_id: None,
                from_run_id: None,
            };
            append_control_receipt(&service, chat, &entry).unwrap();
            assert_eq!(inputs.get(), 1);
            drop((stop, pin));
            service.drain_managed_for_shutdown().await.unwrap();
        }).await;
    }
}
