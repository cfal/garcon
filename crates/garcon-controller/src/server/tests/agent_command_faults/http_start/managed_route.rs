use super::*;
use garcon_chats::store::ChatRegistryPatch;
use garcon_contract::{
    agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind},
    api_providers::ApiProtocol,
    start_selection::ResolvedModelSelection,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::managed_operation::{
    ManagedCheckpoint, ManagedForkPermissionPolicy, ManagedForkSettings, ManagedPointFork,
    ManagedTurnKey,
};
use garcon_stores::workflows::records::CheckpointRoute;
use http_settings::{ASTRA, ENDPOINT, PROFILE, PROFILE_REVISION};

const TURN: &str = "managed-route-turn";

fn approved_fence() -> ManagedAttemptFence {
    ManagedAttemptFence::new().with_approved_endpoint(AgentCredentialReference {
        kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
        api_provider_id: PROFILE.into(),
        endpoint_id: ENDPOINT.into(),
        revision: PROFILE_REVISION,
    })
}

async fn edit_endpoint(f: &Fixture, entered: oneshot::Receiver<()>, release: oneshot::Sender<()>) {
    entered.await.unwrap();
    let (status, body) = http_runs::request_json_at(
        &f.controller, "PUT", &format!("/api-providers?id={PROFILE}"),
        &json!({"revision": PROFILE_REVISION, "endpoint": {"id": ENDPOINT, "baseUrl":"https://changed.example.invalid/v1"}}),
    ).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["revision"], PROFILE_REVISION + 1);
    release.send(()).unwrap();
}

async fn check_refusal(f: &Fixture, submit: impl Future<Output = ()>) {
    let failures = Rc::new(std::cell::RefCell::new(Vec::new()));
    let _subscription = f.execution().on_direct_dispatch_failed({
        let failures = failures.clone();
        move |chat, turn, _, failure| {
            if chat == CHILD && turn.turn_id.as_deref() == Some(TURN) {
                failures.borrow_mut().push(failure.code.clone());
            }
            Ok(())
        }
    });
    timeout(WAIT, async {
        submit.await;
        f.execution().wait_for_dispatches().await.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(
        failures.borrow().as_slice(),
        [ErrorCode::API_PROVIDER_CONFIGURATION_CHANGED.as_str()]
    );
    assert_eq!(f.provider.start_count.get(), 0);
    assert!(f.provider.resumed.borrow().is_empty());
}

#[tokio::test]
async fn managed_start_refuses_a_provider_edited_after_approval() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(false, http_settings::persistent_provider()).await;
            let mut body = f.start_input();
            body["model"] = json!(ASTRA);
            body["apiProviderId"] = json!(PROFILE);
            body["modelEndpointId"] = json!(ENDPOINT);
            body["modelProtocol"] = json!("openai-compatible");
            let mut input: garcon_execution::start_commands::ChatStartInput =
                garcon_contract::strict_json::decode::<StartChatCommandRequest>(&body)
                    .unwrap()
                    .into();
            input.origin = ChatStartOrigin::Scheduled;
            let request = ManagedChatStart {
                approved_project_path: input.project_path.clone(),
                script_profile: Default::default(),
                script_permissions: None,
                input,
                turn_id: TURN.into(),
                kind: ManagedStartKind::Agent,
                fence: approved_fence(),
            };
            let (entered, inspecting) = oneshot::channel();
            let (release, held) = oneshot::channel();
            f.provider.project_barrier.set(Some((entered, held)));
            check_refusal(&f, async {
                let commands = &f.controller.chats().execution.start_commands;
                let (result, ()) = tokio::join!(
                    commands.submit_managed_start(request),
                    edit_endpoint(&f, inspecting, release)
                );
                result.unwrap_err();
            })
            .await;
            f.assert_child_not_created(CHILD);
            f.close().await;
        })
        .await;
}

fn point_fork(f: &Fixture) -> ManagedPointFork {
    let registry = f.controller.chats().registry();
    registry
        .update_chat(
            CHAT,
            ChatRegistryPatch {
                model: Some(ASTRA.into()),
                api_provider_id: Some(NonEmptyTrimmedString::new(PROFILE)),
                model_endpoint_id: Some(NonEmptyTrimmedString::new(ENDPOINT)),
                model_protocol: Some(Some(ApiProtocol::OpenAiCompatible)),
                ..Default::default()
            },
        )
        .unwrap();
    f.publish("Synthetic fork source");
    let source = registry.get_chat(CHAT).unwrap();
    let watermark = f.watermark(CHAT).unwrap();
    let selection = ResolvedModelSelection {
        model: ASTRA.into(),
        api_provider_id: Some(PROFILE.into()),
        model_endpoint_id: Some(ENDPOINT.into()),
        model_protocol: Some(ApiProtocol::OpenAiCompatible),
    };
    ManagedPointFork {
        checkpoint: ManagedCheckpoint {
            route: Box::new(CheckpointRoute {
                agent_id: AGENT.into(),
                selection: selection.clone(),
            }),
            source: ManagedTurnKey {
                chat_id: ChatId::parse_str(CHAT).unwrap(),
                turn_id: "source-turn".into(),
            },
            transcript_view_id: watermark.view_id.as_str().into(),
            ordinal: watermark.ordinal,
            anchor_ordinal: watermark.ordinal,
            agent_ownership_epoch: source.agent_ownership_epoch,
        },
        child_agent_id: AGENT.into(),
        permission_policy: ManagedForkPermissionPolicy::SourceCeiling,
        script_profile: Default::default(),
        script_permissions: None,
        executor_id: "local".into(),
        project_path: source.project_path.clone(),
        requested_project_path: source.project_path,
        chat_id: ChatId::parse_str(CHILD).unwrap(),
        client_request_id: "managed-fork-request".into(),
        client_message_id: "managed-fork-message".into(),
        turn_id: TURN.into(),
        command: "Continue the synthetic fork".into(),
        settings: ManagedForkSettings {
            permission_mode: Some(source.permission_mode),
            thinking_mode: None,
            agent_settings: None,
            model: Some(selection.model),
            routing: garcon_contract::chat_command_contracts::CommandRoutingOverrides {
                api_provider_id: selection.api_provider_id.into(),
                model_endpoint_id: selection.model_endpoint_id.into(),
                model_protocol: selection.model_protocol.into(),
            },
        },
        fence: approved_fence(),
    }
}

#[tokio::test]
async fn managed_fork_refuses_a_provider_edited_during_native_copy() {
    LocalSet::new()
        .run_until(async {
            let provider = http_settings::persistent_provider();
            provider.forking_enabled.set(true);
            let (entered, copying) = oneshot::channel();
            let (release, held) = oneshot::channel();
            provider
                .materialized_fork_barrier
                .set(Some((entered, held)));
            let f = Fixture::open_using(true, provider).await;
            let request = point_fork(&f);
            check_refusal(&f, async {
                let fork = &f.controller.chats().fork_handoff.fork;
                let (accepted, ()) = tokio::join!(
                    fork.submit_managed_point_fork_run(request),
                    edit_endpoint(&f, copying, release)
                );
                assert_eq!(accepted.unwrap().accepted.turn_id, TURN);
            })
            .await;
            {
                let copies = f.provider.forks.borrow();
                let [copy] = copies.as_slice() else {
                    panic!("expected one native copy");
                };
                let endpoint = copy.endpoint.as_ref().unwrap();
                assert_eq!(
                    endpoint.credential.as_ref().unwrap().revision,
                    PROFILE_REVISION
                );
            }
            f.close().await;
        })
        .await;
}
