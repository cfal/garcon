use std::cell::RefCell;

use garcon_base::performance_clock::{performance_now_ms, performance_time_origin_ms};
use garcon_contract::{
    chat_id::{ChatId, InvalidChatIdError},
    client_chat_id::ClientChatIdGenerator,
};
use garcon_js::SystemClock;

thread_local! {
    static GENERATOR: RefCell<ClientChatIdGenerator> = RefCell::default();
}

pub(crate) fn create_client_chat_id() -> Result<ChatId, InvalidChatIdError> {
    GENERATOR.with_borrow_mut(|generator| {
        generator.create(
            Some(performance_time_origin_ms() + performance_now_ms()),
            &SystemClock,
        )
    })
}
