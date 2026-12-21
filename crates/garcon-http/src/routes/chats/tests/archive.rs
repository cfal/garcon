use garcon_base::KeyedLock;
use http::{HeaderMap, Request};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    routes::chat_order::ChatOrderRoutes,
};

use super::*;

const PIN: &str = "/api/v1/chats/pin";
const ARCHIVE: &str = "/api/v1/chats/archive";

pub(super) struct Fixture {
    pub(super) root: tempfile::TempDir,
    pub(super) routes: RouteMap<Route>,
    pub(super) list: ChatListRoutes,
    pub(super) settings: Rc<SettingsStore>,
}

impl Fixture {
    pub(super) async fn new() -> Self {
        Self::with_mutation_lock(Rc::new(KeyedLock::default())).await
    }

    async fn with_mutation_lock(mutation_lock: Rc<KeyedLock>) -> Self {
        Self::with_locks(mutation_lock, CancellationToken::new()).await
    }

    pub(super) async fn with_locks(
        mutation_lock: Rc<KeyedLock>,
        cancel_lock_waits: CancellationToken,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let settings = seeded_settings(root.path()).await;
        for chat in [A, B, C] {
            settings
                .ensure_in_normal(&chat.parse().unwrap())
                .await
                .unwrap();
        }
        let list = configure(root.path(), Rc::new(StoredSettings(settings.clone())), &[]).await;
        let metadata = MetadataIndex::open(
            list.registry.clone(),
            Rc::new(NoTranscript),
            Default::default(),
        )
        .await;
        let routes = Rc::new(ChatOrderRoutes {
            registry: list.registry.clone(),
            settings: settings.clone(),
            metadata,
            chat_mutation_lock: mutation_lock,
            pending: Default::default(),
            cancel_lock_waits,
        })
        .routes();
        Self {
            root,
            routes,
            list,
            settings,
        }
    }

    pub(super) async fn call(
        &self,
        method: Method,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        self.call_raw(method, path, serde_json::to_vec(&body).unwrap())
            .await
    }

    pub(super) async fn call_raw(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Value) {
        let (status, _, body) = self.reply(method, path, body).await;
        (status, garcon_js::json::from_slice(&body).unwrap())
    }

    pub(super) async fn reply(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
        let request = Request::builder()
            .method(&method)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(body.into()),
                Default::default(),
            ))
            .unwrap();
        let route_path = path
            .split_once('?')
            .map_or(path, |(route_path, _)| route_path);
        let reply = invoke_raw_route(
            &self.routes[route_path][&method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), reply.headers().clone(), body.to_vec())
    }
}

#[tokio::test]
async fn delegates_to_settings_toggle_pin_and_returns_result() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            assert_eq!(
                f.call(Method::POST, PIN, json!({"chatId":B})).await,
                (StatusCode::OK, json!({"success":true,"isPinned":true}))
            );
            assert_eq!(f.settings.snapshot().pinned_chat_ids, [B]);
            assert!(
                !f.settings
                    .snapshot()
                    .normal_chat_ids
                    .contains(&B.to_owned())
            );
        })
        .await;
}

#[tokio::test]
async fn a_toggle_reads_the_query_chat_id_only_when_the_body_has_none() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            for (query, body) in [
                (format!("?chatId=%20{B}%20"), json!({})),
                (
                    format!("?chatId={B}"),
                    json!({"chatId":format!(" {A} "),"extra":true}),
                ),
                (format!("?chatId={C}"), json!({"chatId":" "})),
            ] {
                assert_eq!(
                    f.call(Method::POST, &format!("{PIN}{query}"), body.clone())
                        .await,
                    (StatusCode::OK, json!({"success":true,"isPinned":true})),
                    "{query} {body}"
                );
            }
            let mut pinned = f.settings.snapshot().pinned_chat_ids.clone();
            pinned.sort();
            assert_eq!(pinned, [A, B, C]);
            for (body, pinned) in [
                (json!({"chatId":false}), false),
                (json!({"chatId":null}), true),
                (json!([]), false),
            ] {
                assert_eq!(
                    f.call(Method::POST, &format!("{PIN}?chatId={A}"), body)
                        .await,
                    (StatusCode::OK, json!({"success":true,"isPinned":pinned})),
                );
            }
            for query in ["", "?chatId=%20", "?chat=1000000000000002"] {
                let (status, error) = f
                    .call(
                        Method::POST,
                        &format!("{PIN}{query}"),
                        json!({"chatId":" "}),
                    )
                    .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
                assert_eq!(error["error"], "chatId is required", "{query}");
            }
        })
        .await;
}

#[tokio::test]
async fn a_held_chat_lock_keeps_the_pin_ahead_of_a_later_mutation() {
    LocalSet::new()
        .run_until(async {
            let mutation_lock = Rc::new(KeyedLock::default());
            let fixture = Fixture::with_mutation_lock(mutation_lock.clone()).await;
            let key = format!("chat:{B}");
            let (release, held) = tokio::sync::oneshot::channel();
            let mut owner = std::pin::pin!(mutation_lock.run_exclusive(
                &key,
                || async { held.await.unwrap() },
                None,
            ));
            assert!(futures::poll!(&mut owner).is_pending());

            let mut pin = std::pin::pin!(fixture.call(Method::POST, PIN, json!({"chatId": B})));
            assert!(futures::poll!(&mut pin).is_pending());
            let mut later = std::pin::pin!(mutation_lock.run_exclusive(
                &key,
                || async {
                    fixture
                        .settings
                        .snapshot()
                        .pinned_chat_ids
                        .iter()
                        .any(|chat| chat == B)
                },
                None,
            ));
            assert!(futures::poll!(&mut later).is_pending());
            release.send(()).unwrap();
            let (unlocked, (status, body), observed_pin) = tokio::join!(owner, pin, later);
            unlocked.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["isPinned"], true);
            assert!(
                observed_pin.unwrap(),
                "the later mutation overtook the pin request"
            );
        })
        .await;
}

async fn set_desired_state(path: &str, key: &str, group: &str) {
    let f = Fixture::new().await;
    let request = json!({"chatId":B,(key):true});
    let ((first_status, first), (second_status, second)) = tokio::join!(
        f.call(Method::PUT, path, request.clone()),
        f.call(Method::PUT, path, request),
    );
    for (status, body) in [(first_status, &first), (second_status, &second)] {
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["success"], true);
        assert_eq!(body["chatId"], B);
        assert_eq!(body["orderGroup"], group);
    }
    let mut changes = [
        first["changed"].as_bool().unwrap(),
        second["changed"].as_bool().unwrap(),
    ];
    changes.sort();
    assert_eq!(changes, [false, true]);
    let settings = SettingsStore::open(f.root.path().to_str().unwrap(), Default::default())
        .await
        .unwrap();
    let snapshot = settings.snapshot();
    assert!(!snapshot.normal_chat_ids.contains(&B.into()));
    assert_eq!(
        if group == "pinned" {
            &snapshot.pinned_chat_ids
        } else {
            &snapshot.archived_chat_ids
        },
        &[B],
    );
}

#[tokio::test]
async fn sets_pinned_state_through_the_atomic_desired_state_owner() {
    LocalSet::new()
        .run_until(set_desired_state(PIN, "isPinned", "pinned"))
        .await;
}

#[tokio::test]
async fn sets_archived_state_through_the_atomic_desired_state_owner() {
    LocalSet::new()
        .run_until(set_desired_state(ARCHIVE, "isArchived", "archived"))
        .await;
}

#[tokio::test]
async fn rejects_retry_unsafe_or_malformed_desired_state_requests() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            for (path, field) in [(PIN, "isPinned"), (ARCHIVE, "isArchived")] {
                for input in [
                    json!({"chatId":B}),
                    json!({"chatId":B,(field):"true"}),
                    json!({"chatId":B,(field):true,"extra":false}),
                ] {
                    let (status, error) = f.call(Method::PUT, path, input).await;
                    assert_eq!(status, 400, "{error}");
                    assert_eq!(error["errorCode"], "VALIDATION_FAILED");
                }
            }
            let state = f.settings.snapshot();
            assert!(state.pinned_chat_ids.is_empty());
            assert!(state.archived_chat_ids.is_empty());
            assert_eq!(state.normal_chat_ids.len(), 3);
        })
        .await;
}

#[tokio::test]
async fn returns_sessions_in_pinned_normal_archived_order() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            assert_eq!(
                f.call(Method::PUT, PIN, json!({"chatId":C,"isPinned":true}))
                    .await
                    .0,
                200
            );
            assert_eq!(
                f.call(Method::PUT, ARCHIVE, json!({"chatId":A,"isArchived":true}))
                    .await
                    .0,
                200
            );

            let response = request(f.list).await;
            let sessions = response["sessions"].as_array().unwrap();
            assert_eq!(sessions.len(), 3);
            for (session, (chat, group, pinned, archived)) in sessions.iter().zip([
                (C, "pinned", true, false),
                (B, "normal", false, false),
                (A, "archived", false, true),
            ]) {
                assert_eq!(session["id"], chat);
                assert_eq!(session["orderGroup"], group);
                assert_eq!(session["isPinned"], pinned);
                assert_eq!(session["isArchived"], archived);
            }
        })
        .await;
}
