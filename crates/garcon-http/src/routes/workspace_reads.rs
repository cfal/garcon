use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::resources::ExecutorResult;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::{
    json_codec::{BodyBudget, ByteLimit, decode_json_body, read_bounded_body},
    listener::HttpRequest,
};

static READ_BODIES: Semaphore = Semaphore::const_new(2 * 1024 * 1024);

pub(super) async fn read_request<T: DeserializeOwned>(request: HttpRequest) -> ExecutorResult<T> {
    let body = read_bounded_body(
        request,
        ByteLimit {
            bytes: 64 * 1024,
            exceeded: |_| {
                DomainError::new(
                    ErrorCode::CLI_REQUEST_TOO_LARGE,
                    "Workspace read request exceeds 64 KiB",
                    413,
                    false,
                )
            },
        },
        BodyBudget {
            buffered: &READ_BODIES,
            exhausted: || {
                DomainError::new(
                    ErrorCode::CLI_SERVICE_BUSY,
                    "Workspace read request buffer is busy",
                    503,
                    true,
                )
            },
        },
    )
    .await?;
    Ok(
        decode_json_body(&body, ErrorCode::VALIDATION_FAILED.as_str())
            .map_err(|error| -> Box<dyn std::error::Error> { error })?,
    )
}
