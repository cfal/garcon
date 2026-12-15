mod browser_preview;
mod chat_reload;
mod chat_session_state;
mod chat_subscribe;
mod primary;
pub(crate) mod primary_delivery;
mod server_sockets;
mod terminal_output_queue;
mod terminal_requests;
mod terminal_stream;
mod transport;
mod upgrade;

pub use chat_reload::ChatReloadHandler;
pub use chat_session_state::{BrowserChatServices, ChatSessionState, ChatSessionStateHandler};
pub use chat_subscribe::{ChatSubscribeHandler, ChatSubscriptions};
pub(crate) use primary_delivery::PrimaryPeer;
pub use server_sockets::{
    BrowserSocketLimits, BrowserSocketOptions, BrowserSockets, ExecutorStreamServices,
};
pub use upgrade::ExecutorSockets;
pub(crate) use upgrade::{UpgradeTarget, upgrade_target};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BroadcastTopic(&'static str);

pub const CHAT_TOPIC: BroadcastTopic = BroadcastTopic("chat");
pub const BROWSER_TOPIC: BroadcastTopic = BroadcastTopic("browser");
