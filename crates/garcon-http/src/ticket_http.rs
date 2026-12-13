use std::error::Error;

use bytes::Bytes;
use garcon_base::{
    domain_error::as_domain_error,
    errors::{abort_error, is_abort_error},
    http_body::{MalformedJsonError, fetch_header_value, parse_request_json},
    log::{Logger, create_logger},
    ticket_error::TicketDomainError,
};
use garcon_contract::{
    error_codes::ErrorCode,
    tickets::{TICKET_LIMITS, Ticket, TicketComment},
};
use garcon_js::trim;
use garcon_stores::tickets::errors::ticket_error;
use http::{
    HeaderValue, StatusCode,
    header::{CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE},
};
use http_body_util::BodyExt;
use hyper::body::Body;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    http_route::{lone_surrogate_refusal, response},
    http_route_types::{HttpRouteContext, RouteResult, ServerPrincipal},
    listener::HttpRequest,
};

pub(super) fn require_ticket_principal(
    context: &HttpRouteContext,
) -> Result<&ServerPrincipal, Box<dyn Error>> {
    context.principal.as_ref().ok_or_else(|| {
        ticket_error(ErrorCode::TICKET_UNAUTHORIZED, "Sign in to use Tickets.").into()
    })
}

pub(super) fn ticket_json(value: &impl Serialize, status: StatusCode) -> RouteResult {
    let body = garcon_js::json::to_vec(value)?;
    if body.len() > TICKET_LIMITS.http_bytes {
        return Err(ticket_error(
            ErrorCode::TICKET_RESULT_TOO_LARGE,
            "Ticket response exceeds the transport limit. Request less content.",
        )
        .into());
    }
    let mut reply = response(status, Some(Bytes::from(body)));
    reply
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    reply
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(reply)
}

pub(super) fn ticket_error_response(error: &(dyn Error + 'static)) -> RouteResult {
    if is_abort_error(error) {
        return Ok(response(StatusCode::from_u16(499)?, None));
    }
    if let Some(domain) = as_domain_error(error) {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct TicketError<'a> {
            success: bool,
            error: &'a str,
            error_code: &'static str,
            retryable: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            current_ticket: Option<&'a Ticket>,
            #[serde(skip_serializing_if = "Option::is_none")]
            current_comment: Option<&'a TicketComment>,
        }
        let conflict = error.downcast_ref::<TicketDomainError>();
        return ticket_json(
            &TicketError {
                success: false,
                error: &domain.message,
                error_code: domain.code.as_str(),
                retryable: domain.retryable,
                current_ticket: conflict.and_then(|error| error.current_ticket.as_ref()),
                current_comment: conflict.and_then(|error| error.current_comment.as_ref()),
            },
            StatusCode::from_u16(domain.status)?,
        );
    }
    create_logger("tickets").warn("Unexpected ticket request failure.");
    ticket_json(
        &json!({"success":false,"error":"Ticket request could not be completed.",
        "errorCode":"TICKET_INTERNAL_ERROR","retryable":false}),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
}

fn too_large() -> Box<dyn Error> {
    ticket_error(
        ErrorCode::TICKET_REQUEST_TOO_LARGE,
        "Encoded ticket request exceeds 64 KiB. Reduce the submitted body.",
    )
    .into()
}

fn invalid_json() -> Box<dyn Error> {
    ticket_error(
        ErrorCode::TICKET_VALIDATION_FAILED,
        "A valid UTF-8 JSON body is required.",
    )
    .into()
}

pub(super) async fn read_ticket_body(request: &mut HttpRequest) -> Result<Value, Box<dyn Error>> {
    if fetch_header_value(request.headers(), &CONTENT_LENGTH)
        .and_then(|length| trim(&length).parse::<f64>().ok())
        .is_some_and(|length| length > TICKET_LIMITS.request_bytes as f64)
    {
        return Err(too_large());
    }
    if request.body().is_end_stream() {
        return Err(ticket_error(
            ErrorCode::TICKET_VALIDATION_FAILED,
            "A JSON body is required.",
        )
        .into());
    }
    let signal = request.body().cancellation().clone();
    let mut bytes = Vec::new();
    loop {
        let frame = tokio::select! {
            biased;
            () = signal.cancelled() => return Err(abort_error()),
            frame = request.body_mut().frame() => frame,
        };
        let Some(frame) = frame else {
            break;
        };
        let frame = frame.map_err(|error| -> Box<dyn Error> { error })?;
        if let Ok(chunk) = frame.into_data() {
            if bytes.len() + chunk.len() > TICKET_LIMITS.request_bytes {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
    }
    parse_ticket_body(&bytes)
}

fn parse_ticket_body(bytes: &[u8]) -> Result<Value, Box<dyn Error>> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_json())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    parse_request_json(text).map_err(|error| match error {
        MalformedJsonError::Syntax => invalid_json(),
        MalformedJsonError::LoneSurrogate => lone_surrogate_refusal().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::ticket_commands::parse_ticket_mutation_payload;

    #[test]
    fn refuses_any_lone_surrogate_with_the_shared_refusal() {
        for body in [
            br#"{"action":"create","input":{"title":"bad \ud800","project":"fixture"}}"#.as_slice(),
            br#"{"action":"create","input":{"title":"bad \ud800","title":"real \ufffd","project":"fixture"}}"#,
            br#"{"action":"create","input":{"title":"real \ufffd","description":"bad \udfff","project":"fixture"}}"#,
        ] {
            let error = parse_ticket_body(body).unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(
                (error.code, error.status, error.message.as_str(), error.retryable),
                (
                    ErrorCode::VALIDATION_FAILED,
                    400,
                    "Request body is not well-formed Unicode.",
                    false,
                )
            );
        }
        let body = parse_ticket_body(
            br#"{"action":"create","input":{"title":"real \ufffd \ud83d\ude03 \\ud800","project":"fixture"}}"#,
        )
        .unwrap();
        assert!(parse_ticket_mutation_payload(&body).is_ok());
        assert_eq!(body["input"]["title"], "real \u{fffd} \u{1f603} \\ud800");
        let error = parse_ticket_body(b"{").unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::TICKET_VALIDATION_FAILED
        );
    }

    #[test]
    fn decodes_only_valid_utf8_and_removes_one_initial_bom() {
        let error = parse_ticket_body(b"\"\xed\xa0\x80\"").unwrap_err();
        assert_eq!(error.to_string(), "A valid UTF-8 JSON body is required.");
        assert_eq!(parse_ticket_body(b"\xef\xbb\xbf{}\n").unwrap(), json!({}));
    }
}
