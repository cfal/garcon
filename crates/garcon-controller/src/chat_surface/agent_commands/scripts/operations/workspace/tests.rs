use std::{cell::Cell, error::Error, time::Duration};

use garcon_base::log::create_agent_logger;
use garcon_chats::{
    chat_list_projector::{ChatListProjectorDeps, ChatListSettings},
    metadata_store::{
        ExistingTranscriptPreview, MetadataIndex, MetadataIndexOptions, MetadataTranscriptSource,
    },
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_search::ChatSearchSort,
    script_permissions::{EffectiveScriptRule, ScriptPermissionValue, ScriptTurnProfile},
};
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

struct EmptyWorkspace;

impl ChatListSettings for EmptyWorkspace {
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

async fn search_authority(
    rule: Rc<Cell<ScriptPermissionValue>>,
    request: &SearchTranscriptsRequest,
    signal: &CancellationToken,
) -> Result<Authorized, ScriptPolicyError> {
    let origin = ScriptOrigin {
        chat_id: ChatId::parse_str("1796000000000500").unwrap(),
        transcript_view_id: "source-view".into(),
        agent_ownership_epoch: "source-owner".into(),
        executor_id: "local".into(),
        turn_id: "source-turn".into(),
        profile: ScriptTurnProfile::Interactive,
        legacy: false,
    };
    let key = ScriptPermissionKey::SearchTranscripts;
    let approvals = Rc::new(ScriptApprovalBroker::new(
        Rc::new(move |_| {
            Some(CurrentScriptPolicy {
                stamp: ScriptPolicyStamp {
                    workspace_generation: "synthetic-workspace".into(),
                    executor_generation: "synthetic-worker".into(),
                    chat_generation: 1,
                },
                effective: [(
                    key,
                    EffectiveScriptRule {
                        value: rule.get(),
                        global_value: rule.get(),
                        constraint: None,
                    },
                )]
                .into_iter()
                .collect(),
            })
        }),
        Rc::new(|_| ()),
        Rc::new(ManualClock::new(300_000)),
    ));
    let operation = ScriptOperation {
        request_ordinal: 1,
        call_index: 0,
        rules: vec![key],
        exact_digest: digest(request).unwrap(),
        session_scope_digest: None,
        presentation: ScriptApprovalPresentation {
            summary: "Search synthetic transcripts".into(),
            details: vec![],
        },
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let permit = approvals
        .authorize(
            &approvals.snapshot(&origin)?,
            operation.clone(),
            deadline,
            signal,
        )
        .await?;
    let signal = signal.clone();
    Ok(Authorized {
        approvals,
        operation,
        permit: RefCell::new(Some(permit)),
        proof: RefCell::default(),
        check: Rc::new(move || !signal.is_cancelled()),
        deadline,
    })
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
            let empty = Rc::new(EmptyWorkspace);
            let metadata =
                MetadataIndex::open(registry.clone(), empty.clone(), Default::default()).await;
            let projector = ChatListProjector::new(ChatListProjectorDeps {
                registry: registry.clone(),
                settings: empty.clone(),
                metadata,
                processing_phase: Rc::new(|_| None),
                has_pending_user_action: Rc::new(|_| false),
                can_reload_from_native_history: Rc::new(|_, _| false),
            });
            let logger = create_agent_logger("script-search-test");
            let search = TranscriptSearchController::new(TranscriptSearchControllerDeps {
                list_chat_ids: Rc::new(Vec::new),
                has_chat: Rc::new(|_| false),
                ledger: Rc::new(TranscriptLedgerService::new(
                    store.clone(),
                    Default::default(),
                )),
                store: store.clone(),
                adoption: empty,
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
            ] {
                let request = SearchTranscriptsRequest {
                    query: "synthetic word".into(),
                    filter,
                    sort: ChatSearchSort::Relevance,
                    offset: 0,
                    limit: 1,
                    snippet_limit: 1,
                };
                let rule = Rc::new(Cell::new(ScriptPermissionValue::Deny));
                assert!(matches!(
                    search_authority(rule.clone(), &request, &signal).await,
                    Err(ScriptPolicyError::PermissionDenied)
                ));
                rule.set(ScriptPermissionValue::Allow);
                let authorized = search_authority(rule.clone(), &request, &signal)
                    .await
                    .unwrap();
                authorized.admit().unwrap();
                let outcome = run_search(
                    &authorized,
                    0,
                    (&registry, &projector, search.as_ref()),
                    &request,
                    &signal,
                )
                .await
                .unwrap();
                let error = outcome.answer.unwrap_err();
                assert_eq!(error.code, code);
                assert!(!error.message.contains(invalid));
                let disclose = outcome.disclosure.unwrap();
                assert!(disclose());
                rule.set(ScriptPermissionValue::Deny);
                assert!(!disclose());
                rule.set(ScriptPermissionValue::Allow);
                let revoked = search_authority(rule.clone(), &request, &signal)
                    .await
                    .unwrap();
                revoked.admit().unwrap();
                rule.set(ScriptPermissionValue::Deny);
                let outcome = run_search(
                    &revoked,
                    0,
                    (&registry, &projector, search.as_ref()),
                    &request,
                    &signal,
                )
                .await;
                assert!(matches!(outcome, Err(error) if error.code == "WORKSPACE_READ_REFUSED"));
            }
            drop(search);
            store.close_for_test().await.unwrap();
        })
        .await;
}
