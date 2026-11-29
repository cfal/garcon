use std::rc::Rc;

use garcon_base::{
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_contract::ws_events::{
    ChatListRefreshRequestedMessage, ChatTitleUpdatedMessage, ServerWsMessage,
    is_chat_list_invalidation_reason,
};
use garcon_http::ws::{BrowserSockets, CHAT_TOPIC};
use garcon_stores::settings::{SettingsChange, SettingsStore};

pub(super) fn wire_settings_changes(
    settings: &Rc<SettingsStore>,
    sockets: &Rc<BrowserSockets>,
) -> Subscription {
    let sockets = Rc::downgrade(sockets);
    let logger = create_logger("server");
    Subscription::new(settings.on_change(Rc::new(move |change| {
        let event = match change {
            SettingsChange::List { reason, chat_id } => {
                let Some(reason) =
                    is_chat_list_invalidation_reason(&serde_json::Value::String(reason.clone()))
                else {
                    logger.warn(&format!(
                        "server: skipped unknown chat list invalidation reason: {reason}"
                    ));
                    return Ok(());
                };
                ServerWsMessage::ChatListRefreshRequested(ChatListRefreshRequestedMessage::new(
                    reason,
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
