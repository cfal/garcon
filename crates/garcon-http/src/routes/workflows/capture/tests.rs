use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    net::SocketAddr,
};

use async_trait::async_trait;
use bytes::Bytes;
use garcon_base::log::create_logger;
use garcon_base::subscription::Subscription;
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::LOCAL_EXECUTOR_ID,
    file_contracts::{DirectoryEntry, FileTreeResponse, SaveTextResponse},
    project_resolution::ProjectUnavailableReason,
    tickets::TicketProjectDefault,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectResponse, ExecutionProjectService,
        ExecutionRuntimeApi, ExecutorAvailability, ExecutorInfo, ExecutorServices,
        ResolveFileMentionsRequest, TicketProjectDefaultRequest,
    },
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileEntry,
        ExecutionFileList, ExecutionFileListRequest, ExecutionFileRead, ExecutionFileSave,
    },
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    terminals::ExecutionTerminalService,
};
use garcon_remote_client::{
    executor_manager::ExecutorManagerOptions, remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, ServerPrincipal},
    listener::RequestBody,
};

use super::*;

const BASE: &str = "/work";
const ROOT: &str = "/work/flows";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const CAPTURE: &str = "/api/v1/workflows/capture";

enum Entry {
    File { bytes: Vec<u8>, revision: String },
    Link(String),
    Escape,
}

type Hook = Box<dyn FnOnce(&Disk)>;
type Swap = (&'static str, fn(&Disk));

#[derive(Default)]
struct Disk {
    entries: RefCell<BTreeMap<String, Entry>>,
    calls: RefCell<Vec<String>>,
    after_read: RefCell<Option<Hook>>,
    identity_delay: Cell<Duration>,
    identity_signal: RefCell<Option<CancellationToken>>,
    read_limits: RefCell<Vec<Option<usize>>>,
    inspections: Cell<usize>,
}

impl Disk {
    fn file(&self, path: &str, bytes: &[u8], revision: &str) {
        self.entries.borrow_mut().insert(
            format!("{ROOT}/{path}"),
            Entry::File {
                bytes: bytes.to_vec(),
                revision: revision.into(),
            },
        );
    }

    fn link(&self, path: &str, target: &str) {
        self.entries.borrow_mut().insert(
            format!("{ROOT}/{path}"),
            Entry::Link(format!("{ROOT}/{target}")),
        );
    }

    fn escape(&self, path: &str) {
        self.entries
            .borrow_mut()
            .insert(format!("{ROOT}/{path}"), Entry::Escape);
    }

    fn after_read(&self, hook: impl FnOnce(&Disk) + 'static) {
        *self.after_read.borrow_mut() = Some(Box::new(hook));
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    fn resolve(&self, target: &ExecutionFileTarget) -> ExecutorResult<(String, Vec<u8>, String)> {
        let mut path = format!("{}/{}", target.project_path, target.file_path);
        loop {
            match self.entries.borrow().get(&path) {
                Some(Entry::File { bytes, revision }) => {
                    return Ok((path, bytes.clone(), revision.clone()));
                }
                Some(Entry::Link(next)) => path = next.clone(),
                Some(Entry::Escape) => {
                    return Err(DomainError::new(
                        ErrorCode::FILE_OUTSIDE_ROOT,
                        "Path must be under project root",
                        403,
                        false,
                    )
                    .into());
                }
                None => {
                    return Err(DomainError::new(
                        ErrorCode::FILE_NOT_FOUND,
                        "File or directory not found",
                        404,
                        false,
                    )
                    .into());
                }
            }
        }
    }

    fn record(&self, operation: &str, target: &ExecutionFileTarget) {
        self.calls.borrow_mut().push(format!(
            "{operation} {}/{}",
            target.project_path, target.file_path
        ));
    }
}

#[async_trait(?Send)]
impl ExecutionFilesService for Disk {
    async fn tree(
        &self,
        _: ExecutionDirectoryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileTreeResponse> {
        panic!("capture never lists directories")
    }

    async fn browse(
        &self,
        _: ExecutionDirectoryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<ExecutionFileEntry>> {
        panic!("capture never browses")
    }

    async fn list(
        &self,
        _: ExecutionFileListRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileList> {
        panic!("capture never lists project files")
    }

    async fn identity(
        &self,
        request: ExecutionFileTarget,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<CanonicalFileIdentity> {
        let options = options.unwrap();
        assert!(options.timeout_ms.is_some());
        self.identity_signal.replace(options.signal);
        self.record("identity", &request);
        if !self.identity_delay.get().is_zero() {
            tokio::time::sleep(self.identity_delay.get()).await;
        }
        let (path, ..) = self.resolve(&request)?;
        let relative = path
            .strip_prefix(&format!("{}/", request.project_path))
            .ok_or("resolved outside the synthetic root")?;
        Ok(CanonicalFileIdentity {
            executor_id: LOCAL_EXECUTOR_ID.into(),
            canonical_file_root_path: request.project_path,
            normalized_relative_path: relative.into(),
            r#type: FileTreeEntryType::File,
        })
    }

    async fn revision(
        &self,
        request: ExecutionFileTarget,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<FileRevisionResponse> {
        self.record("revision", &request);
        Ok(match self.resolve(&request) {
            Ok((_, _, revision)) => FileRevisionResponse::Ready { revision },
            Err(error)
                if as_domain_error(error.as_ref())
                    .is_some_and(|e| e.code == ErrorCode::FILE_NOT_FOUND) =>
            {
                FileRevisionResponse::Missing
            }
            Err(error) => return Err(error),
        })
    }

    async fn read_bounded(
        &self,
        read: garcon_interface::files::ExecutionFileReadRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionFileRead> {
        self.read_limits.borrow_mut().push(read.max_bytes);
        let request = read.target;
        self.record("read", &request);
        let (path, bytes, revision) = self.resolve(&request)?;
        if read.max_bytes.is_some_and(|limit| bytes.len() > limit) {
            return Err(DomainError::new(
                ErrorCode::FILE_TOO_LARGE,
                "File exceeds read limit",
                413,
                false,
            )
            .into());
        }
        if let Some(hook) = self.after_read.borrow_mut().take() {
            hook(self);
        }
        Ok(ExecutionFileRead {
            bytes,
            path,
            revision,
        })
    }

    async fn save(
        &self,
        _: ExecutionFileSave,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<SaveTextResponse> {
        panic!("capture never writes")
    }

    async fn create_directory(
        &self,
        _: ExecutionDirectoryCreation,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<DirectoryEntry> {
        panic!("capture never creates directories")
    }
}

#[async_trait(?Send)]
impl ExecutionProjectService for Disk {
    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        self.inspections.set(self.inspections.get() + 1);
        let resolution = if request.project_path.starts_with(BASE) {
            ProjectResolution::Available {
                effective_project_key: request.project_path,
            }
        } else {
            ProjectResolution::Unavailable {
                reason: ProjectUnavailableReason::OutsideBase,
            }
        };
        Ok(ExecutionProjectInspectResponse {
            resolution,
            is_git_repository: None,
        })
    }

    async fn ticket_project_default(
        &self,
        _: TicketProjectDefaultRequest,
        _: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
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

struct Local(Rc<Disk>);

#[async_trait(?Send)]
impl ExecutionRuntimeApi for Local {
    fn id(&self) -> &str {
        LOCAL_EXECUTOR_ID
    }

    fn availability(&self) -> ExecutorAvailability {
        ExecutorAvailability::Ready
    }

    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        Ok(ExecutorInfo {
            executor_id: self.id().into(),
            instance_id: "synthetic-capture-runtime".into(),
            project_base_path: BASE.into(),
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

    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        panic!("unexpected agent lookup")
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        Ok(self.0.clone())
    }

    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        panic!("unexpected model discovery")
    }

    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        Ok(self.0.clone())
    }

    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        panic!("unexpected Git lookup")
    }

    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        panic!("unexpected GH lookup")
    }

    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        panic!("unexpected terminal lookup")
    }

    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        panic!("unexpected browser lookup")
    }

    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Subscription {
        Subscription::new(|| {})
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

struct Fixture {
    _config: tempfile::TempDir,
    executors: Rc<ExecutorManager>,
    codec: Rc<JsonCodec>,
    deadline: Cell<Duration>,
    disk: Rc<Disk>,
}

impl Fixture {
    async fn start() -> Self {
        let config = tempfile::tempdir().unwrap();
        let disk = Rc::new(Disk::default());
        let store = ExecutorConfigStore::open(config.path().to_str().unwrap())
            .await
            .unwrap();
        let executors = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config: store,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
                logger: Rc::new(create_logger("workflow-capture-test")),
            },
            Rc::new(Local(disk.clone())),
        )
        .await
        .unwrap();
        Self {
            _config: config,
            executors,
            codec: Rc::new(JsonCodec::new()),
            deadline: Cell::new(CAPTURE_TIMEOUT),
            disk,
        }
    }

    async fn post_as(&self, body: &Value, context: HttpRouteContext) -> (StatusCode, Value) {
        let routes = capture_routes(
            self.executors.clone(),
            self.codec.clone(),
            self.deadline.get(),
        );
        let url = Url::parse(&format!("http://localhost{CAPTURE}")).unwrap();
        let request = Request::builder()
            .method(Method::POST)
            .uri(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(Bytes::from(serde_json::to_vec(body).unwrap())),
                CancellationToken::new(),
            ))
            .unwrap();
        let reply = invoke_raw_route(&routes[CAPTURE][&Method::POST], request, url, context)
            .await
            .unwrap();
        let status = reply.status();
        let (_, RouteBody::Buffered(Some(bytes))) = reply.into_parts() else {
            panic!("expected a buffered JSON reply");
        };
        (status, garcon_js::json::from_slice(&bytes).unwrap())
    }

    async fn post(&self, body: &Value) -> (StatusCode, Value) {
        self.post_as(body, browser()).await
    }

    async fn finish(self) {
        self.codec.close_and_join().await;
        self.executors.dispose().await.unwrap();
    }
}

fn browser() -> HttpRouteContext {
    HttpRouteContext::new(
        Some(ServerPrincipal::Local),
        SocketAddr::from(([127, 0, 0, 1], 0)),
    )
}

fn manifest(files: Value) -> Value {
    json!({
        "executorId": LOCAL_EXECUTOR_ID,
        "projectPath": ROOT,
        "entry": "main.py",
        "files": files,
    })
}

fn code(reply: &(StatusCode, Value)) -> (u16, &str) {
    (
        reply.0.as_u16(),
        reply.1["errorCode"].as_str().unwrap_or_default(),
    )
}

async fn run(test: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::start().await;
            test(&fixture).await;
            fixture.finish().await;
        })
        .await;
}

#[tokio::test]
async fn captures_exact_source_bytes_and_bound_unsaved_buffers_into_one_bundle() {
    run(async |f| {
        f.disk
            .file("main.py", b"\xef\xbb\xbfvalue = 1\r\n", "v1:main");
        f.disk.file("lib/helper.py", b"x = 1\n", "v1:helper");
        f.disk.file("prompts/fix.md", b"on disk\n", "v1:prompt");
        let (status, body) = f
            .post(&manifest(json!([
                {"path": "main.py", "expectedRevision": "v1:main"},
                {"path": "lib/helper.py"},
                {"path": "prompts/fix.md", "expectedRevision": "v1:prompt", "buffer": {
                    "identity": {
                        "executorId": LOCAL_EXECUTOR_ID,
                        "canonicalFileRootPath": BASE,
                        "normalizedRelativePath": "flows/prompts/fix.md"
                    },
                    "content": "unsaved\r\nedit"
                }}
            ])))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let response: WorkflowCaptureResponse = serde_json::from_value(body).unwrap();
        assert_eq!(response.executor_id, LOCAL_EXECUTOR_ID);
        assert_eq!(response.root_path, ROOT);
        assert_eq!(response.bundle_digest, response.bundle.digest());
        assert_eq!(
            response.bundle,
            WorkflowBundle {
                run_defaults: None,
                entry: "main.py".into(),
                semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
                files: BTreeMap::from([
                    ("lib/helper.py".into(), "x = 1\n".into()),
                    ("main.py".into(), "\u{feff}value = 1\r\n".into()),
                    ("prompts/fix.md".into(), "unsaved\r\nedit".into()),
                ]),
            }
        );
        assert_eq!(
            response
                .files
                .iter()
                .map(|f| (f.path.as_str(), f.revision.as_str(), f.origin))
                .collect::<Vec<_>>(),
            [
                ("main.py", "v1:main", WorkflowCaptureOrigin::File),
                ("lib/helper.py", "v1:helper", WorkflowCaptureOrigin::File),
                ("prompts/fix.md", "v1:prompt", WorkflowCaptureOrigin::Buffer),
            ]
        );
        let calls = f.disk.calls();
        assert!(!calls.contains(&format!("read {ROOT}/prompts/fix.md")));
        let last_read = calls.iter().rposition(|c| c.starts_with("read ")).unwrap();
        for path in ["main.py", "lib/helper.py", "prompts/fix.md"] {
            for check in ["identity", "revision"] {
                assert!(
                    calls[last_read..].contains(&format!("{check} {ROOT}/{path}")),
                    "{check} {path} after the last read: {calls:?}"
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn decodes_through_the_shared_codec_before_any_executor_call() {
    run(async |f| {
        f.disk.file("main.py", b"value = 1\n", "v1:main");
        f.codec.close_and_join().await;
        let reply = f
            .post(&manifest(
                json!([{"path": "main.py", "expectedRevision": "v1:main"}]),
            ))
            .await;
        assert_eq!(code(&reply), (503, "SERVER_SHUTTING_DOWN"), "{}", reply.1);
        assert!(f.disk.calls().is_empty(), "{:?}", f.disk.calls());
    })
    .await;
}

#[tokio::test]
async fn refuses_invalid_manifests_before_touching_the_executor() {
    run(async |f| {
        for files in [
            json!([{"path": "../main.py"}]),
            json!([{"path": "main.py"}, {"path": "main.py"}]),
            json!([{"path": "main.py"}, {"path": "MAIN.py"}]),
            json!([{"path": "other.py"}]),
            json!([{"path": "main.py", "buffer": {
                "identity": {"executorId": "local", "canonicalFileRootPath": ROOT, "normalizedRelativePath": "main.py"},
                "content": "unbound"
            }}]),
        ] {
            let reply = f.post(&manifest(files)).await;
            assert_eq!(code(&reply), (400, "WORKFLOW_VALIDATION_FAILED"), "{}", reply.1);
        }
        let mut too_many = manifest(json!((0..=64).map(|i| json!({"path": format!("f{i}.py")})).collect::<Vec<_>>()));
        too_many["entry"] = json!("f0.py");
        assert_eq!(code(&f.post(&too_many).await), (400, "WORKFLOW_VALIDATION_FAILED"));
        assert!(f.disk.calls().is_empty());
        assert_eq!(f.disk.inspections.get(), 0);
    })
    .await;
}

#[tokio::test]
async fn is_reachable_only_from_browser_ingress() {
    run(async |f| {
        f.disk.file("main.py", b"value = 1", "v1:main");
        let body = manifest(json!([{"path": "main.py"}]));
        for context in [
            HttpRouteContext::private_cli(None),
            HttpRouteContext::delegated(REMOTE.into(), || Ok(())),
            HttpRouteContext::new(None, SocketAddr::from(([127, 0, 0, 1], 0))),
        ] {
            let reply = f.post_as(&body, context).await;
            assert_eq!(code(&reply), (403, "WORKFLOW_BROWSER_REQUIRED"));
        }
        assert!(f.disk.calls().is_empty());
        assert!(garcon_link::cli_protocol::cli_route("POST", CAPTURE).is_err());
    })
    .await;
}

#[tokio::test]
async fn an_unavailable_executor_never_falls_back_to_local() {
    run(async |f| {
        f.disk.file("main.py", b"value = 1", "v1:main");
        let mut body = manifest(json!([{"path": "main.py"}]));
        body["executorId"] = json!(REMOTE);
        assert_eq!(code(&f.post(&body).await), (503, "EXECUTOR_UNAVAILABLE"));
        body["executorId"] = json!(LOCAL_EXECUTOR_ID);
        body["projectPath"] = json!("/elsewhere");
        assert_eq!(code(&f.post(&body).await), (403, "outside_project_base"));
        assert!(f.disk.calls().is_empty());
    })
    .await;
}

#[tokio::test]
async fn refuses_aliases_duplicates_and_escaping_links() {
    run(async |f| {
        f.disk.file("main.py", b"value = 1", "v1:main");
        f.disk.file("hard.py", b"value = 1", "v1:main");
        f.disk.link("alias.py", "main.py");
        f.disk.escape("escape.py");
        let alias = f
            .post(&manifest(
                json!([{"path": "main.py"}, {"path": "alias.py"}]),
            ))
            .await;
        assert_eq!(code(&alias), (409, "WORKFLOW_CAPTURE_ALIAS"));
        let hard = f
            .post(&manifest(json!([{"path": "main.py"}, {"path": "hard.py"}])))
            .await;
        assert_eq!(code(&hard), (409, "WORKFLOW_CAPTURE_ALIAS"));
        let escape = f
            .post(&manifest(
                json!([{"path": "main.py"}, {"path": "escape.py"}]),
            ))
            .await;
        assert_eq!(code(&escape), (403, "FILE_OUTSIDE_ROOT"));
        let missing = f
            .post(&manifest(
                json!([{"path": "main.py"}, {"path": "absent.py"}]),
            ))
            .await;
        assert_eq!(code(&missing), (404, "FILE_NOT_FOUND"));
        assert!(
            !f.disk
                .calls()
                .iter()
                .any(|c| c.contains("escape.py") && c.starts_with("read"))
        );
    })
    .await;
}

#[tokio::test]
async fn binds_unsaved_content_to_its_document_and_revision() {
    run(async |f| {
        f.disk.file("main.py", b"value = 1", "v1:main");
        f.disk.file("other.py", b"value = 2", "v1:other");
        let buffered = |relative: &str, revision: &str| {
            manifest(
                json!([{"path": "main.py", "expectedRevision": revision, "buffer": {
                    "identity": {
                        "executorId": LOCAL_EXECUTOR_ID,
                        "canonicalFileRootPath": ROOT,
                        "normalizedRelativePath": relative
                    },
                    "content": "value = 3"
                }}]),
            )
        };
        assert_eq!(
            code(&f.post(&buffered("other.py", "v1:main")).await),
            (409, "WORKFLOW_CAPTURE_BUFFER_MISMATCH")
        );
        f.disk.file("hard.py", b"value = 1", "v1:main");
        assert_eq!(
            code(&f.post(&buffered("hard.py", "v1:main")).await),
            (409, "WORKFLOW_CAPTURE_BUFFER_MISMATCH")
        );
        let mut elsewhere = buffered("main.py", "v1:main");
        elsewhere["files"][0]["buffer"]["identity"]["canonicalFileRootPath"] = json!("/unrelated");
        assert_eq!(
            code(&f.post(&elsewhere).await),
            (409, "WORKFLOW_CAPTURE_BUFFER_MISMATCH")
        );
        assert!(
            !f.disk.calls().iter().any(|c| c.contains("/unrelated")
                || c.contains("hard.py")
                || c.contains("other.py"))
        );
        f.disk.link("old-name.py", "main.py");
        assert_eq!(
            code(&f.post(&buffered("old-name.py", "v1:main")).await),
            (409, "WORKFLOW_CAPTURE_BUFFER_MISMATCH")
        );
        assert_eq!(
            code(&f.post(&buffered("main.py", "v1:stale")).await),
            (409, "FILE_REVISION_CONFLICT")
        );
        let (status, body) = f.post(&buffered("main.py", "v1:main")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["bundle"]["files"]["main.py"], "value = 3");
    })
    .await;
}

#[tokio::test]
async fn refuses_stale_binary_and_oversized_sources() {
    run(async |f| {
        f.disk.file("main.py", b"value = 1", "v1:main");
        f.disk.file("binary.dat", b"\xff\xfe\x00", "v1:binary");
        f.disk.file(
            "big-a.txt",
            &vec![b'a'; WORKFLOW_MAX_BUNDLE_BYTES / 2],
            "v1:big-a",
        );
        f.disk.file(
            "big-b.txt",
            &vec![b'b'; WORKFLOW_MAX_BUNDLE_BYTES / 2],
            "v1:big-b",
        );
        let stale = f
            .post(&manifest(
                json!([{"path": "main.py", "expectedRevision": "v1:before"}]),
            ))
            .await;
        assert_eq!(code(&stale), (409, "FILE_REVISION_CONFLICT"));
        let binary = f
            .post(&manifest(
                json!([{"path": "main.py"}, {"path": "binary.dat"}]),
            ))
            .await;
        assert_eq!(code(&binary), (422, "WORKFLOW_CAPTURE_NOT_UTF8"));
        let large = f
            .post(&manifest(json!([
                {"path": "main.py"}, {"path": "big-a.txt"}, {"path": "big-b.txt"}
            ])))
            .await;
        assert_eq!(code(&large), (413, "WORKFLOW_CAPTURE_TOO_LARGE"));
        let names = "main.py".len() + "big-a.txt".len() + "big-b.txt".len();
        assert_eq!(
            f.disk.read_limits.borrow().last().copied(),
            Some(Some(
                WORKFLOW_MAX_BUNDLE_BYTES / 2 - names - b"value = 1".len()
            ))
        );
    })
    .await;
}

#[tokio::test]
async fn the_whole_manifest_shares_one_deadline_and_cancels_outstanding_reads() {
    run(async |f| {
        f.deadline.set(Duration::from_millis(300));
        f.disk.file("main.py", b"value = 1", "v1:main");
        f.disk.file("other.py", b"value = 2", "v1:other");
        f.disk.identity_delay.set(Duration::from_secs(20));
        let reply = f
            .post(&manifest(json!([{"path":"main.py"},{"path":"other.py"}])))
            .await;
        assert_eq!(code(&reply), (504, "REQUEST_TIMEOUT"));
        assert!(
            f.disk
                .identity_signal
                .borrow()
                .as_ref()
                .unwrap()
                .is_cancelled()
        );
        assert!(f.disk.read_limits.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn refuses_a_capture_whose_sources_change_after_they_were_read() {
    run(async |f| {
        let fresh = |disk: &Disk| {
            disk.entries.borrow_mut().clear();
            disk.file("main.py", b"value = 1", "v1:main");
            disk.file("lib/helper.py", b"value = {}", "v1:helper");
            disk.file("decoy.py", b"value = 'decoy'", "v1:decoy");
        };
        let swaps: [Swap; 4] = [
            ("edited after its read", |d| {
                d.file("main.py", b"value = 2", "v1:edited")
            }),
            ("switched to an escaping link", |d| d.escape("main.py")),
            ("switched to an in-root link", |d| {
                d.link("main.py", "decoy.py")
            }),
            ("removed", |d| {
                d.entries.borrow_mut().remove(&format!("{ROOT}/main.py"));
            }),
        ];
        let before_another_read = manifest(json!([{"path": "main.py"}, {"path": "lib/helper.py"}]));
        let after_the_last_read = manifest(json!([{"path": "main.py"}]));
        for body in [&before_another_read, &after_the_last_read] {
            for (label, swap) in swaps {
                fresh(&f.disk);
                f.disk.after_read(swap);
                let reply = f.post(body).await;
                assert_eq!(
                    code(&reply),
                    (409, "FILE_CHANGED_DURING_READ"),
                    "{label}: {}",
                    reply.1
                );
                assert_eq!(reply.1["retryable"], true, "{label}");
            }
        }
        let body = before_another_read;
        fresh(&f.disk);
        f.disk.after_read(|_| {});
        assert_eq!(f.post(&body).await.0, StatusCode::OK);
    })
    .await;
}
