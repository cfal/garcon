use std::{cell::Cell, error::Error, time::Duration};

use garcon_base::log::create_agent_logger;
use garcon_chats::{
    chat_list_projector::{ChatListProjectorDeps, ChatListSettings},
    metadata_store::{ExistingTranscriptPreview, MetadataIndex, MetadataTranscriptSource},
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistryPatch, ChatRemovalReason, NewChatRegistryEntry},
    workspace_reads::NormalizedChatSearchRequest,
};
use garcon_contract::{
    chat_search::{
        ChatSearchFailedChat, ChatSearchFailureRecovery, ChatSearchFailureStage,
        ChatSearchIndexStatus, ChatSearchPage, ChatSearchResult, ChatSearchResultMode,
        ChatSearchSort, TranscriptSearchQueryStatsV1, TranscriptSearchStatusV1,
    },
    preambles::ChatPreambleSelection,
    script_permissions::{
        EffectiveScriptRule, ScriptPermissionValue, ScriptPermissions, ScriptTurnProfile,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    contracts::TranscriptView, service::TranscriptLedgerService, store::TranscriptLedgerStore,
};
use garcon_search::transcript_search_service::{
    TranscriptSearchService, TranscriptSearchServiceOptions,
};

use crate::{
    script_permissions::broker::{CurrentScriptPolicy, ScriptPolicyStamp},
    search::controller::{
        TranscriptSearchAdoption, TranscriptSearchController, TranscriptSearchControllerDeps,
    },
};

use super::*;

#[test]
fn ticket_previews_keep_targets_and_changes_after_long_descriptions() {
    use garcon_contract::ticket_commands::parse_markup_ticket_mutation_payload;
    let preview = |input| {
        let payload = parse_markup_ticket_mutation_payload(&input).unwrap();
        let detail = ticket_change_preview(&payload).unwrap();
        assert!(detail.contains("preview truncated"));
        assert!(detail.len() < 12 * 1024);
        garcon_js::json::from_str::<serde_json::Value>(&detail).unwrap()
    };
    for project in ["Alpha", "Bravo"] {
        let create = preview(serde_json::json!({
            "action": "create",
            "input": {"title": "Test", "description": "x".repeat(4000), "project": project}
        }));
        assert_eq!(create["input"]["project"], project);
    }
    let update = preview(serde_json::json!({
        "action": "update", "ticketId": "G-1", "expectedRevision": 1,
        "patch": {"description": "界".repeat(16000), "status": "in-progress", "project": "Alpha"}
    }));
    assert_eq!(update["ticketId"], "G-1");
    assert_eq!(update["patch"]["status"], "in-progress");
    assert_eq!(update["patch"]["project"], "Alpha");
}

#[test]
fn approval_preview_marks_long_details_without_splitting_utf8() {
    let original = "界".repeat(1_000);
    assert_eq!(approval_preview(original.clone()), original);
    let preview = approval_preview("界".repeat(1_001));
    assert!(preview.len() <= 3_000);
    assert!(preview.ends_with("[preview truncated, 3003 bytes total]"));
}

#[test]
fn search_failures_keep_their_actionable_codes_and_hide_internal_details() {
    for (code, message) in [
        (
            ErrorCode::CLI_SERVICE_BUSY,
            "Chats changed during the read. Run it again.",
        ),
        (
            ErrorCode::SEARCH_TIMEOUT,
            "Transcript search timed out before coverage could be reported; rerun the search, use a rarer word or phrase, or search single chats.",
        ),
        (
            ErrorCode::SEARCH_INDEX_BUSY,
            "Transcript search is busy. Wait briefly, then retry without starting several searches at once.",
        ),
        (
            ErrorCode::SEARCH_INDEX_UNAVAILABLE,
            "Transcript search is temporarily unavailable. Retry after indexing recovers; if the problem persists, run garcon-cli transcript-search rebuild.",
        ),
    ] {
        let domain = DomainError::new(code, "private search detail", 503, true);
        let error = read_domain_error(3, &domain);
        assert_eq!(error.code, code.as_str());
        assert_eq!(error.message, message);
        assert_eq!(error.call_index, Some(3));
        assert!(!error.message.contains("private search detail"));
    }
}

#[test]
fn result_size_errors_name_the_limits_to_lower() {
    let domain = DomainError::new(
        ErrorCode::CLI_RESULT_TOO_LARGE,
        "private size detail",
        413,
        false,
    );
    let error = read_domain_error(2, &domain);
    assert_eq!(error.code, "RESULT_TOO_LARGE");
    assert!(error.message.contains("`limit`"));
    assert!(error.message.contains("`snippet_limit`"));
    assert!(error.message.contains("`limit_bytes`"));
    assert!(error.message.contains("skip it"));
    assert!(error.message.contains("`text_limit`"));
    assert!(!error.message.contains("private size detail"));
}

#[test]
fn script_filter_rejects_only_unknown_operator_shapes() {
    let error = check_script_filter(4, Some("role:user")).unwrap_err();
    assert_eq!(error.code, "VALIDATION_FAILED");
    assert_eq!(error.call_index, Some(4));
    for operator in CHAT_FILTER_OPERATORS.iter().copied().chain(["session"]) {
        assert!(error.message.contains(operator), "{operator}: {error:?}");
    }
    assert!(error.message.contains("Quote"));
    for filter in [
        "agent_id:claude",
        "created_after:2026-01-01",
        r#"role:"user""#,
        "mailto:user@example.com",
        "C:relative",
        "-tag:done",
        "!tag:done",
    ] {
        let error = check_script_filter(4, Some(filter)).unwrap_err();
        assert_eq!(error.code, "VALIDATION_FAILED", "{filter}");
    }
    for filter in [
        r#""role:user""#,
        r#""session:abc""#,
        "https://example.com/role:user",
        r"C:\work\repo",
        "C:/work/repo",
        "12:30",
        "-:x",
        "title:role:user",
        "plain words",
    ] {
        assert!(check_script_filter(4, Some(filter)).is_ok(), "{filter}");
    }
}

#[tokio::test]
async fn list_filter_rejects_unknown_operators_but_keeps_quoted_session_text() {
    let root = tempfile::tempdir().unwrap();
    let registry = ChatRegistry::open(root.path()).await.unwrap();
    let projector = empty_projector(&registry, Rc::default()).await;
    let replaced = Rc::new(ReplacedOwners::default());
    let outcome = session_list(
        &registry,
        &projector,
        "agent_id:claude",
        None,
        replaced.clone(),
    )
    .await;
    let error = outcome.answer.unwrap_err();
    assert_eq!(error.code, "VALIDATION_FAILED");
    assert!(error.message.contains("created-after"));
    let quoted = session_list(&registry, &projector, r#""session:abc""#, None, replaced).await;
    assert!(quoted.answer.is_ok());
    registry.drain().await;
}

const SOURCE: &str = "1796000000000500";
const CHILD: &str = "1796000000000501";
const OTHER: &str = "1796000000000502";
const FAILED: &str = "1796000000000503";
const REMOTE: &str = "00000000-0000-4000-8000-000000000007";

#[derive(Default)]
struct EmptyWorkspace {
    change: Cell<Option<Rc<ChatRegistry>>>,
    archived_child: Cell<bool>,
}

impl ChatListSettings for EmptyWorkspace {
    fn pinned_chat_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn normal_chat_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn archived_chat_ids(&self) -> Vec<String> {
        if let Some(registry) = self.change.take() {
            add_chat(&registry, OTHER, None);
            assert!(
                registry
                    .remove_chat(OTHER, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
        }
        self.archived_child
            .get()
            .then(|| CHILD.to_owned())
            .into_iter()
            .collect()
    }
    fn chat_name(&self, _: &ChatId) -> Option<String> {
        None
    }
}

impl MetadataTranscriptSource for EmptyWorkspace {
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

#[async_trait::async_trait(?Send)]
impl TranscriptSearchAdoption for EmptyWorkspace {
    async fn ensure(&self, _: &LedgerKey, _: &CancellationToken) -> ExecutorResult<TranscriptView> {
        Err("No synthetic history to adopt".into())
    }
}

#[test]
fn get_snippet_disclosure_ends_when_the_rule_changes() {
    let rule = Rc::new(Cell::new(ScriptPermissionValue::Ask));
    let (origin, approvals) = workspace_policy(rule.clone(), ScriptPermissionKey::Snippets);
    let entry = serde_json::from_value(serde_json::json!({
        "id":"11111111-1111-4111-8111-111111111111", "kind":"text", "title":"Notes",
        "alias":null, "revision":"a".repeat(64), "content":"Private", "default_arguments":null,
        "groups":{}, "automatic":false, "built_in":false, "error":null
    }))
    .unwrap();
    let outcome = super::super::snippets::read(
        0,
        ScriptCallResult::GetSnippet { entry },
        &approvals,
        &origin,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(outcome.answer.is_ok());
    let disclose = outcome.disclosure.unwrap();
    assert!(disclose());
    rule.set(ScriptPermissionValue::Deny);
    assert!(!disclose());
}

#[test]
fn snippet_answers_count_their_envelope_towards_the_limit() {
    let allow = Rc::new(Cell::new(ScriptPermissionValue::Allow));
    let (origin, approvals) = workspace_policy(allow, ScriptPermissionKey::Snippets);
    use garcon_contract::script::{SCRIPT_MAX_VALUE_BYTES, ScriptOutcome};
    let read = |answer| {
        super::super::snippets::read(0, answer, &approvals, &origin, &CancellationToken::new())
    };
    let get = |n| {
        serde_json::from_value(serde_json::json!({"kind":"get_snippet", "entry":{
        "id":"11111111-1111-4111-8111-111111111111", "kind":"text", "title":"Notes",
        "alias":null, "revision":"a".repeat(64), "content":"x".repeat(n), "default_arguments":null,
        "groups":{}, "automatic":false, "built_in":false, "error":null
    }})).unwrap()
    };
    let check = |n| {
        serde_json::from_value(serde_json::json!({"kind":"check_script", "check":{
            "ok":true, "bytes":1, "name":"Test", "groups":{"default":["x".repeat(n)]}
        }}))
        .unwrap()
    };
    let space = |answer| {
        SCRIPT_MAX_VALUE_BYTES
            - serde_json::to_vec(&ScriptOutcome::Success(answer))
                .unwrap()
                .len()
    };
    let limit = space(get(0));
    assert!(read(get(limit)).is_ok());
    assert_eq!(read(get(limit + 1)).err().unwrap().code, "SNIPPET_REFUSED");
    let limit = space(check(0));
    assert!(matches!(
        read(check(limit)).unwrap().answer,
        Ok(ScriptCallResult::CheckScript {
            check: garcon_contract::script::ScriptCheck::Valid { .. }
        })
    ));
    let checked = read(check(limit + 1));
    assert!(matches!(
        checked.unwrap().answer,
        Ok(ScriptCallResult::CheckScript {
            check: garcon_contract::script::ScriptCheck::Invalid { ok: false, .. }
        })
    ));
}

async fn workspace_authority(
    rule: Rc<Cell<ScriptPermissionValue>>,
    key: ScriptPermissionKey,
    request: &impl serde::Serialize,
    signal: &CancellationToken,
) -> Result<Authorized, ScriptPolicyError> {
    workspace_authority_with_details(rule, key, request, signal, Vec::new()).await
}

fn workspace_policy(
    rule: Rc<Cell<ScriptPermissionValue>>,
    key: ScriptPermissionKey,
) -> (ScriptOrigin, Rc<ScriptApprovalBroker>) {
    let origin = ScriptOrigin {
        chat_id: ChatId::parse_str(SOURCE).unwrap(),
        transcript_view_id: "source-view".into(),
        agent_ownership_epoch: "source-owner".into(),
        executor_id: "local".into(),
        turn_id: "source-turn".into(),
        profile: ScriptTurnProfile::Interactive,
        legacy: false,
    };
    let approvals = Rc::new(ScriptApprovalBroker::with_activities(
        Rc::new(move |_| {
            Some(CurrentScriptPolicy {
                stamp: ScriptPolicyStamp {
                    workspace_generation: "synthetic-workspace".into(),
                    executor_generation: "synthetic-worker".into(),
                    chat_generation: 1,
                },
                effective: garcon_contract::script_permissions::EffectiveScriptPolicy {
                    enabled: true,
                    rules: [(key, EffectiveScriptRule { value: rule.get() })]
                        .into_iter()
                        .collect(),
                },
            })
        }),
        Rc::new(|_| ()),
        Rc::new(ManualClock::new(300_000)),
        garcon_chats::script_activities::ScriptActivityStore::no_notify(),
    ));
    (origin, approvals)
}

pub(super) async fn workspace_authority_with_details(
    rule: Rc<Cell<ScriptPermissionValue>>,
    key: ScriptPermissionKey,
    request: &impl serde::Serialize,
    signal: &CancellationToken,
    details: Vec<String>,
) -> Result<Authorized, ScriptPolicyError> {
    let (origin, approvals) = workspace_policy(rule, key);
    let operation = ScriptOperation {
        request_ordinal: 1,
        call_index: 0,
        rules: vec![key],
        exact_digest: digest(request).unwrap(),
        session_scope_digest: None,
        presentation: ScriptApprovalPresentation {
            snippet: None,
            workflow: None,
            summary: "Read synthetic workspace data".into(),
            details,
        },
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let permit = approvals
        .authorize(&approvals.snapshot(&origin)?, operation.clone(), signal)
        .await?;
    let signal = signal.clone();
    Ok(Authorized {
        list_executor: Some("local".into()),
        approvals,
        operation,
        permit: RefCell::new(Some(permit)),
        proof: RefCell::default(),
        check: Rc::new(move || !signal.is_cancelled()),
        prior_disclosure: Rc::new(|| true),
        replaced: Rc::default(),
        deadline,
    })
}

async fn empty_projector(
    registry: &Rc<ChatRegistry>,
    settings: Rc<EmptyWorkspace>,
) -> ChatListProjector {
    let metadata =
        MetadataIndex::open(registry.clone(), settings.clone(), Default::default()).await;
    ChatListProjector::new(ChatListProjectorDeps {
        registry: registry.clone(),
        settings,
        metadata,
        processing_phase: Rc::new(|_| None),
        has_pending_user_action: Rc::new(|_| false),
        can_reload_from_native_history: Rc::new(|_, _| false),
    })
}

fn add_chat(registry: &Rc<ChatRegistry>, id: &str, parent: Option<&str>) {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(id).unwrap(),
        "claude".into(),
        "synthetic-model".into(),
        "/synthetic".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    );
    entry.entry.parent_chat_id = parent.map(|parent| ChatId::parse_str(parent).unwrap());
    entry.entry.script_launch = entry.entry.parent_chat_id.clone().map(|parent_chat_id| {
        garcon_chats::registry_contracts::ScriptLaunch {
            parent_chat_id,
            reference: Some("job-1".into()),
            turn_id: "turn-1".into(),
        }
    });
    assert!(registry.add_chat(entry).unwrap());
}

#[test]
fn chat_script_permissions_bind_fork_approval_and_launch_cap() {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(SOURCE).unwrap(),
        "claude".into(),
        "synthetic-model".into(),
        "/synthetic".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    )
    .entry;
    let captured = forks::fork_source_configuration(&entry).unwrap();
    entry.chat_script_permissions = ScriptPermissions::OFF;
    assert_eq!(
        forks::fork_launch_permissions(&entry),
        ScriptPermissions::OFF
    );
    let narrowed = forks::fork_source_configuration(&entry).unwrap();
    assert_ne!(captured, narrowed);
    entry.chat_script_permissions = ScriptPermissions::default();
    assert_eq!(captured, forks::fork_source_configuration(&entry).unwrap());
    entry.script_permissions = ScriptPermissions::OFF;
    assert_eq!(
        forks::fork_launch_permissions(&entry),
        ScriptPermissions::OFF
    );
    assert_ne!(captured, forks::fork_source_configuration(&entry).unwrap());
}

#[tokio::test]
async fn authorized_search_reports_disabled_or_safe_validation_but_denial_hides_both() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().join("ledgers").to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let projector = empty_projector(&registry, Rc::default()).await;
            let logger = create_agent_logger("script-search-test");
            let search = TranscriptSearchController::new(TranscriptSearchControllerDeps {
                list_chat_ids: Rc::new(Vec::new),
                has_chat: Rc::new(|_| false),
                ledger: Rc::new(TranscriptLedgerService::new(
                    store.clone(),
                    Default::default(),
                )),
                store: store.clone(),
                adoption: Rc::new(EmptyWorkspace::default()),
                service: TranscriptSearchService::new(TranscriptSearchServiceOptions {
                    workspace_directory: root.path().into(),
                    logger: logger.clone(),
                    reader_request_timeout: None,
                }),
                logger,
                activities: Rc::default(),
                timeout: None,
            });
            let signal = CancellationToken::new();
            let invalid = "is:synthetic-private-filter";
            for (filter, code) in [
                (None, "TRANSCRIPT_SEARCH_DISABLED"),
                (Some(invalid.into()), "VALIDATION_FAILED"),
                (Some("role:user".into()), "VALIDATION_FAILED"),
            ] {
                let unknown_operator = filter.as_deref() == Some("role:user");
                let request = SearchTranscriptsRequest {
                    role: None,
                    query: "synthetic word".into(),
                    filter,
                    sort: ChatSearchSort::Relevance,
                    offset: 0,
                    limit: 1,
                    snippet_limit: 1,
                };
                let rule = Rc::new(Cell::new(ScriptPermissionValue::Deny));
                let key = ScriptPermissionKey::ReadChats;
                assert!(matches!(
                    workspace_authority(rule.clone(), key, &request, &signal).await,
                    Err(ScriptPolicyError::PermissionDenied(_))
                ));
                rule.set(ScriptPermissionValue::Allow);
                let authorized = workspace_authority(rule.clone(), key, &request, &signal)
                    .await
                    .unwrap();
                authorized.admit().unwrap();
                let outcome = run_search(
                    &authorized,
                    0,
                    (&registry, &projector, search.clone()),
                    &request,
                    &signal,
                )
                .await
                .unwrap();
                let error = outcome.answer.unwrap_err();
                assert_eq!(error.code, code);
                if code == "TRANSCRIPT_SEARCH_DISABLED" {
                    assert!(
                        error.message.contains("Transcript search"),
                        "{}",
                        error.message
                    );
                    assert!(
                        error.message.contains("Settings > General"),
                        "{}",
                        error.message
                    );
                }
                if unknown_operator {
                    for operator in CHAT_FILTER_OPERATORS.iter().copied().chain(["session"]) {
                        assert!(error.message.contains(operator));
                    }
                }
                assert!(!error.message.contains(invalid));
                let disclose = outcome.disclosure.unwrap();
                assert!(disclose());
                if !registry.has_chat(OTHER) {
                    add_chat(&registry, OTHER, None);
                    assert!(disclose());
                }
                rule.set(ScriptPermissionValue::Deny);
                assert!(!disclose());
                rule.set(ScriptPermissionValue::Allow);
                let revoked = workspace_authority(rule.clone(), key, &request, &signal)
                    .await
                    .unwrap();
                revoked.admit().unwrap();
                rule.set(ScriptPermissionValue::Deny);
                let outcome = run_search(
                    &revoked,
                    0,
                    (&registry, &projector, search.clone()),
                    &request,
                    &signal,
                )
                .await;
                assert!(matches!(outcome, Err(error) if error.code == "WORKSPACE_READ_REFUSED"));
            }
            drop(search);
            registry.drain().await;
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn workspace_read_reports_an_expired_script_deadline() {
    use super::super::map_read_deadline_error;
    let signal = CancellationToken::new();
    let authority = workspace_authority(
        Rc::new(Cell::new(ScriptPermissionValue::Allow)),
        ScriptPermissionKey::ReadChats,
        &(),
        &signal,
    )
    .await
    .unwrap();
    authority.admit().unwrap();
    let Err(mut error) = authority
        .run_read(0, Rc::new(|| true), |_| std::future::pending())
        .await
    else {
        panic!("a read without an answer must end at the deadline");
    };
    map_read_deadline_error(&mut error, authority.deadline);
    assert_eq!(error.code, "DEADLINE_EXCEEDED");
    assert!(error.message.contains("deadline"));
    let mut in_time = read_error(0);
    map_read_deadline_error(&mut in_time, Instant::now() + Duration::from_secs(60));
    assert_eq!(in_time.code, "WORKSPACE_READ_REFUSED");
}

#[tokio::test]
async fn workspace_admission_checks_prior_disclosure_without_retaining_it_in_read_answers() {
    let signal = CancellationToken::new();
    let prior = Rc::new(Cell::new(true));
    let rule = Rc::new(Cell::new(ScriptPermissionValue::Allow));
    let authorized = async || {
        let mut authority =
            workspace_authority(rule.clone(), ScriptPermissionKey::ReadChats, &(), &signal)
                .await
                .unwrap();
        authority.prior_disclosure = Rc::new({
            let prior = prior.clone();
            move || prior.get()
        });
        authority
    };
    let stale = authorized().await;
    prior.set(false);
    assert!(stale.admit().is_err());
    assert!(stale.take_disclosure(Rc::new(|| true)).is_none());

    prior.set(true);
    let admitted = authorized().await;
    admitted.admit().unwrap();
    let current = Rc::new(Cell::new(true));
    let target = current.clone();
    let disclosure = admitted
        .take_disclosure(Rc::new(move || target.get()))
        .unwrap();
    assert!(admitted.take_disclosure(Rc::new(|| true)).is_none());
    assert!(disclosure());
    current.set(false);
    assert!(!disclosure());

    prior.set(true);
    let in_flight = authorized().await;
    in_flight.admit().unwrap();
    let outcome = in_flight
        .run_read(0, Rc::new(|| true), |guard| {
            let prior = prior.clone();
            async move {
                tokio::task::yield_now().await;
                prior.set(false);
                assert!(!guard());
                Err(DomainError::new_validation("synthetic validation failure").into())
            }
        })
        .await;
    assert!(matches!(outcome, Err(error) if error.code == "WORKSPACE_READ_REFUSED"));

    prior.set(true);
    let completed = authorized().await;
    completed.admit().unwrap();
    let outcome = completed
        .run_read(0, Rc::new(|| true), |_| async {
            Err(DomainError::new_validation("synthetic validation failure").into())
        })
        .await
        .unwrap();
    assert!(matches!(outcome.answer, Err(error) if error.code == "VALIDATION_FAILED"));
    let disclosure = outcome.disclosure.unwrap();
    prior.set(false);
    assert!(disclosure());
    rule.set(ScriptPermissionValue::Deny);
    assert!(!disclosure());
}

async fn children_page(
    registry: &Rc<ChatRegistry>,
    projector: &ChatListProjector,
    rule: Rc<Cell<ScriptPermissionValue>>,
    request: &ListChatsRequest,
    signal: &CancellationToken,
) -> ScriptHostOutcome {
    let authority = workspace_authority(rule, ScriptPermissionKey::ReadChats, request, signal)
        .await
        .unwrap();
    authority.admit().unwrap();
    run_list(
        &authority,
        0,
        (registry, projector),
        request,
        Some(SOURCE),
        signal,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn children_snapshot_survives_new_registrations_but_revokes_on_parent_or_policy_loss() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        add_chat(&registry, SOURCE, None);
        let settings = Rc::new(EmptyWorkspace::default());
        let projector = empty_projector(&registry, settings.clone()).await;
        let signal = CancellationToken::new();
        let rule = Rc::new(Cell::new(ScriptPermissionValue::Allow));
        let request = ListChatsRequest { filter: Some(format!("parent:{SOURCE}")), offset: 0, limit: 10 };
        let query = async |projector: &ChatListProjector| {
            children_page(&registry, projector, rule.clone(), &request, &signal).await
        };

        let prior = query(&projector).await;
        assert!(matches!(prior.answer, Ok(ScriptCallResult::ListChildChats(page)) if page.items.is_empty()));
        let prior = prior.disclosure.unwrap();
        let revision = registry.ownership_revision();
        add_chat(&registry, CHILD, Some(SOURCE));
        assert_ne!(registry.ownership_revision(), revision);
        assert!(prior());

        let current = query(&projector).await;
        assert!(matches!(current.answer, Ok(ScriptCallResult::ListChildChats(page)) if page.items.len() == 1 && page.items[0].chat_id.as_str() == CHILD && !page.items[0].archived && page.items[0].reference.as_deref() == Some("job-1") && page.items[0].turn_id.as_deref() == Some("turn-1")));
        let current = current.disclosure.unwrap();
        add_chat(&registry, OTHER, Some(SOURCE));
        assert!(current());

        settings.archived_child.set(true);
        let archived = empty_projector(&registry, settings.clone()).await;
        assert!(matches!(query(&archived).await.answer, Ok(ScriptCallResult::ListChildChats(page)) if page.items.len() == 2
            && page.items.iter().any(|item| item.chat_id.as_str() == CHILD && item.archived && item.reference.as_deref() == Some("job-1") && item.turn_id.as_deref() == Some("turn-1"))
            && page.items.iter().any(|item| item.chat_id.as_str() == OTHER && !item.archived)));
        settings.archived_child.set(false);

        registry.set_delegation_parent_phased(CHILD, None).await.unwrap().unwrap();
        assert!(!current());
        registry.set_delegation_parent_phased(CHILD, Some(ChatId::parse_str(SOURCE).unwrap())).await.unwrap().unwrap();
        assert!(!current());
        assert!(matches!(query(&projector).await.answer, Ok(ScriptCallResult::ListChildChats(page)) if page.items.iter().any(|item| item.chat_id.as_str() == CHILD && item.reference.is_none() && item.turn_id.is_none())));
        assert!(prior());
        rule.set(ScriptPermissionValue::Deny);
        assert!(!prior());
        registry.drain().await;
    }).await;
}

#[tokio::test]
async fn list_snapshot_ignores_unrelated_registration_but_not_returned_owner_aba() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        add_chat(&registry, SOURCE, None);
        add_chat(&registry, CHILD, Some(SOURCE));
        let settings = Rc::new(EmptyWorkspace::default());
        let projector = empty_projector(&registry, settings.clone()).await;
        settings.change.set(Some(registry.clone()));
        let signal = CancellationToken::new();
        let rule = Rc::new(Cell::new(ScriptPermissionValue::Allow));
        let request = ListChatsRequest { filter: Some(format!("id:{CHILD}")), offset: 0, limit: 1 };
        let authority = workspace_authority(rule, ScriptPermissionKey::ReadChats, &request, &signal).await.unwrap();
        authority.admit().unwrap();
        let outcome = run_list(&authority, 0, (&registry, &projector), &request, None, &signal).await.unwrap();
        assert!(matches!(outcome.answer, Ok(ScriptCallResult::ListChats(page)) if page.items.len() == 1 && page.items[0].chat_id.as_str() == CHILD && page.items[0].reference.is_none() && page.items[0].turn_id.is_none()));
        assert!(settings.change.take().is_none());
        let disclose = outcome.disclosure.unwrap();
        add_chat(&registry, OTHER, None);
        assert!(disclose());
        for executor in [REMOTE, "local"] {
            registry.install_agent_ownership(CHILD, Some(executor.into()), "/synthetic".into(), Default::default()).await.unwrap().unwrap();
            assert!(!disclose());
        }
        registry.drain().await;
    }).await;
}

struct UnconfirmedSave;

#[async_trait::async_trait(?Send)]
impl garcon_chats::store::RegistryWriter for UnconfirmedSave {
    async fn write(
        &self,
        _: &std::path::Path,
        _: &garcon_chats::registry_contracts::ChatRegistrySnapshot,
    ) -> Result<(), garcon_chats::store::RegistryWriteFailure> {
        Err(garcon_chats::store::RegistryWriteFailure {
            renamed: true,
            cause: std::io::Error::other("synthetic sync failure").into(),
        })
    }
}

#[tokio::test]
async fn unscoped_script_list_keeps_confirmed_chats_when_a_save_is_uncertain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let options = garcon_chats::store::ChatRegistryOptions {
                writer: Rc::new(UnconfirmedSave),
                ..Default::default()
            };
            let registry = ChatRegistry::open_with_options(root.path(), options)
                .await
                .unwrap();
            add_chat(&registry, CHILD, None);
            add_chat(&registry, OTHER, None);
            registry
                .update_chat_phased(
                    OTHER,
                    ChatRegistryPatch {
                        tags: Some(vec!["pending".into()]),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .unwrap();
            assert!(registry.script_policy(OTHER).is_none());
            let projector = empty_projector(&registry, Rc::default()).await;
            let outcome = session_list(&registry, &projector, "", None, Rc::default()).await;
            let Ok(ScriptCallResult::ListChats(page)) = outcome.answer else {
                panic!("expected a list")
            };
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].chat_id.as_str(), CHILD);
            assert_eq!(page.total, 1);
            assert_eq!(page.next_offset, None);
            assert!(outcome.disclosure.unwrap()());
        })
        .await;
}

#[tokio::test]
async fn unscoped_script_search_skips_deleted_hits_and_failures_at_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for deleted in [CHILD, FAILED] {
                let root = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(root.path()).await.unwrap();
                add_chat(&registry, CHILD, None);
                add_chat(&registry, FAILED, None);
                let projector = empty_projector(&registry, Rc::default()).await;
                let signal = CancellationToken::new();
                let request = SearchTranscriptsRequest {
                    role: None,
                    query: "synthetic".into(),
                    filter: None,
                    sort: ChatSearchSort::Relevance,
                    offset: 0,
                    limit: 1,
                    snippet_limit: 1,
                };
                let rule = Rc::new(Cell::new(ScriptPermissionValue::Allow));
                let mut authority =
                    workspace_authority(rule, ScriptPermissionKey::ReadChats, &request, &signal)
                        .await
                        .unwrap();
                authority.list_executor = None;
                authority.admit().unwrap();
                let index = Rc::new(IndexedPage {
                    registry: registry.clone(),
                    serialization_gate: RefCell::default(),
                    move_during_query: Cell::default(),
                    deletions: RefCell::new(vec![deleted]),
                    view_current: Cell::new(true),
                });
                let outcome = run_search(
                    &authority,
                    0,
                    (&registry, &projector, index),
                    &request,
                    &signal,
                )
                .await
                .unwrap();
                let Ok(ScriptCallResult::SearchTranscripts(page)) = outcome.answer else {
                    panic!("expected search results")
                };
                page.validate_for(&request.index_request()).unwrap();
                assert_eq!(page.results.len(), usize::from(deleted != CHILD));
                assert_eq!(
                    page.index.failed_chats.len(),
                    usize::from(deleted != FAILED)
                );
                let disclose = outcome.disclosure.unwrap();
                assert!(disclose());
                let remaining = if deleted == CHILD { FAILED } else { CHILD };
                registry
                    .remove_chat(remaining, ChatRemovalReason::UserDeletion)
                    .unwrap();
                assert!(!disclose());
                registry.drain().await;
            }
        })
        .await;
}

struct IndexedPage {
    registry: Rc<ChatRegistry>,
    serialization_gate: RefCell<Option<std::sync::mpsc::Receiver<()>>>,
    move_during_query: Cell<bool>,
    deletions: RefCell<Vec<&'static str>>,
    view_current: Cell<bool>,
}

#[async_trait::async_trait(?Send)]
impl ChatSearchDep for IndexedPage {
    fn validate_result_view(&self, chat_id: &str, view: &str) -> ExecutorResult<bool> {
        Ok(chat_id == CHILD && view == "indexed-view" && self.view_current.get())
    }

    fn enabled(&self) -> bool {
        true
    }

    fn status(&self) -> TranscriptSearchStatusV1 {
        panic!("Search status is not part of a workspace read")
    }

    fn query_stats(&self) -> TranscriptSearchQueryStatsV1 {
        panic!("Query stats are not part of a workspace read")
    }

    async fn search(
        &self,
        request: &NormalizedChatSearchRequest,
        ids: &[String],
        _: &CancellationToken,
    ) -> ExecutorResult<ChatSearchResponse> {
        if self.move_during_query.replace(false) {
            move_search_chats(&self.registry).await;
        } else if let Some(gate) = self.serialization_gate.take() {
            tokio::task::spawn_blocking(move || gate.recv().unwrap());
        } else if let Some(id) = self.deletions.borrow_mut().pop() {
            assert!(ids.iter().any(|candidate| candidate == id));
            assert!(
                self.registry
                    .remove_chat(id, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
        } else if !ids.is_empty() {
            add_chat(&self.registry, OTHER, None);
            assert!(
                self.registry
                    .remove_chat(OTHER, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
        }
        assert!(!ids.iter().any(|id| id == SOURCE));
        let failed = ids.iter().any(|id| id == FAILED);
        let matches = ids.len() as u64 - u64::from(failed);
        let mut response = ChatSearchResponse {
            query: request.query.clone(),
            mode: ChatSearchResultMode::Page,
            snippet_limit: garcon_js::Number(1.0),
            results: vec![ChatSearchResult {
                chat_id: CHILD.into(),
                transcript_view_id: "indexed-view".into(),
                score: garcon_js::Number(1.0),
                matched_message_count: 1,
                snippets: vec![],
            }],
            page: ChatSearchPage {
                offset: 0,
                limit: 1,
                total: matches,
                has_more: matches > 1,
                next_offset: (matches > 1).then_some(1),
            },
            index: ChatSearchIndexStatus {
                indexed_chat_count: matches,
                pending_chat_count: 0,
                failed_chat_count: u64::from(failed),
                unindexed_chat_count: 0,
                unsupported_chat_count: 0,
                results_truncated: false,
                failed_chats: vec![ChatSearchFailedChat {
                    chat_id: FAILED.into(),
                    transcript_view_id: None,
                    stage: ChatSearchFailureStage::Ledger,
                    error_code: "LEDGER_FENCED".into(),
                    indexed_through_ordinal: None,
                    target_through_ordinal: None,
                    recovery: ChatSearchFailureRecovery::SourceRequired,
                }],
                failed_chats_omitted_count: 0,
            },
            removed_stale_result_count: 0,
        };
        response.results.retain(|hit| ids.contains(&hit.chat_id));
        response
            .index
            .failed_chats
            .retain(|failure| ids.contains(&failure.chat_id));
        Ok(response)
    }
}

async fn move_search_chats(registry: &Rc<ChatRegistry>) {
    for (id, executor) in [
        (CHILD, REMOTE),
        (FAILED, REMOTE),
        (OTHER, REMOTE),
        (CHILD, "local"),
    ] {
        registry
            .install_agent_ownership(
                id,
                Some(executor.into()),
                "/synthetic".into(),
                Default::default(),
            )
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn search_retries_only_for_returned_chats_and_refuses_a_second_change() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for first in [OTHER, CHILD, FAILED] {
                let root = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(root.path()).await.unwrap();
                let second = if first == FAILED {
                    CHILD
                } else {
                    "1796000000000504"
                };
                for id in [CHILD, FAILED, OTHER, "1796000000000504"] {
                    add_chat(&registry, id, None);
                }
                let projector = empty_projector(&registry, Rc::default()).await;
                let index = IndexedPage {
                    registry: registry.clone(),
                    serialization_gate: RefCell::default(),
                    move_during_query: Cell::default(),
                    deletions: RefCell::new(vec![second, first]),
                    view_current: Cell::new(true),
                };
                let request = SearchTranscriptsRequest {
                    role: None,
                    query: "synthetic".into(),
                    filter: None,
                    sort: ChatSearchSort::Relevance,
                    offset: 0,
                    limit: 1,
                    snippet_limit: 1,
                };
                let page = workspace_reads::script_search_transcripts(
                    (&registry, &projector, &index),
                    &request,
                    ChatListAccess {
                        executor_id: Some("local"),
                        transcript_previews: true,
                    },
                    60_000,
                    &CancellationToken::new(),
                )
                .await;
                assert_eq!(index.deletions.borrow().len(), usize::from(first == OTHER));
                if first == FAILED {
                    let error = page.unwrap_err();
                    assert_eq!(
                        read_domain_error(0, error.as_ref()).code,
                        "CLI_SERVICE_BUSY"
                    );
                } else {
                    let page = page.unwrap();
                    assert_eq!(page.results.len(), usize::from(first == OTHER));
                    assert_eq!(page.index.failed_chats.len(), 1);
                    assert_eq!(page.index.failed_chats[0].chat_id, FAILED);
                }
                registry.drain().await;
            }
        })
        .await;
}

#[test]
fn search_rechecks_hits_failures_and_off_page_matches_during_query_and_serialization() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    for during_query in [true, false] {
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            for id in [CHILD, FAILED, OTHER] {
                add_chat(&registry, id, None);
            }
            let projector = empty_projector(&registry, Rc::default()).await;
            let signal = CancellationToken::new();
            let request = SearchTranscriptsRequest {
                role: None,
                query: "synthetic".into(),
                filter: None,
                sort: ChatSearchSort::Relevance,
                offset: 0,
                limit: 1,
                snippet_limit: 1,
            };
            let (release, gate) = std::sync::mpsc::channel();
            let index = IndexedPage {
                registry: registry.clone(),
                serialization_gate: RefCell::new((!during_query).then_some(gate)),
                deletions: RefCell::default(),
                move_during_query: Cell::new(during_query),
                view_current: Cell::new(true),
            };
            let mut read = Box::pin(workspace_reads::script_search_transcripts(
                (&registry, &projector, &index),
                &request,
                ChatListAccess {
                    executor_id: Some("local"),
                    transcript_previews: true,
                },
                60_000,
                &signal,
            ));
            if !during_query {
                std::future::poll_fn(|cx| {
                    assert!(read.as_mut().poll(cx).is_pending());
                    if index.serialization_gate.borrow().is_some() {
                        std::task::Poll::Pending
                    } else {
                        std::task::Poll::Ready(())
                    }
                })
                .await;
                release.send(()).unwrap();
                move_search_chats(&registry).await;
            }
            let page = read.await.unwrap();
            assert!(page.results.is_empty());
            assert!(page.index.failed_chats.is_empty());
            assert_eq!(page.page.total, 0);
            assert_eq!(page.index.failed_chat_count, 0);
            assert_eq!(page.index.indexed_chat_count, 0);
            registry.drain().await;
        });
    }
}

#[tokio::test]
async fn search_snapshot_tracks_returned_view_and_failure_owner_not_global_registry() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        add_chat(&registry, FAILED, None);
        add_chat(&registry, CHILD, None);
        add_chat(&registry,SOURCE,None);
        registry.install_agent_ownership(SOURCE,Some(REMOTE.into()),"/synthetic".into(),Default::default()).await.unwrap().unwrap();
        let projector = empty_projector(&registry, Rc::default()).await;
        let signal = CancellationToken::new();
        let rule = Rc::new(Cell::new(ScriptPermissionValue::Allow));
        let request = SearchTranscriptsRequest {
            role: None,
            query: "synthetic".into(), filter: None, sort: ChatSearchSort::Relevance,
            offset: 0, limit: 1, snippet_limit: 1,
        };
        let authority = workspace_authority(rule, ScriptPermissionKey::ReadChats, &request, &signal).await.unwrap();
        authority.admit().unwrap();
        let index = Rc::new(IndexedPage { serialization_gate: RefCell::default(), deletions: RefCell::default(), move_during_query: Cell::default(), registry: registry.clone(), view_current: Cell::new(true) });
        let outcome = run_search(&authority, 0, (&registry, &projector, index.clone()), &request, &signal).await.unwrap();
        assert!(matches!(outcome.answer, Ok(ScriptCallResult::SearchTranscripts(page)) if page.results.len() == 1 && page.index.failed_chats.len() == 1));
        let disclose = outcome.disclosure.unwrap();
        add_chat(&registry, OTHER, None);
        assert!(disclose());
        index.view_current.set(false);
        assert!(!disclose());
        index.view_current.set(true);
        assert!(disclose());
        registry.install_agent_ownership(FAILED, Some(REMOTE.into()), "/synthetic".into(), Default::default()).await.unwrap().unwrap();
        assert!(!disclose());
        registry.drain().await;
    }).await;
}

#[tokio::test]
async fn unrelated_registration_preserves_safe_domain_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let signal = CancellationToken::new();
            let rule = Rc::new(Cell::new(ScriptPermissionValue::Allow));
            let authorized =
                workspace_authority(rule, ScriptPermissionKey::ReadChats, &(), &signal)
                    .await
                    .unwrap();
            authorized.admit().unwrap();
            let outcome = authorized
                .run_registry_read(
                    0,
                    async {
                        tokio::task::yield_now().await;
                        add_chat(&registry, OTHER, None);
                        Err(DomainError::new_validation("synthetic invalid input").into())
                    },
                    |page: ScriptChatListPage| {
                        bind_list(registry.clone(), Rc::default(), page, None)
                    },
                )
                .await;
            assert!(matches!(outcome.unwrap().answer, Err(error) if error.code == ErrorCode::VALIDATION_FAILED.as_str() && !error.message.contains("synthetic invalid input")));
            registry.drain().await;
        })
        .await;
}

#[tokio::test]
async fn direct_scope_can_address_a_remote_chat_without_listing_it() {
    use garcon_contract::script_permissions::ExecutorScope;
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            add_chat(&registry, SOURCE, None);
            add_chat(&registry, CHILD, None);
            registry
                .install_agent_ownership(
                    CHILD,
                    Some(REMOTE.into()),
                    "/synthetic".into(),
                    Default::default(),
                )
                .await
                .unwrap()
                .unwrap();
            let projector = empty_projector(&registry, Rc::default()).await;
            let signal = CancellationToken::new();
            let request = ListChatsRequest {
                filter: Some(format!("id:{CHILD}")),
                offset: 0,
                limit: 1,
            };
            for (scope, direct, listed) in [
                (ExecutorScope::ThisExecutor, false, false),
                (ExecutorScope::Direct, true, false),
                (ExecutorScope::AllExecutors, true, true),
            ] {
                assert_eq!(scope.allows("local", REMOTE), direct);
                let mut authority = workspace_authority(
                    Rc::new(Cell::new(ScriptPermissionValue::Allow)),
                    ScriptPermissionKey::ReadChats,
                    &request,
                    &signal,
                )
                .await
                .unwrap();
                authority.list_executor = scope.list_executor("local");
                authority.admit().unwrap();
                let outcome = run_list(
                    &authority,
                    0,
                    (&registry, &projector),
                    &request,
                    None,
                    &signal,
                )
                .await
                .unwrap();
                let Ok(ScriptCallResult::ListChats(page)) = outcome.answer else {
                    panic!("Expected scoped list")
                };
                assert_eq!(page.items.len(), usize::from(listed));
            }
            registry.drain().await;
        })
        .await;
}

async fn session_list(
    registry: &Rc<ChatRegistry>,
    projector: &ChatListProjector,
    filter: &str,
    executor: Option<&str>,
    replaced: Rc<ReplacedOwners>,
) -> ScriptHostOutcome {
    let request = ListChatsRequest {
        filter: Some(filter.to_owned()),
        offset: 0,
        limit: 10,
    };
    let signal = CancellationToken::new();
    let mut authority = workspace_authority(
        Rc::new(Cell::new(ScriptPermissionValue::Allow)),
        ScriptPermissionKey::ReadChats,
        &request,
        &signal,
    )
    .await
    .unwrap();
    authority.list_executor = executor.map(str::to_owned);
    authority.replaced = replaced;
    authority.admit().unwrap();
    run_list(
        &authority,
        0,
        (registry, projector),
        &request,
        None,
        &signal,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn session_filter_matches_current_native_session_and_tracks_returned_owners() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let entry = |agent: &str, executor: &str, session: &str| {
                serde_json::json!({
                    "agentId":agent, "executorId":executor, "agentSessionId":session,
                    "agentOwnershipEpoch":"fixture-epoch", "projectPath":"/synthetic",
                    "model":"m", "permissionMode":"default", "thinkingMode":"none",
                    "agentSettingsById": {}, "carryOverSegments": [],
                    "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
                    "parentChatId": null, "lineage": null, "tags": []
                })
            };
            tokio::fs::write(
                root.path().join("chats.json"),
                serde_json::json!({
                    "version":6,
                    "sessions":{
                        (SOURCE): entry("claude", "local", "shared-session"),
                        (OTHER): entry("codex", "local", "shared-session"),
                        (CHILD): entry("claude", REMOTE, "shared-session"),
                    }
                })
                .to_string(),
            )
            .await
            .unwrap();
            let registry = ChatRegistry::open(root.path()).await.unwrap();
            let projector = empty_projector(&registry, Rc::default()).await;
            let replaced = Rc::new(ReplacedOwners::default());
            fn ids(outcome: &ScriptHostOutcome) -> Vec<&str> {
                let Ok(ScriptCallResult::ListChats(page)) = &outcome.answer else {
                    panic!("Expected chat list: {:?}", outcome.answer)
                };
                assert!(page.items.iter().all(|item| item.phase == "idle"));
                assert!(page.next_offset.is_none());
                assert_eq!(page.total, page.items.len() as u64);
                let mut ids: Vec<_> = page
                    .items
                    .iter()
                    .map(|item| item.chat_id.as_str())
                    .collect();
                ids.sort_unstable();
                ids
            }
            assert_eq!(
                ids(&session_list(
                    &registry,
                    &projector,
                    "session:shared-session",
                    Some("local"),
                    replaced.clone()
                )
                .await),
                {
                    let mut expected = vec![SOURCE, OTHER];
                    expected.sort_unstable();
                    expected
                }
            );
            assert_eq!(
                ids(&session_list(
                    &registry,
                    &projector,
                    r#"session:"shared-session""#,
                    Some("local"),
                    replaced.clone()
                )
                .await),
                ids(&session_list(
                    &registry,
                    &projector,
                    "session:shared-session",
                    Some("local"),
                    replaced.clone()
                )
                .await)
            );
            assert_eq!(
                ids(&session_list(
                    &registry,
                    &projector,
                    "session:missing-session session:shared-session",
                    Some("local"),
                    replaced.clone()
                )
                .await),
                {
                    let mut expected = vec![SOURCE, OTHER];
                    expected.sort_unstable();
                    expected
                }
            );
            assert_eq!(
                ids(&session_list(
                    &registry,
                    &projector,
                    "session:shared-session agent:codex",
                    Some("local"),
                    replaced.clone()
                )
                .await),
                vec![OTHER]
            );
            assert_eq!(
                ids(&session_list(
                    &registry,
                    &projector,
                    "session:shared-session",
                    Some(REMOTE),
                    replaced.clone()
                )
                .await),
                vec![CHILD]
            );
            let missing = session_list(
                &registry,
                &projector,
                "session:missing-session",
                Some("local"),
                replaced.clone(),
            )
            .await;
            assert!(ids(&missing).is_empty());

            let outcome = session_list(
                &registry,
                &projector,
                "session:shared-session",
                Some("local"),
                replaced.clone(),
            )
            .await;
            let disclose = outcome.disclosure.unwrap();
            assert!(disclose());
            assert!(registry.native_session_chats("missing", None).is_empty());
            let epoch = registry
                .script_policy(SOURCE)
                .unwrap()
                .agent_ownership_epoch;
            let install = async |chat, executor: &str, epoch: &str| {
                let patch = ChatRegistryPatch {
                    agent_ownership_epoch: Some(epoch.into()),
                    ..Default::default()
                };
                registry
                    .install_agent_ownership(
                        chat,
                        Some(executor.into()),
                        "/synthetic".into(),
                        patch,
                    )
                    .await
                    .unwrap()
                    .unwrap();
            };
            let successor = |epoch: &str| SuccessorOwner {
                epoch: epoch.into(),
                policy_revision: 0,
            };
            install(SOURCE, "local", "second").await;
            assert!(!disclose());
            replaced.handed_off(SOURCE, &epoch, successor("second"));
            assert!(disclose());
            install(SOURCE, "local", "third").await;
            assert!(!disclose());
            replaced.handed_off(SOURCE, "second", successor("third"));
            assert!(disclose());
            replaced.deleted(SOURCE, "third");
            assert!(!disclose());
            registry
                .remove_chat(SOURCE, ChatRemovalReason::UserDeletion)
                .unwrap();
            assert!(disclose());
            install(OTHER, REMOTE, "elsewhere").await;
            assert!(!disclose());
            registry.drain().await;
        })
        .await;
}
