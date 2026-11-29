use std::rc::Rc;

use garcon_base::subscription::Subscription;
use garcon_chats::store::{ChatRegistry, RegistryEvent};
use garcon_contract::ws_events::{
    ChatListInvalidationReason, ChatListRefreshRequestedMessage, ServerWsMessage,
};
use garcon_http::server_event_wiring::ServerEventWiring;

pub(super) fn wire_metadata_changes(
    registry: &Rc<ChatRegistry>,
    wiring: &Rc<ServerEventWiring>,
) -> Subscription {
    let wiring = Rc::downgrade(wiring);
    registry.subscribe_scoped(Rc::new(move |event| {
        let (chat, activity, reason) = match event {
            RegistryEvent::ChatTagsUpdated(chat) => (
                chat,
                "chat tag invalidation",
                ChatListInvalidationReason::TagsUpdated,
            ),
            RegistryEvent::ChatParentUpdated(chat) => (
                chat,
                "chat parent invalidation",
                ChatListInvalidationReason::ParentUpdated,
            ),
            _ => return Ok(()),
        };
        if let Some(wiring) = wiring.upgrade() {
            wiring.schedule_chat_event(
                chat,
                activity,
                ServerWsMessage::ChatListRefreshRequested(ChatListRefreshRequestedMessage::new(
                    reason,
                    Some(chat.to_string()),
                )),
            );
        }
        Ok(())
    }))
}
