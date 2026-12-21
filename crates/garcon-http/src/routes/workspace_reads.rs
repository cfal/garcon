use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::{
    json_codec::{BodyBudget, ByteLimit, decode_json_body},
    route_request::RouteRequest,
};

static READ_BODIES: Semaphore = Semaphore::const_new(2 * 1024 * 1024);

pub(super) async fn read_request<T: DeserializeOwned>(request: RouteRequest) -> ExecutorResult<T> {
    let body = request
        .read_bounded_body(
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
    use garcon_js::json::Opaque;
    use http::{
        Request,
        header::{CONTENT_LENGTH, CONTENT_TYPE},
    };
    use serde_json::{Value, json};
    use url::Url;

    use super::*;
    use crate::{
        json_route::InvalidRequestBody, listener::RequestBody, route_request::ForwardedCall,
    };

    const LIMIT: usize = 64 * 1024;

    fn request(body: String, declared_length: Option<usize>) -> RouteRequest {
        let mut request = Request::post(CHAT_CATALOG_PATH).header(CONTENT_TYPE, "application/json");
        if let Some(length) = declared_length {
            request = request.header(CONTENT_LENGTH, length.to_string());
        }
        let request = request
            .body(RequestBody::new(
                http_body_util::Full::new(body.into()),
                Default::default(),
            ))
            .unwrap();
        let url = Url::parse(&format!("http://controller.invalid{CHAT_CATALOG_PATH}")).unwrap();
        RouteRequest::http(request, url)
    }

    fn forwarded(body: Value) -> RouteRequest {
        RouteRequest::forwarded(ForwardedCall {
            path: CHAT_CATALOG_PATH.into(),
            query: Vec::new(),
            body: Opaque::from_value(body),
            signal: Default::default(),
        })
    }

    fn encoded_catalog_request(size: usize, limit: Value) -> Value {
        let used = garcon_js::json::to_vec(&json!({"filter": "", "limit": limit, "offset": 1}))
            .unwrap()
            .len();
        json!({"filter": "x".repeat(size - used), "limit": limit, "offset": 1})
    }

    fn assert_too_large(error: &(dyn std::error::Error + 'static)) {
        let error = error.downcast_ref::<DomainError>().unwrap();
        assert_eq!(
            (error.code, error.status, error.retryable),
            (ErrorCode::CLI_REQUEST_TOO_LARGE, 413, false)
        );
        assert_eq!(error.message, "Workspace read request exceeds 64 KiB");
    }

    #[tokio::test]
    async fn workspace_read_size_limit_precedes_json_decoding() {
        let pad =
            |prefix: &str, size: usize| format!("{prefix}{}", " ".repeat(size - prefix.len()));
        let exact = pad(r#"{"limit":2,"offset":1}"#, LIMIT);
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

        let malformed = read_request::<ListChatsRequest>(request(pad("{", LIMIT), None))
            .await
            .unwrap_err();
        assert_eq!(
            malformed.downcast_ref::<MalformedJsonError>(),
            Some(&MalformedJsonError::Syntax)
        );

        for request in [
            request(pad("{", LIMIT + 1), None),
            request("{".into(), Some(LIMIT + 1)),
        ] {
            let error = read_request::<ListChatsRequest>(request).await.unwrap_err();
            assert_too_large(error.as_ref());
        }
    }

    #[tokio::test]
    async fn forwarded_workspace_read_size_limit_precedes_json_decoding() {
        let exact = encoded_catalog_request(LIMIT, json!(2));
        let filter = exact["filter"].as_str().unwrap().to_owned();
        assert_eq!(
            read_request::<ListChatsRequest>(forwarded(exact))
                .await
                .unwrap(),
            ListChatsRequest {
                limit: 2,
                offset: 1,
                filter: Some(filter)
            }
        );

        let invalid = read_request::<ListChatsRequest>(forwarded(encoded_catalog_request(
            LIMIT,
            json!("synthetic"),
        )))
        .await
        .unwrap_err();
        assert!(invalid.downcast_ref::<InvalidRequestBody>().is_some());

        for body in [
            encoded_catalog_request(LIMIT + 1, json!(2)),
            encoded_catalog_request(LIMIT + 1, json!("synthetic")),
        ] {
            let error = read_request::<ListChatsRequest>(forwarded(body))
                .await
                .unwrap_err();
            assert_too_large(error.as_ref());
        }
    }

    #[tokio::test]
    async fn forwarded_workspace_read_is_decoded_without_a_scheduler_yield() {
        let mut read = std::pin::pin!(read_request::<ListChatsRequest>(forwarded(
            json!({"limit": 2, "offset": 1})
        )));
        let std::task::Poll::Ready(read) = futures::poll!(read.as_mut()) else {
            panic!("the forwarded workspace read yielded to the scheduler");
        };
        assert_eq!(
            read.unwrap(),
            ListChatsRequest {
                limit: 2,
                offset: 1,
                filter: None
            }
        );
    }
}
