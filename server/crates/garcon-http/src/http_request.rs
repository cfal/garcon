use std::rc::Rc;

use garcon_base::errors::ErrorInput;
use garcon_base::http_body::get_token_from_request;
use garcon_base::http_error::json_error_from_unknown;
use garcon_stores::auth::service::AuthService;
use http::Request;
use http::header::{HOST, HeaderValue};
use subtle::ConstantTimeEq;
use url::Url;

use crate::http_route::route_error;
use crate::http_route_types::{
    AuthenticateHttpRequest, RouteFuture, RouteResponse, ServerPrincipal,
};
use crate::listener::HttpRequest;

pub struct HttpAuthentication {
    service: Rc<AuthService>,
    local_capability: String,
}

impl HttpAuthentication {
    pub fn new(service: Rc<AuthService>, local_capability: String) -> Self {
        Self {
            service,
            local_capability,
        }
    }
}

impl AuthenticateHttpRequest for HttpAuthentication {
    fn authenticate<'a>(
        &'a self,
        request: &'a HttpRequest,
    ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
        Box::pin(async move {
            let token = get_token_from_request(request);
            if !self.local_capability.is_empty()
                && token.as_ref().is_some_and(|token| {
                    bool::from(token.as_bytes().ct_eq(self.local_capability.as_bytes()))
                })
            {
                return Ok(ServerPrincipal::Local);
            }
            let claims = match self
                .service
                .tokens
                .verify_auth_token_claims(&self.service.store, token.as_deref())
                .await
            {
                Ok(Some(claims)) => claims,
                Ok(None) => {
                    return Err(Box::new(route_error(
                        "Invalid token",
                        401.0,
                        Some("AUTH_SESSION_INVALID"),
                        None,
                    )));
                }
                Err(error) => {
                    // INFALLIBLE: the auth store reports a fixed status and a string-only envelope.
                    let response =
                        json_error_from_unknown(ErrorInput::Error(&error), None, None, None)
                            .expect("fixed auth store error response");
                    return Err(Box::new(response.map(Some)));
                }
            };
            Ok(ServerPrincipal::Authenticated {
                owner_key: claims.identity.owner_key,
                credential_revision: claims.identity.credential_revision,
                session_id: claims.identity.session_id,
                username: claims.username,
                expires_at_ms: claims.expires_at_ms,
            })
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidRequestUrl {
    #[error("Invalid URL")]
    Host,
    #[error("Invalid absolute request target")]
    AbsoluteTarget,
}

pub(crate) fn valid_host(value: &HeaderValue) -> bool {
    host_text(value).is_some_and(|host| Url::parse(&format!("http://{host}/")).is_ok())
}

fn host_text(value: &HeaderValue) -> Option<&str> {
    value.to_str().ok().filter(|value| {
        !value.is_empty()
            && !value
                .bytes()
                .any(|byte| byte <= b' ' || matches!(byte, b'@' | b'/' | b'\\' | b'?' | b'#'))
    })
}

/// Constructs the handler URL only after route selection and authentication.
pub fn request_url<B>(request: &Request<B>) -> Result<Url, InvalidRequestUrl> {
    let uri = request.uri();
    if let Some(scheme) = uri.scheme_str() {
        if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            || !uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
        {
            return Err(InvalidRequestUrl::AbsoluteTarget);
        }
        return Url::parse(&uri.to_string()).map_err(|_| InvalidRequestUrl::AbsoluteTarget);
    }
    let host = request
        .headers()
        .get(HOST)
        .and_then(host_text)
        .ok_or(InvalidRequestUrl::Host)?;
    let target = uri.path_and_query().map_or("/", |target| target.as_str());
    Url::parse(&format!("http://{host}{target}")).map_err(|_| InvalidRequestUrl::Host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::task::Poll;

    use bytes::Bytes;
    use garcon_js::ManualClock;
    use garcon_stores::auth::{
        passwords::BunPasswords, store::AuthAccountStore, token::AuthTokens,
    };
    use http::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
    use http::{Method, StatusCode};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use crate::http_route::{HttpRouteOptions, HttpRouter};
    use crate::http_route_types::Route;
    use crate::json_route::{json_response, read_json_body};
    use crate::listener::RequestBody;

    const CAPABILITY: &str = "garcon_local_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    async fn authentication(root: &std::path::Path) -> HttpAuthentication {
        let clock = Rc::new(ManualClock::new(1_700_000_000_000));
        let store = AuthAccountStore::open(root.to_str().unwrap(), clock.clone())
            .await
            .unwrap();
        HttpAuthentication::new(
            Rc::new(AuthService::new(
                store,
                AuthTokens::new("30d".into(), clock.clone()),
                Rc::new(BunPasswords),
                clock,
            )),
            CAPABILITY.into(),
        )
    }

    fn bearer(token: &[u8]) -> HttpRequest {
        Request::builder()
            .header(AUTHORIZATION, HeaderValue::from_bytes(token).unwrap())
            .body(RequestBody::buffered(
                Default::default(),
                CancellationToken::new(),
            ))
            .unwrap()
    }

    #[tokio::test]
    async fn returns_401_when_bearer_token_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let auth = authentication(root.path()).await;
        let request = Request::new(RequestBody::buffered(
            Default::default(),
            CancellationToken::new(),
        ));
        let response = auth.authenticate(&request).await.err().unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(
            response_json(&response)["errorCode"],
            "AUTH_SESSION_INVALID"
        );
    }

    #[tokio::test]
    async fn returns_401_when_bearer_token_is_invalid() {
        let root = tempfile::tempdir().unwrap();
        let auth = authentication(root.path()).await;
        let response = auth
            .authenticate(&bearer(b"Bearer malformed-token"))
            .await
            .err()
            .unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(response_json(&response)["error"], "Invalid token");
    }

    fn response_json(response: &RouteResponse) -> serde_json::Value {
        garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn accepts_the_process_scoped_local_capability_before_jwt_verification() {
        let root = tempfile::tempdir().unwrap();
        let auth = authentication(root.path()).await;
        let request = bearer(format!("Bearer {CAPABILITY}").as_bytes());
        assert!(matches!(
            auth.authenticate(&request).await,
            Ok(ServerPrincipal::Local)
        ));
    }

    #[tokio::test]
    async fn rejects_a_unicode_token_with_equal_character_length_without_throwing() {
        let root = tempfile::tempdir().unwrap();
        let auth = authentication(root.path()).await;
        let token = format!("Bearer garcon_local_\u{e9}{}", "a".repeat(42));
        assert_eq!(token.chars().count(), "Bearer ".len() + CAPABILITY.len());
        let header: Vec<u8> = token.chars().map(|ch| u8::try_from(ch).unwrap()).collect();
        let response = auth.authenticate(&bearer(&header)).await.err().unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(
            response_json(&response)["errorCode"],
            "AUTH_SESSION_INVALID"
        );
    }

    #[tokio::test]
    async fn returns_a_trusted_principal_from_verified_claims() {
        let root = tempfile::tempdir().unwrap();
        let auth = authentication(root.path()).await;
        let session = auth
            .service
            .register(
                &json!({
                    "username": "fixture", "password": "synthetic-passphrase",
                }),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let claims = auth
            .service
            .tokens
            .verify_auth_token_claims(&auth.service.store, Some(&session.token))
            .await
            .unwrap()
            .unwrap();
        let request = bearer(format!("Bearer {}", session.token).as_bytes());
        let Ok(ServerPrincipal::Authenticated {
            owner_key,
            credential_revision,
            session_id,
            username,
            expires_at_ms,
        }) = auth.authenticate(&request).await
        else {
            panic!("a current authenticated session must produce a browser principal");
        };
        assert_eq!(owner_key, "fixture");
        assert_eq!(username, "fixture");
        assert_eq!(credential_revision, 1);
        assert_eq!(session_id, claims.identity.session_id);
        assert_eq!(expires_at_ms, claims.expires_at_ms);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn warm_http_auth_does_not_let_a_later_connection_reach_the_handler_first() {
        let root = tempfile::tempdir().unwrap();
        let auth = authentication(root.path()).await;
        let session = auth
            .service
            .register(
                &json!({"username": "fixture", "password": "synthetic-passphrase"}),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let order = Rc::new(RefCell::new(Vec::new()));
        let route = Route::new(Default::default(), {
            let order = order.clone();
            move |request, _, context| {
                let order = order.clone();
                async move {
                    assert!(matches!(
                        context.principal,
                        Some(ServerPrincipal::Authenticated { .. })
                    ));
                    let body = read_json_body(request).await?;
                    order.borrow_mut().push(body);
                    Ok(json_response(StatusCode::OK, &json!({"ok": true}))?)
                }
            }
        });
        let router = HttpRouter::new(
            [("/ordered-auth-probe".into(), [(Method::POST, route)].into())].into(),
            HttpRouteOptions {
                base_path: String::new(),
                auth_disabled: false,
                compression_enabled: false,
                server_instance_id: None,
                shutting_down: Rc::default(),
            },
            Rc::new(auth),
        );
        let request = |body: &'static str| {
            Request::builder()
                .method(Method::POST)
                .uri("/ordered-auth-probe")
                .header(HOST, "localhost")
                .header(AUTHORIZATION, format!("Bearer {}", session.token))
                .header(CONTENT_TYPE, "application/json")
                .body(RequestBody::buffered(
                    Bytes::from_static(body.as_bytes()),
                    CancellationToken::new(),
                ))
                .unwrap()
        };

        let mut first =
            Box::pin(router.handle(request(r#""first""#), ([127, 0, 0, 1], 4100).into()));
        let first_poll = futures::poll!(&mut first);
        // The second connection becomes readable after A's first dispatch poll.
        let second = router
            .handle(request(r#""second""#), ([127, 0, 0, 1], 4101).into())
            .await;
        let first = match first_poll {
            Poll::Ready(response) => response,
            Poll::Pending => first.await,
        };
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(&*order.borrow(), &[json!("first"), json!("second")]);
    }

    #[test]
    fn takes_the_first_host_and_normalizes_the_handler_url_after_routing() {
        let request = Request::builder()
            .uri("/a/../wild//abc?q=%20")
            .header(HOST, "UPPERCASE.example:1234")
            .header(HOST, "second.example")
            .body(())
            .unwrap();
        assert_eq!(request.uri().path(), "/a/../wild//abc");
        assert_eq!(
            request_url(&request).unwrap().as_str(),
            "http://uppercase.example:1234/wild//abc?q=%20"
        );
    }

    #[test]
    fn absolute_form_uses_the_target_origin_instead_of_host() {
        for host in [None, Some("ignored.example")] {
            let mut request = Request::get("https://target.example:8443/a/../wild//abc?q=%20");
            if let Some(host) = host {
                request = request.header(HOST, host);
            }
            assert_eq!(
                request_url(&request.body(()).unwrap()).unwrap().as_str(),
                "https://target.example:8443/wild//abc?q=%20"
            );
        }
    }

    #[test]
    fn accepts_an_absolute_ipv6_target_and_a_mixed_case_scheme() {
        let uri = http::Uri::builder()
            .scheme("HtTpS")
            .authority("[2001:db8::1]:8443")
            .path_and_query("/p?q=1")
            .build()
            .unwrap();
        let request = Request::get(uri).body(()).unwrap();
        assert_eq!(
            request_url(&request).unwrap().as_str(),
            "https://[2001:db8::1]:8443/p?q=1"
        );
    }

    #[test]
    fn absolute_form_rejects_invalid_targets_instead_of_using_host() {
        for target in [
            "ftp://target.example/p",
            "https://user@target.example/p",
            "https://target.example:65536/p",
            "https://:8443/p",
        ] {
            let request = Request::get(target)
                .header(HOST, "header.example")
                .body(())
                .unwrap();
            assert!(
                matches!(
                    request_url(&request),
                    Err(InvalidRequestUrl::AbsoluteTarget)
                ),
                "{target}"
            );
        }
    }

    #[test]
    fn declines_the_invalid_hosts_from_the_bun_listener_probe() {
        for host in [
            "",
            "a b",
            "[broken",
            "example:65536",
            "user@example",
            "example/path",
            "example#x",
        ] {
            let request = Request::builder()
                .uri("/")
                .header(HOST, host)
                .body(())
                .unwrap();
            assert!(request_url(&request).is_err(), "{host}");
        }
        assert!(request_url(&Request::new(())).is_err());
        for (host, expected) in [
            ("[::1]:123", "http://[::1]:123/p"),
            ("example.com:", "http://example.com/p"),
            ("exa%6Dple.com", "http://example.com/p"),
        ] {
            let request = Request::builder()
                .uri("/p")
                .header(HOST, host)
                .body(())
                .unwrap();
            assert_eq!(request_url(&request).unwrap().as_str(), expected);
        }
    }
}
