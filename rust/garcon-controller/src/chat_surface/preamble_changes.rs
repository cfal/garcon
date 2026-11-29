use std::rc::Rc;

use garcon_base::log::{Logger, create_logger};
use garcon_contract::ws_events::ChatPreamblesInvalidatedMessage;
use garcon_execution::chat_selection_service::SelectionCommitted;
use garcon_http::ws::{BrowserSockets, CHAT_TOPIC};

pub(super) fn publish_partial(sockets: &Rc<BrowserSockets>) -> Rc<SelectionCommitted> {
    let sockets = Rc::downgrade(sockets);
    Rc::new(move |chat_id, revision| {
        let Some(sockets) = sockets.upgrade() else {
            return;
        };
        let event = ChatPreamblesInvalidatedMessage::new(chat_id.to_string(), revision);
        match serde_json::to_vec(&event) {
            Ok(payload) => {
                sockets.publish(CHAT_TOPIC, &payload.into());
            }
            Err(error) => create_logger("preambles").error(&format!(
                "Failed to serialize preamble selection invalidation: {error}"
            )),
        }
    })
}
