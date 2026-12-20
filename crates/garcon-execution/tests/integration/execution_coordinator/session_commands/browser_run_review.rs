use std::{cell::Cell, rc::Rc};

use crate::execution_coordinator::{ChatExecutionCoordinator, Ports, fixture, turn};
use garcon_base::reference_retention::ReferenceLease;
use garcon_chats::{
    registry_entry_codec::normalize_chat_registry_entry,
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    api_providers::ApiProtocol,
    chat_command_contracts::{AgentRunCommandRequest, AgentTurnCommandResponse, CommandStatus},
    chat_id::parse_chat_id,
    chat_modes::{PERMISSION_MODE_VALUES, PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    executors::AgentExecutionTarget,
    permission_review::{PermissionConfirmation, PermissionDestination, PermissionOperation},
};
use garcon_execution::{
    command_ledger::command_ledger_key, permission_review::PermissionReviewRequired,
    session_commands::SessionCommands, turn_terminal_settlement::AgentTurnSettlementOutcome,
    types::ExecutionOperationResult,
};
use garcon_interface::{domain_error::as_domain_error, integration::AgentIntegration};
use garcon_js::clock::ManualClock;
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use garcon_stores::api_providers::{
    access::ApiProviderAccess,
    assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver,
    store::{ApiProviderStore, UpdateApiProviderInput},
};
use serde_json::json;
use tokio::task::LocalSet;

use super::{CHAT, commands_with};

const LOCAL: &str = "local";
const PROVIDER: &str = "acme";

#[derive(Clone, Copy)]
struct Route {
    model: &'static str,
    provider: &'static str,
    endpoint: &'static str,
    protocol: &'static str,
}

const SAVED: Route = Route {
    model: "acme-code",
    provider: PROVIDER,
    endpoint: "acme_openai",
    protocol: "openai-compatible",
};
const SIBLING: Route = Route {
    model: "acme-claude",
    provider: PROVIDER,
    endpoint: "acme_anthropic",
    protocol: "anthropic-messages",
};
const UNASSIGNED: Route = Route {
    model: "option",
    provider: "remote_only",
    endpoint: "remote_anthropic",
    protocol: "anthropic-messages",
};

struct Directory {
    integration: Rc<AgentIntegration>,
    known: Cell<bool>,
    requires: Cell<usize>,
}

impl ExecutionIntegrationDirectory for Directory {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        self.requires.set(self.requires.get() + 1);
        Ok(self.integration.clone())
    }

    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        self.known.get().then(|| self.integration.clone())
    }

    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![self.integration.clone()])
    }

    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

struct Harness {
    _root: tempfile::TempDir,
    commands: Rc<SessionCommands>,
    queue: Rc<ChatExecutionCoordinator>,
    ports: Rc<Ports>,
    directory: Rc<Directory>,
    endpoints: Rc<ApiProviderEndpointResolver>,
    provider_store: Rc<ApiProviderStore>,
    assignments: Rc<ApiProviderAssignmentStore>,
}

impl Harness {
    async fn revoke(&self) {
        self.assignments
            .unassign(LOCAL.into(), PROVIDER.into(), None)
            .await
            .unwrap();
        assert!(!self.assignments.allows(LOCAL, PROVIDER).unwrap());
    }

    async fn submit(
        &self,
        input: AgentRunCommandRequest,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let chat_id = input.chat_id.clone();
        let commands = self.commands.clone();
        self.commands
            .support
            .with_chat_mutation_locks(std::slice::from_ref(&chat_id), move |deadline| async move {
                commands.submit_browser_run_locked(input, deadline).await
            })
            .await
    }

    async fn is_unaccepted(&self, request_id: &str) -> bool {
        self.commands
            .ledger
            .get_record(&command_ledger_key("agent-run", CHAT, request_id))
            .await
            .is_none()
    }

    async fn finish_turn(&self) {
        self.ports.launched.notified().await;
        self.queue
            .on_agent_turn_terminal(
                CHAT,
                Some(&turn("turn-command")),
                AgentTurnSettlementOutcome::Finished,
            )
            .await
            .unwrap();
        self.ports.released.notify_one();
        self.queue.wait_for_dispatches().await.unwrap();
    }

    fn runs(&self) -> usize {
        self.ports
            .effects
            .borrow()
            .iter()
            .filter(|effect| effect[0] == "run")
            .count()
    }
}

async fn harness(saved: PermissionMode, supported: &[PermissionMode]) -> Harness {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("api-providers.json"),
        include_bytes!(
            "../../../../../garcon-stores/tests/fixtures/api-provider-endpoint-resolver.json"
        ),
    )
    .unwrap();
    std::fs::write(
        root.path().join("api-provider-assignments.json"),
        json!({"version": 1, "revision": 0, "assignments": {(LOCAL): [PROVIDER]}}).to_string(),
    )
    .unwrap();
    let path = root.path().to_str().unwrap();
    let assignments = ApiProviderAssignmentStore::open(path).await.unwrap();
    assignments
        .bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))))
        .unwrap();
    let provider_store = ApiProviderStore::open(path, Rc::new(ManualClock::new(60_123)))
        .await
        .unwrap();
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            provider_store.clone(),
            assignments.clone(),
            Rc::new(|id| id == LOCAL),
        ),
        Rc::new(|_, _| {
            Ok(vec![
                ApiProtocol::OpenAiCompatible,
                ApiProtocol::AnthropicMessages,
            ])
        }),
    ));
    let mut integration =
        Rc::into_inner(crate::adoption_adapters::fixture_integration(None, None)).unwrap();
    integration.descriptor.supported_permission_modes = supported.to_vec();
    let directory = Rc::new(Directory {
        integration: Rc::new(integration),
        known: Cell::new(true),
        requires: Cell::new(0),
    });
    let (queue, ports) = fixture("receipt");
    let chats = ChatRegistry::open(root.path()).await.unwrap();
    let row = json!({
        "agentId": "test", "model": SAVED.model, "agentOwnershipEpoch": "owner",
        "projectPath": "/workspace", "permissionMode": saved,
        "apiProviderId": SAVED.provider, "modelEndpointId": SAVED.endpoint,
        "modelProtocol": SAVED.protocol,
        "agentSettingsById": {"test": {"ownerId": "test", "schemaVersion": 1, "values": {}}},
        "carryOverSegments": [], "carryOverMigrationQuarantine": null, "nativeSeedReceipt": null,
        "parentChatId": null, "lineage": null,
    });
    chats
        .add_chat(NewChatRegistryEntry {
            id: parse_chat_id(&json!(CHAT)).unwrap(),
            entry: normalize_chat_registry_entry(row.as_object().unwrap(), CHAT).unwrap(),
        })
        .unwrap();
    let commands = commands_with(
        root.path(),
        queue.clone(),
        chats,
        Rc::new(AgentDirectory::new(directory.clone())),
        endpoints.clone(),
        Rc::new(|_| Ok(())),
    )
    .await;
    Harness {
        _root: root,
        commands,
        queue,
        ports,
        directory,
        endpoints,
        provider_store,
        assignments,
    }
}

fn request(
    request_id: &str,
    modes: Option<(PermissionMode, ThinkingMode)>,
    route: Route,
) -> AgentRunCommandRequest {
    let mut body = json!({
        "chatId": CHAT, "transcriptViewId": "view-1", "command": "Synthetic browser prompt",
        "clientRequestId": request_id, "clientMessageId": format!("{request_id}-message"),
        "model": route.model, "apiProviderId": route.provider,
        "modelEndpointId": route.endpoint, "modelProtocol": route.protocol,
    });
    if let Some((permission, thinking)) = modes {
        body["permissionMode"] = json!(permission);
        body["thinkingMode"] = json!(thinking);
    }
    serde_json::from_value(body).unwrap()
}

fn refused(error: &(dyn std::error::Error + 'static), code: ErrorCode, status: u16) {
    let refusal = as_domain_error(error).unwrap();
    assert_eq!((refusal.code, refusal.status), (code, status));
}

fn challenge<'a>(error: &'a (dyn std::error::Error + 'static)) -> &'a PermissionReviewRequired {
    error
        .downcast_ref::<PermissionReviewRequired>()
        .expect("a permission review challenge")
}

#[tokio::test]
async fn browser_run_continuation_is_accepted_while_its_provider_is_unassigned() {
    LocalSet::new()
        .run_until(async {
            for (saved, requested) in [
                (PermissionMode::Default, PermissionMode::Default),
                (PermissionMode::ManualBypass, PermissionMode::ManualBypass),
                (PermissionMode::Plan, PermissionMode::Plan),
            ] {
                let harness = harness(saved, PERMISSION_MODE_VALUES).await;
                harness.revoke().await;
                let accepted = harness
                    .submit(request(
                        "resume-request",
                        Some((requested, ThinkingMode::None)),
                        SAVED,
                    ))
                    .await
                    .unwrap();
                assert_eq!(accepted.accepted.status, CommandStatus::Accepted);
                assert_eq!(accepted.accepted.turn_id, "turn-command");
                assert_eq!(harness.directory.requires.get(), 0);
                harness.finish_turn().await;
                assert!(harness.ports.dispatched_run_fence.get());
                assert_eq!(harness.runs(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn browser_run_widening_permissions_challenges_before_acceptance() {
    LocalSet::new()
        .run_until(async {
            for (saved, requested, route) in [
                (PermissionMode::Default, PermissionMode::ManualBypass, SAVED),
                (PermissionMode::Plan, PermissionMode::Default, SAVED),
                (
                    PermissionMode::ManualBypass,
                    PermissionMode::ManualBypass,
                    SIBLING,
                ),
            ] {
                let harness = harness(saved, PERMISSION_MODE_VALUES).await;
                let error = harness
                    .submit(request(
                        "widening-request",
                        Some((requested, ThinkingMode::None)),
                        route,
                    ))
                    .await
                    .unwrap_err();
                let review = &challenge(error.as_ref()).0.confirmation;
                assert_eq!(review.operation, PermissionOperation::Run);
                assert_eq!(review.request_id.as_deref(), Some("widening-request"));
                assert_eq!(review.source.permission_mode, saved);
                assert_eq!(review.target.permission_mode, requested);
                assert_eq!(
                    review.target.model_endpoint_id.as_deref(),
                    Some(route.endpoint)
                );
                assert_eq!(harness.directory.requires.get(), 1);
                assert!(harness.is_unaccepted("widening-request").await);
                assert!(harness.ports.effects.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn browser_run_switching_to_an_unassigned_provider_is_rejected_before_acceptance() {
    LocalSet::new()
        .run_until(async {
            for (saved, requested, route, revoked) in [
                (
                    PermissionMode::Default,
                    PermissionMode::ManualBypass,
                    UNASSIGNED,
                    false,
                ),
                (
                    PermissionMode::ManualBypass,
                    PermissionMode::ManualBypass,
                    UNASSIGNED,
                    false,
                ),
                (
                    PermissionMode::Default,
                    PermissionMode::ManualBypass,
                    SAVED,
                    true,
                ),
                (
                    PermissionMode::ManualBypass,
                    PermissionMode::ManualBypass,
                    SIBLING,
                    true,
                ),
            ] {
                let harness = harness(saved, PERMISSION_MODE_VALUES).await;
                if revoked {
                    harness.revoke().await;
                }
                let error = harness
                    .submit(request(
                        "routed-request",
                        Some((requested, ThinkingMode::None)),
                        route,
                    ))
                    .await
                    .unwrap_err();
                refused(error.as_ref(), ErrorCode::API_PROVIDER_UNAVAILABLE, 409);
                assert_eq!(harness.directory.requires.get(), 1);
                assert!(harness.is_unaccepted("routed-request").await);
                assert!(harness.ports.effects.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn browser_run_evidence_for_a_widening_attaches_the_dispatch_fence() {
    LocalSet::new()
        .run_until(async {
            let harness = harness(PermissionMode::Default, PERMISSION_MODE_VALUES).await;
            let widening = request(
                "approved-request",
                Some((PermissionMode::ManualBypass, ThinkingMode::None)),
                SAVED,
            );
            let confirmation =
                challenge(harness.submit(widening.clone()).await.unwrap_err().as_ref())
                    .0
                    .confirmation
                    .clone();
            let mut other_request = confirmation.clone();
            other_request.request_id = Some("other-request".into());
            let mut other_mode = confirmation.clone();
            other_mode.target.permission_mode = PermissionMode::BypassPermissions;
            for stale in [other_request, other_mode] {
                let error = harness
                    .submit(AgentRunCommandRequest {
                        permission_confirmation: Some(Box::new(stale)),
                        ..widening.clone()
                    })
                    .await
                    .unwrap_err();
                refused(error.as_ref(), ErrorCode::STALE_CHAT_OWNERSHIP, 409);
            }
            assert!(harness.is_unaccepted("approved-request").await);
            let accepted = harness
                .submit(AgentRunCommandRequest {
                    permission_confirmation: Some(Box::new(confirmation)),
                    ..widening
                })
                .await
                .unwrap();
            assert_eq!(accepted.accepted.status, CommandStatus::Accepted);
            harness.finish_turn().await;
            assert!(harness.ports.dispatched_run_fence.get());
            assert_eq!(harness.runs(), 1);
        })
        .await;
}

#[tokio::test]
async fn browser_run_evidence_for_a_continuation_attaches_the_dispatch_fence() {
    LocalSet::new()
        .run_until(async {
            let harness = harness(PermissionMode::Default, PERMISSION_MODE_VALUES).await;
            let destination = PermissionDestination {
                agent_id: "test".into(),
                executor_id: LOCAL.into(),
                project_path: "/workspace".into(),
                model: SAVED.model.into(),
                api_provider_id: Some(SAVED.provider.into()),
                model_endpoint_id: Some(SAVED.endpoint.into()),
                model_protocol: Some(ApiProtocol::OpenAiCompatible),
                provider_revision: harness.endpoints.stored_provider_revision(PROVIDER),
                permission_mode: PermissionMode::Default,
            };
            let evidenced = |request_id: &str| AgentRunCommandRequest {
                permission_confirmation: Some(Box::new(PermissionConfirmation {
                    operation: PermissionOperation::Run,
                    chat_id: CHAT.into(),
                    request_id: Some(request_id.into()),
                    agent_ownership_epoch: "owner".into(),
                    source: destination.clone(),
                    target: destination.clone(),
                })),
                ..request(
                    request_id,
                    Some((PermissionMode::Default, ThinkingMode::None)),
                    SAVED,
                )
            };
            let accepted = harness
                .submit(evidenced("evidenced-request"))
                .await
                .unwrap();
            assert_eq!(accepted.accepted.status, CommandStatus::Accepted);
            harness.finish_turn().await;
            assert!(harness.ports.dispatched_run_fence.get());

            harness.revoke().await;
            let error = harness
                .submit(evidenced("evidenced-revoked-request"))
                .await
                .unwrap_err();
            refused(error.as_ref(), ErrorCode::API_PROVIDER_UNAVAILABLE, 409);
            assert!(harness.is_unaccepted("evidenced-revoked-request").await);
            assert_eq!(harness.runs(), 1);
        })
        .await;
}

#[tokio::test]
async fn browser_run_continuation_refuses_an_unsupported_saved_permission_mode() {
    LocalSet::new()
        .run_until(async {
            let harness = harness(PermissionMode::ManualBypass, &[PermissionMode::Default]).await;
            harness.revoke().await;
            let error = harness
                .submit(request("inherited-request", None, SAVED))
                .await
                .unwrap_err();
            refused(error.as_ref(), ErrorCode::VALIDATION_FAILED, 422);
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().message,
                "Permission mode manualBypass is not supported by test"
            );
            assert_eq!(harness.directory.requires.get(), 0);
            assert!(harness.is_unaccepted("inherited-request").await);

            harness.directory.known.set(false);
            let accepted = harness
                .submit(request("unknown-request", None, SAVED))
                .await
                .unwrap();
            assert_eq!(accepted.accepted.status, CommandStatus::Accepted);
            harness.finish_turn().await;
            assert!(harness.ports.dispatched_run_fence.get());
            assert_eq!(harness.directory.requires.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn browser_continuation_refuses_redirected_projects_with_inherited_bypass() {
    LocalSet::new()
        .run_until(async {
            for mode in [
                PermissionMode::ManualBypass,
                PermissionMode::BypassPermissions,
            ] {
                let harness = harness(mode, PERMISSION_MODE_VALUES).await;
                harness
                    .ports
                    .resolved_project
                    .replace(Some("/redirected".into()));
                let error = harness
                    .submit(request("redirect", None, SAVED))
                    .await
                    .unwrap_err();
                refused(error.as_ref(), ErrorCode::STALE_CHAT_OWNERSHIP, 409);
                assert_eq!(harness.runs(), 0);
                assert_eq!(harness.directory.requires.get(), 0);
            }
        })
        .await;
}

#[tokio::test]
async fn browser_continuation_refuses_provider_edits_during_project_inspection() {
    LocalSet::new()
        .run_until(async {
            let harness = harness(PermissionMode::ManualBypass, PERMISSION_MODE_VALUES).await;
            harness.ports.hold_project_check.set(true);
            let edit = async {
                harness.ports.checking_project.notified().await;
                let revision = harness
                    .endpoints
                    .stored_provider_revision(PROVIDER)
                    .unwrap();
                let updated = harness
                    .provider_store
                    .update_api_provider(
                        PROVIDER.into(),
                        UpdateApiProviderInput {
                            label: Some("Changed provider".into()),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                assert!(updated.revision > revision);
                harness.ports.project_checked.notify_one();
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                tokio::join!(harness.submit(request("edit-provider", None, SAVED)), edit)
            })
            .await
            .unwrap();
            refused(
                result.unwrap_err().as_ref(),
                ErrorCode::STALE_CHAT_OWNERSHIP,
                409,
            );
            assert_eq!(harness.runs(), 0);
            assert_eq!(harness.directory.requires.get(), 0);
        })
        .await;
}
