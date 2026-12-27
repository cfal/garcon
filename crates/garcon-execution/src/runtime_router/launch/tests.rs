use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use garcon_interface::execution::{AgentExecutionSubmission, WorkflowInputJson};

use super::with_workflow_input;

fn submission() -> Box<AgentExecutionSubmission> {
    Box::new(AgentExecutionSubmission {
        client_message_id: Some("synthetic-input".into()),
        timestamp: "2026-01-01T00:00:00.000Z".into(),
        presentation: None,
        question_reply: None,
        workflow_input_json: None,
    })
}

fn record() -> WorkflowInputJson {
    WorkflowInputJson::parse(r#"{"topic":"synthetic"}"#).unwrap()
}

#[test]
fn attaches_workflow_input_to_the_submitted_literal_command() {
    let attached = with_workflow_input(Some(submission()), Some(record()))
        .unwrap()
        .unwrap();
    assert_eq!(attached.workflow_input_json, Some(record()));
    assert_eq!(
        attached.client_message_id.as_deref(),
        Some("synthetic-input")
    );
}

#[test]
fn leaves_ordinary_starts_unchanged() {
    assert_eq!(
        with_workflow_input(Some(submission()), None).unwrap(),
        Some(submission())
    );
    assert_eq!(with_workflow_input(None, None).unwrap(), None);
}

#[test]
fn deferred_fork_plans_cannot_escape_into_another_turn_kind() {
    let source = garcon_chats::store::NewChatRegistryEntry::new(
        garcon_contract::chat_id::ChatId::parse_str("1795810498301000").unwrap(),
        "test".into(),
        "model".into(),
        "/fixture".into(),
        garcon_contract::preambles::ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
    .entry;
    let options = super::RunAgentTurnOptions {
        command_type: Some(crate::turn_identity::TurnCommandType::AgentRun),
        native_fork: Some(crate::session_types::NativeForkTurnPlan::new(
            crate::command_ledger::DeferredNativeFork {
                fork: serde_json::json!({"source":"source-session"}).into(),
                scope: garcon_interface::resources::AgentResourceScope {
                    executor_id: "local".into(),
                    instance_id: "original".into(),
                    integration_id: "test".into(),
                },
                source: crate::command_ledger::DeferredForkSourceAffinity::from_chat(&source),
                source_view_id: "source-view".into(),
                source_ordinal: 1,
                whole: true,
            },
            std::rc::Rc::new(|_| Ok(())),
        )),
        ..Default::default()
    };
    let error = super::RegisteredTurnRunner::assert_admission(&options).unwrap_err();
    assert_eq!(
        error.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::STALE_CHAT_OWNERSHIP
    );
    let binding = |instance: &str| {
        garcon_interface::resources::create_agent_resource_ref(
            garcon_interface::resources::AgentResourceScope {
                executor_id: "local".into(),
                instance_id: instance.into(),
                integration_id: "test".into(),
            },
            garcon_interface::resources::AgentProducerBindingKind::Producer,
            || "binding".into(),
        )
    };
    super::assert_deferred_fork_binding(&options, &binding("original")).unwrap();
    let error = super::assert_deferred_fork_binding(&options, &binding("replacement")).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<garcon_interface::errors::AgentCallError>()
            .unwrap()
            .code,
        garcon_interface::errors::AgentIntegrationErrorCode::STALE_RESOURCE
    );
}

#[test]
fn refuses_workflow_input_without_a_submission_to_carry_it() {
    let error = with_workflow_input(None, Some(record())).unwrap_err();
    let error = error.downcast_ref::<DomainError>().unwrap();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert_eq!(error.status, 400);
}

#[tokio::test]
async fn prompted_dispatch_follows_the_registered_child_after_parent_edits() {
    use super::{RegisteredTurnRunner, RunAgentTurnOptions};
    use crate::{
        fork_chat::{
            ForkChatInput, ForkFidelity,
            tests::{ForkMode, TARGET, fixture},
        },
        fork_commands::ForkDispatchFence,
        types::UserInputAdmissionOptions,
    };
    use garcon_chats::store::ChatRegistryPatch;
    use garcon_contract::{
        chat_command_contracts::ForkSourceExpectation, chat_id::ChatId, chat_modes::PermissionMode,
    };
    use garcon_ledger::store::TranscriptReadSignal;
    use tokio_util::sync::CancellationToken;

    tokio::task::LocalSet::new()
        .run_until(async {
            for mode in [ForkMode::Native, ForkMode::Unsupported] {
                let root = tempfile::tempdir().unwrap();
                let (fork, _, source) = fixture(root.path(), mode, true).await;
                let target = ChatId::parse_str(TARGET).unwrap();
                let expected = ForkSourceExpectation {
                    agent_id: source.entry.agent_id.clone(),
                    agent_ownership_epoch: source.entry.agent_ownership_epoch.clone(),
                    transcript_view_id: "source-view".into(),
                    executor_id: "local".into(),
                    project_path: source.entry.project_path.clone(),
                    permission_mode: source.entry.permission_mode,
                    model: source.entry.model.clone(),
                    api_provider_id: None,
                    model_endpoint_id: None,
                    model_protocol: None,
                    provider_revision: None,
                };
                let guard = ForkDispatchFence::for_child(
                    &fork,
                    source.id.clone(),
                    target.clone(),
                    source.entry.clone(),
                    expected,
                    |_, _| Ok(()),
                );
                let options = RunAgentTurnOptions {
                    fork_dispatch_fence: Some(guard.clone()),
                    ..Default::default()
                };
                let admission = UserInputAdmissionOptions::from_run_options(&options, None);
                assert!(guard.check().is_err());
                let cancel = CancellationToken::new();
                let child = fork
                    .create(ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &target,
                        signal: TranscriptReadSignal::new(&cancel),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: true,
                        },
                    })
                    .await
                    .unwrap();
                guard.bind(child.binding.clone()).unwrap();
                let change = ChatRegistryPatch {
                    permission_mode: Some(PermissionMode::BypassPermissions),
                    ..Default::default()
                };
                fork.registry
                    .update_chat(&source.id, change.clone())
                    .unwrap();
                let admitted = admission.fork_dispatch_fence.unwrap();
                admitted.check().unwrap();
                RegisteredTurnRunner::assert_dispatch_admission(&options).unwrap();
                fork.registry.update_chat(&target, change).unwrap();
                assert_eq!(admitted.check().unwrap_err().status, 409);
                let error = RegisteredTurnRunner::assert_dispatch_admission(&options).unwrap_err();
                assert_eq!(
                    error.downcast_ref::<DomainError>().unwrap().code,
                    ErrorCode::STALE_TRANSCRIPT_VIEW
                );
                child.rollback().await.unwrap();
            }
        })
        .await;
}

mod browser_run {
    use std::{cell::RefCell, rc::Rc};

    use garcon_contract::{
        api_providers::ApiProtocol, chat_modes::PermissionMode, error_codes::ErrorCode,
    };
    use garcon_interface::domain_error::DomainError;

    use super::super::{RegisteredTurnRunner, RunAgentTurnOptions};
    use crate::{
        selection_snapshot::{SelectionDestination, SelectionSnapshot},
        session_commands::RunDispatchFence,
        types::UserInputAdmissionOptions,
    };

    fn pinned() -> SelectionSnapshot {
        let target = SelectionDestination {
            agent_id: "test".into(),
            executor_id: "local".into(),
            project_path: "/project".into(),
            model: "model".into(),
            api_provider_id: Some("profile".into()),
            model_endpoint_id: Some("endpoint".into()),
            model_protocol: Some(ApiProtocol::OpenAiCompatible),
            provider_revision: Some(7),
            permission_mode: PermissionMode::ManualBypass,
        };
        SelectionSnapshot {
            chat_id: "1783725900000000".into(),
            request_id: Some("request".into()),
            agent_ownership_epoch: "original".into(),
            source: SelectionDestination {
                permission_mode: PermissionMode::Default,
                ..target.clone()
            },
            target,
        }
    }

    fn launch_fixture() -> (
        SelectionSnapshot,
        garcon_chats::registry_contracts::ChatRegistryEntry,
        garcon_stores::api_providers::endpoint_resolver::ResolvedModelSelection,
    ) {
        use garcon_chats::store::NewChatRegistryEntry;
        use garcon_contract::{
            agent_execution::{
                AgentCredentialReference, AgentCredentialReferenceKind, AgentEndpointSelection,
            },
            chat_id::ChatId,
            preambles::ChatPreambleSelection,
            trimmed_string::NonEmptyTrimmedString,
        };
        use garcon_stores::api_providers::endpoint_resolver::ResolvedModelSelection;

        let snapshot = pinned();
        let mut chat = NewChatRegistryEntry::new(
            ChatId::parse_str(&snapshot.chat_id).unwrap(),
            snapshot.source.agent_id.clone(),
            snapshot.source.model.clone(),
            snapshot.source.project_path.clone(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry;
        chat.agent_ownership_epoch = snapshot.agent_ownership_epoch.clone();
        chat.permission_mode = snapshot.source.permission_mode;
        chat.api_provider_id = NonEmptyTrimmedString::new("profile");
        chat.model_endpoint_id = NonEmptyTrimmedString::new("endpoint");
        chat.model_protocol = snapshot.source.model_protocol;
        let previous = ResolvedModelSelection {
            model: chat.model.clone(),
            api_provider_id: snapshot.source.api_provider_id.clone(),
            endpoint_id: snapshot.source.model_endpoint_id.clone(),
            protocol: chat.model_protocol,
            is_local: false,
            executor_id: Some("local".into()),
            endpoint: Some(AgentEndpointSelection {
                proxy: Default::default(),
                api_provider_id: "profile".into(),
                endpoint_id: "endpoint".into(),
                provider_label: "fixture".into(),
                protocol: ApiProtocol::OpenAiCompatible,
                base_url: "https://example.invalid".into(),
                model: chat.model.clone(),
                is_local: false,
                capabilities: None,
                headers: Default::default(),
                credential: Some(AgentCredentialReference {
                    kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                    api_provider_id: "profile".into(),
                    endpoint_id: "endpoint".into(),
                    revision: 7,
                }),
            }),
        };
        (snapshot, chat, previous)
    }

    #[tokio::test]
    async fn managed_launch_rejects_endpoint_edits_between_approval_and_resolution() {
        use super::super::resolve_execution_selection;
        use garcon_contract::trimmed_string::NonEmptyTrimmedString;
        use garcon_stores::api_providers::store::{
            UpdateApiProviderEndpointInput, UpdateApiProviderInput,
        };

        tokio::task::LocalSet::new()
            .run_until(async {
                let (_root, resolver, store) = crate::execution_planning::tests::fixture().await;
                let (_, mut chat, _) = launch_fixture();
                chat.model = "acme-code".into();
                chat.api_provider_id = NonEmptyTrimmedString::new("acme");
                chat.model_endpoint_id = NonEmptyTrimmedString::new("acme_openai");
                let resolve = |options: &RunAgentTurnOptions| {
                    resolve_execution_selection(&resolver, "1783725900000000", &chat, options)
                };
                let ordinary = RunAgentTurnOptions::default();
                let approved = resolve(&ordinary).unwrap().endpoint.unwrap();
                let options = RunAgentTurnOptions {
                    approved_endpoint: Some(approved.credential.unwrap()),
                    ..Default::default()
                };
                resolve(&options).unwrap();
                let changed = format!("{}/changed", approved.base_url);
                let revision = store.get_api_provider("acme").unwrap().unwrap().revision;
                store
                    .update_api_provider(
                        "acme".into(),
                        UpdateApiProviderInput {
                            revision: Some(revision),
                            endpoint: Some(UpdateApiProviderEndpointInput {
                                id: Some("acme_openai".into()),
                                base_url: Some(changed.clone()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    resolve(&ordinary).unwrap().endpoint.unwrap().base_url,
                    changed
                );
                let error = resolve(&options).unwrap_err();
                assert_eq!(
                    error.downcast_ref::<DomainError>().unwrap().code,
                    ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED
                );
            })
            .await;
    }

    #[test]
    fn continuation_checks_project_mode_live_state_and_both_credential_revisions() {
        use crate::session_commands::run_dispatch::Continuation;
        use std::cell::Cell;

        let (snapshot, chat, selection) = launch_fixture();
        let live = Rc::new(Cell::new(true));
        let valid = live.clone();
        let guard = RunDispatchFence::continuation(
            Continuation {
                chat_id: snapshot.chat_id.clone(),
                request_id: "request".into(),
                agent_ownership_epoch: snapshot.agent_ownership_epoch,
                source: snapshot.source,
                target_api_provider_id: selection.api_provider_id.clone(),
                target_model_endpoint_id: selection.endpoint_id.clone(),
                target_provider_revision: Some(7),
                target_permission_mode: chat.permission_mode,
            },
            move |_| {
                if valid.get() {
                    Ok(())
                } else {
                    Err(DomainError::new(
                        ErrorCode::STALE_CHAT_OWNERSHIP,
                        "Changed",
                        409,
                        false,
                    ))
                }
            },
        );
        let options = RunAgentTurnOptions {
            client_request_id: snapshot.request_id,
            model: Some("endpoint:model".into()),
            ..Default::default()
        };
        let launch =
            |previous, next| guard.check_launch(&snapshot.chat_id, &chat, &options, previous, next);
        guard.check_project("/project").unwrap();
        guard.check_mode(chat.permission_mode).unwrap();
        guard.check().unwrap();
        launch(&selection, &selection).unwrap();
        let mut changed = selection.clone();
        changed
            .endpoint
            .as_mut()
            .unwrap()
            .credential
            .as_mut()
            .unwrap()
            .revision = 8;
        for result in [
            guard.check_project("/redirected"),
            guard.check_mode(PermissionMode::ManualBypass),
            launch(&changed, &selection),
            launch(&selection, &changed),
        ] {
            assert_eq!(result.unwrap_err().code, ErrorCode::STALE_CHAT_OWNERSHIP);
        }
        live.set(false);
        for result in [
            guard.check(),
            guard.check_project("/project"),
            launch(&selection, &selection),
        ] {
            assert_eq!(result.unwrap_err().code, ErrorCode::STALE_CHAT_OWNERSHIP);
        }
    }

    #[test]
    fn launch_checks_the_resolved_credential_revision_even_when_route_ids_are_unchanged() {
        let (snapshot, chat, previous) = launch_fixture();
        let guard = RunDispatchFence::direct(snapshot.clone(), || Ok(pinned()));
        let options = RunAgentTurnOptions {
            client_request_id: snapshot.request_id.clone(),
            permission_mode: Some(snapshot.target.permission_mode),
            ..Default::default()
        };
        let mut next = previous.clone();
        guard
            .check_launch(&snapshot.chat_id, &chat, &options, &previous, &next)
            .unwrap();
        next.endpoint
            .as_mut()
            .unwrap()
            .credential
            .as_mut()
            .unwrap()
            .revision = 8;
        assert_eq!(
            guard
                .check_launch(&snapshot.chat_id, &chat, &options, &previous, &next)
                .unwrap_err()
                .code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
    }

    #[test]
    fn direct_run_rechecks_the_pinned_revision_after_project_resolution_and_before_dispatch() {
        let live = Rc::new(RefCell::new(pinned()));
        let read = live.clone();
        let guard = RunDispatchFence::direct(pinned(), move || Ok(read.borrow().clone()));
        let options = RunAgentTurnOptions {
            run_dispatch_fence: Some(guard.clone()),
            ..Default::default()
        };
        let admission = UserInputAdmissionOptions::from_run_options(&options, None);
        let commit = admission.run_dispatch_fence.unwrap();
        guard.check_project("/project").unwrap();
        assert!(guard.check_project("/other").is_err());
        guard.check_mode(PermissionMode::ManualBypass).unwrap();
        assert!(guard.check_mode(PermissionMode::Default).is_err());
        commit.check().unwrap();
        RegisteredTurnRunner::assert_dispatch_admission(&options).unwrap();
        live.borrow_mut().target.provider_revision = Some(8);
        assert_eq!(
            guard.check_project("/project").unwrap_err().code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
        assert!(commit.check().is_err());
        let error = RegisteredTurnRunner::assert_dispatch_admission(&options).unwrap_err();
        assert_eq!(
            error.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
        *live.borrow_mut() = pinned();
        live.borrow_mut().source.provider_revision = Some(8);
        assert!(commit.check().is_err());
    }

    #[test]
    fn switched_run_requires_the_decided_epoch_and_original_target_after_admission() {
        let mut decision = pinned();
        decision.source.executor_id = "previous".into();
        let mut installed = decision.clone();
        installed.source = decision.target.clone();
        installed.agent_ownership_epoch = "installed".into();
        let live = Rc::new(RefCell::new(installed));
        let read = live.clone();
        let guard = RunDispatchFence::handoff(decision, move || Ok(read.borrow().clone()));
        let options = RunAgentTurnOptions {
            run_dispatch_fence: Some(guard.clone()),
            ..Default::default()
        };
        let admission = UserInputAdmissionOptions::from_run_options(&options, None);
        let commit = admission.run_dispatch_fence.unwrap();
        assert!(commit.check().is_err());
        guard.bind_epoch("installed");
        guard.check_project("/project").unwrap();
        commit.check().unwrap();
        RegisteredTurnRunner::assert_dispatch_admission(&options).unwrap();
        live.borrow_mut().agent_ownership_epoch = "replacement".into();
        assert!(commit.check().is_err());
        live.borrow_mut().agent_ownership_epoch = "installed".into();
        live.borrow_mut().source.provider_revision = Some(8);
        live.borrow_mut().target.provider_revision = Some(8);
        assert!(guard.check_project("/project").is_err());
        assert!(commit.check().is_err());
        assert!(RegisteredTurnRunner::assert_dispatch_admission(&options).is_err());
    }
}
