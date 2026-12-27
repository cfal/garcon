use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_base::errors::NamedError;
use garcon_cases::child_test::run_child_test;
use garcon_contract::chat_modes::ThinkingMode;
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::resources::ExecutorResult;
use garcon_outbound::provider_http::header::{
    self, ACCEPT, ACCEPT_ENCODING, CONNECTION, CONTENT_TYPE, HeaderMap, HeaderValue, USER_AGENT,
};
use garcon_outbound::provider_http::{
    Method, ProviderHttpEndpoint, ProviderHttpError, StatusCode, json_headers, post_json,
    read_json_response, read_sse, send, until_done,
};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdout, Command};
use tokio_util::sync::CancellationToken;

use crate::anthropic_compatible_chat_runtime::{
    AnthropicCompatibleChatProtocol, run_anthropic_compatible_single_query,
};
use crate::direct_chat_runtime_base::{DirectChatProtocol, DirectStreamSession};
use crate::openai_compatible_chat_runtime::{
    OpenAiCompatibleChatProtocol, run_open_ai_compatible_single_query,
};
use crate::openai_compatible_responses_runtime::{
    OpenAiCompatibleResponsesProtocol, run_open_ai_responses_single_query,
};
use crate::session_store::DirectResponsesCheckpointV1;
use crate::single_query_options::DirectSingleQueryOptions;

const MODE: &str = "GARCON_DIRECT_PROVIDER_PROBE_MODE";
const ENDPOINT: &str = "GARCON_DIRECT_PROVIDER_PROBE_ENDPOINT";
const REJECT: &str = "GARCON_DIRECT_PROVIDER_PROBE_REJECT";
const REDIRECT_TARGET: &str = "GARCON_DIRECT_PROVIDER_PROBE_REDIRECT_ORIGIN";
const PROXY_VARS: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];
const TRUST_VARS: &[&str] = &[
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Capture {
    request_line: String,
    fields: Vec<(String, String)>,
    body: String,
}

impl Capture {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn assert_request(&self, kind: &str, host: &str, redirected: bool) {
        let (path, body) = match kind {
            "chat" => (
                "/v1/chat/completions",
                r#"{"model":"fixture","messages":[{"role":"user","content":"hello"}],"stream":true,"reasoning_effort":"low"}"#,
            ),
            "responses" => (
                "/v1/responses",
                r#"{"model":"fixture","input":[{"role":"user","content":"hello"}],"stream":true,"store":false,"reasoning":{"effort":"low"}}"#,
            ),
            "messages" => (
                "/v1/messages",
                r#"{"model":"fixture","max_tokens":4096,"messages":[{"role":"user","content":"hello"}],"stream":true,"output_config":{"effort":"low"}}"#,
            ),
            _ => panic!("unknown synthetic provider"),
        };
        let path = if redirected { "/redirect-target" } else { path };
        let manifest: serde_json::Value =
            garcon_js::json::parse(include_str!("../../../package.json")).unwrap();
        let user_agent = format!("Garcon/{}", manifest["version"].as_str().unwrap());
        let length = body.len().to_string();
        let mut fields = vec![
            ("accept", "*/*"),
            ("accept-encoding", "gzip, deflate, br, zstd"),
            ("connection", "keep-alive"),
            ("content-length", length.as_str()),
            ("content-type", "application/json"),
            ("host", host),
            ("user-agent", user_agent.as_str()),
        ];
        if kind == "messages" {
            fields.extend([
                ("anthropic-version", "2023-06-01"),
                ("x-api-key", "synthetic-token"),
            ]);
        } else {
            fields.push(("authorization", "Bearer synthetic-token"));
        }
        fields.sort_unstable();
        assert_eq!(
            self.fields,
            fields
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect::<Vec<_>>()
        );
        assert_eq!(STANDARD.decode(&self.body).unwrap(), body.as_bytes());
        assert_eq!(self.request_line, format!("POST {path} HTTP/1.1"));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Started {
    base_url: String,
    target_origin: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Finished {
    capture_count: usize,
    same_origin_hops: usize,
}

struct Running {
    child: Child,
    stdout: Lines<BufReader<ChildStdout>>,
    first: Started,
}

async fn next<T: serde::de::DeserializeOwned>(stdout: &mut Lines<BufReader<ChildStdout>>) -> T {
    let line = tokio::time::timeout(Duration::from_secs(10), stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .expect("fake provider emitted wire evidence");
    garcon_js::json::from_str(&line).unwrap()
}

struct Certificates {
    key: PathBuf,
    cert: PathBuf,
    authority: PathBuf,
}

fn certificates(root: &Path) -> Certificates {
    let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Garcon provider fixture CA");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let authority = params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(params, ca_key);
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    let files = Certificates {
        key: root.join("key.pem"),
        cert: root.join("cert.pem"),
        authority: root.join("ca.pem"),
    };
    std::fs::write(&files.key, key.serialize_pem()).unwrap();
    std::fs::write(&files.cert, cert.pem()).unwrap();
    std::fs::write(&files.authority, authority.pem()).unwrap();
    files
}

impl Running {
    async fn start(kind: &str, encoding: &str, tls: Option<&Certificates>) -> Self {
        let mut command = Command::new("bun");
        command
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/direct-provider-http-peer.ts"
            ))
            .args([kind, encoding])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        for name in PROXY_VARS.iter().chain(TRUST_VARS) {
            command.env_remove(name);
        }
        if let Some(tls) = tls {
            command
                .args([&tls.cert, &tls.key])
                .env("NODE_EXTRA_CA_CERTS", &tls.authority);
        }
        let mut child = command.spawn().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let first = next::<Started>(&mut stdout).await;
        Self {
            child,
            stdout,
            first,
        }
    }

    async fn assert_request(&mut self, kind: &str, redirected: bool) -> Capture {
        let request: Capture = next(&mut self.stdout).await;
        let host = self.first.target_origin.strip_prefix("http://").unwrap();
        request.assert_request(kind, host, redirected);
        request
    }

    async fn shutdown(mut self) -> Finished {
        self.child.stdin.take();
        let finished = next(&mut self.stdout).await;
        let status = tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success());
        finished
    }
}

async fn child_case(
    test: &str,
    provider: &Running,
    kind: &str,
    authority: Option<&Path>,
    reject: bool,
) {
    let mut command = child_command(test, kind, &provider.first.base_url);
    if let Some(authority) = authority {
        command.env("NODE_EXTRA_CA_CERTS", authority);
    }
    if reject {
        command.env(REJECT, "1");
    }
    run_child(command).await;
}

fn child_command(test: &str, mode: &str, endpoint: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", test, "--test-threads=1", "--nocapture"])
        .env(MODE, mode)
        .env(ENDPOINT, endpoint)
        .kill_on_drop(true);
    for name in PROXY_VARS.iter().chain(TRUST_VARS) {
        command.env_remove(name);
    }
    command.env_remove(REJECT).env_remove(REDIRECT_TARGET);
    command
}

async fn run_child(command: Command) {
    let output = run_child_test(command).await;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

async fn maybe_run_child() -> bool {
    let Ok(kind) = env::var(MODE) else {
        return false;
    };
    let endpoint = env::var(ENDPOINT).unwrap();
    let result = query(&kind, endpoint.clone(), ProviderProxyPolicy::Inherit).await;
    if let Ok(target) = env::var(REDIRECT_TARGET) {
        let error = result.unwrap_err();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
        assert!(!error.retryable);
        let origin = endpoint.strip_suffix("/v1").unwrap();
        assert_eq!(
            error.message,
            format!("Provider endpoint redirected to another origin: {origin} to {target}.")
        );
        assert!(error.details.is_none());
    } else if env::var_os(REJECT).is_some() {
        let error = result.unwrap_err();
        assert!(error.is::<ProviderHttpError>(), "{error:?}");
    } else {
        assert_eq!(result.unwrap(), "answer");
    }
    true
}

fn custom_proxy(listener: &TcpListener) -> ProviderProxyPolicy {
    ProviderProxyPolicy::Custom {
        http_proxy: Some(format!("http://{}", listener.local_addr().unwrap())),
        https_proxy: None,
        no_proxy: String::new(),
    }
}

async fn query(kind: &str, base_url: String, proxy: ProviderProxyPolicy) -> ExecutorResult<String> {
    let endpoint = ProviderHttpEndpoint {
        runtime_label: "Synthetic provider".into(),
        default_model: "fixture".into(),
        base_url,
        credential: Some("synthetic-token".into()),
    };
    let options = DirectSingleQueryOptions {
        proxy,
        model: String::new(),
        thinking_mode: ThinkingMode::Low,
        timeout_ms: Some(3000.0),
        signal: Default::default(),
    };
    let prompt = "hello".into();
    match kind {
        "chat" => {
            run_open_ai_compatible_single_query(
                &OpenAiCompatibleChatProtocol(endpoint),
                prompt,
                options,
            )
            .await
        }
        "responses" => {
            run_open_ai_responses_single_query(
                &OpenAiCompatibleResponsesProtocol {
                    endpoint,
                    endpoint_id: "fixture".into(),
                    endpoint_fingerprint: "a".repeat(64),
                },
                prompt,
                options,
            )
            .await
        }
        "messages" => {
            run_anthropic_compatible_single_query(
                &AnthropicCompatibleChatProtocol {
                    endpoint,
                    max_tokens: None,
                },
                prompt,
                options,
            )
            .await
        }
        _ => panic!("unknown synthetic provider"),
    }
}

#[tokio::test]
async fn matches_original_requests_and_all_compressed_sse_replies() {
    if maybe_run_child().await {
        return;
    }
    for (mode, encoding) in [
        ("chat", "gzip"),
        ("chat", "deflate"),
        ("chat", "zstd"),
        ("responses", "identity"),
        ("messages", "br"),
    ] {
        let mut provider = Running::start(mode, encoding, None).await;
        child_case(
            "provider_http_tests::matches_original_requests_and_all_compressed_sse_replies",
            &provider,
            mode,
            None,
            false,
        )
        .await;
        let actual = provider.assert_request(mode, false).await;
        assert_eq!(actual.field("accept"), Some("*/*"));
        assert_eq!(
            actual.field("accept-encoding"),
            Some("gzip, deflate, br, zstd")
        );
        assert_eq!(actual.field("connection"), Some("keep-alive"));
        provider.shutdown().await;
    }
}

#[tokio::test]
async fn verifies_private_ca_and_refuses_unknown_issuer() {
    if maybe_run_child().await {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let tls = certificates(root.path());
    let mut provider = Running::start("chat", "identity", Some(&tls)).await;
    let test = "provider_http_tests::verifies_private_ca_and_refuses_unknown_issuer";
    child_case(test, &provider, "chat", None, true).await;
    child_case(test, &provider, "chat", Some(&tls.authority), false).await;
    provider.assert_request("chat", false).await;
    provider.shutdown().await;
}

#[tokio::test]
async fn follows_same_origin_redirects_with_the_original_request() {
    if maybe_run_child().await {
        return;
    }
    for (mode, kind, header, credential) in [
        (
            "same-chat",
            "chat",
            "authorization",
            "Bearer synthetic-token",
        ),
        ("same-messages", "messages", "x-api-key", "synthetic-token"),
    ] {
        let mut provider = Running::start(mode, "identity", None).await;
        child_case(
            "provider_http_tests::follows_same_origin_redirects_with_the_original_request",
            &provider,
            kind,
            None,
            false,
        )
        .await;
        let actual = provider.assert_request(kind, true).await;
        assert_eq!(actual.field(header), Some(credential));
        assert_eq!(
            provider.shutdown().await,
            Finished {
                capture_count: 1,
                same_origin_hops: 1
            }
        );
    }
}

#[tokio::test]
async fn refuses_cross_origin_redirects_before_sending_bearer_or_api_key_requests() {
    const TEST: &str = "provider_http_tests::refuses_cross_origin_redirects_before_sending_bearer_or_api_key_requests";
    if maybe_run_child().await {
        return;
    }
    for (mode, kind, hops) in [
        ("cross-chat", "chat", 0),
        ("cross-messages", "messages", 0),
        ("chain-chat", "chat", 1),
    ] {
        let provider = Running::start(mode, "identity", None).await;
        let mut command = child_command(TEST, kind, &provider.first.base_url);
        command.env(REDIRECT_TARGET, &provider.first.target_origin);
        run_child(command).await;
        assert_eq!(
            provider.shutdown().await,
            Finished {
                capture_count: 0,
                same_origin_hops: hops
            },
            "{mode}"
        );
    }
}

struct Request {
    line: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

async fn take_request(socket: &mut TcpStream) -> Request {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let mut headers = HeaderMap::new();
    loop {
        let mut field = String::new();
        assert_ne!(reader.read_line(&mut field).await.unwrap(), 0);
        if field == "\r\n" {
            break;
        }
        let (name, value) = field.split_once(':').unwrap();
        headers.append(
            header::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value.trim()).unwrap(),
        );
    }
    let length = headers
        .get(header::CONTENT_LENGTH)
        .map_or(0, |value| value.to_str().unwrap().parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    Request {
        line: line.trim_end().into(),
        headers,
        body,
    }
}

const CHAT_OK: &str =
    "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"}}]}\n\ndata: [DONE]\n\n";

async fn reply(socket: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    socket.shutdown().await.unwrap();
}

async fn read_fixture_json_body(
    body: &str,
    declared_length: usize,
) -> ExecutorResult<serde_json::Value> {
    let listener = TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let serving = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        take_request(&mut socket).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {declared_length}\r\nConnection: close\r\n\r\n{body}"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    };
    let reading = async {
        let response = post_json(&Default::default(), &url, HeaderMap::new(), &json!({})).await?;
        read_json_response(response, "Synthetic source").await
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(reading, serving).0
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn parses_a_json_body() {
    const TEST: &str = "provider_http_tests::parses_a_json_body";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    let body = r#"{"synthetic":true}"#;
    assert_eq!(
        read_fixture_json_body(body, body.len()).await.unwrap(),
        json!({"synthetic":true})
    );
}

#[tokio::test]
async fn names_a_body_that_is_not_json_without_echoing_it() {
    const TEST: &str = "provider_http_tests::names_a_body_that_is_not_json_without_echoing_it";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    let body = r#"{"synthetic": SYNTHETIC_SENTINEL"#;
    let error = read_fixture_json_body(body, body.len()).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Synthetic source response is not valid JSON."
    );
    assert!(error.downcast_ref::<serde_json::Error>().is_none());
}

#[tokio::test]
async fn keeps_the_error_of_a_body_that_fails_to_arrive() {
    const TEST: &str = "provider_http_tests::keeps_the_error_of_a_body_that_fails_to_arrive";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    let partial = r#"{"synthetic":"#;
    let error = read_fixture_json_body(partial, partial.len() + 100)
        .await
        .unwrap_err();
    let cause = error.downcast_ref::<ProviderHttpError>().unwrap();
    assert!(std::error::Error::source(cause).is_some());
}

#[tokio::test]
async fn sends_bodyless_get_and_raw_bytes_with_the_shared_defaults() {
    const TEST: &str =
        "provider_http_tests::sends_bodyless_get_and_raw_bytes_with_the_shared_defaults";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    let manifest: serde_json::Value =
        garcon_js::json::from_str(include_str!("../../../package.json")).unwrap();
    let expected_user_agent = format!("Garcon/{}", manifest["version"].as_str().unwrap());
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (observed, wait_for_event) = tokio::sync::oneshot::channel();
    let bytes = b"\0\xff\n";
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = take_request(&mut socket).await;
        assert_eq!(request.line, "GET /global/event HTTP/1.1");
        assert!(request.body.is_empty());
        assert_eq!(request.headers[USER_AGENT], expected_user_agent.as_str());
        assert_eq!(request.headers[ACCEPT], "text/event-stream");
        assert_eq!(request.headers[ACCEPT_ENCODING], "gzip, deflate, br, zstd");
        assert_eq!(request.headers[CONNECTION], "keep-alive");
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 16\r\nConnection: close\r\n\r\ndata: event\n\n").await.unwrap();
        wait_for_event.await.unwrap();
        socket.write_all(b":\n\n").await.unwrap();
        socket.shutdown().await.unwrap();

        let (mut socket, _) = listener.accept().await.unwrap();
        let request = take_request(&mut socket).await;
        assert_eq!(request.line, "PATCH /session HTTP/1.1");
        assert_eq!(request.body, bytes);
        assert_eq!(request.headers[CONTENT_TYPE], "application/octet-stream");
        reply(
            &mut socket,
            "202 Accepted",
            "application/json",
            r#"{"accepted":true}"#,
        )
        .await;
    });
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static("not-the-release-agent"),
    );
    let response = send(
        Method::GET,
        &format!("{origin}/global/event"),
        headers,
        None,
    )
    .await
    .unwrap();
    let mut observed = Some(observed);
    read_sse(response, |data| {
        assert_eq!(data, "event");
        observed.take().unwrap().send(()).unwrap();
        Ok(())
    })
    .await
    .unwrap();

    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    let response = send(
        Method::PATCH,
        &format!("{origin}/session"),
        headers,
        Some(bytes.to_vec()),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response.json::<serde_json::Value>().await.unwrap(),
        serde_json::json!({"accepted": true})
    );
    server.await.unwrap();
}

#[tokio::test]
async fn uses_absolute_http_targets_and_connect_for_https_and_honors_no_proxy() {
    const TEST: &str =
        "provider_http_tests::uses_absolute_http_targets_and_connect_for_https_and_honors_no_proxy";
    if maybe_run_child().await {
        return;
    }
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut http, _) = proxy.accept().await.unwrap();
        let http_request = take_request(&mut http).await;
        reply(&mut http, "200 OK", "text/event-stream", CHAT_OK).await;
        let (mut https, _) = proxy.accept().await.unwrap();
        let https_request = take_request(&mut https).await;
        reply(&mut https, "502 Bad Gateway", "text/plain", "").await;
        (http_request.line, https_request.line)
    });
    let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = target.local_addr().unwrap();
    let http_url = format!("http://{address}/v1");
    let https_url = format!("https://{address}/v1");
    let mut http = child_command(TEST, "chat", &http_url);
    http.env("HTTP_PROXY", "http://127.0.0.1:0")
        .env("http_proxy", &proxy_url)
        .env("REQUEST_METHOD", "POST");
    run_child(http).await;
    let mut https = child_command(TEST, "chat", &https_url);
    https
        .env("https_proxy", "")
        .env("ALL_PROXY", &proxy_url)
        .env(REJECT, "1");
    run_child(https).await;
    let (http_line, https_line) = server.await.unwrap();
    assert_eq!(
        http_line,
        format!("POST {http_url}/chat/completions HTTP/1.1")
    );
    assert_eq!(https_line, format!("CONNECT {address} HTTP/1.1"));

    let direct = tokio::spawn(async move {
        let (mut socket, _) = target.accept().await.unwrap();
        let request = take_request(&mut socket).await;
        reply(&mut socket, "200 OK", "text/event-stream", CHAT_OK).await;
        request.line
    });
    let mut bypass = child_command(TEST, "chat", &http_url);
    bypass
        .env("ALL_PROXY", proxy_url)
        .env("NO_PROXY", address.to_string());
    run_child(bypass).await;
    assert_eq!(direct.await.unwrap(), "POST /v1/chat/completions HTTP/1.1");
}

#[tokio::test]
async fn isolates_custom_and_direct_queries_from_inherited_proxy() {
    if env::var_os(MODE).is_none() {
        let inherited = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut child = child_command(
            "provider_http_tests::isolates_custom_and_direct_queries_from_inherited_proxy",
            "isolated",
            "",
        );
        child.env(
            "all_proxy",
            format!("http://{}", inherited.local_addr().unwrap()),
        );
        let serve = async {
            let (mut socket, _) = inherited.accept().await.unwrap();
            let line = take_request(&mut socket).await.line;
            assert!(line.starts_with("POST http://127.0.0.1:"));
            reply(&mut socket, "200 OK", "text/event-stream", CHAT_OK).await;
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(run_child(child), serve)
        })
        .await
        .unwrap();
        return;
    }
    let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let a = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let b = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}/v1", target.local_addr().unwrap());
    let absolute = format!("POST {url}/chat/completions HTTP/1.1");
    for (listener, policy, expected) in [
        (&a, custom_proxy(&a), absolute.as_str()),
        (
            &target,
            ProviderProxyPolicy::Direct,
            "POST /v1/chat/completions HTTP/1.1",
        ),
        (&b, custom_proxy(&b), absolute.as_str()),
    ] {
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(take_request(&mut socket).await.line, expected);
            reply(&mut socket, "200 OK", "text/event-stream", CHAT_OK).await;
        };
        let (answer, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(query("chat", url.clone(), policy), serve)
        })
        .await
        .unwrap();
        assert_eq!(answer.unwrap(), "answer");
    }
    assert_eq!(
        query("chat", url, ProviderProxyPolicy::Inherit)
            .await
            .unwrap(),
        "answer"
    );
}

#[tokio::test]
async fn cancels_or_times_out_after_receiving_sse_headers_and_data() {
    const TEST: &str =
        "provider_http_tests::cancels_or_times_out_after_receiving_sse_headers_and_data";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    for timeout in [false, true] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy = custom_proxy(&listener);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(
                take_request(&mut socket).await.line,
                "POST http://provider.invalid/v1 HTTP/1.1"
            );
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\ndata: partial\n\n").await.unwrap();
            assert_eq!(socket.read(&mut [0; 1]).await.unwrap(), 0);
        });
        let response = post_json(&proxy, "http://provider.invalid/v1", json_headers(), &())
            .await
            .unwrap();
        let span = Duration::from_secs(5);
        let signal = CancellationToken::new();
        let (send, receive) = tokio::sync::oneshot::channel();
        let mut send = Some(send);
        let read = until_done(
            &signal,
            span,
            read_sse(response, |data| {
                assert_eq!(data, "partial");
                send.take().unwrap().send(()).unwrap();
                Ok(())
            }),
        );
        let trigger = async {
            receive.await.unwrap();
            if timeout {
                tokio::time::pause();
                tokio::time::advance(span).await;
                tokio::time::resume();
            } else {
                signal.cancel();
            }
        };
        let (result, ()) = tokio::join!(read, trigger);
        let error = result.unwrap_err();
        assert_eq!(
            error.downcast_ref::<NamedError>().unwrap().name,
            "AbortError"
        );
        assert_eq!(error.to_string(), "The operation was aborted.");
        server.await.unwrap();
    }
}

#[tokio::test]
async fn retries_an_unresolved_checkpoint_once_and_only_before_output() {
    use crate::openai_compatible_responses_protocol::ResponsesRequestError;

    const TEST: &str =
        "provider_http_tests::retries_an_unresolved_checkpoint_once_and_only_before_output";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    const MISSING: (&str, &str, &str) = (
        "404 Not Found",
        "application/json",
        r#"{"error":{"code":"previous_response_not_found","message":"missing checkpoint"}}"#,
    );
    const PARTIAL: (&str, &str, &str) = (
        "200 OK",
        "text/event-stream",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\ndata: {\"type\":\"error\",\"error\":{\"code\":\"previous_response_not_found\",\"message\":\"lost after output\"}}\n\n",
    );
    const COMPLETED: (&str, &str, &str) = (
        "200 OK",
        "application/json",
        r#"{"status":"completed","id":"new-checkpoint","output_text":"complete"}"#,
    );

    for (replies, expected_error) in [
        (vec![MISSING, COMPLETED], None),
        (
            vec![MISSING, MISSING],
            Some((
                false,
                "Synthetic provider API error 404 (previous_response_not_found)",
            )),
        ),
        (
            vec![PARTIAL],
            Some((
                true,
                "Synthetic provider stream error: Responses stream returned an error. (previous_response_not_found)",
            )),
        ),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy = custom_proxy(&listener);
        let protocol = OpenAiCompatibleResponsesProtocol {
            endpoint: ProviderHttpEndpoint {
                runtime_label: "Synthetic provider".into(),
                default_model: "fixture".into(),
                base_url: "http://provider.invalid/v1".into(),
                credential: None,
            },
            endpoint_id: "fixture".into(),
            endpoint_fingerprint: "a".repeat(64),
        };
        let server = tokio::spawn(async move {
            let mut received = Vec::new();
            for (status, media_type, body) in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = take_request(&mut socket).await;
                assert_eq!(
                    request.line,
                    "POST http://provider.invalid/v1/responses HTTP/1.1"
                );
                received
                    .push(garcon_js::json::from_slice::<serde_json::Value>(&request.body).unwrap());
                reply(&mut socket, status, media_type, body).await;
            }
            received
        });
        let session = DirectStreamSession {
            proxy,
            model: "fixture".into(),
            thinking_mode: ThinkingMode::None,
            messages: [
                protocol.build_user_message("first", &[]),
                protocol.build_assistant_message("first answer"),
                protocol.build_user_message("second", &[]),
            ]
            .into(),
            previous_checkpoint: Some(DirectResponsesCheckpointV1 {
                response_id: "old-checkpoint".into(),
                endpoint_id: protocol.endpoint_id.clone(),
                endpoint_fingerprint: protocol.endpoint_fingerprint.clone(),
                model: "fixture".into(),
            }),
            signal: CancellationToken::new(),
        };
        let result = protocol.stream_session(session).await;
        if let Some((accepted, message)) = expected_error {
            let error = result.err().expect("checkpoint request failed");
            assert_eq!(error.to_string(), message);
            assert_eq!(
                error
                    .downcast_ref::<ResponsesRequestError>()
                    .unwrap()
                    .output_accepted,
                accepted
            );
        } else {
            let result = result.unwrap();
            assert_eq!(result.content, "complete");
            assert_eq!(result.checkpoint.unwrap().response_id, "new-checkpoint");
        }
        let received = server.await.unwrap();
        assert_eq!(
            received[0],
            json!({
                "model": "fixture", "input": [{"role": "user", "content": "second"}],
                "previous_response_id": "old-checkpoint", "stream": true, "store": true,
            })
        );
        if let Some(retry) = received.get(1) {
            assert_eq!(
                retry,
                &json!({
                    "model": "fixture", "input": [{"role": "user", "content": "first"},
                        {"role": "assistant", "content": "first answer"}, {"role": "user", "content": "second"}],
                    "previous_response_id": null, "stream": true, "store": true,
                })
            );
        }
    }
}

#[tokio::test]
async fn responses_failures_never_retain_a_credential_reported_as_an_error_code() {
    const TEST: &str = "provider_http_tests::responses_failures_never_retain_a_credential_reported_as_an_error_code";
    const CANARY: &str = "sk-synthetic-responses-canary-5b80";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    let error = json!({"code": CANARY, "message": CANARY, "type": CANARY});
    for (status, media_type, payload) in [
        (
            "401 Unauthorized",
            "application/json",
            json!({"error": error}).to_string(),
        ),
        (
            "200 OK",
            "application/json",
            json!({"status": "failed", "error": error}).to_string(),
        ),
        (
            "200 OK",
            "application/json",
            json!({"status": "failed", "status_details": {"error": error}}).to_string(),
        ),
        (
            "200 OK",
            "text/event-stream",
            format!("data: {}\n\n", json!({"type": "error", "error": error})),
        ),
        (
            "200 OK",
            "text/event-stream",
            format!(
                "data: {}\n\n",
                json!({"type": "response.failed", "response": {"error": error}})
            ),
        ),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            take_request(&mut socket).await;
            reply(&mut socket, status, media_type, &payload).await;
        };
        let (result, ()) = tokio::join!(
            query("responses", url, ProviderProxyPolicy::Inherit),
            server
        );
        let failure = result.unwrap_err();
        let published = format!("{failure} {failure:?}");
        assert!(published.contains("Synthetic provider"), "{published}");
        assert!(!published.contains(CANARY), "{published}");
    }
}

#[tokio::test]
async fn accepts_buffered_responses_and_redacts_invalid_json_but_not_provider_errors() {
    const TEST: &str = "provider_http_tests::accepts_buffered_responses_and_redacts_invalid_json_but_not_provider_errors";
    if env::var_os(MODE).is_none() {
        run_child(child_command(TEST, "isolated", "")).await;
        return;
    }
    for (kind, json, partial, missing, stream_error) in [
        (
            "chat",
            r#"{"choices":[{"message":{"content":[{"text":"<think>not visible</think>"},{"text":"answer"}]}}]}"#,
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            "stream ended before [DONE]",
            "data: {\"error\":{\"message\":\"provider failed\"}}\n\n",
        ),
        (
            "responses",
            r#"{"output":[{"content":[{"type":"output_text","text":"answer"}]}]}"#,
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
            "stream ended before response.completed.",
            "data: {\"type\":\"error\",\"error\":{\"message\":\"provider failed\"}}\n\n",
        ),
        (
            "messages",
            r#"{"content":[{"type":"thinking","thinking":"not visible"},{"type":"text","text":"answer"}]}"#,
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
            "stream ended before message_stop.",
            "data: {\"type\":\"error\",\"error\":{\"message\":\"provider failed\"}}\n\n",
        ),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy = custom_proxy(&listener);
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = take_request(&mut socket).await;
            assert!(request.line.starts_with("POST http://provider.invalid/v1/"));
            reply(&mut socket, "200 OK", "application/json", json).await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                query(kind, "http://provider.invalid/v1".into(), proxy),
                server
            )
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), "answer");
        let error_reply = format!("{partial}{stream_error}");
        for (media_type, payload, expected) in [
            ("application/json", json, Ok("answer".to_owned())),
            (
                "application/json",
                "invalid response with synthetic secret",
                Err("Synthetic provider response is not valid JSON.".to_owned()),
            ),
            (
                "text/event-stream",
                partial,
                Err(format!("Synthetic provider {missing}")),
            ),
            (
                "text/event-stream",
                error_reply.as_str(),
                Err(if kind == "responses" {
                    "Synthetic provider stream error: Responses stream returned an error."
                        .to_owned()
                } else {
                    "Synthetic provider stream error".to_owned()
                }),
            ),
        ] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            let server = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                take_request(&mut socket).await;
                reply(&mut socket, "200 OK", media_type, payload).await;
            };
            let (result, ()) = tokio::join!(query(kind, url, ProviderProxyPolicy::Inherit), server);
            assert_eq!(
                result.map_err(|error| error.to_string()),
                expected,
                "{kind}"
            );
        }
    }
}
