use std::{cell::Cell, time::Duration};

use bytes::Bytes;
use garcon_base::log::create_logger;
use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    chat_id::parse_chat_id,
    executors::LOCAL_EXECUTOR_ID,
    file_contracts::{
        CanonicalFileIdentity, DirectoryEntry, FileRevisionResponse, FileTreeResponse,
        MAX_FILE_REVISION_LENGTH, SaveTextResponse, parse_save_text_request,
    },
    preambles::ChatPreambleSelection,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    errors::{AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError},
    execution_runtime::{
        ExecutionProjectInspectResponse, ExecutionProjectService, ExecutorInfo, ExecutorServices,
        ResolveFileMentionsRequest, TicketProjectDefaultRequest,
    },
    files::{ExecutionFileEntry, ExecutionFileList, ExecutionFileRead, ExecutionFileReadRequest},
};
use garcon_remote_client::{
    executor_manager::ExecutorManagerOptions, remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use garcon_test_doubles::RuntimeFake;
use http::Request;
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};

use crate::{
    file_response::buffered_body,
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{Listener, RequestBody, panic_child},
};

use super::*;

const CHAT: &str = "1000000000000001";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const EDIT: &str = r#"{"content":"must not write","expectedRevision":"v1:synthetic","conflictResolution":"overwrite"}"#;

#[test]
fn file_paths_preserve_spelling_and_bound_utf16_units() {
    let mut url = Url::parse("http://localhost/").unwrap();
    let path = format!(" ./a///{} ", "𐐀".repeat(2044));
    url.query_pairs_mut().append_pair("path", &path);
    assert_eq!(file_path(&url).unwrap().0, path);
    for invalid in [String::new(), "a\0b".into(), format!("{path}x")] {
        url.query_pairs_mut().clear().append_pair("path", &invalid);
        assert!(file_path(&url).is_err());
    }
}

fn file_request_cases(function: &str) -> Vec<Value> {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/file-contracts");
    garcon_cases::read_case_text(&corpus)
        .unwrap()
        .lines()
        .map(|line| garcon_js::json::from_str::<Value>(line).unwrap())
        .filter(|row| row["fn"] == function)
        .map(|row| {
            garcon_cases::unknown(function, row["args"].get(0))
                .unwrap()
                .into_owned()
        })
        .collect()
}

#[test]
fn typed_create_directory_requires_a_string_name() {
    let cases = file_request_cases("parseCreateDirectoryRequest");
    assert_eq!(cases.len(), 73);
    let mut accepted = 0;
    let mut refused = 0;
    for body in [
        Value::Null,
        json!("project"),
        json!([]),
        json!({}),
        json!({"name":false}),
        json!({"name":null}),
        json!({"name":123}),
        json!({"name":[]}),
        json!({"name":""}),
        json!({"name":"  "}),
        json!({"name":".."}),
        json!({"name":"a/b"}),
        json!({"name":"x".repeat(256)}),
        json!({"name":"project", "unrelated":true}),
    ]
    .into_iter()
    .chain(cases)
    {
        let actual = directory_body(body.clone());
        match (body.get("name").and_then(Value::as_str), actual) {
            (Some(name), Ok(typed)) => {
                assert_eq!(typed.name, name, "{body}");
                accepted += 1;
            }
            (None, Err(error)) => {
                assert_eq!(
                    as_domain_error(error.as_ref()).unwrap().code,
                    ErrorCode::VALIDATION_FAILED,
                    "{body}"
                );
                refused += 1;
            }
            (name, actual) => panic!("{body}: name={name:?}, typed={actual:?}"),
        }
    }
    assert_eq!(accepted + refused, 87);
    assert!(
        accepted >= 6 && refused >= 8,
        "{accepted} accepted, {refused} refused"
    );
}

#[test]
fn typed_save_text_matches_worker_acceptance_and_payload() {
    let mut cases = file_request_cases("parseSaveTextRequest");
    assert_eq!(cases.len(), 87);
    let base = json!({ "content": "", "expectedRevision": "v1:abcdef", "conflictResolution": "reject", "extra": true });
    for key in ["content", "expectedRevision", "conflictResolution"] {
        for value in [
            None,
            Some(Value::Null),
            Some(json!(false)),
            Some(json!(42)),
            Some(json!([])),
            Some(json!({"reject": null})),
            Some(json!({"overwrite": null})),
            Some(json!("")),
            Some(json!("  ")),
            Some(json!("v1:a")),
            Some(json!("v1:a+")),
            Some(json!(format!(
                "v1:{}",
                "a".repeat(MAX_FILE_REVISION_LENGTH - 3)
            ))),
            Some(json!(format!(
                "v1:{}",
                "a".repeat(MAX_FILE_REVISION_LENGTH - 2)
            ))),
            Some(json!("reject")),
            Some(json!("overwrite")),
        ] {
            let mut body = base.clone();
            if let Some(value) = value {
                body[key] = value;
            } else {
                body.as_object_mut().unwrap().shift_remove(key);
            }
            cases.push(body);
        }
    }
    for body in cases {
        let actual = save_body(body.clone())
            .map(|request| request.0)
            .map_err(|error| as_domain_error(error.as_ref()).unwrap().code);
        let expected = parse_save_text_request(&body).ok_or(ErrorCode::VALIDATION_FAILED);
        assert_eq!(actual, expected, "{body}");
    }
}

#[test]
fn file_body_rejects_target_overrides_even_when_another_field_is_malformed() {
    let err = save_body(json!({ "executorId": null, "content": false }))
        .err()
        .unwrap();
    let error = as_domain_error(err.as_ref()).unwrap();
    assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
    assert_eq!(
        error.message,
        "File targets must be supplied in the URL, not the request body"
    );
}

#[test]
fn maps_a_requested_directory_read_failure_instead_of_returning_an_empty_tree() {
    let response = tree_error(
        DomainError::new(
            ErrorCode::FILE_PERMISSION_DENIED,
            "Permission denied",
            403,
            false,
        )
        .into(),
    )
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
    assert_eq!(body["errorCode"], "FILE_TREE_PERMISSION_DENIED");
    assert!(body.get("entries").is_none());
}

#[derive(Default)]
struct Probe {
    inspections: Cell<usize>,
    request_signal: Cell<Option<CancellationToken>>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionProjectService for Probe {
    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        assert_eq!(request.project_path, "/project");
        assert_eq!(request.include_git_repository, None);
        let options = options.unwrap();
        assert!(options.timeout_ms.is_none());
        let signal = options.signal.unwrap();
        let original = self.request_signal.take().expect("unexpected inspection");
        assert!(!original.is_cancelled());
        self.inspections.set(self.inspections.get() + 1);
        signal.cancel();
        assert!(
            original.is_cancelled(),
            "inspection must receive the request token"
        );
        Err("Aborted inspection".into())
    }

    async fn ticket_project_default(
        &self,
        _: TicketProjectDefaultRequest,
        _: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<garcon_contract::tickets::TicketProjectDefault> {
        panic!("unexpected ticket operation")
    }

    async fn resolve_file_mentions(
        &self,
        _: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        panic!("unexpected file mention operation")
    }
}

struct Fixture {
    root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
    probe: Rc<Probe>,
}

fn local_runtime() -> RuntimeFake {
    RuntimeFake::ready(ExecutorInfo {
        executor_id: LOCAL_EXECUTOR_ID.into(),
        instance_id: "synthetic-files-runtime".into(),
        project_base_path: "/project".into(),
        integration_ids: Vec::new(),
        services: ExecutorServices {
            files: true,
            git: false,
            gh: false,
            terminals: false,
            directory_creation: false,
            browser: false,
            script_evaluation: false,
        },
    })
}

impl Fixture {
    async fn start() -> Self {
        let probe = Rc::new(Probe::default());
        let runtime = local_runtime().with_project({
            let probe = probe.clone();
            move || probe.clone()
        });
        Self::open(probe, runtime).await
    }

    async fn open(probe: Rc<Probe>, runtime: RuntimeFake) -> Self {
        let root = tempfile::tempdir().unwrap();
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let executors = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
                logger: Rc::new(create_logger("file-routes-test")),
            },
            Rc::new(runtime),
        )
        .await
        .unwrap();
        Self {
            root,
            registry,
            executors,
            probe,
        }
    }

    async fn failing_files(files: Rc<FailingFiles>) -> Self {
        let runtime = local_runtime()
            .with_project(|| Rc::new(ResolvedProject))
            .with_files(move || files.clone());
        Self::open(Rc::new(Probe::default()), runtime).await
    }

    async fn request(
        &self,
        method: Method,
        endpoint: &str,
        query: &str,
        payload: &'static str,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let routes = self.routes();
        let path = format!("/api/v1/files/{endpoint}");
        let url = Url::parse(&format!("http://localhost{path}?{query}")).unwrap();
        let request = Request::builder()
            .method(method.clone())
            .uri(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(Bytes::from_static(payload.as_bytes())),
                CancellationToken::new(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &routes[&path][&method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(bytes)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), reply.headers().clone(), bytes.to_vec())
    }

    fn routes(&self) -> RouteMap<Route> {
        create_files_routes(self.registry.clone(), self.executors.clone())
    }
}

#[tokio::test]
async fn cancels_project_inspection_before_dispatching_file_operations() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let routes = f.routes();
            for (endpoint, method) in [
                ("list", Method::GET),
                ("identity", Method::GET),
                ("revision", Method::GET),
                ("content", Method::GET),
                ("text", Method::GET),
                ("text", Method::PUT),
            ] {
                let path = format!("/api/v1/files/{endpoint}");
                let url = Url::parse(&format!(
                    "http://localhost{path}?projectPath=/project&path=example.txt"
                ))
                .unwrap();
                let signal = CancellationToken::new();
                let payload = if method == Method::PUT {
                    Bytes::from_static(EDIT.as_bytes())
                } else {
                    Bytes::new()
                };
                let request = Request::builder()
                    .method(method.clone())
                    .uri(url.as_str())
                    .header(CONTENT_TYPE, "application/json")
                    .body(RequestBody::new(
                        http_body_util::Full::new(payload),
                        signal.clone(),
                    ))
                    .unwrap();
                f.probe.request_signal.set(Some(signal.clone()));
                let reply = invoke_raw_route(
                    &routes[&path][&method],
                    request,
                    url,
                    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
                )
                .await
                .unwrap();
                assert_eq!(reply.status().as_u16(), 499, "{method} {endpoint}");
                assert!(signal.is_cancelled());
            }
            assert_eq!(f.probe.inspections.get(), 6);
            f.executors.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_a_file_put_when_the_chat_moves_to_a_remote_executor_while_its_body_is_read() {
    LocalSet::new().run_until(async {
        let f = Fixture::start().await;
        let project = f.root.path().join("project");
        tokio::fs::create_dir(&project).await.unwrap();
        let file = project.join("example.txt");
        tokio::fs::write(&file, "unchanged").await.unwrap();
        let project = project.to_str().unwrap().to_owned();
        f.registry.add_chat(NewChatRegistryEntry::new(
            parse_chat_id(&json!(CHAT)).unwrap(), "direct-openai-compatible".into(),
            "synthetic-model".into(), project.clone(),
            ChatPreambleSelection { revision: 0, ordered_preamble_ids: Vec::new() },
        )).unwrap();
        let route = f.routes()["/api/v1/files/text"][&Method::PUT].clone();
        let path = format!("/api/v1/files/text?chatId={CHAT}&path=example.txt");
        let listener = Listener::bind("0.0.0.0", 0, 16 * 1024, Duration::ZERO).await.unwrap();
        let address = ([127,0,0,1], listener.local_addr().unwrap().port());
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let shutdown = CancellationToken::new();
        let running = tokio::task::spawn_local(listener.serve(move |request, peer| {
            let route = route.clone();
            let url = url.clone();
            async move {
                let reply = invoke_raw_route(&route, request, url, HttpRouteContext::new(None, peer)).await.unwrap();
                let (parts, RouteBody::Buffered(Some(body))) = reply.into_parts() else {
                    panic!("expected a buffered error");
                };
                Response::from_parts(parts, buffered_body(body))
            }
        }, shutdown.clone()));

        timeout(Duration::from_secs(5), async {
            let mut client = BufReader::new(TcpStream::connect(std::net::SocketAddr::from(address)).await.unwrap());
            client.write_all(format!(
                "PUT {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nExpect: 100-continue\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                EDIT.len(),
            ).as_bytes()).await.unwrap();
            let mut line = String::new();
            client.read_line(&mut line).await.unwrap();
            assert_eq!(line, "HTTP/1.1 100 Continue\r\n");
            line.clear();
            client.read_line(&mut line).await.unwrap();
            assert_eq!(line, "\r\n");
            f.registry.install_agent_ownership(CHAT, Some(REMOTE.into()), project, Default::default()).await.unwrap().unwrap();
            client.write_all(EDIT.as_bytes()).await.unwrap();
            let mut reply = String::new();
            client.read_to_string(&mut reply).await.unwrap();
            let (head, body) = reply.split_once("\r\n\r\n").unwrap();
            assert_eq!(head.split_ascii_whitespace().nth(1), Some("409"));
            assert_eq!(garcon_js::json::from_str::<Value>(body).unwrap()["errorCode"], "STALE_CHAT_OWNERSHIP");
        }).await.unwrap();
        assert_eq!(f.probe.inspections.get(), 0);
        assert_eq!(tokio::fs::read_to_string(file).await.unwrap(), "unchanged");
        shutdown.cancel();
        running.await.unwrap();
        f.executors.dispose().await.unwrap();
    }).await;
}

const LOCAL_FAILURE: &str = "synthetic local files failure";

type FilesFailure = fn() -> Box<dyn Error>;

#[derive(Default)]
struct FailingFiles {
    calls: Cell<usize>,
    failure: Cell<Option<FilesFailure>>,
}

impl FailingFiles {
    fn fail(&self) -> Box<dyn Error> {
        self.calls.set(self.calls.get() + 1);
        self.failure
            .get()
            .map_or_else(|| LOCAL_FAILURE.into(), |failure| failure())
    }
}

#[async_trait::async_trait(?Send)]
impl ExecutionFilesService for FailingFiles {
    async fn tree(
        &self,
        _: ExecutionDirectoryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileTreeResponse> {
        Err(self.fail())
    }

    async fn browse(
        &self,
        _: ExecutionDirectoryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<ExecutionFileEntry>> {
        Err(self.fail())
    }

    async fn list(
        &self,
        _: ExecutionFileListRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileList> {
        Err(self.fail())
    }

    async fn identity(
        &self,
        _: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<CanonicalFileIdentity> {
        Err(self.fail())
    }

    async fn revision(
        &self,
        _: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileRevisionResponse> {
        Err(self.fail())
    }

    async fn read(
        &self,
        _: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileRead> {
        Err(self.fail())
    }

    async fn read_bounded(
        &self,
        _: ExecutionFileReadRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileRead> {
        Err(self.fail())
    }

    async fn save(
        &self,
        _: ExecutionFileSave,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<SaveTextResponse> {
        Err(self.fail())
    }

    async fn create_directory(
        &self,
        _: ExecutionDirectoryCreation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<DirectoryEntry> {
        Err(self.fail())
    }
}

struct ResolvedProject;

#[async_trait::async_trait(?Send)]
impl ExecutionProjectService for ResolvedProject {
    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        Ok(ExecutionProjectInspectResponse {
            resolution: ProjectResolution::Available {
                effective_project_key: request.project_path,
            },
            is_git_repository: None,
        })
    }

    async fn ticket_project_default(
        &self,
        _: TicketProjectDefaultRequest,
        _: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<garcon_contract::tickets::TicketProjectDefault> {
        panic!("unexpected ticket operation")
    }

    async fn resolve_file_mentions(
        &self,
        _: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        panic!("unexpected file mention operation")
    }
}

fn directory_missing() -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::FILE_NOT_FOUND,
        "Synthetic directory missing",
        404,
        false,
    )
    .into()
}

fn session_lost_during_save() -> Box<dyn Error> {
    ExecutorSessionLostError::new(
        AgentDeliveryOutcome::Unknown,
        "synthetic session lost during save",
    )
    .into()
}

struct FilesCase {
    method: Method,
    endpoint: &'static str,
    query: String,
    payload: &'static str,
    failure: Option<FilesFailure>,
    calls: usize,
    status: StatusCode,
    body: &'static str,
}

#[tokio::test]
async fn files_failures_keep_their_reply_bytes_status_headers_executor_and_outcome() {
    LocalSet::new()
        .run_until(async {
            let files = Rc::new(FailingFiles::default());
            let f = Fixture::failing_files(files.clone()).await;
            let cases = [
                FilesCase {
                    method: Method::GET,
                    endpoint: "tree",
                    query: format!("executorId={REMOTE}&path=src"),
                    payload: "",
                    failure: None,
                    calls: 0,
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    body: r#"{"success":false,"error":"Executor is unavailable","errorCode":"EXECUTOR_UNAVAILABLE","retryable":true}"#,
                },
                FilesCase {
                    method: Method::GET,
                    endpoint: "tree",
                    query: "path=src".into(),
                    payload: "",
                    failure: Some(directory_missing),
                    calls: 1,
                    status: StatusCode::NOT_FOUND,
                    body: r#"{"success":false,"error":"Synthetic directory missing","errorCode":"FILE_TREE_DIRECTORY_NOT_FOUND","retryable":false}"#,
                },
                FilesCase {
                    method: Method::GET,
                    endpoint: "tree",
                    query: "path=src".into(),
                    payload: "",
                    failure: None,
                    calls: 1,
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    body: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
                },
                FilesCase {
                    method: Method::PUT,
                    endpoint: "text",
                    query: "projectPath=/project&path=example.txt".into(),
                    payload: EDIT,
                    failure: Some(session_lost_during_save),
                    calls: 1,
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    body: r#"{"success":false,"error":"synthetic session lost during save","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
                },
                FilesCase {
                    method: Method::PUT,
                    endpoint: "text",
                    query: "projectPath=/project&path=example.txt".into(),
                    payload: "{",
                    failure: None,
                    calls: 0,
                    status: StatusCode::BAD_REQUEST,
                    body: r#"{"success":false,"error":"Malformed JSON","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                FilesCase {
                    method: Method::PUT,
                    endpoint: "text",
                    query: "projectPath=/project&path=example.txt".into(),
                    payload: r#"{"content":"\ud800","expectedRevision":"v1:synthetic"}"#,
                    failure: None,
                    calls: 0,
                    status: StatusCode::BAD_REQUEST,
                    body: r#"{"success":false,"error":"Request body is not well-formed Unicode.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
            ];
            for case in cases {
                files.calls.set(0);
                files.failure.set(case.failure);
                let (status, headers, bytes) = f
                    .request(case.method, case.endpoint, &case.query, case.payload)
                    .await;
                assert_eq!(files.calls.get(), case.calls, "{}", case.query);
                assert_eq!(status, case.status, "{}", case.query);
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(String::from_utf8(bytes).unwrap(), case.body);
            }
            f.executors.dispose().await.unwrap();
        })
        .await;
}

#[test]
fn files_report_an_unexpected_failure_once() {
    if let Some(stderr) =
        panic_child::stderr_of("routes::files::tests::files_report_an_unexpected_failure_once")
    {
        let expected = format!("[http:error] Unhandled route error: {LOCAL_FAILURE}");
        assert_eq!(stderr.matches(&expected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        let files = Rc::new(FailingFiles::default());
        let f = Fixture::failing_files(files.clone()).await;
        let (status, _, _) = f.request(Method::GET, "tree", "path=src", "").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(files.calls.get(), 1);
        f.executors.dispose().await.unwrap();
    });
}
