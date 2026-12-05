use std::{future::poll_fn, task::Poll};

use garcon_chats::{
    metadata_store::AgentPreviewMetadata,
    store::{ChatRemovalReason, NewChatRegistryEntry},
};
use garcon_contract::preambles::ChatPreambleSelection;
use tokio::task::LocalSet;

use super::{archive::Fixture, *};

const REORDER: &str = "/api/v1/chats/reorder";
const SORT: &str = "/api/v1/chats/sort";
const UNKNOWN: &str = "1000000000000999";
const D: &str = "1000000000000004";
const E: &str = "1000000000000005";
const F: &str = "1000000000000006";

fn refusal(message: &str, code: &str) -> Value {
    json!({"success":false,"error":message,"errorCode":code,"retryable":false})
}

#[tokio::test]
async fn rejects_invalid_request_shape() {
    LocalSet::new().run_until(async {
        let f = Fixture::new().await;
        let initial = f.settings.snapshot();
        let config = f.root.path().join("project-settings.json");
        let bytes = std::fs::read(&config).unwrap();
        for input in [
            Value::Null,
            json!({}),
            json!({"chatId":A}),
            json!({"chatId":A,"placement":{"kind":"boundary"}}),
            json!({"chatId":A,"placement":{"kind":"boundary","boundary":"middle"}}),
            json!({"chatId":A,"placement":{"kind":"relative","referenceChatId":A,"position":"before"}}),
            json!({"chatId":A,"chatIdAbove":B}),
            json!({"list":"normal","oldOrder":[A],"newOrder":[A]}),
        ] {
            assert_eq!(f.call(Method::POST,REORDER,input).await, (
                StatusCode::BAD_REQUEST, refusal("Invalid chat reorder request", "VALIDATION_FAILED"),
            ));
        }
        assert!(std::sync::Arc::ptr_eq(&initial,&f.settings.snapshot()));
        assert_eq!(std::fs::read(&config).unwrap(),bytes);
    }).await;
}

#[tokio::test]
async fn rejects_invalid_sort_request_shape() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let initial = f.settings.snapshot();
            let config = f.root.path().join("project-settings.json");
            let bytes = std::fs::read(&config).unwrap();
            for input in [
                Value::Null,
                json!({}),
                json!([]),
                json!({"sortKey":"oldest"}),
                json!({"sortKey":"created","direction":"desc"}),
            ] {
                assert_eq!(
                    f.call(Method::POST, SORT, input).await,
                    (
                        StatusCode::BAD_REQUEST,
                        refusal("Invalid chat order sort request", "VALIDATION_FAILED"),
                    )
                );
            }
            assert!(std::sync::Arc::ptr_eq(&initial, &f.settings.snapshot()));
            assert_eq!(std::fs::read(&config).unwrap(), bytes);
        })
        .await;
}

#[tokio::test]
async fn handles_malformed_json() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            assert_eq!(
                f.call_raw(Method::POST, REORDER, b"{".to_vec()).await,
                (
                    StatusCode::BAD_REQUEST,
                    refusal("Malformed JSON", "VALIDATION_FAILED"),
                )
            );
        })
        .await;
}

async fn assert_missing_before_mutation(input: Value, message: &str) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let reply = poll_fn(|cx| {
                let mut request = std::pin::pin!(f.call(Method::POST, REORDER, input.clone()));
                match request.as_mut().poll(cx) {
                    Poll::Ready(result) => Poll::Ready(result),
                    Poll::Pending => {
                        panic!("missing chat reached the asynchronous settings mutation")
                    }
                }
            })
            .await;
            assert_eq!(
                reply,
                (StatusCode::NOT_FOUND, refusal(message, "SESSION_NOT_FOUND"))
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_missing_source_chat_before_entering_the_settings_mutation() {
    assert_missing_before_mutation(
        json!({"chatId":UNKNOWN,"placement":{"kind":"boundary","boundary":"top"}}),
        "Chat not found",
    )
    .await;
}

#[tokio::test]
async fn rejects_a_missing_relative_reference_before_entering_the_settings_mutation() {
    assert_missing_before_mutation(json!({"chatId":A,"placement":{"kind":"relative","referenceChatId":UNKNOWN,"position":"after"}}),"Reference chat not found").await;
}

#[tokio::test]
async fn lets_the_locked_registry_callback_observe_a_deletion_after_route_validation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let initial = f.settings.snapshot();
            let mut reorder = std::pin::pin!(f.call(Method::POST,REORDER,json!({
            "chatId":A,"placement":{"kind":"relative","referenceChatId":B,"position":"after"},
        })));
            assert!(futures::poll!(reorder.as_mut()).is_pending());
            assert!(
                f.list
                    .registry
                    .remove_chat(B, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
            assert_eq!(
                reorder.await,
                (
                    StatusCode::NOT_FOUND,
                    refusal("Reference chat not found", "SESSION_NOT_FOUND")
                )
            );
            assert!(std::sync::Arc::ptr_eq(&initial, &f.settings.snapshot()));
            f.list.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn does_not_expose_the_retired_quick_route() {
    let f = Fixture::new().await;
    assert!(!f.routes.contains_key("/api/v1/chats/reorder-quick"));
}

#[tokio::test]
async fn does_not_expose_alternate_quick_or_bulk_sort_routes() {
    let f = Fixture::new().await;
    assert!(!f.routes.contains_key("/api/v1/chats/sort-quick"));
    assert!(!f.routes.contains_key("/api/v1/chats/sort-bulk"));
}

struct OrderingMetadata;

impl MetadataTranscriptSource for OrderingMetadata {
    fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, Box<dyn Error>> {
        Ok(None)
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        id: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn Error>> {
        let (created, activity) = match id.as_str() {
            A | C | E => ("2026-02-25T10:00:00.000Z", "2026-02-25T13:00:00.000Z"),
            _ => ("2026-02-25T11:00:00.000Z", "2026-02-25T12:00:00.000Z"),
        };
        Ok(Some(ExistingTranscriptPreview {
            preview: Some(AgentPreviewMetadata {
                first_message: "Synthetic ordering input".into(),
                last_message: None,
                created_at: Some(created.into()),
                last_activity: Some(activity.into()),
            }),
        }))
    }
}

async fn sorting_fixture() -> Fixture {
    use crate::routes::chat_order::ChatOrderRoutes;

    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("project-settings.json"),
        json!({
            "ui":{"pinnedInsertPosition":"bottom"},
            "pinnedChatIds":[A,B],"normalChatIds":[C,D],"archivedChatIds":[E,F],
        })
        .to_string(),
    )
    .unwrap();
    let settings = seeded_settings(root.path()).await;
    let list = configure(root.path(), Rc::new(StoredSettings(settings.clone())), &[]).await;
    for id in [D, E, F] {
        let entry = NewChatRegistryEntry::new(
            ChatId::parse_str(id).unwrap(),
            "shell".into(),
            "synthetic-model".into(),
            "/synthetic".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        assert!(list.registry.add_chat(entry).unwrap());
    }
    list.registry.flush().await.unwrap();
    let metadata = MetadataIndex::open(
        list.registry.clone(),
        Rc::new(OrderingMetadata),
        Default::default(),
    )
    .await;
    metadata.repair().await;
    let routes = Rc::new(ChatOrderRoutes {
        registry: list.registry.clone(),
        settings: settings.clone(),
        metadata,
        chat_mutation_lock: Rc::default(),
        pending: Default::default(),
        cancel_lock_waits: Default::default(),
    })
    .routes();
    Fixture {
        root,
        routes,
        list,
        settings,
    }
}

async fn assert_sort(f: &Fixture, sort: &str, changed: bool) {
    assert_eq!(
        f.call(Method::POST, SORT, json!({"sortKey":sort})).await,
        (
            StatusCode::OK,
            json!({"success":true,"sortKey":sort,"changed":changed})
        )
    );
}

#[tokio::test]
async fn sorts_by_s_and_returns_the_typed_response() {
    LocalSet::new()
        .run_until(async {
            let f = sorting_fixture().await;
            for key in ["created", "activity"] {
                assert_sort(&f, key, true).await;
                assert_sort(&f, key, false).await;
            }
        })
        .await;
}

#[tokio::test]
async fn builds_the_creation_comparator_from_metadata() {
    LocalSet::new()
        .run_until(async {
            let f = sorting_fixture().await;
            assert_sort(&f, "created", true).await;
            let snapshot = f.settings.snapshot();
            assert_eq!(snapshot.pinned_chat_ids, [B, A]);
            assert_eq!(snapshot.normal_chat_ids, [D, C]);
            assert_eq!(snapshot.archived_chat_ids, [F, E]);
        })
        .await;
}

#[tokio::test]
async fn builds_the_activity_comparator_from_metadata() {
    LocalSet::new()
        .run_until(async {
            let f = sorting_fixture().await;
            f.settings
                .set_ui_settings(json!({"pinnedInsertPosition":"top"}).as_object().unwrap())
                .await
                .unwrap();
            assert_sort(&f, "created", true).await;
            assert_sort(&f, "activity", true).await;
            let snapshot = f.settings.snapshot();
            assert_eq!(snapshot.pinned_chat_ids, [A, B]);
            assert_eq!(snapshot.normal_chat_ids, [C, D]);
            assert_eq!(snapshot.archived_chat_ids, [E, F]);
        })
        .await;
}

#[tokio::test]
async fn inverts_only_pinned_activity_ordering_when_pinned_chats_are_added_at_the_bottom() {
    LocalSet::new()
        .run_until(async {
            let f = sorting_fixture().await;
            assert_sort(&f, "created", true).await;
            assert_sort(&f, "activity", true).await;
            let snapshot = f.settings.snapshot();
            assert_eq!(snapshot.pinned_chat_ids, [B, A]);
            assert_eq!(snapshot.normal_chat_ids, [C, D]);
            assert_eq!(snapshot.archived_chat_ids, [E, F]);
        })
        .await;
}

#[tokio::test]
async fn maps_settings_failures_to_an_opaque_internal_error() {
    LocalSet::new().run_until(async {
        let f = sorting_fixture().await;
        let path = f.root.path().join("project-settings.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let before = f.settings.snapshot();
        let (status, body) = f.call(Method::POST,SORT,json!({"sortKey":"activity"})).await;
        assert_eq!(status,500,"{body}");
        assert_eq!(body,json!({"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}));
        assert!(std::sync::Arc::ptr_eq(&before,&f.settings.snapshot()));
        assert!(path.is_dir());
    }).await;
}
