use std::cell::Cell;

use garcon_agents_common::native_session::path_native_session::PathNativeSessionValue;
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    transcript_seed::{NativeSeedPlacement, NativeSeedReceiptInput, create_native_seed_receipt},
};
use garcon_interface::transcript::{AgentChatReference, AgentNativeSessionRef};
use indexmap::IndexMap;
use serde_json::json;

use super::*;

const SOURCE: &str = "11111111-1111-4111-8111-111111111111";
const TARGET: &str = "22222222-2222-4222-8222-222222222222";
const CHECKPOINT: &str = "33333333-3333-4333-8333-333333333333";
const TIP: &str = "44444444-4444-4444-8444-444444444444";

#[derive(Default)]
struct Fallback {
    calls: Cell<usize>,
}

#[async_trait(?Send)]
impl AgentNativeFork for Fallback {
    async fn fork(
        &self,
        _request: AgentNativeForkRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        self.calls.set(self.calls.get() + 1);
        Ok(AgentNativeForkOutcome::Unmaterialized)
    }

    async fn discard(
        &self,
        _session: AgentEstablishedSession,
        _signal: CancellationToken,
        _options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        Ok(())
    }
}

fn fixture() -> (ClaudeNativeForking, Rc<Fallback>, AgentNativeForkRequest) {
    let fallback = Rc::new(Fallback::default());
    let native_sessions = Rc::new(PathNativeSessionCodec::new("claude"));
    let settings = AgentSettingsEnvelope {
        owner_id: "claude".into(),
        schema_version: 1,
        values: json!({}).into(),
    };
    let project_path = "/synthetic/project".to_owned();
    let source = AgentChatReference {
        chat_id: "source-chat".into(),
        agent_id: "claude".into(),
        agent_session_id: Some(SOURCE.into()),
        project_path: project_path.clone(),
        model: "sonnet".into(),
        native_session: native_sessions.encode(PathNativeSessionValue {
            path: Some("/synthetic/unread/source.jsonl".into()),
            agent_session_id: Some(SOURCE.into()),
            model_endpoint_id: None,
        }),
        native_seed_receipt: Some(
            create_native_seed_receipt(NativeSeedReceiptInput {
                agent_session_id: SOURCE,
                placement: NativeSeedPlacement::UserPrefix,
                prefix: "synthetic carried context",
                format: None,
            })
            .unwrap(),
        ),
        carry_over_revision: String::new(),
        settings: settings.clone(),
    };
    let forking =
        ClaudeNativeForking::new(fallback.clone(), native_sessions, Rc::new(|| TARGET.into()));
    let request = AgentNativeForkRequest {
        chat_id: "target-chat".into(),
        expected_project_path: None,
        project_path,
        model: "sonnet".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        settings,
        endpoint: None,
        signal: CancellationToken::new(),
        source,
        at_user_input: false,
        provider_meta: None,
        prompted_tip_meta: None,
        prompted: true,
    };
    (forking, fallback, request)
}

fn endpoint(id: &str) -> AgentEndpointSelection {
    AgentEndpointSelection {
        proxy: Default::default(),
        api_provider_id: "synthetic-provider".into(),
        endpoint_id: id.into(),
        provider_label: "Synthetic".into(),
        protocol: ApiProtocol::AnthropicMessages,
        base_url: "https://synthetic.invalid".into(),
        model: "sonnet".into(),
        is_local: false,
        capabilities: None,
        headers: IndexMap::new(),
        credential: None,
    }
}

#[tokio::test]
async fn prompted_forks_pin_the_selected_checkpoint_and_retarget_seed_receipts() {
    for (point, tip, expected_checkpoint) in [
        (None, Some(json!({"entryId": TIP}).into()), TIP),
        (
            Some(json!({"entryId": CHECKPOINT}).into()),
            None,
            CHECKPOINT,
        ),
    ] {
        let (forking, fallback, mut request) = fixture();
        request.provider_meta = point;
        request.prompted_tip_meta = tip;
        let mut expected_receipt = request.source.native_seed_receipt.clone().unwrap();
        expected_receipt.agent_session_id = TARGET.into();
        let outcome = forking.fork(request, None).await.unwrap();
        let AgentNativeForkOutcome::OnStart { fork } = outcome else {
            panic!("expected an on-start native fork plan");
        };
        assert_eq!(fallback.calls.get(), 0);
        assert!(fork.get("nativeSeedReceipt").is_some());
        assert!(fork.get("path").is_none());
        let wire = serde_json::to_string(&fork).unwrap();
        let fork = Opaque::parse(&wire).unwrap();
        let plan = decode_native_fork_plan(&fork, "target-chat", None, false).unwrap();
        assert_eq!(plan.source_session_id, SOURCE);
        assert_eq!(plan.target_session_id, TARGET);
        assert_eq!(plan.checkpoint_entry_id, expected_checkpoint);
        assert_eq!(plan.native_seed_receipt, Some(expected_receipt));
    }
}

#[tokio::test]
async fn manual_and_unrepresentable_point_forks_keep_the_jsonl_path() {
    let (forking, fallback, request) = fixture();
    let mut requests = Vec::new();
    let mut manual = request.clone();
    manual.prompted = false;
    manual.provider_meta = Some(json!({"entryId": CHECKPOINT}).into());
    requests.push(manual);
    let mut user_point = request.clone();
    user_point.at_user_input = true;
    user_point.provider_meta = Some(json!({"entryId": CHECKPOINT}).into());
    requests.push(user_point);
    requests.push(request.clone());
    let mut invalid_tip = request.clone();
    invalid_tip.prompted_tip_meta = Some(json!({"entryId": "not-a-uuid"}).into());
    requests.push(invalid_tip);
    for metadata in [
        json!({}),
        json!({"entryId": "not-a-uuid"}),
        json!({"entryId": 42}),
    ] {
        let mut unrepresentable = request.clone();
        unrepresentable.provider_meta = Some(metadata.into());
        requests.push(unrepresentable);
    }
    for request in requests {
        assert!(matches!(
            forking.fork(request, None).await.unwrap(),
            AgentNativeForkOutcome::Unmaterialized
        ));
    }
    assert_eq!(fallback.calls.get(), 7);
}

#[tokio::test]
async fn mismatched_source_endpoint_cannot_select_a_native_start_plan() {
    let (forking, fallback, mut request) = fixture();
    request.source.native_session =
        request
            .source
            .native_session
            .as_ref()
            .map(|_| AgentNativeSessionRef {
                owner_id: "claude".into(),
                schema_version: 1,
                value: json!({
                    "path": "/synthetic/unread/source.jsonl",
                    "agentSessionId": SOURCE,
                    "modelEndpointId": "source-endpoint",
                })
                .into(),
            });
    request.endpoint = Some(endpoint("other-endpoint"));
    request.prompted_tip_meta = Some(json!({"entryId": TIP}).into());
    assert!(matches!(
        forking.fork(request, None).await.unwrap(),
        AgentNativeForkOutcome::Unmaterialized
    ));
    assert_eq!(fallback.calls.get(), 1);
}

#[test]
fn start_plan_validation_never_falls_back_to_fresh_source_or_injected_history() {
    let (_, _, request) = fixture();
    let value = Opaque::from_value(json!({
        "targetChatId": "target-chat",
        "sourceSessionId": SOURCE,
        "targetSessionId": TARGET,
        "checkpointEntryId": CHECKPOINT,
    }));
    for (chat, endpoint, carried) in [
        ("other-chat", None, false),
        ("target-chat", Some("other-endpoint"), false),
        ("target-chat", None, true),
    ] {
        let error = decode_native_fork_plan(&value, chat, endpoint, carried).unwrap_err();
        assert_eq!(
            error.downcast_ref::<AgentIntegrationError>().unwrap().code,
            AgentIntegrationErrorCode::INVALID_SETTINGS
        );
    }
    let mut source_receipt = value.as_value().clone();
    source_receipt["nativeSeedReceipt"] =
        serde_json::to_value(request.source.native_seed_receipt.as_ref()).unwrap();
    assert!(decode_native_fork_plan(&source_receipt.into(), "target-chat", None, false).is_err());
    let mut same_session = value.as_value().clone();
    same_session["targetSessionId"] = json!(SOURCE);
    assert!(decode_native_fork_plan(&same_session.into(), "target-chat", None, false).is_err());
    assert_eq!(
        request.source.native_seed_receipt.unwrap().agent_session_id,
        SOURCE
    );
}
