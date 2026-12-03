use std::cell::Cell;

use garcon_base::reference_retention::ReferenceLease;
use garcon_chats::store::ChatRegistryOptions;
use http::Request;
use serde_json::json;
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/read";
const A: &str = "1000000000000001";
const B: &str = "1000000000000002";
const NOW: &str = "2001-09-09T01:46:40.000Z";
const FUTURE: &str = "2999-02-25T00:00:00.000Z";

#[derive(Default)]
struct ClockReads(Cell<i64>);

impl Clock for ClockReads {
    fn now_ms(&self) -> i64 {
        let count = self.0.get();
        self.0.set(count + 1);
        1_000_000_000_000 + count
    }
}

struct Fixture {
    root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    clock: Rc<ClockReads>,
    update_checks: Rc<Cell<usize>>,
}

impl Fixture {
    async fn new(last_read_at: Option<&str>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let chat = |last_read_at: Option<&str>| {
            json!({
                "agentId":"shell","agentOwnershipEpoch":"synthetic-epoch",
                "agentSettingsById":{},"projectPath":"/synthetic","lastReadAt":last_read_at,
                "carryOverSegments":[],"carryOverMigrationQuarantine":null,"nativeSeedReceipt":null,
                "parentChatId":null,"lineage":null,
            })
        };
        tokio::fs::write(
            root.path().join("chats.json"),
            json!({"version":6,"sessions":{(A):chat(last_read_at),(B):chat(None)}}).to_string(),
        )
        .await
        .unwrap();
        let update_checks = Rc::new(Cell::new(0));
        let registry = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                retain_provider_references: Some(Rc::new({
                    let update_checks = update_checks.clone();
                    move |_, _| {
                        update_checks.set(update_checks.get() + 1);
                        Ok(ReferenceLease::new(|| {}))
                    }
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        Self {
            root,
            registry,
            clock: Rc::default(),
            update_checks,
        }
    }

    async fn post(&self, entries: Value) -> Value {
        let (status, result) = self.post_body(json!({"entries":entries})).await;
        assert_eq!(status, StatusCode::OK);
        result
    }

    async fn post_body(&self, body: Value) -> (StatusCode, Value) {
        let routes = create_chat_read_routes(&self.registry, self.clock.clone());
        let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
        let req = Request::post(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::buffered(
                serde_json::to_vec(&body).unwrap().into(),
                Default::default(),
            ))
            .unwrap();
        let response = invoke_raw_route(
            &routes[PATH][&Method::POST],
            req,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = response.body() else {
            panic!("expected JSON");
        };
        (
            response.status(),
            garcon_js::json::from_slice(body).unwrap(),
        )
    }

    async fn persisted(&self, chat: &str) -> Option<String> {
        self.registry.flush().await.unwrap();
        let disk = tokio::fs::read(self.root.path().join("chats.json"))
            .await
            .unwrap();
        let value: Value = garcon_js::json::from_slice(&disk).unwrap();
        value["sessions"][chat]["lastReadAt"]
            .as_str()
            .map(str::to_owned)
    }
}

#[tokio::test]
async fn rejects_a_null_body_as_nonretryable_validation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let (status, body) = f.post_body(Value::Null).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert_eq!(body["retryable"], false);
        })
        .await;
}

#[tokio::test]
async fn processes_multiple_entries() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let result = f
                .post(json!([
                    {"chatId":A,"lastReadAt":"2026-02-25T12:00:00.000Z"},
                    {"chatId":B,"lastReadAt":"2026-02-25T13:00:00.000Z"},
                ]))
                .await;
            assert_eq!(
                result,
                json!({"success":true,"results":[
                    {"chatId":A,"lastReadAt":NOW},{"chatId":B,"lastReadAt":NOW},
                ]})
            );
            assert_eq!(f.persisted(A).await.as_deref(), Some(NOW));
            assert_eq!(f.persisted(B).await.as_deref(), Some(NOW));
        })
        .await;
}

#[tokio::test]
async fn defaults_last_read_at_to_a_shared_timestamp_when_absent() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let result = f.post(json!([{"chatId":B},{"chatId":A}])).await;
            assert_eq!(
                result["results"],
                json!([{"chatId":B,"lastReadAt":NOW},{"chatId":A,"lastReadAt":NOW}])
            );
            assert_eq!(f.clock.0.get(), 1);
            f.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn uses_the_server_timestamp_instead_of_trusting_a_client_timestamp() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(None).await;
            let result = f.post(json!([{"chatId":A,"lastReadAt":FUTURE}])).await;
            assert_eq!(result["results"], json!([{"chatId":A,"lastReadAt":NOW}]));
            assert_eq!(f.persisted(A).await.as_deref(), Some(NOW));
        })
        .await;
}

#[tokio::test]
async fn keeps_an_existing_future_timestamp_for_monotonicity() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(Some(FUTURE)).await;
            let result = f
                .post(json!([{"chatId":A,"lastReadAt":"1999-02-25T00:00:00.000Z"}]))
                .await;
            assert_eq!(result["results"], json!([{"chatId":A,"lastReadAt":FUTURE}]));
            assert_eq!(f.update_checks.get(), 0);
            assert_eq!(f.persisted(A).await.as_deref(), Some(FUTURE));
        })
        .await;
}
