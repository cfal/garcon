use std::{future::Future, time::Duration};

use garcon_base::errors::abort_error;
use garcon_contract::chat_modes::ThinkingMode;
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;

pub const DEFAULT_DIRECT_SINGLE_QUERY_TIMEOUT_MS: u64 = 30_000;
pub const MAX_DIRECT_SINGLE_QUERY_TIMEOUT_MS: u64 = 15 * 60_000;

pub struct DirectSingleQueryOptions {
    pub proxy: ProviderProxyPolicy,
    pub model: String,
    pub thinking_mode: ThinkingMode,
    pub timeout_ms: Option<f64>,
    pub signal: AbortSignal,
}

pub fn direct_single_query_timeout_ms(value: Option<f64>) -> u64 {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return DEFAULT_DIRECT_SINGLE_QUERY_TIMEOUT_MS;
    };
    value
        .round()
        .clamp(1_000.0, MAX_DIRECT_SINGLE_QUERY_TIMEOUT_MS as f64) as u64
}

pub fn direct_single_query_timeout(value: Option<f64>) -> Duration {
    Duration::from_millis(direct_single_query_timeout_ms(value))
}

pub(super) async fn until_single_query_done<T>(
    options: &DirectSingleQueryOptions,
    work: impl Future<Output = ExecutorResult<T>>,
) -> ExecutorResult<T> {
    tokio::select! {
        biased;
        () = options.signal.token().cancelled() => Err(options.signal.abort_reason().into()),
        () = tokio::time::sleep(direct_single_query_timeout(options.timeout_ms)) => Err(abort_error()),
        result = work => result,
    }
}

#[cfg(test)]
mod tests;
