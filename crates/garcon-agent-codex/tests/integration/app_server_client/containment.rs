use garcon_base::panic_containment::test_fault;

use super::*;

const STDOUT_READER_SITE: &str = "codex.app_server.stdout_reader";

async fn dead_reader_kills_the_app_server(fault_hits: usize) {
    let fixture = Fixture::new(FIXTURE);
    let client = CodexAppServerClient::new(fixture.options(""));
    client.connect().await.unwrap();
    let exits = Rc::new(RefCell::new(Vec::new()));
    let _subscription = client.on_event(Rc::new({
        let exits = exits.clone();
        move |event| {
            if let CodexAppServerEvent::Exit(code) = event {
                exits.borrow_mut().push(*code);
            }
            Ok(())
        }
    }));
    {
        let _fault = test_fault::arm_times(STDOUT_READER_SITE, fault_hits);
        let error = client.request("ping", None::<&()>, None).await.unwrap_err();
        assert_eq!(error.to_string(), "Codex app-server exited with code 137");
    }
    assert_eq!(*exits.borrow(), [CodexAppServerExit::Exited(137)]);
    client.request("ping", None::<&()>, None).await.unwrap();
    client.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_dead_stdout_reader_kills_its_app_server_and_fails_pending_calls_once() {
    LocalSet::new()
        .run_until(dead_reader_kills_the_app_server(1))
        .await;
}

#[tokio::test]
async fn a_panic_between_the_reader_failure_and_its_cleanup_still_kills_the_app_server() {
    LocalSet::new()
        .run_until(dead_reader_kills_the_app_server(2))
        .await;
}

#[tokio::test]
async fn a_panicking_exit_listener_still_fails_pending_calls_and_the_client_restarts() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(FIXTURE);
            let client = CodexAppServerClient::new(fixture.options("utility-exit"));
            client.connect().await.unwrap();
            let exits = Rc::new(Cell::new(0));
            let _listeners = [
                client.on_event(Rc::new(|_| Ok(()))),
                client.on_event(Rc::new({
                    let exits = exits.clone();
                    move |event| {
                        if matches!(event, CodexAppServerEvent::Exit(_)) {
                            exits.set(exits.get() + 1);
                        }
                        Ok(())
                    }
                })),
            ];
            {
                let _fault = test_fault::arm_once("codex.app_server.exit");
                let error = client
                    .request("thread/list", Some(&json!({})), None)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "Codex app-server exited with code 8");
            }
            assert_eq!(exits.get(), 1);
            client.request("ping", None::<&()>, None).await.unwrap();
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_forgotten_utility_clone_cannot_restart_but_next_demand_can() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let replacements = Cell::new(false);
            let utility = CodexAppServerUtility::new(
                Rc::new({
                    let fixture = fixture.clone();
                    move || {
                        let mode = if replacements.replace(true) {
                            ""
                        } else {
                            "utility-exit"
                        };
                        Ok(CodexAppServerClient::new(fixture.options(mode)))
                    }
                }),
                Rc::new(NoopLogger),
                NativePathDiscoveryRefreshLimiter::default(),
            );
            let bound = Duration::from_secs(5);
            let stale = tokio::time::timeout(
                bound,
                utility.with_utility_client(|client| async move {
                    let exit = client
                        .request("thread/list", Some(&json!({})), None)
                        .await
                        .unwrap_err();
                    assert_eq!(exit.to_string(), "Codex app-server exited with code 8");
                    let stale = client.request("ping", None::<&()>, None).await;
                    client.shutdown().await?;
                    stale
                }),
            )
            .await
            .unwrap();
            assert_eq!(
                stale.unwrap_err().to_string(),
                "Codex app-server client is shut down"
            );
            let pong = tokio::time::timeout(
                bound,
                utility.with_utility_client(|client| async move {
                    client.request("ping", None::<&()>, None).await
                }),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(pong["pong"], true);
            tokio::time::timeout(bound, utility.shutdown())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                fixture
                    .frames()
                    .iter()
                    .filter(|frame| frame.get("argv").is_some())
                    .count(),
                2
            );
        })
        .await;
}

async fn utility_recovers_after(site: &'static str, expected: &str) {
    let fixture = Rc::new(Fixture::new(FIXTURE));
    let path = fixture._directory.path().join("synthetic.jsonl");
    tokio::fs::write(&path, "{}\n").await.unwrap();
    let utility = utility_fixture(fixture, "", path.clone());
    {
        let _fault = test_fault::arm_once(site);
        let error = utility
            .resolve_native_path(Some("thread"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    assert_eq!(
        utility
            .resolve_native_path(Some("thread"))
            .await
            .unwrap()
            .as_deref(),
        path.to_str()
    );
    utility.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_panicking_thread_list_load_settles_its_waiters_and_the_next_load_succeeds() {
    LocalSet::new()
        .run_until(utility_recovers_after(
            "codex.utility.thread_list",
            "codex.utility.thread_list panicked",
        ))
        .await;
}

#[tokio::test]
async fn a_panic_after_a_thread_list_load_forgets_the_snapshot() {
    LocalSet::new()
        .run_until(utility_recovers_after(
            "codex.utility.thread_list_settle",
            "codex.utility.thread_list panicked",
        ))
        .await;
}

#[tokio::test]
async fn a_dead_utility_reader_retires_the_cached_client_before_the_queue_moves_on() {
    LocalSet::new()
        .run_until(utility_recovers_after(
            STDOUT_READER_SITE,
            "Codex app-server exited with code 137",
        ))
        .await;
}

#[tokio::test]
async fn a_panicking_startup_settles_its_waiters_and_the_next_connect_succeeds() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(FIXTURE);
            let client = CodexAppServerClient::new(fixture.options(""));
            {
                let _fault = test_fault::arm_once("codex.app_server.start");
                let (first, second) = tokio::join!(client.connect(), client.connect());
                for error in [first.unwrap_err(), second.unwrap_err()] {
                    assert!(
                        error
                            .to_string()
                            .starts_with("codex.app_server.start panicked"),
                        "{error}"
                    );
                }
            }
            client.connect().await.unwrap();
            client.request("ping", None::<&()>, None).await.unwrap();
            client.shutdown().await.unwrap();
            let initializations = fixture
                .frames()
                .iter()
                .filter(|frame| frame["method"] == "initialize")
                .count();
            assert_eq!(initializations, 2);
        })
        .await;
}

#[tokio::test]
async fn a_panicking_shutdown_releases_its_slot_and_the_next_shutdown_settles() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(FIXTURE);
            let client = CodexAppServerClient::new(fixture.options(""));
            client.connect().await.unwrap();
            {
                let _fault = test_fault::arm_once("codex.app_server.shutdown");
                let error = client.shutdown().await.unwrap_err();
                assert!(
                    error
                        .to_string()
                        .starts_with("codex.app_server.shutdown panicked"),
                    "{error}"
                );
            }
            client.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_panicking_skills_probe_settles_its_waiters_and_the_next_probe_succeeds() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let discovery = CodexSkillDiscovery::new(
                Rc::new({
                    let fixture = fixture.clone();
                    move || Ok(CodexAppServerClient::new(fixture.options("")))
                }),
                Rc::new(DiscoveryLogger::default()),
            );
            {
                let _fault = test_fault::arm_once("codex.skill_discovery.probe");
                let (commands, skills) =
                    tokio::join!(discovery.commands("/repo"), discovery.skill_refs("/repo"));
                for error in [commands.unwrap_err(), skills.unwrap_err()] {
                    assert!(
                        error
                            .to_string()
                            .starts_with("codex.skill_discovery.probe panicked"),
                        "{error}"
                    );
                }
            }
            discovery.skill_refs("/repo").await.unwrap();
            discovery.clear().await;
        })
        .await;
}

#[tokio::test]
async fn a_panicking_interrupt_attempt_settles_false_and_the_next_attempt_runs() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(FIXTURE);
            let client = CodexAppServerClient::new(fixture.options(""));
            client.connect().await.unwrap();
            let interrupt = Rc::new(CodexInterrupt::default());
            let rejections = Rc::new(Cell::new(0));
            let begin = || {
                let rejections = rejections.clone();
                interrupt.begin(
                    client.clone(),
                    "thread".into(),
                    "turn".into(),
                    Rc::new(NoopLogger),
                    move || rejections.set(rejections.get() + 1),
                )
            };
            {
                let _fault = test_fault::arm_once("codex.interrupt.attempt");
                let (first, second) = tokio::join!(begin(), begin());
                assert_eq!((first, second), (false, false));
            }
            assert_eq!(rejections.get(), 1);
            assert!(interrupt.current().is_none());
            assert!(begin().await);
            assert_eq!(rejections.get(), 1);
            client.shutdown().await.unwrap();
        })
        .await;
}

type RuntimeEvents = tokio::sync::mpsc::UnboundedReceiver<AgentRuntimeEvent>;

async fn running_turn(fixture: &Rc<Fixture>) -> (CodexAppServerRuntime, RuntimeEvents) {
    let path = fixture._directory.path().to_owned();
    let native_path = path.join("rollout.jsonl");
    let release = path.join("release-steer");
    tokio::fs::write(&native_path, "{}\n").await.unwrap();
    tokio::fs::write(&release, "").await.unwrap();
    let factory = {
        let fixture = fixture.clone();
        Rc::new(
            move |_, _: Option<&garcon_agent_codex::runtime_types::CodexProviderConfig>| {
                let mut options = fixture.options("managed-steer-terminal");
                options.env.insert(
                    "SYNTHETIC_CODEX_NATIVE_PATH".into(),
                    native_path.to_str().unwrap().into(),
                );
                options.env.insert(
                    "SYNTHETIC_CODEX_STEER_RELEASE".into(),
                    release.to_str().unwrap().into(),
                );
                Ok(CodexAppServerClient::new(options))
            },
        )
    };
    let runtime = CodexAppServerRuntime::new(CodexAppServerRuntimeOptions::new(
        factory,
        Rc::new(|| "synthetic-occurrence".into()),
    ));
    let (publish, mut events) = tokio::sync::mpsc::unbounded_channel();
    runtime
        .start_session(CodexStartRequest {
            execution: CodexExecutionRequest {
                activation: ThreadActivationSettings {
                    model: "synthetic-model".into(),
                    project_path: path.to_str().unwrap().into(),
                    permission_mode: PermissionMode::Default,
                    speed: None,
                    codex_config: None,
                },
                thinking_mode: None,
                model_endpoint_id: None,
                client_message_id: None,
                admission: None,
                command: "first".into(),
                images: vec![],
                env_overrides: None,
                operation: codex_operation(
                    "chat",
                    "run",
                    Rc::new(move |event| {
                        let _ = publish.send(event);
                    }),
                ),
            },
            on_session_activated: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        AgentRuntimeEvent::Steerable
    ));
    (runtime, events)
}

async fn abort_with_a_panicking_interrupt(runtime: &CodexAppServerRuntime) {
    let _fault = test_fault::arm_once("codex.interrupt.attempt");
    assert!(!runtime.abort("thread").await);
}

#[tokio::test]
async fn after_a_panicking_interrupt_the_next_abort_sends_turn_interrupt() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let (runtime, _events) = running_turn(&fixture).await;
            abort_with_a_panicking_interrupt(&runtime).await;
            assert!(runtime.abort("thread").await);
            let interrupts = fixture
                .frames()
                .iter()
                .filter(|frame| frame["method"] == "turn/interrupt")
                .count();
            assert_eq!(interrupts, 2);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn after_a_panicking_interrupt_a_natural_completion_is_finished() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::new(FIXTURE));
            let (runtime, mut events) = running_turn(&fixture).await;
            abort_with_a_panicking_interrupt(&runtime).await;
            let path = fixture._directory.path().to_str().unwrap().to_owned();
            let request = RuntimeSteerRequest {
                chat_id: "chat".into(),
                project_path: path,
                agent_session_id: "thread".into(),
                native_session: None,
                target: Some(runtime.capture_steer_target("thread").unwrap()),
                input: "Finish.".into(),
                question_reply: None,
                client_message_id: "steer".into(),
                prepare_delivery: Rc::new(|| async { Ok(()) }.boxed_local()),
            };
            runtime.steer(request).await.unwrap();
            let outcome = loop {
                let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if let AgentRuntimeEvent::RunEnded { outcome, .. } = event {
                    break outcome;
                }
            };
            assert!(matches!(
                outcome,
                ProviderRunOutcome::Finished {
                    final_response: Some(AgentFinalResponse::Text { text })
                } if text == "Final answer."
            ));
            runtime.shutdown().await.unwrap();
        })
        .await;
}
