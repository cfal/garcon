use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use garcon_agents_common::forking::fork_jsonl::{
    ForkJsonlOutcome, ForkJsonlRequest, ForkTranscriptTransformResult, TransformEntries,
    fork_jsonl_transcript,
};
use garcon_base::workspace_lease::AcquireWorkspaceLeaseError;
use garcon_interface::native_fork::{
    AgentNativeFork, AgentNativeForkOutcome, AgentNativeForkRequest,
};
use garcon_interface::producer::AgentEstablishedSession;
use garcon_interface::resources::AgentInstanceCallOptions;
use garcon_link::rpc::RpcResult;
use tokio::fs;
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

fn worker_options(root: &Path) -> ExecutorWorkerOptions {
    let root = root.to_str().unwrap();
    ExecutorWorkerOptions {
        config_dir: root.into(),
        project_base_path: root.into(),
        advertised_url: None,
        connection: WorkerConnection::Listen {
            port: 0,
            bind_address: "0.0.0.0".into(),
            tls: None,
        },
        no_tls: true,
        allow_unverified_tls: false,
    }
}

fn without_retries() -> WorkspaceLeaseOptions {
    WorkspaceLeaseOptions {
        retries: Some(0),
        ..Default::default()
    }
}

async fn assert_lease_released(data: &Path) {
    let lease = acquire_workspace_lease(data, without_retries())
        .await
        .unwrap();
    lease.release().await.unwrap();
}

#[tokio::test]
async fn exhausted_link_listener_returns_an_error_after_worker_cleanup() {
    use garcon_base::panic_containment::test_fault;

    timeout(
        Duration::from_secs(10),
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("executor");
            let _fault = test_fault::arm_times("executor-link.accept", 5);
            let result = Executor::serve_with_gateway(
                worker_options(root.path()),
                Vec::new(),
                CancellationToken::new(),
                start_gateway,
                |_, _| Ok(()),
            )
            .await;
            assert_eq!(
                result.unwrap_err().to_string(),
                "Executor link listener could not recover"
            );
            assert_lease_released(&data).await;
            assert!(!fs::try_exists(data.join("runtime.json")).await.unwrap());

            let stop = CancellationToken::new();
            Executor::serve_with_gateway(
                worker_options(root.path()),
                Vec::new(),
                stop.clone(),
                start_gateway,
                |_, _| {
                    stop.cancel();
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_lease_released(&data).await;
        }),
    )
    .await
    .unwrap();
}

const HELD_EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";

fn install_held_file_save(
    worker: &Worker,
    data_dir: &str,
    entered: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
) -> ExecutorResult<()> {
    let mut executor = Executor::build_unstarted(
        ExecutorOptions {
            executor_id: HELD_EXECUTOR.into(),
            integrations: None,
            ..local_options(data_dir)
        },
        &[],
        &worker.coordination,
    )?;
    let api = Rc::get_mut(&mut executor.api).unwrap();
    let lifetime = api.lifetime.clone();
    let barrier = RefCell::new(Some((entered, resume)));
    api.files = Rc::new(FilesService::new(FilesServiceOptions {
        coordination: worker.coordination.files.clone(),
        project_base_path: data_dir.to_owned(),
        executor_id: HELD_EXECUTOR.into(),
        assert_available: Some(Rc::new(move |options| lifetime.available(options))),
        before_write: Some(Rc::new(move || {
            let (entered, resume) = barrier.take().expect("one admitted save");
            Box::pin(async move {
                entered.send(()).unwrap();
                resume.await.unwrap();
            })
        })),
        ..Default::default()
    }));
    worker.executor.replace(Some(executor));
    Ok(())
}

struct HeldWorker {
    stop: CancellationToken,
    result: JoinHandle<ExecutorResult<()>>,
    controller: Rc<WebSocketLink>,
    connection: Rc<ExecutorRpcConnection>,
    _session: Subscription,
}

impl HeldWorker {
    async fn start(
        root: &Path,
        install: impl FnOnce(&Worker, &str) -> ExecutorResult<()> + 'static,
    ) -> Self {
        let secret = create_executor_secret().unwrap();
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret.clone());
        options.no_tls = true;
        options.executor_id = Some(HELD_EXECUTOR.into());
        let controller = WebSocketLink::new(options).unwrap();
        let (attach, mut attached) = mpsc::unbounded_channel();
        let session = controller
            .on_session(Rc::new({
                let controller = Rc::downgrade(&controller);
                move |transport| {
                    let connection = ExecutorRpcConnection::new(
                        controller.upgrade().unwrap(),
                        transport,
                        Default::default(),
                    )?;
                    assert!(attach.send(connection).is_ok());
                    Ok(())
                }
            }))
            .unwrap();
        let url = controller.listen(0, "127.0.0.1", None).await.unwrap();

        let stop = CancellationToken::new();
        let result = tokio::task::spawn_local(Executor::serve_with_gateway(
            ExecutorWorkerOptions {
                connection: WorkerConnection::Dial { url, secret },
                ..worker_options(root)
            },
            Vec::new(),
            stop.clone(),
            async move |endpoint, worker| {
                install(worker, &worker.data_dir)?;
                start_gateway(endpoint, worker).await
            },
            |_, _| unreachable!("the worker dials the controller"),
        ));

        let connection = attached.recv().await.unwrap();
        connection.primary.transport.ready().await.unwrap();
        connection.activate().unwrap();
        Self {
            stop,
            result,
            controller,
            connection,
            _session: session,
        }
    }

    async fn stop_while_parked(
        &mut self,
        data: &Path,
        reply: impl Future<Output = RpcResult>,
        operation: &str,
    ) {
        self.stop.cancel();
        assert!(
            reply.await.is_err(),
            "the link retires while the write is admitted"
        );

        let returned = timeout(Duration::from_secs(1), &mut self.result).await;
        match acquire_workspace_lease(data, without_retries()).await {
            Err(AcquireWorkspaceLeaseError::InUse(_)) => {}
            Ok(lease) => {
                lease.release().await.unwrap();
                panic!("worker released its lease while an admitted {operation} was parked");
            }
            Err(error) => panic!("unexpected lease error: {error}"),
        }
        assert!(
            returned.is_err(),
            "worker returned before its parked write settled"
        );
    }

    async fn finish(self, data: &Path, target: &Path, expected: &str) {
        self.result.await.unwrap().unwrap();
        assert_eq!(fs::read_to_string(target).await.unwrap(), expected);
        assert_lease_released(data).await;
        self.controller.dispose().await;
    }
}

#[tokio::test]
async fn worker_keeps_its_lease_until_an_admitted_bulk_save_commits() {
    timeout(Duration::from_secs(10), LocalSet::new().run_until(async {
        const SAVED: &str = "Settled worker write";
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("executor");
        let file = data.join("held.txt");
        fs::create_dir(&data).await.unwrap();
        fs::write(&file, "original").await.unwrap();
        let (entered, admitted) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let mut worker = HeldWorker::start(root.path(), move |worker, data_dir| {
            install_held_file_save(worker, data_dir, entered, resume)
        }).await;
        let bulk = worker.connection.bulk.wait(None, None).await.unwrap();
        let target = json!({ "projectPath": data.to_str().unwrap(), "filePath": "held.txt" });
        let revision = worker.connection.primary.call("", RpcMethod::FilesRevision, Opaque::from_value(target.clone()), Default::default())
            .await.unwrap().unwrap();
        let save = bulk.call("", RpcMethod::FilesSave, Opaque::from_value(json!({
            "projectPath": target["projectPath"], "filePath": target["filePath"],
            "data": STANDARD.encode(SAVED), "expectedRevision": revision["revision"], "conflictResolution": "reject",
        })), Default::default());
        admitted.await.unwrap();
        worker.stop_while_parked(&data, save, "bulk save").await;
        assert_eq!(fs::read_to_string(&file).await.unwrap(), "original");
        release.send(()).unwrap();
        worker.finish(&data, &file, SAVED).await;
    })).await.unwrap();
}

struct HeldFork {
    calls: Rc<std::cell::Cell<usize>>,
    definition: &'static dyn AgentIntegrationDefinition,
    data_dir: String,
    transform: Rc<TransformEntries>,
}

#[async_trait(?Send)]
impl AgentNativeFork for HeldFork {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome> {
        assert!(!request.signal.is_cancelled());
        self.calls.set(self.calls.get() + 1);
        let target = format!("{}/fork.jsonl", self.data_dir);
        let outcome = fork_jsonl_transcript(ForkJsonlRequest {
            source_path: format!("{}/source.jsonl", self.data_dir),
            source_agent_session_id: request.source.agent_session_id.unwrap(),
            cutoff_line: None,
            allow_unmaterialized_whole_session: false,
            leading_line_count: None,
            retained_message_counts: Default::default(),
            rewrite_entry: None,
            transform_entries: Some(Rc::clone(&self.transform)),
            create_target_path: Some(Rc::new(move |_| Ok(target.clone()))),
        })
        .await?;
        let ForkJsonlOutcome::Materialized {
            agent_session_id, ..
        } = outcome
        else {
            unreachable!("a nonempty source materializes a fork");
        };
        Ok(AgentNativeForkOutcome::Materialized {
            session: AgentEstablishedSession {
                agent_session_id,
                native_session: None,
                native_seed_receipt: None,
            },
        })
    }

    async fn discard(
        &self,
        _: AgentEstablishedSession,
        _: CancellationToken,
        _: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()> {
        unreachable!("the test dispatches one fork")
    }
}

impl AgentIntegrationDefinition for HeldFork {
    fn integration_id(&self) -> &str {
        self.definition.integration_id()
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        let mut integration = self.definition.create(host);
        integration.forking = Some(Rc::new(Self {
            calls: self.calls.clone(),
            definition: self.definition,
            data_dir: self.data_dir.clone(),
            transform: Rc::clone(&self.transform),
        }));
        integration
    }
}

async fn fork_worker(
    root: &Path,
    calls: Rc<std::cell::Cell<usize>>,
    transform: Rc<TransformEntries>,
) -> (HeldWorker, &'static str) {
    let provider = default_agent_integrations()
        .into_iter()
        .find(|definition| definition.integration_id() == "pi")
        .unwrap();
    let worker = HeldWorker::start(root, move |worker, data_dir| {
        let definition = HeldFork {
            calls,
            definition: provider,
            data_dir: data_dir.to_owned(),
            transform,
        };
        let executor = Executor::build_unstarted(
            ExecutorOptions {
                executor_id: HELD_EXECUTOR.into(),
                ..local_options(data_dir)
            },
            &[&definition],
            &worker.coordination,
        )?;
        worker.executor.replace(Some(executor));
        Ok(())
    })
    .await;
    let id = provider.integration_id();
    (worker, id)
}

fn fork_request(id: &str, project_path: &str) -> Opaque {
    let settings = json!({ "ownerId": id, "schemaVersion": 1, "values": {} });
    Opaque::from_value(json!({
        "chatId": "fork", "expectedProjectPath": project_path, "projectPath": project_path, "model": "synthetic",
        "permissionMode": "default", "thinkingMode": "none",
        "settings": settings, "atUserInput": false, "prompted": false, "providerMeta": null,
        "source": {
            "chatId": "source", "agentId": id, "agentSessionId": "source",
            "projectPath": project_path, "model": "synthetic", "carryOverRevision": "", "settings": settings,
        },
    }))
}

#[cfg(unix)]
#[tokio::test]
async fn worker_rejects_redirected_and_missing_projects_before_native_fork() {
    timeout(
        Duration::from_secs(10),
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("executor");
            fs::create_dir(&data).await.unwrap();
            let calls = Rc::new(std::cell::Cell::new(0));
            let (worker, id) =
                fork_worker(root.path(), calls.clone(), Rc::new(|_| unreachable!())).await;
            let project = data.join("project");
            fs::symlink(&data, &project).await.unwrap();
            for code in [
                ErrorCode::STALE_CHAT_OWNERSHIP,
                ErrorCode::PROJECT_UNAVAILABLE,
            ] {
                let error = worker
                    .connection
                    .primary
                    .call(
                        id,
                        RpcMethod::ForkingFork,
                        fork_request(id, project.to_str().unwrap()),
                        Default::default(),
                    )
                    .await
                    .unwrap_err();
                let error = error.downcast_ref::<DomainError>().unwrap();
                assert_eq!((error.status, error.code), (409, code));
                assert_eq!(calls.get(), 0);
                if code == ErrorCode::STALE_CHAT_OWNERSHIP {
                    fs::remove_file(&project).await.unwrap();
                }
            }
            worker.stop.cancel();
            worker.result.await.unwrap().unwrap();
            worker.controller.dispose().await;
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn worker_keeps_its_lease_until_an_admitted_native_fork_commits() {
    timeout(
        Duration::from_secs(10),
        LocalSet::new().run_until(async {
            const SOURCE: &str = "{\"type\":\"message\",\"content\":\"held\"}\n";
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("executor");
            let target = data.join("fork.jsonl");
            fs::create_dir(&data).await.unwrap();
            fs::write(data.join("source.jsonl"), SOURCE).await.unwrap();
            let (entered, admitted) = oneshot::channel();
            let (release, resume) = oneshot::channel();
            let barrier = RefCell::new(Some((entered, resume)));
            let (mut worker, id) = fork_worker(
                root.path(),
                Default::default(),
                Rc::new(move |input| {
                    let (entered, resume) = barrier.take().expect("one admitted native fork");
                    Box::pin(async move {
                        entered.send(()).unwrap();
                        resume.await.unwrap();
                        Ok(ForkTranscriptTransformResult {
                            entries: input.selected_entries,
                            expected_semantic_digest: None,
                        })
                    })
                }),
            )
            .await;
            let inspection = worker
                .connection
                .primary
                .call(
                    "",
                    RpcMethod::ProjectsInspect,
                    Opaque::from_value(json!({ "projectPath": data })),
                    Default::default(),
                )
                .await
                .unwrap()
                .unwrap();
            let effective_project_key = inspection["resolution"]["effectiveProjectKey"]
                .as_str()
                .unwrap();
            let fork = worker.connection.primary.call(
                id,
                RpcMethod::ForkingFork,
                fork_request(id, effective_project_key),
                Default::default(),
            );
            admitted.await.unwrap();
            worker.stop_while_parked(&data, fork, "native fork").await;
            assert!(!target.exists());
            release.send(()).unwrap();
            worker.finish(&data, &target, SOURCE).await;
        }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn gateway_startup_failure_leaves_old_descriptors_inert_and_keeps_children_on_the_worker_role()
 {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("executor");
            let controller_file = root.path().join("runtime.json");
            let worker_file = data.join("runtime.json");
            fs::create_dir(&data).await.unwrap();
            fs::write(&worker_file, "Synthetic predecessor metadata")
                .await
                .unwrap();
            fs::write(&controller_file, "Synthetic controller metadata")
                .await
                .unwrap();
            let environment = [
                ("PATH".into(), std::env::var_os("PATH").unwrap()),
                ("GARCON_RUNTIME".into(), "controller".into()),
                (
                    "GARCON_CONFIG_DIR".into(),
                    "synthetic-inherited-root".into(),
                ),
                ("GARCON_CLI_RUNTIME".into(), "controller".into()),
                #[cfg(windows)]
                ("SystemRoot".into(), std::env::var_os("SystemRoot").unwrap()),
            ];
            let stop = CancellationToken::new();
            let listened = Cell::new(false);
            Executor::serve_with_gateway(
                worker_options(root.path()),
                environment.to_vec(),
                stop.clone(),
                async |endpoint, worker| {
                    assert_eq!(
                        fs::read_to_string(&worker_file).await.unwrap(),
                        "Synthetic predecessor metadata"
                    );
                    let held = endpoint.listen().await.unwrap();
                    let result = start_gateway(endpoint, worker).await;
                    assert!(result.is_err());
                    held.close().await.unwrap();
                    assert!(!endpoint.is_present().await.unwrap());

                    let WorkerRole::Standalone { child_environment } = &worker.role else {
                        unreachable!("serve_with_gateway runs a standalone worker");
                    };
                    let child = Command::new("bun")
                        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                        .env_clear()
                        .envs(child_environment.iter().cloned())
                        .args([
                            "--eval",
                            r#"
                        import assert from 'node:assert/strict';
                        assert.equal(process.env.GARCON_RUNTIME, 'executor');
                        assert.equal(process.env.GARCON_CLI_RUNTIME, undefined);
                        assert.equal(process.env.GARCON_CONFIG_DIR, process.argv[1]);
                    "#,
                        ])
                        .arg(root.path())
                        .output()
                        .await
                        .unwrap();
                    assert!(
                        child.status.success(),
                        "{}",
                        String::from_utf8_lossy(&child.stderr)
                    );
                    assert_eq!(
                        fs::read_to_string(&controller_file).await.unwrap(),
                        "Synthetic controller metadata"
                    );
                    assert_eq!(
                        fs::read_to_string(&worker_file).await.unwrap(),
                        "Synthetic predecessor metadata"
                    );
                    assert!(matches!(
                        acquire_workspace_lease(&data, without_retries()).await,
                        Err(AcquireWorkspaceLeaseError::InUse(_))
                    ));
                    result
                },
                |url, _| {
                    assert!(url.port().is_some());
                    listened.set(true);
                    stop.cancel();
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert!(
                listened.get(),
                "must start the worker listener despite the gateway failure"
            );
            assert_lease_released(&data).await;
        })
        .await;
}

#[tokio::test]
async fn gateway_cleanup_errors_do_not_skip_listener_shutdown_or_lease_release_on_startup_failure()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("executor");
            let link = Cell::new(None);
            let result = Executor::serve_with_gateway(
                worker_options(root.path()),
                Vec::new(),
                CancellationToken::new(),
                async |endpoint, worker| {
                    link.set(Some(Rc::clone(&worker.link)));
                    let gateway = start_gateway(endpoint, worker).await?;
                    gateway.abort_accept_loop();
                    Ok(gateway)
                },
                |url, _| {
                    let bound = url.port().unwrap();
                    std::net::TcpStream::connect(("127.0.0.1", bound)).unwrap();
                    Err("Synthetic onboarding failure".into())
                },
            )
            .await;
            let error = result.unwrap_err();
            assert!(
                error
                    .downcast_ref::<tokio::task::JoinError>()
                    .unwrap()
                    .is_cancelled()
            );
            assert_eq!(
                link.take().unwrap().listener_stopped(),
                Some(true),
                "the worker listener was shut down"
            );
            assert!(!data.join("runtime.json").exists());
            assert_lease_released(&data).await;
        })
        .await;
}
