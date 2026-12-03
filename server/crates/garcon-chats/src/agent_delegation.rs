//! Ports `server/legacy/server/controller/chats/agent-delegation.ts`.

pub fn is_direct_delegated_child(
    source_chat_id: &str,
    target_chat_id: &str,
    target_parent_chat_id: Option<&str>,
) -> bool {
    target_chat_id != source_chat_id && target_parent_chat_id == Some(source_chat_id)
}
