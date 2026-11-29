use std::rc::Rc;

use garcon_contract::ws_events::{
    ChatListRefreshRequestedMessage, is_chat_list_invalidation_reason,
};
use garcon_http::ws::BrowserSockets;
use garcon_stores::settings::{SettingsChange, SettingsStore};

pub(super) fn wire_order_changes(
    settings: &Rc<SettingsStore>,
    sockets: &Rc<BrowserSockets>,
) -> Box<dyn FnOnce()> {
    let sockets = Rc::downgrade(sockets);
    Box::new(settings.on_change(Rc::new(move |change| {
        if let SettingsChange::List { reason, chat_id } = change
            && let Some(reason) =
                is_chat_list_invalidation_reason(&serde_json::Value::String(reason.clone()))
            && let Some(sockets) = sockets.upgrade()
        {
            let event = ChatListRefreshRequestedMessage::new(reason, Some(chat_id.clone()));
            sockets.publish("chat", &serde_json::to_vec(&event)?.into());
        }
        Ok(())
    })))
}
