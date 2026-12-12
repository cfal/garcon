use std::{cell::RefCell, path::Path, time::Duration};

use garcon_cases::{CaseError, replay, unknown};
use garcon_chats::{
    chat_list_projector::{ChatListProjectorDeps, ChatListSettings},
    metadata_store::{
        AgentPreviewMetadata, ExistingTranscriptPreview, MetadataIndex, MetadataTranscriptSource,
    },
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_id::ChatId,
    chat_search::{
        CHAT_SEARCH_DEFAULT_PAGE_SIZE, ChatSearchIndexStatus, ChatSearchPage, ChatSearchResponse,
    },
};
use garcon_js::Number;
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

mod http_boundary;

const A: &str = "1000000000001000";
const B: &str = "1000000000002000";

struct NoMetadata;

struct SearchPreviews([(&'static str, &'static str); 2]);

impl ChatListSettings for NoMetadata {
    fn pinned_chat_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn normal_chat_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn archived_chat_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn chat_name(&self, _: &ChatId) -> Option<String> {
        None
    }
}

impl MetadataTranscriptSource for NoMetadata {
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

impl MetadataTranscriptSource for SearchPreviews {
    fn existing_view_id(&self, _: &ChatId) -> Result<Option<String>, Box<dyn Error>> {
        Ok(None)
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        chat_id: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, Box<dyn Error>> {
        let [a, b] = self.0;
        let (created_at, last_activity) = match chat_id.as_str() {
            A => a,
            B => b,
            _ => return Ok(None),
        };
        Ok(Some(ExistingTranscriptPreview {
            preview: Some(AgentPreviewMetadata {
                first_message: "Synthetic input".into(),
                last_message: None,
                created_at: Some(created_at.into()),
                last_activity: Some(last_activity.into()),
            }),
        }))
    }
}

struct Index {
    state: String,
    calls: RefCell<Vec<Value>>,
}

#[async_trait(?Send)]
impl ChatSearchDep for Index {
    fn validate_result_view(&self, id: &str, view: &str) -> ExecutorResult<bool> {
        self.calls
            .borrow_mut()
            .push(json!({"id": id, "view": view}));
        Ok(view == "live-view")
    }

    fn status(&self) -> TranscriptSearchStatusV1 {
        panic!("unexpected status call")
    }
    fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        panic!("unexpected query stats call")
    }

    async fn search(
        &self,
        request: &NormalizedChatSearchRequest,
        ids: &[String],
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse> {
        check_signal(signal)?;
        let mut options = serde_json::Map::new();
        options.insert("query".into(), json!(request.effective_query));
        if let Some(tokens) = &request.text_tokens {
            options.insert("textTokens".into(), json!(tokens));
        }
        options.insert("allowedChatIds".into(), json!(ids));
        options.insert("sort".into(), json!(request.sort));
        options.insert("mode".into(), json!(request.mode));
        options.insert("offset".into(), json!(request.offset));
        if let Some(limit) = request.limit {
            options.insert("limit".into(), json!(limit));
        }
        options.insert("snippetLimit".into(), json!(request.snippet_limit));
        self.calls.borrow_mut().push(Value::Object(options));
        if self.state == "timeout" {
            return Err(DomainError::new(
                ErrorCode::SEARCH_TIMEOUT,
                "Transcript search timed out",
                503,
                true,
            )
            .into());
        }
        Ok(search_reply(request))
    }
}

#[async_trait(?Send)]
impl TranscriptSearchMaintenanceDep for Index {
    async fn rebuild(&self) -> Result<(), SearchRebuildError> {
        self.calls.borrow_mut().push(json!("rebuild"));
        Err(SearchRebuildError::Settings {
            code: "TRANSCRIPT_SEARCH_DISABLED",
            message: "Transcript search must be enabled before rebuilding the index".into(),
        })
    }
}

fn search_reply(request: &NormalizedChatSearchRequest) -> ChatSearchResponse {
    ChatSearchResponse {
        query: request.effective_query.clone(),
        mode: request.mode,
        snippet_limit: Number(request.snippet_limit as f64),
        results: Vec::new(),
        page: ChatSearchPage {
            offset: request.offset,
            limit: request.limit.unwrap_or(CHAT_SEARCH_DEFAULT_PAGE_SIZE),
            total: 0,
            has_more: false,
            next_offset: None,
        },
        index: ChatSearchIndexStatus {
            indexed_chat_count: 0,
            pending_chat_count: 0,
            failed_chat_count: 0,
            unindexed_chat_count: 0,
            unsupported_chat_count: 0,
            results_truncated: false,
            failed_chats: Vec::new(),
            failed_chats_omitted_count: 0,
        },
        removed_stale_result_count: 0,
    }
}

async fn fixture(
    search_index: Option<Rc<dyn ChatSearchDep>>,
    search_maintenance: Option<Rc<dyn TranscriptSearchMaintenanceDep>>,
) -> (tempfile::TempDir, ChatSearchRouteDeps) {
    fixture_with_metadata(search_index, search_maintenance, None).await
}

async fn fixture_with_metadata(
    search_index: Option<Rc<dyn ChatSearchDep>>,
    search_maintenance: Option<Rc<dyn TranscriptSearchMaintenanceDep>>,
    previews: Option<SearchPreviews>,
) -> (tempfile::TempDir, ChatSearchRouteDeps) {
    let dir = tempfile::tempdir().unwrap();
    let entry = json!({
        "agentId": "direct-openai-compatible",
        "agentOwnershipEpoch": "fixture-epoch",
        "agentSettingsById": {},
        "projectPath": "/srv/seeded-project",
        "carryOverSegments": [],
        "nativeSeedReceipt": null,
        "carryOverMigrationQuarantine": null,
        "parentChatId": null,
        "lineage": null
    });
    std::fs::write(
        dir.path().join("chats.json"),
        json!({"version":6,"sessions":{(A):&entry,(B):&entry}}).to_string(),
    )
    .unwrap();
    let registry = ChatRegistry::open(dir.path()).await.unwrap();
    let metadata = if let Some(previews) = previews {
        let metadata =
            MetadataIndex::open(registry.clone(), Rc::new(previews), Default::default()).await;
        LocalSet::new().run_until(metadata.repair()).await;
        metadata
    } else {
        MetadataIndex::open(registry.clone(), Rc::new(NoMetadata), Default::default()).await
    };
    let deps = ChatSearchRouteDeps {
        chat_list_projector: Rc::new(ChatListProjector::new(ChatListProjectorDeps {
            registry: registry.clone(),
            settings: Rc::new(NoMetadata),
            metadata,
            processing_phase: Rc::new(|_| None),
            has_pending_user_action: Rc::new(|_| false),
            can_reload_from_native_history: Rc::new(|_, _| false),
        })),
        registry,
        search_index,
        search_maintenance,
    };
    (dir, deps)
}

async fn run_route(operation: &str, body: &Value, state: &str) -> Value {
    let index = Rc::new(Index {
        state: state.into(),
        calls: RefCell::default(),
    });
    let (_dir, deps) = fixture(
        (state != "absent").then(|| index.clone() as Rc<dyn ChatSearchDep>),
        Some(index.clone()),
    )
    .await;
    let signal = CancellationToken::new();
    if state == "aborted" {
        signal.cancel();
    }
    let response = match operation {
        "search" => deps.post_search_chats(body, &signal).await,
        "navigate" => deps
            .post_search_navigate(body)
            .or_else(|error| unknown_error_response(error.as_ref())),
        "status" => Ok(json_response(
            StatusCode::OK,
            &current_search_status(deps.search_index.as_deref()),
        )
        .unwrap()),
        "rebuild" => {
            let idle_disabled = std::cell::Cell::new(false);
            let result = deps.post_search_rebuild(|| idle_disabled.set(true)).await;
            assert_eq!(idle_disabled.get(), state != "absent");
            result
        }
        other => panic!("unknown search operation: {other}"),
    }
    .unwrap();
    let body: Option<Value> = response
        .body()
        .as_ref()
        .map(|body| garcon_js::json::from_slice(body).unwrap());
    json!({"status": response.status().as_u16(), "body": body, "calls": &*index.calls.borrow()})
}

#[test]
fn handlers_match_the_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/chat-search-routes");
    replay(cases, |function, args| {
        if function != "searchRoute" {
            return Err(CaseError::unhandled(function));
        }
        let operation = args[0].as_str().unwrap();
        let body = unknown(function, args.get(1))?;
        let state = args.get(2).and_then(Value::as_str).unwrap_or("ready");
        Ok(LocalSet::new().block_on(&runtime, async {
            tokio::time::timeout(Duration::from_secs(5), run_route(operation, &body, state))
                .await
                .unwrap()
        }))
    });
}
