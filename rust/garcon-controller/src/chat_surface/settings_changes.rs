use std::rc::Rc;

use garcon_base::subscription::Subscription;
use garcon_contract::ws_events::{
    ChatListInvalidationReason, ChatListRefreshRequestedMessage, ChatTitleUpdatedMessage,
    ServerWsMessage,
};
use garcon_http::ws::{BrowserSockets, CHAT_TOPIC};
use garcon_stores::settings::{SettingsChange, SettingsStore};

pub(super) fn wire_settings_changes(
    settings: &Rc<SettingsStore>,
    sockets: &Rc<BrowserSockets>,
) -> Subscription {
    let sockets = Rc::downgrade(sockets);
    Subscription::new(settings.on_change(Rc::new(move |change| {
        let event = match change {
            SettingsChange::List { reason, chat_id } if reason == "archive-toggled" => {
                ServerWsMessage::ChatListRefreshRequested(ChatListRefreshRequestedMessage::new(
                    ChatListInvalidationReason::ArchiveToggled,
                    Some(chat_id.clone()),
                ))
            }
            SettingsChange::SessionName { chat_id, title } => ServerWsMessage::ChatTitleUpdated(
                ChatTitleUpdatedMessage::new(chat_id.clone(), title.clone()),
            ),
            _ => return Ok(()),
        };
        if let Some(sockets) = sockets.upgrade() {
            sockets.publish(CHAT_TOPIC, &serde_json::to_vec(&event)?.into());
        }
        Ok(())
    })))
}
