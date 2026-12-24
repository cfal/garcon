mod cipher;
mod client;
mod connection;
mod crypto;
mod errors;
mod handshake;
mod options;
mod records;
mod server;
mod tls;
mod websocket;

#[cfg(test)]
mod tests;

pub use client::{NoiseClientOptions, NoiseTlsOptions, connect_noise_web_socket};
pub use connection::{
    CloseHandler, ErrorHandler, FinishHandler, HandlerResult, MessageHandler, NoiseConnection,
    NoiseFrame, NoiseReadyState, NoiseTransport, NoiseWebSocket, OpenHandler, RejectedWrite,
    async_handler,
};
pub use errors::{NoiseError, NoiseErrorCode, TypeError};
pub use options::{
    MAX_FRAME_BYTES, MAX_MESSAGE_BYTES, MAX_RECORDS_PER_DIRECTION, NOISE_PROTOCOL, NoiseCloseInfo,
    NoiseLimits, NoiseMessage, NoiseOptions, ResolvedNoiseLimits, connection_prologue,
    resolve_limits,
};
pub use server::{
    NoiseServer, NoiseServerOptions, PendingNoiseConnection, UpgradeFailure, create_noise_server,
};
