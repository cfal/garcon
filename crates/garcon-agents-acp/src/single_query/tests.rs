use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use garcon_base::errors::error_metadata;
use tokio::task::LocalSet;
use tokio::time::timeout;

use super::*;
use crate::protocol::garcon_initialize_params;
use garcon_agents_common::which::which;

const LIMIT: Duration = Duration::from_secs(15);
const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/acp-single-query-peer.ts"
);

fn options(bun: &Path, mode: &str, capture: &Path) -> AcpSingleQueryOptions {
    AcpSingleQueryOptions {
        spawn: AcpSpawnSpec {
            proxy: Default::default(),
            command: bun.to_str().unwrap().to_owned(),
            args: vec![
                FIXTURE.to_owned(),
                mode.to_owned(),
                capture.to_str().unwrap().to_owned(),
            ],
            cwd: env!("CARGO_MANIFEST_DIR").to_owned(),
            env: Default::default(),
        },
        initialize: garcon_initialize_params(None).unwrap(),
        authenticate_method_id: None,
        prompt: "  request  ".to_owned(),
        signal: CancellationToken::new(),
        request_timeout_ms: Some(if mode == "timeout" { 750.0 } else { 5000.0 }),
        create_transport: None,
        configure: Some(Rc::new(|client, created| {
            Box::pin(async move {
                let id = created["sessionId"].as_str().unwrap();
                client.set_session_model(id, "sample-model").await?;
                Ok(())
            })
        })),
        respond_to_request: Some(Rc::new(|method| {
            (method == "sample/version").then(|| json!({"version": 1}))
        })),
        split_failure: Some(Rc::new(|chunk| match chunk.strip_prefix("\nFAIL: ") {
            Some(failure) => AcpSplitChunk {
                text: String::new(),
                failure: Some(failure.to_owned()),
            },
            None => AcpSplitChunk {
                text: chunk.to_owned(),
                failure: None,
            },
        })),
    }
}

async fn assert_query_wire(mode: &str) {
    let bun = which(OsStr::new("bun")).expect("the pinned Bun is on PATH");
    let dir = tempfile::tempdir().unwrap();
    let rust_file = dir.path().join("requests.jsonl");
    let actual = match timeout(LIMIT, run_acp_single_query(options(&bun, mode, &rust_file)))
        .await
        .expect("Rust query must finish")
    {
        Ok(text) => json!({"text": text}),
        Err(error) => match error.downcast_ref::<AgentIntegrationError>() {
            Some(provider) => json!({
                "message": provider.message,
                "code": provider.code.as_str(),
                "retryable": provider.retryable,
            }),
            None => json!({"message": error.to_string()}),
        },
    };
    match mode {
        "quoted" => assert_eq!(
            actual,
            json!({"text": "hello\nFAIL: model unavailable world"})
        ),
        "failure" => assert_eq!(
            actual,
            json!({
                "message": "model unavailable", "code": "PROVIDER_FAILURE", "retryable": false,
            })
        ),
        "timeout" => assert_eq!(
            actual,
            json!({"message": "ACP request timed out after 750ms: session/prompt"})
        ),
        other => panic!("unknown query fixture mode {other}"),
    }
    let cwd = serde_json::to_string(env!("CARGO_MANIFEST_DIR")).unwrap();
    let expected = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientInfo\":{\"name\":\"garcon\",\"version\":\"1.0.0\"},\"clientCapabilities\":{}}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"session/new\",\"params\":{\"cwd\":{},\"mcpServers\":[]}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"session/set_model\",\"params\":{\"sessionId\":\"query-session\",\"modelId\":\"sample-model\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"session/prompt\",\"params\":{\"sessionId\":\"query-session\",\"prompt\":[{\"type\":\"text\",\"text\":\"request\"}]}}\n"
    ).replace("\"cwd\":{}", &format!("\"cwd\":{cwd}"));
    let extra = if mode == "timeout" {
        ""
    } else {
        concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":\"permission-1\",\"result\":{\"outcome\":{\"outcome\":\"selected\",\"optionId\":\"no\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":\"supported-1\",\"result\":{\"version\":1}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":\"unsupported-1\",\"error\":{\"code\":-32601,\"message\":\"Unsupported ACP request method: sample/missing\"}}\n",
        )
    };
    assert_eq!(
        std::fs::read_to_string(&rust_file).unwrap(),
        expected + extra
    );
}

#[tokio::test]
async fn matches_bun_for_answer_requests_and_output_after_the_reply() {
    LocalSet::new().run_until(assert_query_wire("quoted")).await;
}

#[tokio::test]
async fn matches_bun_for_the_final_in_band_error() {
    LocalSet::new()
        .run_until(assert_query_wire("failure"))
        .await;
}

#[tokio::test]
async fn bounds_the_disposable_prompt_by_the_query_timeout() {
    LocalSet::new()
        .run_until(assert_query_wire("timeout"))
        .await;
}

#[tokio::test]
async fn rejects_a_preaborted_query_without_spawning_a_process() {
    let mut options = options(Path::new("unused"), "quoted", Path::new("unused"));
    options.signal.cancel();
    options.create_transport = Some(Rc::new(|| {
        panic!("an aborted query must not spawn a process")
    }));
    let error = run_acp_single_query(options).await.unwrap_err();
    assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
    assert_eq!(error.to_string(), "The operation was aborted.");
}

#[tokio::test]
async fn refuses_a_session_reply_that_is_null_as_a_provider_failure() {
    LocalSet::new()
        .run_until(async {
            let bun = which(OsStr::new("bun")).expect("the pinned Bun is on PATH");
            let dir = tempfile::tempdir().unwrap();
            let mut options = options(&bun, "null-session", &dir.path().join("requests.jsonl"));
            options.configure = None;
            let error = timeout(LIMIT, run_acp_single_query(options))
                .await
                .expect("Rust query must finish")
                .unwrap_err();
            let provider = error
                .downcast_ref::<AgentIntegrationError>()
                .expect("a null session reply is a provider failure");
            assert_eq!(provider.code.as_str(), "PROVIDER_FAILURE");
            assert_eq!(
                provider.message,
                "ACP session response did not include a string sessionId"
            );
        })
        .await;
}

#[tokio::test]
async fn one_shot_child_observes_proxy_after_environment_overrides() {
    use garcon_contract::provider_proxy::ProviderProxyPolicy;
    LocalSet::new()
        .run_until(async {
            let bun = which(OsStr::new("bun")).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let url = "http://proxy.invalid:8080";
            for (proxy, expected) in [
                (
                    ProviderProxyPolicy::Inherit,
                    json!([
                        "old", "old", "old", "old", "old", "old", "old", "old", "kept"
                    ]),
                ),
                (
                    ProviderProxyPolicy::Direct,
                    json!([null, null, null, null, null, null, null, null, "kept"]),
                ),
                (
                    ProviderProxyPolicy::Custom {
                        http_proxy: Some(url.into()),
                        https_proxy: None,
                        no_proxy: "localhost".into(),
                    },
                    json!([
                        url,
                        url,
                        null,
                        null,
                        null,
                        null,
                        "localhost",
                        "localhost",
                        "kept"
                    ]),
                ),
            ] {
                let mut query = options(&bun, "proxy", &dir.path().join("requests.jsonl"));
                query.spawn.proxy = proxy;
                for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
                    query.spawn.env.insert(name.into(), Some("old".into()));
                    query
                        .spawn
                        .env
                        .insert(name.to_ascii_lowercase(), Some("old".into()));
                }
                query
                    .spawn
                    .env
                    .insert("SENTINEL".into(), Some("kept".into()));
                let answer = timeout(LIMIT, run_acp_single_query(query))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    garcon_js::json::from_str::<Value>(&answer).unwrap(),
                    expected
                );
            }
        })
        .await;
}
