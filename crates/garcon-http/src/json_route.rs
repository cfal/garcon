use std::error::Error;

use bytes::{Buf, Bytes};
use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, MalformedJsonError, parse_json_body, parse_json_body_with},
    http_error::json_error_from_unknown,
};
use garcon_interface::resources::ExecutorResult;
use http::header::{CONTENT_TYPE, HeaderValue};
use http::{Request, Response, StatusCode};
use hyper::body::Body;
use serde::Serialize;
use serde_json::Value;

use super::http_route::route_error;
use super::http_route_types::{
    LoggedRouteFailure, RouteResponse, RouteResult, WorkspaceWriteFence,
};

/// Leaves malformed JSON for the router to map, without hiding body read failures.
pub async fn read_json_body(
    request: Request<impl Body<Data: Buf, Error = Box<dyn Error + Send + Sync>>>,
) -> ExecutorResult<Value> {
    let fence = request.extensions().get::<WorkspaceWriteFence>().cloned();
    let parsed = body_result(parse_json_body(request).await)?;
    if let Some(fence) = fence {
        fence.check()?;
    }
    Ok(parsed)
}

pub async fn read_json_body_with<T>(
    request: Request<impl Body<Data: Buf, Error = Box<dyn Error + Send + Sync>>>,
    parse: impl FnOnce(&str) -> Result<T, MalformedJsonError>,
) -> ExecutorResult<T> {
    let fence = request.extensions().get::<WorkspaceWriteFence>().cloned();
    let parsed = body_result(parse_json_body_with(request, parse).await)?;
    if let Some(fence) = fence {
        fence.check()?;
    }
    Ok(parsed)
}

fn body_result<T>(
    result: Result<T, JsonBodyError<Box<dyn Error + Send + Sync>>>,
) -> ExecutorResult<T> {
    match result {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error),
    }
}

/// Replies with the shared HTTP status and redaction policy for erased errors.
pub fn unknown_error_response(error: &(dyn Error + 'static)) -> RouteResult {
    if error.is::<LoggedRouteFailure>() {
        return Ok(route_error(
            "Internal server error",
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            None,
        ));
    }
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None).map(Some))
}

pub fn json_response(
    status: StatusCode,
    body: &impl Serialize,
) -> Result<RouteResponse, serde_json::Error> {
    let mut response = Response::new(Some(Bytes::from(garcon_js::json::to_vec(body)?)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::io;

    use http_body_util::StreamBody;
    use hyper::body::Frame;

    use super::*;

    fn json_request<B>(body: B) -> Request<B> {
        Request::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap()
    }

    #[tokio::test]
    async fn distinguishes_malformed_json_from_a_body_read_error() {
        let body =
            crate::listener::RequestBody::buffered(Bytes::from_static(b"{"), Default::default());
        let malformed = read_json_body(json_request(body)).await.unwrap_err();
        assert!(malformed.is::<MalformedJsonError>());

        let read = Box::new(io::Error::new(io::ErrorKind::UnexpectedEof, "test error"))
            as Box<dyn Error + Send + Sync>;
        let stream = futures::stream::iter([Err::<Frame<Bytes>, _>(read)]);
        let read = read_json_body(json_request(StreamBody::new(stream)))
            .await
            .unwrap_err();
        assert_eq!(
            read.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
