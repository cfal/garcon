use std::rc::Rc;

use base64::engine::{
    Engine,
    general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD},
};
use bytes::Bytes;
use garcon_base::errors::ErrorInput;
use garcon_base::http_body::fetch_header_value;
use garcon_base::http_error::json_error_from_unknown;
use garcon_js::trim;
use garcon_link::{
    noise_ws::{NoiseServer, NoiseServerOptions, TypeError, create_noise_server},
    socket_admission::{EXECUTOR_PENDING_SOCKET_LIMIT, EXECUTOR_SOCKET_LIMIT},
    websocket_link::WebSocketLink,
};
use http::header::{
    CONNECTION, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use http::{Method, Request, Response, StatusCode, Version};
use sha1::{Digest, Sha1};
use uuid::Uuid;

use crate::file_response::buffered_body;
use crate::http_route::text_response;
use crate::http_route_types::{RouteResponse, RouteResult};
use crate::listener::{HttpRequest, HttpResponse};
use crate::route_error::shutting_down;
use crate::websocket_auth::select_web_socket_protocol;

use super::server_sockets::BrowserSockets;
use super::transport::PERMESSAGE_DEFLATE;

const WEBSOCKET_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const WEBSOCKET_KEY_DECODER: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

impl BrowserSockets {
    pub(crate) async fn upgrade(
        self: &Rc<Self>,
        mut request: HttpRequest,
        target: UpgradeTarget<'_>,
    ) -> RouteResult {
        if self.options.shutting_down.get() {
            return Ok(shutting_down());
        }
        let method = request.method();
        let principal = match self.auth.authenticate(&request).await {
            Ok(principal) => principal,
            Err(error) => {
                return Ok(
                    json_error_from_unknown(ErrorInput::Error(&error), None, None, None).map(Some),
                );
            }
        };
        if self.options.shutting_down.get() {
            return Ok(shutting_down());
        }
        let Some(principal) = principal else {
            return Ok(text_response(
                method,
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
            ));
        };
        let browser_preview = target == UpgradeTarget::BrowserPreview;
        let admission = if browser_preview {
            &self.browser_preview_admission
        } else {
            &self.admission
        };
        let reservation = match admission.try_reserve(Uuid::new_v4()) {
            Ok(reservation) => reservation,
            Err(error) => {
                return Ok(text_response(
                    method,
                    StatusCode::SERVICE_UNAVAILABLE,
                    error.reason(),
                ));
            }
        };
        let mut handshake = match browser_handshake(&request) {
            Ok(handshake) => handshake,
            Err(InvalidUpgrade::InvalidRequest) => {
                return Ok(text_response(
                    method,
                    StatusCode::BAD_REQUEST,
                    "WebSocket upgrade failed",
                ));
            }
            Err(InvalidUpgrade::UnsupportedVersion) => {
                let mut response = Response::new(None);
                *response.status_mut() = StatusCode::UPGRADE_REQUIRED;
                response
                    .headers_mut()
                    .insert(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
                response
                    .headers_mut()
                    .insert(CONNECTION, HeaderValue::from_static("close"));
                return Ok(response);
            }
        };
        if browser_preview {
            if self.auth.rejection(&principal).is_some() {
                return Ok(text_response(
                    method,
                    StatusCode::UNAUTHORIZED,
                    "Unauthorized",
                ));
            }
            let Some(parent) = browser_preview_ticket(&request)
                .and_then(|ticket| self.delivery.consume_ticket(&ticket, &principal))
            else {
                return Ok(text_response(method, StatusCode::FORBIDDEN, "Forbidden"));
            };
            handshake.deflate = false;
            self.begin_browser_preview(hyper::upgrade::on(&mut request), reservation, parent);
            return Ok(handshake.response());
        }
        self.begin_upgrade(
            hyper::upgrade::on(&mut request),
            handshake.deflate,
            reservation,
            principal,
        );
        Ok(handshake.response())
    }
}

fn browser_preview_ticket<B>(request: &Request<B>) -> Option<String> {
    use garcon_contract::ws_auth::{GARCON_WS_PROTOCOL, parse_web_socket_protocol_header};
    let offered = fetch_header_value(request.headers(), &SEC_WEBSOCKET_PROTOCOL)?;
    let protocols = parse_web_socket_protocol_header(Some(&offered));
    if !protocols.contains(&GARCON_WS_PROTOCOL) {
        return None;
    }
    let mut tickets = protocols
        .iter()
        .filter_map(|protocol| protocol.strip_prefix("garcon-browser-preview."));
    let ticket = tickets.next()?;
    tickets.next().is_none().then(|| ticket.to_owned())
}

type InboundLink = dyn Fn(&str) -> Option<Rc<WebSocketLink>>;

pub struct ExecutorSockets {
    inbound_link: Box<InboundLink>,
    noise: NoiseServer,
}

impl ExecutorSockets {
    pub fn new(
        inbound_link: impl Fn(&str) -> Option<Rc<WebSocketLink>> + 'static,
    ) -> Result<Self, TypeError> {
        Ok(Self {
            inbound_link: Box::new(inbound_link),
            noise: create_noise_server(NoiseServerOptions {
                max_connections: Some(EXECUTOR_SOCKET_LIMIT),
                max_pending_handshakes: Some(EXECUTOR_PENDING_SOCKET_LIMIT),
            })?,
        })
    }

    pub(crate) fn upgrade(&self, request: HttpRequest, id: &str) -> Option<HttpResponse> {
        let link = (self.inbound_link)(id)?;
        Some(
            link.upgrade_http(request, &self.noise)
                .map(|()| buffered_body(Bytes::new())),
        )
    }

    pub fn close(&self) {
        self.noise.close();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpgradeTarget<'a> {
    Browser,
    BrowserPreview,
    Executor(&'a str),
}

pub(crate) fn upgrade_target<'a, B>(
    request: &Request<B>,
    path: &'a str,
) -> Option<UpgradeTarget<'a>> {
    if !fetch_header_value(request.headers(), &UPGRADE)
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
    {
        return None;
    }
    if path == "/ws" {
        return Some(UpgradeTarget::Browser);
    }
    if path == "/ws/browser-preview" {
        return Some(UpgradeTarget::BrowserPreview);
    }
    let id = path.strip_prefix("/executor/")?;
    (!id.is_empty()
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b'-')))
    .then_some(UpgradeTarget::Executor(id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InvalidUpgrade {
    InvalidRequest,
    UnsupportedVersion,
}

struct BrowserHandshake {
    accept: HeaderValue,
    protocol: Option<HeaderValue>,
    deflate: bool,
}

fn browser_handshake<B>(request: &Request<B>) -> Result<BrowserHandshake, InvalidUpgrade> {
    if request.method() != Method::GET || request.version() != Version::HTTP_11 {
        return Err(InvalidUpgrade::InvalidRequest);
    }
    let headers = request.headers();
    let key = fetch_header_value(headers, &SEC_WEBSOCKET_KEY)
        .filter(|key| {
            WEBSOCKET_KEY_DECODER
                .decode(key)
                .is_ok_and(|key| key.len() == 16)
        })
        .ok_or(InvalidUpgrade::InvalidRequest)?;
    if fetch_header_value(headers, &SEC_WEBSOCKET_VERSION).as_deref() != Some("13") {
        return Err(InvalidUpgrade::UnsupportedVersion);
    }
    let mut digest = Sha1::new();
    digest.update(key.as_bytes());
    digest.update(WEBSOCKET_GUID);
    let accept = STANDARD.encode(digest.finalize());
    let accept = HeaderValue::from_str(&accept).expect("base64 WebSocket accept");
    let deflate = fetch_header_value(headers, &SEC_WEBSOCKET_EXTENSIONS).is_some_and(|offers| {
        offers
            .split(',')
            .any(|offer| offer.split(';').next().map(trim) == Some("permessage-deflate"))
    });
    Ok(BrowserHandshake {
        accept,
        protocol: select_web_socket_protocol(headers),
        deflate,
    })
}

impl BrowserHandshake {
    fn response(self) -> RouteResponse {
        let mut response = Response::new(None);
        *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let headers = response.headers_mut();
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(SEC_WEBSOCKET_ACCEPT, self.accept);
        if let Some(protocol) = self.protocol {
            headers.insert(SEC_WEBSOCKET_PROTOCOL, protocol);
        }
        if self.deflate {
            headers.insert(
                SEC_WEBSOCKET_EXTENSIONS,
                HeaderValue::from_static(PERMESSAGE_DEFLATE),
            );
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

    #[test]
    fn recognizes_only_browser_and_lowercase_executor_upgrade_paths() {
        let request = Request::builder()
            .header(UPGRADE, "WebSocket")
            .body(())
            .unwrap();
        assert_eq!(
            upgrade_target(&request, "/ws"),
            Some(UpgradeTarget::Browser)
        );
        assert_eq!(
            upgrade_target(&request, "/ws/browser-preview"),
            Some(UpgradeTarget::BrowserPreview)
        );
        assert_eq!(
            upgrade_target(&request, "/executor/123-abc"),
            Some(UpgradeTarget::Executor("123-abc"))
        );
        for path in [
            "/ws/",
            "/ws/bulk",
            "/somewhere/ws",
            "/executor/",
            "/executor/A",
            "/executor/a/b",
        ] {
            assert_eq!(upgrade_target(&request, path), None, "{path}");
        }
        assert_eq!(upgrade_target(&Request::new(()), "/ws"), None);
    }

    #[test]
    fn bun_requires_a_get_with_a_valid_key_before_rejecting_the_version() {
        for (method, key, version, expected) in [
            (Method::POST, KEY, "12", InvalidUpgrade::InvalidRequest),
            (Method::GET, "invalid", "12", InvalidUpgrade::InvalidRequest),
            (Method::GET, "", "13", InvalidUpgrade::InvalidRequest),
            (Method::GET, KEY, "", InvalidUpgrade::UnsupportedVersion),
            (Method::GET, KEY, "12", InvalidUpgrade::UnsupportedVersion),
            (
                Method::GET,
                KEY,
                "13, 13",
                InvalidUpgrade::UnsupportedVersion,
            ),
        ] {
            let request = Request::builder()
                .method(method)
                .header(SEC_WEBSOCKET_KEY, key)
                .header(SEC_WEBSOCKET_VERSION, version)
                .body(())
                .unwrap();
            assert_eq!(browser_handshake(&request).err(), Some(expected));
        }
    }

    #[test]
    fn refuses_the_http_1_0_upgrade_that_hyper_cannot_handoff() {
        let request = Request::builder()
            .version(Version::HTTP_10)
            .header(SEC_WEBSOCKET_KEY, KEY)
            .header(SEC_WEBSOCKET_VERSION, "13")
            .body(())
            .unwrap();
        assert_eq!(
            browser_handshake(&request).err(),
            Some(InvalidUpgrade::InvalidRequest)
        );
    }

    #[test]
    fn browser_deflate_offers_select_buns_exact_no_context_parameters() {
        for (offer, negotiated) in [
            ("permessage-deflate", true),
            ("permessage-deflate; client_max_window_bits", true),
            ("permessage-deflate; client_max_window_bits=12", true),
            (
                "x-unknown, permessage-deflate; server_max_window_bits=10",
                true,
            ),
            ("PERMESSAGE-DEFLATE", false),
            ("some-permessage-deflate", false),
        ] {
            let request = Request::builder()
                .header(SEC_WEBSOCKET_KEY, KEY)
                .header(SEC_WEBSOCKET_PROTOCOL, "first, garcon-v1")
                .header(SEC_WEBSOCKET_VERSION, "13")
                .header(SEC_WEBSOCKET_EXTENSIONS, offer)
                .body(())
                .unwrap();
            let response = browser_handshake(&request).ok().unwrap().response();
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            assert_eq!(
                response.headers()[SEC_WEBSOCKET_ACCEPT],
                "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
            );
            assert_eq!(response.headers()[SEC_WEBSOCKET_PROTOCOL], "garcon-v1");
            assert_eq!(
                response
                    .headers()
                    .get(SEC_WEBSOCKET_EXTENSIONS)
                    .map(|value| value.to_str().unwrap()),
                negotiated.then_some(PERMESSAGE_DEFLATE)
            );
        }
    }
}
