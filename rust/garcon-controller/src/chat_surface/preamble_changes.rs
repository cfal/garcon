use std::rc::Rc;

use garcon_execution::chat_selection_service::SelectionCommitted;
use garcon_http::server_event_wiring::ServerEventWiring;

pub(super) fn publish_partial(wiring: &Rc<ServerEventWiring>) -> Rc<SelectionCommitted> {
    let wiring = Rc::downgrade(wiring);
    Rc::new(move |chat_id, revision| {
        if let Some(wiring) = wiring.upgrade() {
            wiring.notify_chat_preambles_invalidated(chat_id, revision);
        }
    })
}
