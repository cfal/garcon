mod chat_reload;
mod chat_session_state;
mod chat_subscribe;
mod primary;
mod primary_delivery;
mod server_sockets;
mod terminal_output_queue;
mod terminal_stream;
pub(crate) mod transport;
mod upgrade;

pub use chat_reload::ChatReloadHandler;
pub use chat_session_state::{BrowserChatServices, ChatSessionState, ChatSessionStateHandler};
pub use chat_subscribe::{ChatSubscribeHandler, ChatSubscriptions};
pub use server_sockets::{BrowserSocketLimits, BrowserSocketOptions, BrowserSockets};
pub use upgrade::ExecutorSockets;
pub(crate) use upgrade::{InvalidUpgrade, UpgradeTarget, browser_handshake, upgrade_target};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BroadcastTopic(&'static str);

pub const CHAT_TOPIC: BroadcastTopic = BroadcastTopic("chat");
