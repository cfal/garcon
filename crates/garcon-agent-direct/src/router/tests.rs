use super::*;
use crate::test_runtime::{
    Capture, SESSION_ID, endpoint, execution_request, native_session, router,
};
use crate::{openai_compatible_chat_runtime::headers, session_store::tests::Fixture};
use garcon_contract::chat_modes::ThinkingMode;

fn family(fixture: &Fixture) -> DirectRuntimeFamilyOptions {
    DirectRuntimeFamilyOptions {
        runtime_label: "Synthetic".into(),
        sessions: fixture.store.clone(),
    }
}

#[test]
fn omits_authorization_for_blank_key_direct_endpoints() {
    let fixture = Fixture::new();
    let mut selected = endpoint("openai");
    selected.credential = Some(String::new());
    let config = family(&fixture).http(&selected);
    let headers = headers(config.credential.as_deref()).unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers["content-type"], "application/json");
    assert!(!headers.contains_key("authorization"));
}

#[test]
fn uses_the_resolved_endpoint_credential_without_retaining_provider_records() {
    let fixture = Fixture::new();
    let mut selected = endpoint("openai");
    selected.credential = Some("synthetic-resolved-credential".into());
    let config = family(&fixture).http(&selected);
    selected.credential = Some("other-credential".into());
    assert_eq!(
        config.credential.as_deref(),
        Some("synthetic-resolved-credential")
    );
    let headers = headers(config.credential.as_deref()).unwrap();
    assert_eq!(headers.len(), 2);
    assert_eq!(
        headers["authorization"],
        "Bearer synthetic-resolved-credential"
    );
    assert_eq!(headers["content-type"], "application/json");
}

#[test]
fn uses_the_selected_direct_responses_endpoint() {
    let fixture = Fixture::new();
    let mut selected = endpoint("responses-endpoint");
    selected.selection.base_url = "https://provider.invalid/v1".into();
    selected.selection.model = "responses-model".into();
    let config = family(&fixture).responses(&selected);
    assert_eq!(config.endpoint.base_url, "https://provider.invalid/v1");
    assert_eq!(config.endpoint.default_model, "responses-model");
    assert_eq!(config.endpoint_id, "responses-endpoint");
    assert_eq!(
        config.endpoint_fingerprint,
        direct_endpoint_fingerprint(&selected)
    );
}

#[test]
fn changes_checkpoint_compatibility_across_routes_headers_and_credentials() {
    let configured = || {
        let mut selected = endpoint("responses");
        selected
            .selection
            .headers
            .insert("X-Route".into(), "one".into());
        selected.credential = Some("synthetic-secret-one".into());
        selected
    };
    let original = configured();
    let mut other_proxy = configured();
    other_proxy.selection.proxy = garcon_contract::provider_proxy::ProviderProxyPolicy::Direct;
    assert_eq!(
        direct_endpoint_fingerprint(&original),
        direct_endpoint_fingerprint(&other_proxy)
    );
    let mut other_route = configured();
    other_route.selection.base_url = "https://other.invalid/v1".into();
    let mut other_header = configured();
    other_header
        .selection
        .headers
        .insert("X-Route".into(), "two".into());
    let mut other_credential = configured();
    other_credential.credential = Some("synthetic-secret-two".into());
    let fingerprints: std::collections::HashSet<_> =
        [&original, &other_route, &other_header, &other_credential]
            .into_iter()
            .map(direct_endpoint_fingerprint)
            .collect();
    assert_eq!(fingerprints.len(), 4);
    assert!(fingerprints.iter().all(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }));
    assert!(
        fingerprints
            .iter()
            .all(|digest| !digest.contains("synthetic-secret"))
    );
}

#[test]
fn uses_the_selected_endpoint_credentials() {
    let fixture = Fixture::new();
    let mut selected = endpoint("anthropic");
    selected.selection.protocol = ApiProtocol::AnthropicMessages;
    selected.selection.base_url = "https://anthropic-provider.invalid".into();
    selected.selection.model = "anthropic-model".into();
    selected.credential = Some("synthetic-anthropic-key".into());
    let config = family(&fixture).anthropic(&selected);
    assert_eq!(
        config.endpoint.credential.as_deref(),
        Some("synthetic-anthropic-key")
    );
    assert_eq!(
        config.endpoint.base_url,
        "https://anthropic-provider.invalid"
    );
    assert_eq!(config.endpoint.default_model, "anthropic-model");
}

fn start_request(endpoint: DirectEndpointRuntime) -> DirectStartRequest {
    DirectStartRequest {
        execution: execution_request(endpoint),
        on_session_activated: None,
    }
}

#[tokio::test]
async fn rejects_a_different_endpoint_protocol_before_creating_a_runtime() {
    let trace = Rc::new(Capture::default());
    let router = router(trace.clone());
    let rejected = || {
        let mut endpoint = endpoint("a");
        endpoint.selection.protocol = ApiProtocol::AnthropicMessages;
        endpoint
    };
    let rejection = router
        .start_session(start_request(rejected()))
        .await
        .err()
        .unwrap();
    assert_eq!(
        rejection.to_string(),
        "Direct fixture does not support anthropic-messages endpoints"
    );
    let rejection = router
        .run_single_query(
            "continue".into(),
            rejected(),
            DirectSingleQueryOptions {
                proxy: Default::default(),
                model: "model".into(),
                thinking_mode: ThinkingMode::None,
                timeout_ms: None,
                signal: Default::default(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        rejection.to_string(),
        "Direct fixture does not support anthropic-messages endpoints"
    );
    assert!(trace.calls.borrow().is_empty());
}

#[tokio::test]
async fn starts_purge_timers_for_existing_and_newly_created_endpoint_runtimes() {
    let trace = Rc::new(Capture::default());
    let router = router(trace.clone());
    router
        .start_session(start_request(endpoint("a")))
        .await
        .unwrap();
    router.start_purge_timer();
    router
        .start_session(start_request(endpoint("b")))
        .await
        .unwrap();
    router.start_purge_timer();
    router.shutdown().await;
    assert_eq!(
        *trace.calls.borrow(),
        [
            "a:create",
            "a:start",
            "a:purge",
            "b:create",
            "b:purge",
            "b:start",
            "a:shutdown",
            "b:shutdown"
        ]
    );
}

#[tokio::test]
async fn rehydrates_a_session_whenever_its_endpoint_route_or_credential_changes() {
    let trace = Rc::new(Capture::default());
    let router = router(trace.clone());
    let mut second = endpoint("b");
    second.credential = Some("synthetic".into());
    let started = router
        .start_session(start_request(endpoint("a")))
        .await
        .unwrap();
    assert_eq!(started.agent_session_id, SESSION_ID);
    for endpoint in [second, endpoint("a")] {
        router
            .run_turn(DirectResumeRequest {
                execution: execution_request(endpoint),
                agent_session_id: SESSION_ID.into(),
                native_session: Some(native_session()),
            })
            .await
            .unwrap();
    }
    assert_eq!(
        *trace.calls.borrow(),
        [
            "a:create", "a:start", "a:forget", "b:create", "b:resume", "b:forget", "a:resume"
        ]
    );
    assert!(
        trace
            .resumes
            .borrow()
            .iter()
            .all(|request| request.native_session.as_ref() == Some(&native_session()))
    );
}
