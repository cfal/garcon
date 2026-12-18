use std::{cell::RefCell, time::Duration};

use garcon_base::errors::abort_error;
use garcon_js::{Clock, SystemClock};
use garcon_stores::auth::{
    passwords::DefaultPasswords, service::AuthService, store::AuthAccountStore, token::AuthTokens,
};
use http::Request;
use http_body_util::BodyExt;
use serde_json::json;
use tokio::{sync::Notify, time::timeout};

use crate::{
    http_request::HttpAuthentication,
    http_route::{HttpRouteOptions, HttpRouter},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/ticket-source";
const CHAT: &str = "1000000000000001";
const VIEW: &str = "11111111-1111-4111-8111-111111111111";

fn query() -> String {
    format!("chatId={CHAT}&transcriptViewId={VIEW}&ordinal=7")
}

#[derive(Default)]
struct Ledger {
    calls: RefCell<Vec<TicketSource>>,
    hold: bool,
    entered: Notify,
}

#[async_trait::async_trait(?Send)]
impl TicketSourceReader for Ledger {
    async fn resolve_ticket_source(
        &self,
        source: &TicketSource,
        token: &CancellationToken,
    ) -> ExecutorResult<TicketSourceResolution> {
        self.calls.borrow_mut().push(source.clone());
        if self.hold {
            self.entered.notify_one();
            token.cancelled().await;
            return Err(abort_error());
        }
        Ok(TicketSourceResolution::Found {
            target: TicketSource {
                ordinal: 9,
                ..source.clone()
            },
        })
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    router: HttpRouter,
    exists: Rc<Cell<bool>>,
    ledger: Rc<Ledger>,
    browser_token: String,
}

impl Fixture {
    async fn new(hold: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let clock: Rc<dyn Clock> = Rc::new(SystemClock);
        let store = AuthAccountStore::open(root.path().to_str().unwrap(), clock.clone())
            .await
            .unwrap();
        let service = Rc::new(AuthService::new(
            store,
            AuthTokens::new("30d".into(), clock.clone()),
            Rc::new(DefaultPasswords),
            clock,
        ));
        let browser_token = service
            .register(
                &json!({"username": "fixture", "password": "synthetic-passphrase"}),
                &CancellationToken::new(),
            )
            .await
            .unwrap()
            .token;
        let exists = Rc::new(Cell::new(true));
        let known = exists.clone();
        let ledger = Rc::new(Ledger {
            hold,
            ..Default::default()
        });
        let routes = ticket_source_routes(
            move |id| {
                assert_eq!(id, CHAT);
                known.get()
            },
            ledger.clone(),
        );
        let router = HttpRouter::new(
            routes,
            HttpRouteOptions {
                base_path: String::new(),
                auth_disabled: false,
                compression_enabled: false,
                server_instance_id: None,
                shutting_down: Rc::new(Cell::new(false)),
            },
            Rc::new(HttpAuthentication::new(service)),
        );
        Self {
            _root: root,
            router,
            exists,
            ledger,
            browser_token,
        }
    }

    async fn call(&self, query: &str, authorized: bool, signal: CancellationToken) -> (u16, Value) {
        let request =
            Request::get(format!("{PATH}?{query}")).header(http::header::HOST, "localhost");
        let request = if authorized {
            request.header(
                http::header::AUTHORIZATION,
                format!("Bearer {}", self.browser_token),
            )
        } else {
            request
        };
        let response = self
            .router
            .handle(
                request
                    .body(RequestBody::new(
                        http_body_util::Full::new(Default::default()),
                        signal,
                    ))
                    .unwrap(),
                ([127, 0, 0, 1], 0).into(),
            )
            .await;
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            if body.is_empty() {
                Value::Null
            } else {
                garcon_js::json::from_slice(&body).unwrap()
            },
        )
    }
}

#[tokio::test]
async fn authenticates_fully_wrapped_source_reads_and_keeps_every_response_no_store() {
    let fixture = Fixture::new(false).await;
    let (status, error) = fixture
        .call(&query(), false, CancellationToken::new())
        .await;
    assert_eq!(status, 401);
    assert_eq!(error["errorCode"], "AUTH_SESSION_INVALID");
    assert!(fixture.ledger.calls.borrow().is_empty());
    assert_eq!(
        fixture.call(&query(), true, CancellationToken::new()).await,
        (
            200,
            json!({"kind":"found","target":{"chatId":CHAT,"transcriptViewId":VIEW,"ordinal":9}})
        )
    );
    assert_eq!(
        serde_json::to_value(&*fixture.ledger.calls.borrow()).unwrap(),
        json!([{"chatId":CHAT,"transcriptViewId":VIEW,"ordinal":7}])
    );
}

#[tokio::test]
async fn rejects_malformed_duplicate_addresses_and_deleted_chats_before_ledger_access() {
    let fixture = Fixture::new(false).await;
    let valid = query();
    for invalid in [
        String::new(),
        format!("{valid}&ordinal=8"),
        format!("{valid}&extra=1"),
        valid.replace("ordinal=7", "ordinal=1.5"),
        valid.replace("ordinal=7", "ordinal=0"),
        valid.replace(VIEW, "invalid"),
    ] {
        let (status, error) = fixture.call(&invalid, true, CancellationToken::new()).await;
        assert_eq!(status, 400, "{error}");
        assert_eq!(error["errorCode"], "VALIDATION_FAILED");
    }
    fixture.exists.set(false);
    let (status, error) = fixture.call(&valid, true, CancellationToken::new()).await;
    assert_eq!(status, 404);
    assert_eq!(error["errorCode"], "SESSION_NOT_FOUND");
    assert!(fixture.ledger.calls.borrow().is_empty());
}

#[tokio::test]
async fn preserves_no_store_cancellation_without_treating_it_as_a_server_failure() {
    let fixture = Fixture::new(true).await;
    let valid = query();
    let signal = CancellationToken::new();
    let cancel = async {
        fixture.ledger.entered.notified().await;
        signal.cancel();
    };
    let (response, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(fixture.call(&valid, true, signal.clone()), cancel)
    })
    .await
    .unwrap();
    assert_eq!(response, (499, Value::Null));
    assert_eq!(fixture.ledger.calls.borrow().len(), 1);
}
