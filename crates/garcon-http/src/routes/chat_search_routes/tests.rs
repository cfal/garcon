use std::{cell::RefCell, path::Path, time::Duration};

use garcon_cases::{CaseError, replay_with_expected_wildcards, unknown};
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

mod forwarded;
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

    fn enabled(&self) -> bool {
        true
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
        if self.state == "cancelled" {
            signal.cancel();
            return Err(abort_error_with_message("Aborted").into());
        }
        if self.state == "timeout" {
            return Err(DomainError::new(
                ErrorCode::SEARCH_TIMEOUT,
                "Transcript search timed out",
                503,
                true,
            )
            .into());
        }
        let mut reply = search_reply(request);
        if self.state == "mixed" {
            use garcon_contract::chat_search::{
                ChatSearchFailedChat, ChatSearchFailureRecovery, ChatSearchFailureStage,
                ChatSearchResult,
            };
            assert_eq!(ids.len(), 2);
            reply.page.total = 1;
            reply.index.indexed_chat_count = 1;
            reply.results.push(ChatSearchResult {
                chat_id: ids[0].clone(),
                transcript_view_id: "synthetic-view".into(),
                score: Number(1.0),
                matched_message_count: 1,
                snippets: vec![],
            });
            reply.index.failed_chat_count = 1;
            reply.index.failed_chats.push(ChatSearchFailedChat {
                chat_id: ids[1].clone(),
                transcript_view_id: None,
                stage: ChatSearchFailureStage::Ledger,
                error_code: "LEDGER_FENCED".into(),
                indexed_through_ordinal: None,
                target_through_ordinal: None,
                recovery: ChatSearchFailureRecovery::SourceRequired,
            });
        }
        Ok(reply)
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

pub(crate) async fn page_routes(registry: &Rc<ChatRegistry>) -> RouteMap<Route> {
    use crate::routes::chats::{ChatListRoutes, create_chat_list_routes};
    let metadata =
        MetadataIndex::open(registry.clone(), Rc::new(NoMetadata), Default::default()).await;
    let projector = Rc::new(ChatListProjector::new(ChatListProjectorDeps {
        registry: registry.clone(),
        settings: Rc::new(NoMetadata),
        metadata,
        processing_phase: Rc::new(|_| None),
        has_pending_user_action: Rc::new(|_| false),
        can_reload_from_native_history: Rc::new(|_, _| false),
    }));
    let mut routes = create_chat_list_routes(&Rc::new(ChatListRoutes {
        registry: registry.clone(),
        settings: Rc::new(NoMetadata),
        projector: projector.clone(),
        last_selected: Rc::default(),
        workflow_summaries: Rc::default(),
    }));
    routes.extend(create_chat_search_routes(Rc::new(ChatSearchRouteDeps {
        registry: registry.clone(),
        chat_list_projector: projector,
        search_index: Some(Rc::new(Index {
            state: "mixed".into(),
            calls: RefCell::default(),
        })),
        search_maintenance: None,
    })));
    routes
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
        "navigate" => deps.post_search_navigate(body).or_else(route_failure),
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
    replay_with_expected_wildcards(cases, 19, |function, args| {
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

#[test]
fn a_settings_refusal_answers_its_envelope_and_every_other_rebuild_failure_is_reported() {
    let response = rebuild_failure(SearchRebuildError::Settings {
        code: ErrorCode::TRANSCRIPT_SEARCH_DISABLED.as_str(),
        message: "Transcript search must be enabled before rebuilding the index".into(),
    })
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.body().as_deref(),
        Some(
            br#"{"success":false,"error":"Transcript search must be enabled before rebuilding the index","errorCode":"TRANSCRIPT_SEARCH_DISABLED","retryable":false}"#
                .as_slice()
        )
    );

    let response = rebuild_failure(SearchRebuildError::Settings {
        code: "SYNTHETIC_SETTING",
        message: "Synthetic settings refusal".into(),
    })
    .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let hand_built = crate::route_error::json_error(
        "Synthetic settings refusal",
        StatusCode::INTERNAL_SERVER_ERROR,
        Some("SYNTHETIC_SETTING"),
        Some(false),
        None,
    );
    let hand_built_body: &[u8] = hand_built.body();
    assert_eq!(response.body().as_deref(), Some(hand_built_body));
    assert_eq!(response.headers(), hand_built.headers());

    let response = route_failure(Box::new(unavailable())).unwrap();
    let policy = crate::route_error::RouteError::reported(Box::new(unavailable()))
        .into_response()
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.body(), policy.body());
    assert_eq!(response.headers(), policy.headers());

    let response = rebuild_failure(SearchRebuildError::Other(Box::new(std::io::Error::other(
        "Synthetic rebuild failure",
    ))))
    .unwrap();
    let policy = crate::route_error::RouteError::reported(Box::new(std::io::Error::other(
        "Synthetic rebuild failure",
    )))
    .into_response()
    .unwrap();
    assert_eq!(response.status(), policy.status());
    assert_eq!(response.body(), policy.body());
    assert_eq!(response.headers(), policy.headers());
}

#[tokio::test]
async fn a_search_timeout_is_warned_about_once_and_cancelled_searches_are_not() {
    const SCENARIO: &str = "GARCON_HTTP_SEARCH_WARNING_SCENARIO";
    const TEST: &str = "routes::chat_search_routes::tests::a_search_timeout_is_warned_about_once_and_cancelled_searches_are_not";
    const WARNING: &str = "Transcript search route timed out";

    let Ok(scenario) = std::env::var(SCENARIO) else {
        for (scenario, warnings) in [
            ("timeout", 1usize),
            ("aborted", 0usize),
            ("cancelled", 0usize),
        ] {
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", TEST, "--nocapture"])
                .env(SCENARIO, scenario)
                .env(garcon_base::log::LOG_LEVEL_VARIABLE, "warn");
            let output = garcon_cases::child_test::run_passing_child_test(child).await;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                stderr.matches(WARNING).count(),
                warnings,
                "{scenario}: {stderr}"
            );
        }
        return;
    };
    let body = json!({"query": "needle"});
    let reply = run_route("search", &body, &scenario).await;
    if scenario == "timeout" {
        assert_eq!(reply["status"], 503, "{reply}");
        assert_eq!(reply["body"]["errorCode"], "SEARCH_TIMEOUT", "{reply}");
        assert_eq!(reply["body"]["retryable"], true, "{reply}");
    } else {
        assert_eq!(reply["status"], 499, "{reply}");
        assert!(reply["body"].is_null(), "{reply}");
    }
}

#[test]
fn navigation_requires_nonempty_ids_and_a_positive_safe_ordinal() {
    let valid = json!({"chatId":" a ", "transcriptViewId":" ", "ordinal":1.0, "extra":true});
    let request = strict_json::decode::<ChatSearchNavigateRequest>(&valid).unwrap();
    assert_eq!(request.chat_id, " a ");
    assert_eq!(request.transcript_view_id, " ");
    assert_eq!(request.ordinal.get(), 1);
    let mut maximum = valid.clone();
    maximum["ordinal"] = json!(9_007_199_254_740_991_u64);
    assert_eq!(
        strict_json::decode::<ChatSearchNavigateRequest>(&maximum)
            .unwrap()
            .ordinal
            .get(),
        9_007_199_254_740_991
    );
    for (field, value) in [
        ("chatId", json!("")),
        ("transcriptViewId", json!("")),
        ("ordinal", json!(0)),
        ("ordinal", json!(-1)),
        ("ordinal", json!(1.5)),
        ("ordinal", json!("1")),
        ("ordinal", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut body = valid.clone();
        body[field] = value;
        assert!(strict_json::decode::<ChatSearchNavigateRequest>(&body).is_err());
        let reply = crate::listener::panic_child::run_local(run_route("navigate", &body, "ready"));
        assert_eq!(reply["status"], 400);
        assert_eq!(reply["body"]["errorCode"], "VALIDATION_FAILED");
        assert_eq!(reply["body"]["retryable"], false);
    }
}
