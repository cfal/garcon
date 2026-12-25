use std::{error::Error, rc::Rc};

use garcon_contract::chat_search::{ChatSearchResultMode, ChatSearchSort};
use garcon_contract::{chat_types::ChatProcessingPhase, workspace_reads::ReadChatRequest};
use serde_json::json;

use crate::{
    chat_list_projector::{ChatListProjectorDeps, ChatListSettings},
    metadata_store::{
        ExistingTranscriptPreview, MetadataIndex, MetadataIndexOptions, MetadataTranscriptSource,
    },
    registry_contracts::ChatRegistryEntry,
};

use super::*;

const LOCAL_CHAT: &str = "1700000000000000";
const REMOTE_CHAT: &str = "1700000000000001";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

struct Settings;

impl ChatListSettings for Settings {
    fn pinned_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn normal_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn archived_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn chat_name(&self, chat: &ChatId) -> Option<String> {
        (chat.as_str() == REMOTE_CHAT).then(|| "Named synthetic chat".to_owned())
    }
}

struct NoPreview;

impl MetadataTranscriptSource for NoPreview {
    fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, Box<dyn Error>> {
        Ok(None)
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        _: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn Error>> {
        Ok(None)
    }
}

async fn fixture(path: &std::path::Path) -> (Rc<ChatRegistry>, ChatListProjector) {
    let entry = |executor| {
        json!({
            "agentId": "shell", "agentOwnershipEpoch": "fixture-epoch", "agentSettingsById": {},
            "projectPath": "/synthetic", "executorId": executor, "carryOverSegments": [],
            "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
            "parentChatId": null, "lineage": null
        })
    };
    tokio::fs::write(
        path.join("chats.json"),
        json!({
            "version": 6, "sessions": {
                (LOCAL_CHAT): entry("local"),
                (REMOTE_CHAT): entry(REMOTE)
            }
        })
        .to_string(),
    )
    .await
    .unwrap();
    let registry = ChatRegistry::open(path).await.unwrap();
    let metadata = MetadataIndex::open(
        registry.clone(),
        Rc::new(NoPreview),
        MetadataIndexOptions::default(),
    )
    .await;
    metadata
        .add_new_chat_metadata(
            &ChatId::parse_str(LOCAL_CHAT).unwrap(),
            "synthetic hidden phrase",
        )
        .unwrap();
    let projector = ChatListProjector::new(ChatListProjectorDeps {
        registry: registry.clone(),
        settings: Rc::new(Settings),
        metadata,
        processing_phase: Rc::new(|_| Some(ChatProcessingPhase::Running)),
        has_pending_user_action: Rc::new(|_| false),
        can_reload_from_native_history: Rc::new(|_, _| false),
    });
    (registry, projector)
}

#[tokio::test]
async fn former_preview_text_is_neither_filterable_nor_projected_without_transcripts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (registry, projector) = fixture(dir.path()).await;
            let signal = CancellationToken::new();
            let mut request = ListChatsRequest {
                filter: Some("hidden".into()),
                offset: 0,
                limit: 1,
            };
            let mut access = ChatListAccess {
                executor_id: None,
                transcript_previews: false,
            };
            let page = list_chats(&registry, &projector, &request, access, 4_096, &signal)
                .await
                .unwrap();
            assert_eq!(page.page.total, 0);
            access.transcript_previews = true;
            let page = list_chats(&registry, &projector, &request, access, 4_096, &signal)
                .await
                .unwrap();
            assert_eq!(page.items[0].title, "synthetic hidden phrase");
            access = ChatListAccess {
                executor_id: Some("local"),
                transcript_previews: false,
            };
            request.filter = None;
            let page = list_chats(&registry, &projector, &request, access, 4_096, &signal)
                .await
                .unwrap();
            assert_eq!(page.page.total, 1);
            assert_eq!(page.items[0].chat_id.as_str(), LOCAL_CHAT);
            assert_eq!(page.items[0].title, "New Session");
            assert_eq!(
                page.items[0].processing_phase,
                Some(ChatProcessingPhase::Running)
            );
        })
        .await;
}

#[tokio::test]
async fn byte_limited_pages_advance_only_over_the_rows_they_return() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (registry, projector) = fixture(dir.path()).await;
            let signal = CancellationToken::new();
            let access = ChatListAccess {
                executor_id: None,
                transcript_previews: false,
            };
            let mut request = ListChatsRequest {
                filter: None,
                offset: 0,
                limit: 1,
            };
            let page = list_chats(&registry, &projector, &request, access, 4_096, &signal)
                .await
                .unwrap();
            let cap = serde_json::to_vec(&page).unwrap().len();
            request.limit = 2;
            let constrained = list_chats(&registry, &projector, &request, access, cap, &signal)
                .await
                .unwrap();
            assert_eq!(constrained.items, page.items);
            assert_eq!(constrained.page.next_offset, Some(1));
            let list_error = list_chats(&registry, &projector, &request, access, 1, &signal)
                .await
                .unwrap_err();
            let list_error = list_error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(
                (list_error.code, list_error.status),
                (ErrorCode::CLI_RESULT_TOO_LARGE, 413)
            );

            let catalog_error = chat_catalog(&registry, &projector, &request, access, 1, &signal)
                .await
                .unwrap_err();
            let catalog_error = catalog_error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(
                (catalog_error.code, catalog_error.status),
                (ErrorCode::VALIDATION_FAILED, 400)
            );
            assert_eq!(catalog_error.message, PAGE_TOO_LARGE);
        })
        .await;
}

#[tokio::test]
async fn script_chat_list_matches_previews_and_ends_pages_at_the_byte_budget() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (registry, projector) = fixture(dir.path()).await;
            let signal = CancellationToken::new();
            let mut access = ChatListAccess {
                executor_id: None,
                transcript_previews: false,
            };
            let mut request = ListChatsRequest {
                filter: Some("hidden".into()),
                offset: 0,
                limit: 10,
            };
            let hidden = script_chat_list(
                &registry, &projector, &request, access, None, 60_000, &signal,
            )
            .await
            .unwrap();
            assert!(hidden.items.is_empty());
            access.transcript_previews = true;
            let found = script_chat_list(
                &registry, &projector, &request, access, None, 60_000, &signal,
            )
            .await
            .unwrap();
            assert_eq!(found.items.len(), 1);
            let item = &found.items[0];
            assert_eq!(item.chat_id.as_str(), LOCAL_CHAT);
            assert_eq!(item.project_path, "/synthetic");
            assert_eq!(item.processing_phase, Some(ChatProcessingPhase::Running));
            assert!(!item.archived && !item.pinned);
            let serialized = serde_json::to_value(&found).unwrap();
            assert!(serialized["items"][0]["unread"].is_boolean());
            assert_eq!(serialized["items"][0]["project_path"], json!("/synthetic"));
            assert!(serialized["items"][0].get("parent_chat_id").is_none());
            assert!(serialized["page"].get("next_offset").is_none());

            request.filter = None;
            request.limit = 1;
            let one = script_chat_list(
                &registry, &projector, &request, access, None, 60_000, &signal,
            )
            .await
            .unwrap();
            assert_eq!(one.items.len(), 1);
            let cap = serde_json::to_vec(&one).unwrap().len() + 4;
            request.limit = 2;
            let capped =
                script_chat_list(&registry, &projector, &request, access, None, cap, &signal)
                    .await
                    .unwrap();
            assert_eq!(capped.items.len(), 1);
            assert!(capped.page.has_more);
            assert_eq!(capped.page.next_offset, Some(1));
            assert!(serde_json::to_vec(&capped).unwrap().len() <= cap);
            assert!(
                script_chat_list(&registry, &projector, &request, access, None, 1, &signal)
                    .await
                    .is_err()
            );
        })
        .await;
}

#[derive(Default)]
struct Pages(std::cell::Cell<u32>, Option<Rc<ChatRegistry>>);

#[async_trait::async_trait(?Send)]
impl crate::chat_message_reader::TranscriptPageReader for Pages {
    async fn page(
        &self,
        _: &str,
        _: u64,
        before: Option<u64>,
        _: Option<&str>,
        _: &CancellationToken,
        _: Option<garcon_contract::chat_view::TranscriptReadPurpose>,
    ) -> garcon_ledger::view_reader::HistoryReadResult<garcon_contract::chat_view::TranscriptPage>
    {
        use garcon_contract::chat_view::{TranscriptPage, parse_transcript_messages};
        let call = self.0.get();
        self.0.set(call + 1);
        if let Some(registry) = &self.1 {
            assert_eq!(call, 0);
            for executor in [Some(REMOTE.into()), None] {
                registry
                    .install_agent_ownership(
                        LOCAL_CHAT,
                        executor,
                        "/synthetic".into(),
                        Default::default(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
            }
        }
        let view = if call > 1 {
            "changed-view"
        } else {
            "first-view"
        };
        let ordinal = before.unwrap_or(5) - 1;
        let messages = parse_transcript_messages(&json!([{
            "ordinal": ordinal, "message": { "type": "assistant-message", "content": "synthetic", "timestamp": "2026-01-01T00:00:00.000Z" }
        }])).unwrap().unwrap();
        Ok(TranscriptPage {
            transcript_view_id: view.into(),
            messages,
            last_ordinal: 4,
            page_oldest_ordinal: ordinal,
            page_newest_ordinal: ordinal,
            next_before_ordinal: (ordinal > 1).then_some(ordinal),
            has_more: ordinal > 1,
        })
    }
}

#[tokio::test]
async fn read_refuses_stale_view_and_denies_out_of_scope_before_touching_history() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (registry, _) = fixture(dir.path()).await;
            let signal = CancellationToken::new();
            let request = ReadChatRequest {
                chat_id: ChatId::parse_str(LOCAL_CHAT).unwrap(),
                ordinal: Some(2),
                before: 1,
                after: 1,
                limit: None,
                included_categories: vec![],
                transcript_view_id: Some("first-view".into()),
            };
            let pages = Pages::default();
            let access = ChatListAccess {
                executor_id: Some(REMOTE),
                transcript_previews: true,
            };
            let denied = read_chat(&registry, &pages, &request, access, 4_096, &signal)
                .await
                .unwrap_err();
            assert_eq!(
                denied.downcast_ref::<DomainError>().unwrap().code.as_str(),
                "SESSION_NOT_FOUND"
            );
            assert_eq!(pages.0.get(), 0);
            let access = ChatListAccess {
                executor_id: None,
                transcript_previews: true,
            };
            let stale = read_chat(&registry, &pages, &request, access, 4_096, &signal)
                .await
                .unwrap_err();
            assert_eq!(
                stale.downcast_ref::<DomainError>().unwrap().code.as_str(),
                "STALE_TRANSCRIPT_VIEW"
            );
        })
        .await;
}

#[tokio::test]
async fn scoped_window_stops_at_the_first_page_after_an_owner_round_trip() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (registry, _) = fixture(dir.path()).await;
            let stamp = registry.chat_ownership(LOCAL_CHAT, "local").unwrap();
            let revision = registry.ownership_revision();
            registry
                .update_chat(
                    LOCAL_CHAT,
                    crate::store::ChatRegistryPatch {
                        tags: Some(vec!["synthetic".into()]),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(registry.ownership_revision(), revision);
            assert_eq!(
                registry.chat_ownership(LOCAL_CHAT, "local"),
                Some(stamp.clone())
            );
            let pages = Pages(Default::default(), Some(registry.clone()));
            let request = ReadChatRequest {
                chat_id: ChatId::parse_str(LOCAL_CHAT).unwrap(),
                ordinal: Some(2),
                before: 1,
                after: 1,
                limit: None,
                included_categories: vec![],
                transcript_view_id: None,
            };
            let error = read_chat(
                &registry,
                &pages,
                &request,
                ChatListAccess {
                    executor_id: Some("local"),
                    transcript_previews: true,
                },
                4_096,
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
            assert_eq!(pages.0.get(), 1);
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                garcon_contract::error_codes::ErrorCode::SESSION_NOT_FOUND
            );
            assert_ne!(registry.chat_ownership(LOCAL_CHAT, "local"), Some(stamp));
            assert!(registry.ownership_revision() > revision);
        })
        .await;
}

#[test]
fn tokens_supply_a_missing_or_non_string_query() {
    for query in [json!(false), json!(null), json!("  ")] {
        let request = NormalizedChatSearchRequest::decode(&json!({
            "query":query, "textTokens":[" x ", "", "y"], "chatIds":[" a "],
            "offset":0.0, "snippetLimit":1.0, "mode":"prefix", "sort":"created",
            "limit":1.0, "extra":true
        }))
        .unwrap();
        assert_eq!(request.query, query.as_str().unwrap_or_default());
        assert_eq!(request.effective_query, "x y");
        assert_eq!(request.chat_ids.unwrap(), ["a"]);
        assert_eq!(request.limit, Some(1));
        assert_eq!(request.sort, ChatSearchSort::Created);
        assert_eq!(request.mode, ChatSearchResultMode::Prefix);
    }
}

#[test]
fn refusals_follow_validation_order_independent_of_key_order() {
    for (body, message) in [
        (json!([]), "query is required"),
        (
            json!({"mode":null,"textTokens":["a", 1]}),
            "textTokens must be an array of strings",
        ),
        (json!({"mode":null}), "query is required"),
        (
            json!({"offset":-1,"mode":{"page":null},"query":"x"}),
            "mode must be page or prefix",
        ),
        (
            json!({"snippetLimit":null,"offset":1.5,"query":"x"}),
            "offset must be an integer from 0 to 9999",
        ),
        (
            json!({"chatIds":null,"mode":"prefix","offset":1,"snippetLimit":1,"query":"x"}),
            "prefix mode requires offset 0 and snippetLimit 1",
        ),
        (
            json!({"sort":false,"chatIds":null,"query":"x"}),
            "chatIds must be an array of strings",
        ),
        (
            json!({"limit":0,"sort":null,"query":"x"}),
            "sort must be relevance, activity, or created",
        ),
    ] {
        let error = NormalizedChatSearchRequest::decode(&body).unwrap_err();
        assert_eq!(error.status, 400);
        assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
        assert_eq!(error.message, message, "{body}");
        assert!(!error.retryable);
    }
}
