//! Shared generation deadline and execution-specific error classification.

use std::error::Error;

use garcon_base::errors::error_metadata;
pub(crate) use garcon_base::generation_limits::abort_error;
pub use garcon_base::generation_limits::{
    GENERATION_PROVIDER_TIMEOUT_MS, GenerationRequestSignal, create_generation_request_signal,
};

pub fn is_generation_timeout_error(error: &(dyn Error + 'static)) -> bool {
    let mut current = Some(error);
    for _ in 0..5 {
        let Some(error) = current else {
            return false;
        };
        let metadata = error_metadata(error);
        if metadata.name.eq_ignore_ascii_case("aborterror")
            || metadata.name.eq_ignore_ascii_case("timeouterror")
            || metadata.code.is_some_and(|code| {
                [
                    "ETIMEDOUT",
                    "UND_ERR_CONNECT_TIMEOUT",
                    "UND_ERR_HEADERS_TIMEOUT",
                    "UND_ERR_BODY_TIMEOUT",
                ]
                .iter()
                .any(|value| value.eq_ignore_ascii_case(code))
            })
        {
            return true;
        }
        current = error.source();
    }
    false
}
