use std::{error::Error, rc::Rc};

use garcon_contract::chat_search::{ChatSearchResultMode, ChatSearchSort};
use garcon_contract::{
    chat_types::ChatProcessingPhase,
    workspace_reads::{ReadChatRequest, SearchTranscriptsRequest},
};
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
    fixture_with_options(path, Default::default()).await
}

async fn fixture_with_options(
    path: &std::path::Path,
    options: crate::store::ChatRegistryOptions,
) -> (Rc<ChatRegistry>, ChatListProjector) {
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
    let registry = ChatRegistry::open_with_options(path, options)
        .await
        .unwrap();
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
            assert_eq!(item.phase, "running");
            assert!(!item.archived && !item.pinned);
            let serialized = serde_json::to_value(&found).unwrap();
            assert!(serialized["items"][0]["unread"].is_boolean());
            assert_eq!(serialized["items"][0]["project_path"], json!("/synthetic"));
            assert_eq!(serialized["items"][0]["phase"], json!("running"));
            assert!(serialized["items"][0].get("processing_phase").is_none());
            assert!(serialized["items"][0].get("parent_chat_id").is_none());
            assert!(serialized.get("next_offset").is_none());
            assert_eq!(serialized["total"], json!(1));

            request.filter = None;
            request.limit = 1;
            let one = script_chat_list(
                &registry, &projector, &request, access, None, 60_000, &signal,
            )
            .await
            .unwrap();
            assert_eq!(one.items.len(), 1);
            let cap = serde_json::to_vec(&ScriptChatListPage {
                items: one.items.clone(),
                total: 2,
                next_offset: Some(1),
            })
            .unwrap()
            .len()
                + 64;
            request.limit = 2;
            let capped =
                script_chat_list(&registry, &projector, &request, access, None, cap, &signal)
                    .await
                    .unwrap();
            assert_eq!(capped.items.len(), 1);
            assert_eq!(capped.total, 2);
            assert_eq!(capped.next_offset, Some(1));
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
                text_limit: None,
                chat_id: ChatId::parse_str(LOCAL_CHAT).unwrap(),
                ordinal: Some(2),
                before: 1,
                after: 1,
                limit: None,
                include_errors: false,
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
                text_limit: None,
                chat_id: ChatId::parse_str(LOCAL_CHAT).unwrap(),
                ordinal: Some(2),
                before: 1,
                after: 1,
                limit: None,
                include_errors: false,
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
            json!({"query":"x","snippetLimit":4}),
            "snippetLimit must be an integer from 1 to 3",
        ),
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

#[test]
fn script_filter_extracts_session_words_with_quotes_and_leaves_shared_parser_unchanged() {
    let (spec, sessions) = script_chat_filter(Some(
        r#"session:"native session 1" agent:codex session:other status:active"#,
    ))
    .unwrap();
    assert_eq!(sessions, ["native session 1", "other"]);
    assert_eq!(spec.agents, ["codex"]);
    assert_eq!(spec.text_tokens, Vec::<String>::new());
    assert_eq!(
        spec.status,
        Some(garcon_contract::chat_filter_query::ChatFilterStatus::Active)
    );

    let (_, deduped) = script_chat_filter(Some("session:one session:one")).unwrap();
    assert_eq!(deduped, ["one"]);
    let (quoted, no_sessions) = script_chat_filter(Some(r#""session:abc""#)).unwrap();
    assert!(no_sessions.is_empty());
    assert_eq!(quoted.text_tokens, ["session:abc"]);
    assert!(script_chat_filter(Some("session:")).is_err());
    assert!(script_chat_filter(Some(r#"session:"""#)).is_err());
    assert!(script_chat_filter(Some("session:bad\u{7}id")).is_err());

    let shared = checked_chat_filter(Some("session:abc agent:codex")).unwrap();
    assert_eq!(shared.text_tokens, ["session:abc"]);
    assert_eq!(shared.agents, ["codex"]);
}

struct SessionSearch {
    seen_ids: std::cell::RefCell<Vec<String>>,
    large: bool,
}

#[async_trait::async_trait(?Send)]
impl ChatSearchDep for SessionSearch {
    fn validate_result_view(&self, _: &str, _: &str) -> ExecutorResult<bool> {
        Ok(true)
    }
    fn enabled(&self) -> bool {
        true
    }
    fn status(&self) -> garcon_contract::chat_search::TranscriptSearchStatusV1 {
        panic!("Search status is not part of a workspace read")
    }
    fn query_stats(&self) -> garcon_contract::chat_search::TranscriptSearchQueryStatsV1 {
        panic!("Query stats are not part of a workspace read")
    }
    async fn search(
        &self,
        request: &NormalizedChatSearchRequest,
        allowed_chat_ids: &[String],
        _: &CancellationToken,
    ) -> ExecutorResult<garcon_contract::chat_search::ChatSearchResponse> {
        use garcon_contract::chat_search::{
            ChatSearchIndexStatus, ChatSearchPage, ChatSearchResponse, ChatSearchResult,
            ChatSearchSnippet, ChatSearchSnippetRole,
        };
        *self.seen_ids.borrow_mut() = allowed_chat_ids.to_vec();
        let offset = request.offset as usize;
        let limit = request.limit.unwrap_or(20) as usize;
        let window: Vec<_> = allowed_chat_ids
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();
        let total = allowed_chat_ids.len() as u64;
        let next = offset as u64 + window.len() as u64;
        Ok(ChatSearchResponse {
            query: request.query.clone(),
            mode: ChatSearchResultMode::Page,
            snippet_limit: garcon_js::Number(request.snippet_limit as f64),
            results: window
                .into_iter()
                .map(|chat_id| ChatSearchResult {
                    chat_id,
                    transcript_view_id: "view-1".into(),
                    score: garcon_js::Number(1.0),
                    matched_message_count: 1,
                    snippets: vec![ChatSearchSnippet {
                        ordinal: 1,
                        role: ChatSearchSnippetRole::Assistant,
                        timestamp: None,
                        text: if self.large {
                            "s".repeat(30_000)
                        } else {
                            "hit".into()
                        },
                    }],
                })
                .collect(),
            page: ChatSearchPage {
                offset: offset as u64,
                limit: limit as u64,
                total,
                has_more: next < total,
                next_offset: (next < total).then_some(next),
            },
            index: ChatSearchIndexStatus {
                indexed_chat_count: total,
                pending_chat_count: 0,
                failed_chat_count: 0,
                unindexed_chat_count: 0,
                unsupported_chat_count: 0,
                results_truncated: false,
                failed_chats: Vec::new(),
                failed_chats_omitted_count: 0,
            },
            removed_stale_result_count: 0,
        })
    }
}

#[tokio::test]
async fn session_filter_and_search_budget_apply_to_script_reads() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let entry = |executor: &str, agent: &str, session: &str| {
                json!({
                    "agentId": agent, "executorId": executor, "agentSessionId": session,
                    "agentOwnershipEpoch": "fixture-epoch", "agentSettingsById": {},
                    "projectPath": "/synthetic", "carryOverSegments": [],
                    "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
                    "parentChatId": null, "lineage": null, "model": "m"
                })
            };
            let other_session_chat = "1700000000000003";
            tokio::fs::write(
                dir.path().join("chats.json"),
                json!({
                    "version": 6, "sessions": {
                        (LOCAL_CHAT): entry("local", "shell", "native session 1"),
                        (REMOTE_CHAT): entry(REMOTE, "shell", "native session 1"),
                        (other_session_chat): entry("local", "shell", "other session")
                    }
                })
                .to_string(),
            )
            .await
            .unwrap();
            let registry = ChatRegistry::open(dir.path()).await.unwrap();
            let metadata = MetadataIndex::open(
                registry.clone(),
                Rc::new(NoPreview),
                MetadataIndexOptions::default(),
            )
            .await;
            let projector = ChatListProjector::new(ChatListProjectorDeps {
                registry: registry.clone(),
                settings: Rc::new(Settings),
                metadata,
                processing_phase: Rc::new(|_| None),
                has_pending_user_action: Rc::new(|_| false),
                can_reload_from_native_history: Rc::new(|_, _| false),
            });
            let signal = CancellationToken::new();
            let local_access = ChatListAccess {
                executor_id: Some("local"),
                transcript_previews: true,
            };
            let request = ListChatsRequest {
                filter: Some(r#"session:"native session 1" agent:shell"#.into()),
                offset: 0,
                limit: 10,
            };
            let page = script_chat_list(
                &registry,
                &projector,
                &request,
                local_access,
                None,
                60_000,
                &signal,
            )
            .await
            .unwrap();
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].chat_id.as_str(), LOCAL_CHAT);
            assert_eq!(page.items[0].phase, "idle");
            assert_eq!(page.total, 1);
            assert_eq!(page.next_offset, None);

            let all_access = ChatListAccess {
                executor_id: None,
                transcript_previews: true,
            };
            let page = script_chat_list(
                &registry, &projector, &request, all_access, None, 60_000, &signal,
            )
            .await
            .unwrap();
            assert_eq!(page.items.len(), 2);
            assert_eq!(page.total, 2);
            assert_eq!(page.next_offset, None);

            let union_request = ListChatsRequest {
                filter: Some(r#"session:"native session 1" session:"other session""#.into()),
                ..request.clone()
            };
            let union_all = script_chat_list(
                &registry,
                &projector,
                &union_request,
                all_access,
                None,
                60_000,
                &signal,
            )
            .await
            .unwrap();
            assert_eq!(union_all.total, 3);
            assert_eq!(union_all.items.len(), 3);
            let union_local = script_chat_list(
                &registry,
                &projector,
                &union_request,
                local_access,
                None,
                60_000,
                &signal,
            )
            .await
            .unwrap();
            let mut local_ids: Vec<_> = union_local
                .items
                .iter()
                .map(|item| item.chat_id.as_str())
                .collect();
            local_ids.sort_unstable();
            let mut expected_local = vec![LOCAL_CHAT, other_session_chat];
            expected_local.sort_unstable();
            assert_eq!(local_ids, expected_local);

            let (registry, projector) = (&registry, &projector);
            for (large, budget) in [
                (false, 60_000_usize),
                (true, 40_000_usize),
                (true, 100_usize),
            ] {
                let search = SessionSearch {
                    seen_ids: std::cell::RefCell::new(Vec::new()),
                    large,
                };
                let request = SearchTranscriptsRequest {
                    role: None,
                    query: "hit".into(),
                    filter: Some(r#"session:"native session 1""#.into()),
                    sort: ChatSearchSort::Relevance,
                    offset: 0,
                    limit: 20,
                    snippet_limit: 1,
                };
                let outcome = script_search_transcripts(
                    (registry, projector, &search),
                    &request,
                    all_access,
                    budget,
                    &signal,
                )
                .await;
                assert_eq!(
                    search.seen_ids.borrow().len(),
                    2,
                    "session filter narrows candidates to the two matching chats"
                );
                if large {
                    let error = outcome.unwrap_err().downcast::<DomainError>().unwrap();
                    assert_eq!(error.code, ErrorCode::CLI_RESULT_TOO_LARGE);
                    assert_eq!(
                        error.message,
                        "Search page exceeds its byte limit; narrow the filter or page size"
                    );
                    continue;
                }
                let page = outcome.unwrap();
                page.validate_for(&request.index_request()).unwrap();
                assert_eq!(page.results.len(), 2);
                assert_eq!(page.page.total, 2);
                assert_eq!(page.page.next_offset, None);
                assert!(!page.page.has_more);
            }

            let union_search = SessionSearch {
                seen_ids: std::cell::RefCell::new(Vec::new()),
                large: false,
            };
            let union_hits = script_search_transcripts(
                (registry, projector, &union_search),
                &SearchTranscriptsRequest {
                    role: None,
                    query: "hit".into(),
                    filter: union_request.filter,
                    sort: ChatSearchSort::Relevance,
                    offset: 0,
                    limit: 20,
                    snippet_limit: 1,
                },
                all_access,
                60_000,
                &signal,
            )
            .await
            .unwrap();
            assert_eq!(union_search.seen_ids.borrow().len(), 3);
            assert_eq!(union_hits.results.len(), 3);
            assert_eq!(union_hits.page.total, 3);
            registry.drain().await;
        })
        .await;
}

struct UnconfirmedSave;

#[async_trait::async_trait(?Send)]
impl crate::store::RegistryWriter for UnconfirmedSave {
    async fn write(
        &self,
        _: &std::path::Path,
        _: &crate::registry_contracts::ChatRegistrySnapshot,
    ) -> Result<(), crate::store::RegistryWriteFailure> {
        Err(crate::store::RegistryWriteFailure {
            renamed: true,
            cause: std::io::Error::other("synthetic sync failure").into(),
        })
    }
}

#[tokio::test]
async fn unscoped_cli_pages_include_unconfirmed_chats_but_script_search_excludes_them_before_indexing()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let options = crate::store::ChatRegistryOptions {
                writer: Rc::new(UnconfirmedSave),
                ..Default::default()
            };
            let (registry, projector) = fixture_with_options(dir.path(), options).await;
            registry
                .update_chat_phased(
                    LOCAL_CHAT,
                    crate::store::ChatRegistryPatch {
                        tags: Some(vec!["pending".into()]),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .unwrap();
            assert!(registry.chat_ownership(LOCAL_CHAT, "local").is_none());
            let signal = CancellationToken::new();
            let index = SessionSearch {
                seen_ids: Default::default(),
                large: true,
            };
            let request = SearchTranscriptsRequest {
                role: None,
                query: "hit".into(),
                filter: Some(format!("id:{LOCAL_CHAT}")),
                sort: ChatSearchSort::Relevance,
                offset: 0,
                limit: 1,
                snippet_limit: 1,
            };
            for executor_id in [None, Some("local")] {
                let access = ChatListAccess {
                    executor_id,
                    transcript_previews: true,
                };
                let page = chat_catalog(
                    &registry,
                    &projector,
                    &ListChatsRequest {
                        filter: request.filter.clone(),
                        offset: 0,
                        limit: 1,
                    },
                    access,
                    60_000,
                    &signal,
                )
                .await
                .unwrap();
                assert_eq!(page.chats.len(), usize::from(executor_id.is_none()));
                let search = search_transcripts(
                    (&registry, &projector, &index),
                    &request,
                    access,
                    60_000,
                    &signal,
                )
                .await
                .unwrap();
                assert_eq!(
                    search.search.results.len(),
                    usize::from(executor_id.is_none())
                );
                let script = script_search_transcripts(
                    (&registry, &projector, &index),
                    &request,
                    access,
                    1_024,
                    &signal,
                )
                .await
                .unwrap();
                assert!(index.seen_ids.borrow().is_empty());
                assert!(script.results.is_empty());
            }
        })
        .await;
}
