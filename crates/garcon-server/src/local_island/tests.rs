use std::{cell::RefCell, future::pending, path::Path, sync::Arc, time::Duration};

use bytes::Bytes;
use garcon_base::{errors::error_metadata, executor_disconnect::as_agent_call_error};
use garcon_contract::{
    agent_execution::{
        AgentCredentialReference, AgentCredentialReferenceKind, AgentEndpointSelection,
    },
    api_providers::{ApiProtocol, ModelDiscoveryKind},
    chat_modes::ThinkingMode,
    project_resolution::ProjectResolution,
    tickets::TicketProjectKind,
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectRequest, ResolveFileMentionsRequest,
        TicketProjectDefaultRequest,
    },
    host::AgentResolvedCredential,
    services::AgentSingleQueryRequest,
};
use http_body_util::Full;
use hyper::{Request as HttpRequest, Response, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

use super::*;

const LIMIT: Duration = Duration::from_secs(15);
const DIRECT: &str = "direct-openai-compatible";

async fn options(root: &Path) -> LocalIslandOptions {
    LocalIslandOptions {
        project_base_path: garcon_base::path_boundary::realpath(root)
            .await
            .unwrap()
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/"),
        workspace_dir: root.join("state").to_string_lossy().into_owned(),
        user_shell: None,
        child_environment: None,
    }
}

fn no_credentials() -> CredentialResolver {
    Arc::new(|_, _| panic!("unexpected credential lookup"))
}

#[tokio::test]
async fn real_local_project_calls_use_owned_paths_and_preserve_abort_reason() {
    timeout(LIMIT, async {
        fn send_sync<T: Send + Sync>() {}
        fn send<T: Send>(_: T) {}
        send_sync::<ExecutorFacade>();
        let root = tempfile::tempdir().unwrap();
        let options = options(root.path()).await;
        let project = root.path().join("fixture-project");
        tokio::fs::create_dir(&project).await.unwrap();
        let project_path = format!("{}/fixture-project", options.project_base_path);
        tokio::fs::write(project.join("note.txt"), "Synthetic file mention")
            .await
            .unwrap();
        let island = LocalIsland::start(options, no_credentials()).await.unwrap();
        let facade = island.facade();
        send(facade.info());
        send(facade.inspect_project(
            ExecutionProjectInspectRequest {
                project_path: project_path.clone(),
                include_git_repository: None,
            },
            None,
        ));
        let info = facade.info().await.unwrap();
        assert_eq!(info.executor_id, LOCAL_EXECUTOR_ID);
        assert!(info.integration_ids.iter().any(|agent| agent == DIRECT));
        let inspect = facade
            .inspect_project(
                ExecutionProjectInspectRequest {
                    project_path: project_path.clone(),
                    include_git_repository: None,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            inspect.resolution,
            ProjectResolution::Available {
                effective_project_key: project_path.clone(),
            }
        );
        let default = facade
            .ticket_project_default(
                TicketProjectDefaultRequest {
                    project_path: project_path.clone(),
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            (default.project, default.kind),
            ("fixture-project".into(), TicketProjectKind::Folder)
        );
        let mentions = facade
            .resolve_file_mentions(
                ResolveFileMentionsRequest {
                    project_path: project_path.clone(),
                    command: "Read @note.txt".into(),
                },
                None,
            )
            .await
            .unwrap();
        assert!(mentions.contains("Synthetic file mention"), "{mentions}");

        let abort = crate::local_island::ExecutorAbortSignal::new();
        abort.abort(OwnedExecutorError::from_local(Box::new(
            garcon_base::errors::NamedError {
                name: "AbortError".into(),
                code: Some("STOPPED".into()),
                message: "Stop ticket scan".into(),
            },
        )));
        let error = facade
            .ticket_project_default(
                TicketProjectDefaultRequest { project_path },
                Some(garcon_interface::resources::ExecutorCallOptions {
                    signal: Some(abort),
                    ..Default::default()
                }),
            )
            .await
            .unwrap_err()
            .into_local();
        assert_eq!(error_metadata(error.as_ref()).code, Some("STOPPED"));
        assert_eq!(error.to_string(), "Stop ticket scan");
        assert!(
            error
                .source()
                .unwrap()
                .is::<garcon_base::errors::NamedError>()
        );
        island.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

struct Hold {
    entered: oneshot::Sender<thread::ThreadId>,
    release: oneshot::Receiver<()>,
}

impl Operation for Hold {
    const LANE: Lane = Lane::Work;
    type Output = ();

    async fn run(self, _: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<()> {
        assert_eq!(thread::current().name(), Some(THREAD_NAME));
        self.entered.send(thread::current().id()).unwrap();
        self.release.await?;
        Ok(())
    }
}

type HeldCall = (oneshot::Sender<()>, JoinHandle<ShutdownResult>);

async fn occupy_work(facade: &ExecutorFacade) -> Vec<HeldCall> {
    let mut calls = Vec::with_capacity(WORK_IN_FLIGHT);
    let mut owning_thread = None;
    for _ in 0..WORK_IN_FLIGHT {
        let (entered, ready) = oneshot::channel();
        let (open, release) = oneshot::channel();
        let facade = facade.clone();
        let call = tokio::spawn(async move { facade.call(Hold { entered, release }).await });
        let id = ready.await.unwrap();
        assert_ne!(id, thread::current().id());
        assert_eq!(*owning_thread.get_or_insert(id), id);
        calls.push((open, call));
    }
    calls
}

thread_local! {
    static AT_THREAD_EXIT: RefCell<Option<ExitWitness>> = const { RefCell::new(None) };
}

struct ExitWitness {
    arrived: Option<oneshot::Sender<()>>,
    release: std::sync::mpsc::Receiver<()>,
}

impl Drop for ExitWitness {
    fn drop(&mut self) {
        let _ = self.arrived.take().unwrap().send(());
        let _ = self.release.recv_timeout(LIMIT);
    }
}

#[tokio::test]
async fn saturated_work_does_not_block_control_and_shutdown_drains_before_off_runtime_join() {
    timeout(LIMIT, async {
        let root = tempfile::tempdir().unwrap();
        let (arrived, at_exit) = oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let island =
            LocalIsland::start_with(options(root.path()).await, no_credentials(), async |_| {
                AT_THREAD_EXIT.with_borrow_mut(|slot| {
                    *slot = Some(ExitWitness {
                        arrived: Some(arrived),
                        release: gate,
                    })
                });
                Ok(())
            })
            .await
            .unwrap();
        let facade = island.facade().clone();
        let mut availability = facade.subscribe_availability();
        assert_eq!(*availability.borrow(), ExecutorAvailability::Ready);
        let mut work = occupy_work(&facade).await;
        let (abandoned_release, abandoned_waiter) = work.pop().unwrap();
        abandoned_waiter.abort();
        assert!(abandoned_waiter.await.unwrap_err().is_cancelled());
        assert_eq!(facade.info().await.unwrap().executor_id, LOCAL_EXECUTOR_ID);

        let shutdown = tokio::spawn(island.shutdown());
        facade.work.closed().await;
        facade.control.closed().await;
        assert!(!shutdown.is_finished());
        assert_eq!(
            outcome(facade.info().await.unwrap_err()),
            AgentDeliveryOutcome::NotDispatched
        );
        for (open, call) in work {
            open.send(()).unwrap();
            call.await.unwrap().unwrap();
        }
        assert!(!shutdown.is_finished());
        abandoned_release.send(()).unwrap();
        availability.changed().await.unwrap();
        assert_eq!(*availability.borrow(), ExecutorAvailability::Disposed);
        at_exit.await.unwrap();
        assert!(!shutdown.is_finished(), "thread has not exited");
        release.send(()).unwrap();
        shutdown.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn post_start_failure_disposes_and_joins_before_returning() {
    timeout(LIMIT, async {
        let root = tempfile::tempdir().unwrap();
        let (disposed, observed) = oneshot::channel();
        let (arrived, mut at_exit) = oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        release.send(()).unwrap();
        let error =
            LocalIsland::start_with(options(root.path()).await, no_credentials(), async |api| {
                assert_eq!(thread::current().name(), Some(THREAD_NAME));
                assert_eq!(api.availability(), ExecutorAvailability::Ready);
                AT_THREAD_EXIT.with_borrow_mut(|slot| {
                    *slot = Some(ExitWitness {
                        arrived: Some(arrived),
                        release: gate,
                    })
                });
                let disposed = std::cell::Cell::new(Some(disposed));
                let unsubscribe = api.on_availability_changed(Rc::new(move |status| {
                    assert_eq!(status, ExecutorAvailability::Disposed);
                    disposed.take().unwrap().send(()).unwrap();
                }));
                tokio::task::spawn_local(async {
                    let _unsubscribe = unsubscribe;
                    pending::<()>().await;
                });
                Err("fixture startup verification failed".into())
            })
            .await
            .err()
            .unwrap();
        observed.await.unwrap();
        at_exit.try_recv().unwrap();
        assert_eq!(error.to_string(), "fixture startup verification failed");
    })
    .await
    .unwrap();
}

fn outcome(error: OwnedExecutorError) -> AgentDeliveryOutcome {
    as_agent_call_error(error.into_local().as_ref())
        .unwrap()
        .outcome
}

struct Panic;

impl Operation for Panic {
    const LANE: Lane = Lane::Control;
    type Output = ();

    async fn run(self, _: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<()> {
        panic!("synthetic island request panic");
    }
}

#[tokio::test]
async fn a_dispatch_panic_retires_the_island_and_distinguishes_queued_work() {
    timeout(LIMIT, async {
        let root = tempfile::tempdir().unwrap();
        let island = LocalIsland::start(options(root.path()).await, no_credentials())
            .await
            .unwrap();
        let facade = island.facade().clone();
        let work = occupy_work(&facade).await;
        let mut availability = facade.subscribe_availability();
        let (request, queued) = Request::new(DeadLetter);
        assert!(facade.work.send(request).await.is_ok());
        assert_eq!(
            outcome(facade.call(Panic).await.unwrap_err()),
            AgentDeliveryOutcome::Unknown
        );
        assert_eq!(
            outcome(queued.await.unwrap().unwrap_err()),
            AgentDeliveryOutcome::NotDispatched
        );
        for (_open, call) in work {
            assert_eq!(
                outcome(call.await.unwrap().unwrap_err()),
                AgentDeliveryOutcome::Unknown
            );
        }
        availability.changed().await.unwrap();
        assert_eq!(*availability.borrow(), ExecutorAvailability::Offline);
        assert_eq!(
            outcome(island.shutdown().await.unwrap_err()),
            AgentDeliveryOutcome::Unknown
        );
        assert_eq!(
            outcome(facade.info().await.unwrap_err()),
            AgentDeliveryOutcome::NotDispatched
        );
    })
    .await
    .unwrap();
}

struct DeadLetter;

impl Operation for DeadLetter {
    const LANE: Lane = Lane::Work;
    type Output = ();

    async fn run(self, _: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<()> {
        panic!("queued work dispatched after island panic");
    }
}

struct ModelReply {
    origin: String,
    entered: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
    served: JoinHandle<()>,
}

async fn model_reply(
    method: hyper::Method,
    path: &'static str,
    bearer: Option<&'static str>,
    body: &'static str,
    content_type: &'static str,
) -> ModelReply {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = format!("http://{}/v1", listener.local_addr().unwrap());
    let (arrived, entered) = oneshot::channel();
    let (release, blocked) = oneshot::channel();
    let served = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let gate = std::sync::Mutex::new(Some((arrived, blocked)));
        http1::Builder::new()
            .keep_alive(false)
            .serve_connection(
                TokioIo::new(socket),
                service_fn(move |request: HttpRequest<hyper::body::Incoming>| {
                    assert_eq!(request.method(), method);
                    assert_eq!(request.uri().path(), path);
                    assert_eq!(
                        request
                            .headers()
                            .get("authorization")
                            .map(|value| value.to_str().unwrap()),
                        bearer
                    );
                    let (arrived, blocked) = gate.lock().unwrap().take().unwrap();
                    async move {
                        arrived.send(()).unwrap();
                        blocked.await.unwrap();
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .header("content-type", content_type)
                                .body(Full::new(Bytes::from_static(body.as_bytes())))
                                .unwrap(),
                        )
                    }
                }),
            )
            .await
            .unwrap();
    });
    ModelReply {
        origin,
        entered,
        release,
        served,
    }
}

struct CredentialedQuery(AgentEndpointSelection);

impl Operation for CredentialedQuery {
    const LANE: Lane = Lane::Work;
    type Output = String;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<String> {
        let integration = api.get_agent_integration(DIRECT, None).await?;
        integration
            .single_query
            .as_ref()
            .unwrap()
            .run(AgentSingleQueryRequest {
                prompt: "Fixture prompt".into(),
                model: "fixture".into(),
                thinking_mode: ThinkingMode::None,
                timeout_ms: None,
                settings: integration.settings.defaults()?,
                endpoint: Some(self.0),
                signal: Default::default(),
            })
            .await
    }
}

#[tokio::test]
async fn real_model_discovery_and_reverse_credentials_progress_during_drain() {
    timeout(LIMIT, async {
        let root = tempfile::tempdir().unwrap();
        let discovery = model_reply(hyper::Method::GET, "/v1/models", None,
            r#"{"data":[{"id":"fixture","name":"Fixture model"}]}"#, "application/json").await;
        let inference = model_reply(hyper::Method::POST, "/v1/chat/completions", Some("Bearer synthetic-key"),
            concat!("data: {\"id\":\"fixture\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"fixture\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"), "text/event-stream").await;
        let (received, credential_requested) = oneshot::channel();
        let (release, permit) = oneshot::channel();
        let resolver = Arc::new({
            let gate = std::sync::Mutex::new(Some((received, permit)));
            move |origin: crate::local_island::CredentialOrigin, request: garcon_interface::host::AgentResolveCredentialRequest| {
                let (received, permit) = gate.lock().unwrap().take().unwrap();
                Box::pin(async move {
                    assert_eq!((origin.executor_id(), origin.integration_id()), (LOCAL_EXECUTOR_ID, DIRECT));
                    assert_eq!((request.reference.api_provider_id.as_str(), request.reference.endpoint_id.as_str(), request.reference.revision), ("fixture-provider", "fixture-endpoint", 2));
                    received.send(()).unwrap();
                    permit.await.unwrap();
                    Ok(Some(AgentResolvedCredential { kind: "api-key".into(), value: "synthetic-key".into() }))
                }) as reverse_credentials::CredentialFuture
            }
        });
        let island = LocalIsland::start(options(root.path()).await, resolver).await.unwrap();
        let facade = island.facade().clone();
        let discover = tokio::spawn({
            let facade = facade.clone();
            async move {
                facade.discover_api_provider_models(ApiProviderDiscoveryRequest {
                    protocol: ApiProtocol::OpenAiCompatible, base_url: discovery.origin,
                    api_key: None, model_discovery: ModelDiscoveryKind::OpenAiModels,
                }, None).await.unwrap()
            }
        });
        discovery.entered.await.unwrap();
        let reference = AgentCredentialReference {
            kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
            api_provider_id: "fixture-provider".into(), endpoint_id: "fixture-endpoint".into(), revision: 2,
        };
        let query = tokio::spawn({
            let facade = facade.clone();
            async move {
                facade.call(CredentialedQuery(AgentEndpointSelection {
                    api_provider_id: reference.api_provider_id.clone(), endpoint_id: reference.endpoint_id.clone(),
                    provider_label: "Fixture".into(), protocol: ApiProtocol::OpenAiCompatible,
                    base_url: inference.origin, model: "fixture".into(), is_local: true,
                    capabilities: None, headers: Default::default(), credential: Some(reference),
                })).await.unwrap()
            }
        });
        credential_requested.await.unwrap();
        assert!(!discover.is_finished());
        let shutdown = tokio::spawn(island.shutdown());
        facade.work.closed().await;
        release.send(()).unwrap();
        inference.entered.await.unwrap();
        inference.release.send(()).unwrap();
        assert_eq!(query.await.unwrap(), "answer");
        assert!(!shutdown.is_finished(), "model discovery is still held");
        discovery.release.send(()).unwrap();
        let models = discover.await.unwrap();
        assert!(models.success);
        assert_eq!(models.models.unwrap()[0].value, "fixture");
        shutdown.await.unwrap().unwrap();
        discovery.served.await.unwrap();
        inference.served.await.unwrap();
    }).await.unwrap();
}
