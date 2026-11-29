use std::rc::Rc;

use garcon_contract::ws_events::{ChatListInvalidationReason, ChatListRefreshRequestedMessage};
use garcon_http::ws::BrowserSockets;
use garcon_stores::settings::{SettingsChange, SettingsStore};

pub(super) fn wire_archive_changes(
    settings: &Rc<SettingsStore>,
    sockets: &Rc<BrowserSockets>,
) -> Box<dyn FnOnce()> {
    let sockets = Rc::downgrade(sockets);
    Box::new(settings.on_change(Rc::new(move |change| {
        if let SettingsChange::List { reason, chat_id } = change
            && reason == "archive-toggled"
            && let Some(sockets) = sockets.upgrade()
        {
            let event = ChatListRefreshRequestedMessage::new(
                ChatListInvalidationReason::ArchiveToggled,
                Some(chat_id.clone()),
            );
            sockets.publish("chat", &serde_json::to_vec(&event)?.into());
        }
        Ok(())
    })))
}
