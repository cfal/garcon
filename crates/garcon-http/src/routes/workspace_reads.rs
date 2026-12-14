use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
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
    decode_json_body(&body, ErrorCode::VALIDATION_FAILED.as_str())
        .map_err(|error| -> Box<dyn std::error::Error> { error })
}

#[cfg(test)]
mod tests {
    use garcon_base::http_body::MalformedJsonError;
    use garcon_contract::workspace_reads::{CHAT_CATALOG_PATH, ListChatsRequest};
    use http::{
        Request,
        header::{CONTENT_LENGTH, CONTENT_TYPE},
    };

    use super::*;
    use crate::listener::RequestBody;

    fn request(body: String, declared_length: Option<usize>) -> HttpRequest {
        let mut request = Request::post(CHAT_CATALOG_PATH).header(CONTENT_TYPE, "application/json");
        if let Some(length) = declared_length {
            request = request.header(CONTENT_LENGTH, length.to_string());
        }
        request
            .body(RequestBody::new(
                http_body_util::Full::new(body.into()),
                Default::default(),
            ))
            .unwrap()
    }

    #[tokio::test]
    async fn workspace_read_size_limit_precedes_json_decoding() {
        let limit = 64 * 1024;
        let pad =
            |prefix: &str, size: usize| format!("{prefix}{}", " ".repeat(size - prefix.len()));
        let exact = pad(r#"{"limit":2,"offset":1}"#, limit);
        assert_eq!(
            read_request::<ListChatsRequest>(request(exact, None))
                .await
                .unwrap(),
            ListChatsRequest {
                limit: 2,
                offset: 1,
                filter: None
            }
        );

        let malformed = read_request::<ListChatsRequest>(request(pad("{", limit), None))
            .await
            .unwrap_err();
        assert_eq!(
            malformed.downcast_ref::<MalformedJsonError>(),
            Some(&MalformedJsonError::Syntax)
        );

        for request in [
            request(pad("{", limit + 1), None),
            request("{".into(), Some(limit + 1)),
        ] {
            let error = read_request::<ListChatsRequest>(request).await.unwrap_err();
            let error = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(
                (error.code, error.status, error.retryable),
                (ErrorCode::CLI_REQUEST_TOO_LARGE, 413, false)
            );
            assert_eq!(error.message, "Workspace read request exceeds 64 KiB");
        }
    }
}
