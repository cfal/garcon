use std::{cell::Cell, error::Error};

use garcon_base::subscription::Subscription;
use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{error_codes::ErrorCode, preambles::ChatPreambleSelection};
use garcon_execution::{
    fork_chat::{ForkSessionPoint, ForkSessionRequest, ForkSessions},
    fork_native_history_reader::ForkNativeHistoryInput,
    runtime_router::ScopedForkSessions,
    session_types::ForkedAgentSessionOutcome,
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    errors::executor_disconnect::as_agent_integration_error,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    native_fork::{AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest},
    producer::AgentEstablishedSession,
};
use garcon_js::{OptionalNullable, clock::ManualClock};
use garcon_ledger::store::TranscriptReadSignal;
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio_util::sync::CancellationToken;

use super::*;

const TARGET: &str = "1783725900000201";

struct ForkPeer {
    mode: String,
    executor: &'static str,
    scope_reads: Cell<usize>,
    replaced: Cell<bool>,
    effects: RefCell<Vec<Value>>,
}

#[async_trait(?Send)]
impl AgentProducers for ForkPeer {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        assert_ne!(
            self.mode, "no-facet",
            "absent fork must not resolve a producer"
        );
        let reads = self.scope_reads.get() + 1;
        self.scope_reads.set(reads);
        if reads == 2 && self.mode == "switch-before-fork" {
            self.replaced.set(true);
        }
        Ok(AgentResourceScope {
            executor_id: self.executor.into(),
            integration_id: "test".into(),
            instance_id: if self.replaced.get() {
                "replacement"
            } else {
                "instance"
            }
            .into(),
        })
    }

    async fn bind(
        &self,
        _: AgentProducerBindRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        panic!("fork must not bind a producer");
    }

    async fn close(
        &self,
        _: AgentProducerBinding,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        unused()
    }

    fn detach(&self, _: AgentProducerBinding) {}

    fn subscribe(
        &self,
        _: Rc<dyn Fn(AgentProducerNotification) -> ExecutorResult<()>>,
    ) -> Subscription {
        panic!("fork must not subscribe to producer events");
    }
}

#[async_trait(?Send)]
impl AgentNativeFork for ForkPeer {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        self.effects.borrow_mut().push(json!([
            "fork",
            request.chat_id,
            request.source.chat_id,
            request.provider_meta,
            options.unwrap().expected_scope,
        ]));
        use AgentIntegrationErrorCode as Code;
        let error = match self.mode.as_str() {
            "unsupported" => {
                AgentIntegrationError::new(Code::OPERATION_UNSUPPORTED, "unsupported", false, None)
            }
            "revision" => AgentIntegrationError::new(
                Code::SOURCE_REVISION_CHANGED,
                "source changed",
                true,
                None,
            ),
            "unavailable" => {
                AgentIntegrationError::new(Code::TRANSCRIPT_UNAVAILABLE, "unavailable", false, None)
            }
            "not-settled" | "source-missing" | "source-not-found" => AgentIntegrationError {
                code: Code::TRANSCRIPT_UNAVAILABLE,
                message: "unavailable".into(),
                retryable: true,
                details: Some(Opaque::from_value(json!({"nativeForkReason": self.mode}))),
            },
            "discard" | "stale-discard" | "local-seed" => {
                return Ok(AgentNativeForkOutcome::Materialized {
                    session: AgentEstablishedSession {
                        agent_session_id: "forked".into(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                });
            }
            _ => return Ok(AgentNativeForkOutcome::Unmaterialized),
        };
        Err(error.into())
    }

    async fn discard(
        &self,
        session: AgentEstablishedSession,
        _: CancellationToken,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        self.effects.borrow_mut().push(json!([
            "discard",
            session.agent_session_id,
            options.unwrap().expected_scope,
        ]));
        Ok(())
    }
}

impl AgentHistoryImport for ForkPeer {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        options: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        self.effects.borrow_mut().push(json!([
            "history",
            request.chat.chat_id,
            request.chat.agent_session_id,
            options.unwrap().expected_scope,
        ]));
        Box::pin(futures::stream::iter([Ok(vec![])]))
    }
}

struct ForkDirectory {
    executor: &'static str,
    integration: Rc<AgentIntegration>,
    online: bool,
    known: bool,
}

impl ExecutionIntegrationDirectory for ForkDirectory {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        assert_eq!(target.executor_id, self.executor);
        assert_eq!(target.agent_id, "test");
        if self.online {
            Ok(self.integration.clone())
        } else {
            Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Executor unavailable",
                503,
                true,
            )
            .into())
        }
    }

    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        (self.known && target.executor_id == self.executor && target.agent_id == "test")
            .then(|| self.integration.clone())
    }

    fn integrations_for(&self, _: &str) -> ExecutorResult<Vec<Rc<AgentIntegration>>> {
        unused()
    }

    fn is_ready(&self, executor: &str) -> bool {
        self.online && executor == self.executor
    }
}

fn failure(error: &(dyn Error + 'static)) -> Value {
    let domain = as_domain_error(error);
    let integration = as_agent_integration_error(error);
    json!({
        "code": domain.map(|error| error.code.as_str())
            .or_else(|| integration.map(|error| error.code.as_str())),
        "message": error.to_string(),
        "status": domain.map(|error| error.status),
        "retryable": domain.map(|error| error.retryable)
            .or_else(|| integration.map(|error| error.retryable)),
    })
}

async fn trace(mode: &str) -> ExecutionOperationResult<Value> {
    let root = tempfile::tempdir()?;
    let clock = Rc::new(ManualClock::new(60_123));
    let executor = if mode == "local-seed" {
        "local"
    } else {
        REMOTE
    };
    let peer = Rc::new(ForkPeer {
        mode: mode.into(),
        executor,
        scope_reads: Cell::default(),
        replaced: Cell::default(),
        effects: RefCell::default(),
    });
    let mut integration = Rc::into_inner(fixture_integration(None, None)).unwrap();
    integration.producers = peer.clone();
    if !matches!(
        mode,
        "no-facet" | "offline-known-no-facet" | "offline-unknown"
    ) {
        integration.forking = Some(peer.clone());
    }
    if mode == "local-seed" {
        integration.native_history_import = Some(peer.clone());
    }
    let directory = Rc::new(AgentDirectory::new(Rc::new(ForkDirectory {
        executor,
        integration: Rc::new(integration),
        online: !mode.starts_with("offline-"),
        known: matches!(mode, "offline-known-no-facet" | "offline-known-native"),
    })));
    ApiProviderAssignmentStore::initialize_fresh_workspace(root.path()).await?;
    let path = root.path().to_str().unwrap();
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            ApiProviderStore::open(path, clock.clone()).await?,
            ApiProviderAssignmentStore::open(path).await?,
            Rc::new(move |id| id == executor),
        ),
        Rc::new(|_, _| Ok(vec![])),
    ));
    let service = ScopedForkSessions {
        directory,
        endpoints,
        clock,
    };
    let source = parse_chat_id(&json!(CHAT))?;
    let target = parse_chat_id(&json!(TARGET))?;
    let mut row = NewChatRegistryEntry::new(
        source.clone(),
        "test".into(),
        "synthetic-model".into(),
        "/project".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
    .entry;
    row.executor_id = OptionalNullable::some(executor.into());
    row.agent_session_id = Some("source".into());
    row.agent_ownership_epoch = "owner".into();
    let provider_meta = Opaque::from_value(json!({"entryId": "point"}));
    let signal = CancellationToken::new();
    let result = service
        .fork_agent_session(ForkSessionRequest {
            expected_project_path: None,
            source: &row,
            source_chat_id: &source,
            target_chat_id: &target,
            point: (!matches!(mode, "whole" | "local-seed")).then_some(ForkSessionPoint {
                ordinal: u64::from(mode != "bad-ordinal"),
                at_user_input: false,
                provider_meta: (mode == "point").then_some(&provider_meta),
            }),
            prompted: false,
            prompted_tip_meta: None,
            signal: TranscriptReadSignal::new(&signal),
        })
        .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            return Ok(
                json!({ "error": failure(error.as_ref()), "effects": &*peer.effects.borrow() }),
            );
        }
    };
    let mut cleanup_error = None;
    let result = match result {
        None => Value::Null,
        Some(ForkedAgentSessionOutcome::Unmaterialized) => json!({"kind": "unmaterialized"}),
        Some(ForkedAgentSessionOutcome::OnStart { fork, .. }) => {
            json!({"kind": "onstart", "fork": fork})
        }
        Some(ForkedAgentSessionOutcome::Materialized { session, cleanup }) => {
            if mode == "local-seed" {
                let scope = peer.scope()?;
                assert_eq!(cleanup.scope, scope);
                let read = async || {
                    service
                        .read_history(ForkNativeHistoryInput {
                            target_chat_id: &target,
                            source_session: &row,
                            fork: &cleanup,
                            signal: TranscriptReadSignal::new(&signal),
                            preamble_evidence: &mut Vec::new(),
                        })
                        .await
                };
                assert!(read().await?.unwrap().is_empty());
                service.discard_forked_agent_session(&cleanup).await?;
                peer.replaced.set(true);
                for error in [
                    read().await.unwrap_err(),
                    service
                        .discard_forked_agent_session(&cleanup)
                        .await
                        .unwrap_err(),
                ] {
                    assert_eq!(failure(error.as_ref())["code"], "STALE_RESOURCE");
                }
                assert_eq!(
                    *peer.effects.borrow(),
                    [
                        json!(["fork", TARGET, CHAT, null, scope]),
                        json!(["history", TARGET, "forked", scope]),
                        json!(["discard", "forked", scope]),
                    ]
                );
                return Ok(json!(true));
            }
            if mode == "stale-discard" {
                peer.replaced.set(true);
            }
            cleanup_error = service
                .discard_forked_agent_session(&cleanup)
                .await
                .err()
                .map(|error| failure(error.as_ref()));
            json!({"kind": "materialized", "cleanup": cleanup, "session": session})
        }
    };
    Ok(
        json!({ "result": result, "cleanupError": cleanup_error, "effects": &*peer.effects.borrow() }),
    )
}

#[tokio::test]
async fn carries_the_captured_local_instance_through_native_seed_and_rollback() {
    assert_eq!(
        LocalSet::new()
            .run_until(trace("local-seed"))
            .await
            .unwrap(),
        true
    );
}

#[tokio::test]
async fn tlv5_l12_03_an_absent_native_fork_facet_does_not_invoke_the_provider() {
    let result = LocalSet::new().run_until(trace("no-facet")).await.unwrap();
    assert_eq!(
        result,
        json!({"result":null,"cleanupError":null,"effects":[]})
    );
}

#[test]
fn tlv5_fork_01_the_core_anchor_and_dispatch_do_not_read_provider_metadata() {
    let anchor = include_str!("../../../src/fork_chat.rs")
        .split_once("async fn native_fork_anchor")
        .unwrap()
        .1
        .split_once("fn validate_seed_receipt")
        .unwrap()
        .0;
    assert!(
        !anchor.contains("provider_meta"),
        "the core anchor must not interpret native position data"
    );
    let dispatch = include_str!("../../../src/runtime_router/fork.rs");
    let metadata = dispatch
        .split_once("provider_meta:")
        .unwrap()
        .1
        .split_once("}),")
        .unwrap()
        .0
        .split_whitespace()
        .collect::<String>();
    assert_eq!(
        metadata,
        "request.point.map(|point|{point.provider_meta.cloned().unwrap_or_else(||Opaque::from_value(json!({})))",
        "dispatch must preserve provider-owned metadata and distinguish an uncorrelated point from a tip"
    );
}

#[tokio::test]
async fn an_offline_known_integration_without_native_forking_needs_only_retained_controller_history()
 {
    LocalSet::new()
        .run_until(async {
            let fallback = trace("offline-known-no-facet").await.unwrap();
            assert_eq!(
                fallback,
                json!({"result":null,"cleanupError":null,"effects":[]})
            );
            let native = trace("offline-known-native").await.unwrap();
            assert_eq!(native["error"]["code"], "EXECUTOR_UNAVAILABLE");
            assert_eq!(native["effects"], json!([]));
        })
        .await;
}

#[tokio::test]
async fn an_offline_unknown_integration_cannot_fall_back_to_retained_controller_history() {
    let result = LocalSet::new()
        .run_until(trace("offline-unknown"))
        .await
        .unwrap();
    assert_eq!(result["error"]["code"], "EXECUTOR_UNAVAILABLE");
    assert_eq!(result["effects"], json!([]));
}

#[test]
fn fork_dispatch_and_cleanup_match_bun() {
    let local = LocalSet::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/runtime-fork"),
        |name, args| {
            if name != "runtimeForkTrace" {
                return Err(CaseError::unhandled(name));
            }
            let mode = text(name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            runtime
                .block_on(local.run_until(trace(mode)))
                .map_err(|error| CaseError::undeliverable(error.to_string()))
        },
    );
}
