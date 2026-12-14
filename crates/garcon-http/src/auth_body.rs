use std::cell::Cell;
use std::error::Error;
use std::time::Duration;

use bytes::Bytes;
use garcon_base::http_body::{MalformedJsonError, fetch_header_value, parse_request_json};
use garcon_contract::auth::AuthValidationError;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use garcon_js::trim;
use http::Request;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use http_body_util::BodyExt;
use hyper::body::Body;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::http_route::lone_surrogate_refusal;

const MAX_BODY_BYTES: usize = 4096;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct AuthBodyReaders(Cell<usize>);

struct ReaderSlot<'a>(&'a Cell<usize>);

impl Drop for ReaderSlot<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

fn too_large() -> DomainError {
    DomainError::new(
        ErrorCode::AUTH_REQUEST_TOO_LARGE,
        "Authentication request is too large.",
        413,
        false,
    )
}

fn invalid_body() -> AuthValidationError {
    AuthValidationError::new("A complete valid UTF-8 JSON body is required.")
}

impl AuthBodyReaders {
    pub(crate) async fn read<B>(
        &self,
        request: Request<B>,
        signal: &CancellationToken,
    ) -> Result<Value, Box<dyn Error>>
    where
        B: Body<Data = Bytes> + Unpin,
        B::Error: Into<Box<dyn Error + Send + Sync>>,
    {
        if fetch_header_value(request.headers(), &CONTENT_LENGTH)
            .and_then(|length| trim(&length).parse::<f64>().ok())
            .is_some_and(|length| length > MAX_BODY_BYTES as f64)
        {
            return Err(too_large().into());
        }
        let json_media =
            fetch_header_value(request.headers(), &CONTENT_TYPE).is_some_and(|media| {
                media
                    .split(';')
                    .next()
                    .is_some_and(|part| trim(part).eq_ignore_ascii_case("application/json"))
            });
        if !json_media || request.body().is_end_stream() {
            return Err(AuthValidationError::new("A JSON body is required.").into());
        }
        let readers = self.0.get();
        if readers >= 2 {
            return Err(DomainError::new(
                ErrorCode::AUTH_BUSY,
                "Authentication is busy. Try again shortly.",
                429,
                false,
            )
            .into());
        }
        self.0.set(readers + 1);
        let _slot = ReaderSlot(&self.0);
        if signal.is_cancelled() {
            return Err(invalid_body().into());
        }
        tokio::select! {
            biased;
            _ = signal.cancelled() => Err(invalid_body().into()),
            result = tokio::time::timeout(DEADLINE, read_json(request.into_body())) => {
                result.unwrap_or_else(|_| Err(invalid_body().into()))
            }
        }
    }
}

async fn read_json<B>(mut body: B) -> Result<Value, Box<dyn Error>>
where
    B: Body<Data = Bytes> + Unpin,
    B::Error: Into<Box<dyn Error + Send + Sync>>,
{
    let mut bytes = Vec::new();
    let mut valid_utf8 = 0;
    loop {
        let frame = body.frame().await;
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|error| -> Box<dyn Error> {
            let error: Box<dyn Error + Send + Sync> = error.into();
            error
        })?;
        if let Ok(chunk) = frame.into_data() {
            if chunk.len() > MAX_BODY_BYTES - bytes.len() {
                return Err(too_large().into());
            }
            bytes.extend_from_slice(&chunk);
            match std::str::from_utf8(&bytes[valid_utf8..]) {
                Ok(_) => valid_utf8 = bytes.len(),
                Err(error) if error.error_len().is_none() => valid_utf8 += error.valid_up_to(),
                Err(_) => return Err(invalid_body().into()),
            }
        }
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_body())?;
    parse_request_json(text).map_err(|error| match error {
        MalformedJsonError::Syntax => invalid_body().into(),
        MalformedJsonError::LoneSurrogate => lone_surrogate_refusal().into(),
    })
}

#[cfg(test)]
mod tests;
