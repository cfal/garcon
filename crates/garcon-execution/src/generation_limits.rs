//! Shared generation deadline and execution-specific error classification.

use std::error::Error;

use garcon_base::errors::{error_metadata, is_abort_or_timeout_name_ignore_ascii_case};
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
        if is_abort_or_timeout_name_ignore_ascii_case(metadata.name)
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

#[cfg(test)]
mod tests {
    use garcon_base::errors::NamedError;

    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("outer failure")]
    struct Wrapped(#[source] Box<dyn Error>);

    #[test]
    fn only_checks_the_first_five_errors_for_generation_timeout_names_or_codes() {
        for (name, code, wrappers, expected) in [
            ("abortERROR", None, 0, true),
            ("TIMEOUTerror", None, 4, true),
            ("TimeoutError", None, 5, false),
            ("Error", Some("etimedout"), 0, true),
            ("Error", Some("und_err_connect_timeout"), 1, true),
            ("Error", Some("UND_ERR_HEADERS_TIMEOUT"), 2, true),
            ("Error", Some("Und_Err_Body_Timeout"), 4, true),
            ("Error", Some("ETIMEDOUT"), 5, false),
            ("AbortError ", Some("TIMEOUT"), 0, false),
        ] {
            let mut error: Box<dyn Error> = Box::new(NamedError {
                name: name.into(),
                code: code.map(str::to_owned),
                message: "fixture failure".into(),
            });
            for _ in 0..wrappers {
                error = Box::new(Wrapped(error));
            }
            assert_eq!(
                is_generation_timeout_error(error.as_ref()),
                expected,
                "{name} / {code:?}, {wrappers} wrappers"
            );
        }
    }
}
