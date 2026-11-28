use garcon_chats::store::ChatRegistry;
use garcon_contract::agents::AgentExecutionPolicy;
use garcon_ledger::contracts::transcript_view_id;

use crate::{
    control_state::StoredControlInputEntry,
    directory::AgentDirectory,
    transcript_notice_writer::{AppendTranscriptNotice, TranscriptNoticeInput},
    types::ExecutionOperationResult,
};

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
    use std::cell::RefCell;

    use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;
    use garcon_ledger::contracts::TranscriptViewId;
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
}
