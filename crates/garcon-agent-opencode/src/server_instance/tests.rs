use std::path::PathBuf;

use garcon_agents_common::lifecycle::process_control::signal_process;
use garcon_cases::fixtures::write_executable;
use tokio::{task::LocalSet, time::timeout};

use super::*;
use crate::instance_lifecycle::close_open_code_instance;
use crate::{runtime::OpenCodeRuntime, runtime_options::OpenCodeRuntimeOptions};

const START: &str = "\
[ \"$*\" = 'serve --hostname=127.0.0.1 --port=0' ] || exit 78\n\
printf '%s' \"$$\" > \"$0.pid\"\n\
printf 'opencode server listening on http://127.0.0.1:12345\\n'\n\
exec /bin/sleep 60\n";

fn fake_cli(body: &str) -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("fake CLI directory");
    let path = directory.path().join("opencode");
    write_executable(&path, format!("#!/bin/sh\n{body}"), 0o700)
        .expect("write executable fake CLI");
    (directory, path)
}

#[tokio::test]
async fn child_receives_proxy_after_server_environment_merge() {
    use garcon_agents_common::execution::provider_proxy::PROXY_ENV_VARS;
    let (_directory, path) = fake_cli("exec /usr/bin/env");
    let mut base = ServerEnvironment::new();
    for key in PROXY_ENV_VARS {
        base.insert(key.into(), OptionalNullable::some(format!("old-{key}")));
    }
    base.insert("SENTINEL".into(), OptionalNullable::some("keep".into()));
    let environment = build_open_code_server_env(Some(&base), "file:///plugin.js", None).unwrap();
    for policy in [
        ProviderProxyPolicy::Inherit,
        ProviderProxyPolicy::Direct,
        ProviderProxyPolicy::Custom {
            http_proxy: Some("http://proxy.test:8080".into()),
            https_proxy: None,
            no_proxy: "localhost".into(),
        },
    ] {
        let output = server_command(path.as_os_str(), &environment, &policy)
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.lines().any(|line| line == "SENTINEL=keep"));
        for key in PROXY_ENV_VARS {
            let original = format!("old-{key}");
            let expected = match &policy {
                ProviderProxyPolicy::Inherit => Some(original.as_str()),
                ProviderProxyPolicy::Direct => None,
                ProviderProxyPolicy::Custom { .. } => match key {
                    "HTTP_PROXY" | "http_proxy" => Some("http://proxy.test:8080"),
                    "NO_PROXY" | "no_proxy" => Some("localhost"),
                    _ => None,
                },
            };
            assert_eq!(
                stdout
                    .lines()
                    .find_map(|line| line.strip_prefix(format!("{key}=").as_str())),
                expected
            );
            assert_eq!(
                environment.get(key).unwrap().as_deref(),
                Some(original.as_str())
            );
        }
    }
}

async fn start_fake_cli(path: &std::path::Path) -> ExecutorResult<Rc<OpenCodeInstance>> {
    create_open_code_instance_at(
        path.as_os_str(),
        AbortSignal::new(),
        Default::default(),
        &TaskTracker::new(),
        SessionIdentityPlugin::default(),
    )
    .await
}

fn runtime_at(
    executable: PathBuf,
    processes: TaskTracker,
    plugin: SessionIdentityPlugin,
) -> Rc<OpenCodeRuntime> {
    OpenCodeRuntime::new_with_process_tracker(
        OpenCodeRuntimeOptions {
            create_instance: Some(Rc::new({
                let plugin = plugin.clone();
                let processes = processes.clone();
                move |launch| {
                    let crate::runtime_options::OpenCodeLaunch { signal, proxy } = launch;
                    let executable = executable.clone();
                    let plugin = plugin.clone();
                    let processes = processes.clone();
                    async move {
                        create_open_code_instance_at(
                            executable.as_os_str(),
                            signal,
                            proxy,
                            &processes,
                            plugin,
                        )
                        .await
                    }
                    .boxed_local()
                }
            })),
            ..Default::default()
        },
        processes,
        plugin,
    )
}

#[tokio::test]
async fn concurrent_clients_share_the_runtime_plugin_and_prepared_process() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    LocalSet::new()
        .run_until(async {
            let (_directory, executable) = fake_cli(START);
            let writes = Arc::new(AtomicUsize::new(0));
            let (entered, mut entering) = tokio::sync::mpsc::unbounded_channel();
            let mut plugin = SessionIdentityPlugin::default();
            plugin.before_write = Some(Arc::new({
                let writes = writes.clone();
                move |path| {
                    writes.fetch_add(1, Ordering::Relaxed);
                    entered.send(path.to_owned()).unwrap();
                }
            }));
            let spawns = Arc::new(AtomicUsize::new(0));
            plugin.before_spawn = Some(Arc::new({
                let spawns = spawns.clone();
                move || {
                    spawns.fetch_add(1, Ordering::Relaxed);
                }
            }));
            let runtime = runtime_at(executable, TaskTracker::new(), plugin);
            let (first, second) = timeout(Duration::from_secs(5), async {
                tokio::join!(runtime.get_client(), runtime.get_client())
            })
            .await
            .unwrap();
            assert!(Rc::ptr_eq(&first.unwrap(), &second.unwrap()));
            let path = entering.try_recv().unwrap();
            assert!(path.is_file());
            assert_eq!(writes.load(Ordering::Relaxed), 1);
            assert_eq!(spawns.load(Ordering::Relaxed), 1);
            timeout(Duration::from_secs(5), runtime.shutdown())
                .await
                .unwrap();
            assert!(!path.parent().unwrap().exists());
        })
        .await;
}

#[tokio::test]
async fn shutdown_during_plugin_write_does_not_spawn_the_provider() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    LocalSet::new()
        .run_until(async {
            let (_directory, executable) = fake_cli(START);
            let (entered, entering) = tokio::sync::mpsc::unbounded_channel();
            let (release, released) = std::sync::mpsc::channel();
            let released = Mutex::new(released);
            let attempted = Arc::new(AtomicBool::new(false));
            let mut plugin = SessionIdentityPlugin::default();
            plugin.before_write = Some(Arc::new(move |path| {
                entered.send(path.to_owned()).unwrap();
                released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }));
            plugin.before_spawn = Some(Arc::new({
                let attempted = attempted.clone();
                move || attempted.store(true, Ordering::Relaxed)
            }));

            let runtime = runtime_at(executable.clone(), TaskTracker::new(), plugin);
            let startup = spawn_local({
                let runtime = runtime.clone();
                async move { runtime.get_client().await }
            });
            let mut entering = entering;
            let path = timeout(Duration::from_secs(5), entering.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(path.parent().unwrap().is_dir());
            assert!(!path.exists());
            assert!(!attempted.load(Ordering::Relaxed));
            let mut shutdown = runtime.shutdown();
            assert!(futures::poll!(&mut shutdown).is_pending());
            release.send(()).unwrap();
            timeout(Duration::from_secs(5), shutdown).await.unwrap();
            assert!(startup.await.unwrap().is_err());
            assert!(
                !attempted.load(Ordering::Relaxed),
                "shutdown let the provider reach spawn after the held write"
            );
            assert!(!executable.with_extension("pid").exists());
            assert!(!path.parent().unwrap().exists());
        })
        .await;
}

#[tokio::test]
async fn start_failure_uses_bun_child_process_diagnostics() {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let missing = directory.path().join("missing-opencode");
            let bare = std::path::Path::new("garcon-absent-opencode-55d3fb");
            for (executable, expected) in [
                (
                    bare,
                    format!("Executable not found in $PATH: \"{}\"", bare.display()),
                ),
                (
                    missing.as_path(),
                    format!(
                        "ENOENT: no such file or directory, posix_spawn '{}'",
                        missing.display()
                    ),
                ),
            ] {
                let Err(error) = start_fake_cli(executable).await else {
                    panic!("the missing OpenCode process must not start")
                };
                assert_eq!(error.to_string(), expected);
            }
        })
        .await;
}

#[tokio::test]
async fn settles_termination_once_with_the_first_outcome_when_exit_and_error_both_arrive() {
    LocalSet::new()
        .run_until(async {
            let (_directory, path) = fake_cli(
                "printf 'opencode server listening on http://127.0.0.1:12345\\n'\n\
                     while [ ! -e \"$0.exit\" ]; do /bin/sleep 0.01; done\n\
                     exit 23\n",
            );
            let instance = timeout(Duration::from_secs(5), start_fake_cli(&path))
                .await
                .unwrap()
                .unwrap();
            let server = instance.server.as_ref().unwrap();
            let exit_observed = server.exit_observed.as_ref().unwrap();
            let termination = server.termination.as_ref().unwrap();
            assert!(!exit_observed());
            std::fs::write(path.with_extension("exit"), "").unwrap();
            let outcome = timeout(Duration::from_secs(5), termination.clone())
                .await
                .unwrap();
            assert!(matches!(
                outcome,
                OpenCodeServerTermination::Exit {
                    code: Some(23),
                    signal: None
                }
            ));

            close_open_code_instance(&instance);
            assert!(exit_observed());
            assert!(matches!(
                termination.clone().await,
                OpenCodeServerTermination::Exit {
                    code: Some(23),
                    signal: None
                }
            ));
        })
        .await;
}

#[tokio::test]
async fn settles_termination_with_the_error_outcome_when_error_arrives_first() {
    LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let missing = directory.path().join("missing-opencode");
            let processes = TaskTracker::new();
            let failure = create_open_code_instance_at(
                missing.as_os_str(),
                AbortSignal::new(),
                Default::default(),
                &processes,
                SessionIdentityPlugin::default(),
            )
            .await
            .err()
            .expect("spawn fails before a child can exit");
            assert_eq!(
                failure.to_string(),
                format!(
                    "ENOENT: no such file or directory, posix_spawn '{}'",
                    missing.display()
                )
            );
            assert!(processes.is_empty());
        })
        .await;
}

#[tokio::test]
async fn observes_the_real_child_pid_terminating_after_readiness() {
    LocalSet::new().run_until(async {
        let (_directory, path) = fake_cli(START);
        let instance = timeout(Duration::from_secs(5), start_fake_cli(&path)).await
            .expect("ready within fixture deadline").expect("fake CLI ready");
        assert_eq!(instance.base_url.as_deref(), Some("http://127.0.0.1:12345"));
        let server = instance.server.as_ref().expect("process lifetime");
        let exit_observed = server.exit_observed.as_ref().expect("exit observer");
        assert!(!exit_observed());
        let pid = std::fs::read_to_string(path.with_extension("pid")).expect("CLI PID").parse().expect("numeric PID");
        signal_process(pid, TerminationSignal::Sigterm).expect("signal spawned fixture PID");
        let termination = server.termination.clone().expect("termination promise");
        let outcome = timeout(Duration::from_secs(5), termination.clone()).await.expect("observed exit");
        assert!(matches!(outcome, OpenCodeServerTermination::Exit { code: None, signal: Some(signal) } if signal == "SIGTERM"));
        assert!(exit_observed());
        assert!(matches!(termination.await, OpenCodeServerTermination::Exit { code: None, .. }));
    }).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_observer_panic_kills_the_child_and_settles_termination_with_the_panic() {
    LocalSet::new()
        .run_until(async {
            let (_directory, path) = fake_cli(START);
            let _fault =
                garcon_base::panic_containment::test_fault::arm_once("opencode.server.observe");
            let instance = timeout(Duration::from_secs(5), start_fake_cli(&path))
                .await
                .expect("ready within fixture deadline")
                .expect("fake CLI ready");
            let pid = std::fs::read_to_string(path.with_extension("pid"))
                .expect("CLI PID")
                .parse()
                .expect("numeric PID");
            let identity = live_identity(pid).expect("child alive at readiness");
            let server = instance.server.as_ref().expect("process lifetime");
            let termination = server.termination.clone().expect("termination promise");
            let outcome = timeout(Duration::from_secs(5), termination)
                .await
                .expect("observer settles termination");
            let OpenCodeServerTermination::Error(failure) = outcome else {
                panic!("expected the contained observer panic, got {outcome:?}");
            };
            assert!(crate::errors::error_of::<ContainedPanic>(&failure).is_some());
            assert!(
                failure
                    .to_string()
                    .starts_with("opencode.server.observe panicked"),
                "{failure}"
            );
            let killed = timeout(Duration::from_secs(5), async {
                while live_identity(pid).as_deref() == Some(&identity) {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            if killed.is_err() {
                let _ = signal_process(pid, TerminationSignal::Sigkill);
            }
            killed.expect("the unwound observer kills its child");
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_panic_after_the_observer_settles_still_ends_the_termination() {
    LocalSet::new()
        .run_until(async {
            let (_directory, path) = fake_cli(START);
            let _fault = garcon_base::panic_containment::test_fault::arm_once(
                "opencode.server.observe.settled",
            );
            let instance = timeout(Duration::from_secs(5), start_fake_cli(&path))
                .await
                .expect("ready within fixture deadline")
                .expect("fake CLI ready");
            let pid = std::fs::read_to_string(path.with_extension("pid"))
                .expect("CLI PID")
                .parse()
                .expect("numeric PID");
            signal_process(pid, TerminationSignal::Sigterm).expect("signal fixture PID");
            let server = instance.server.as_ref().expect("process lifetime");
            let termination = server.termination.clone().expect("termination promise");
            let outcome = timeout(Duration::from_secs(5), termination)
                .await
                .expect("the dropped sender settles termination");
            let OpenCodeServerTermination::Error(failure) = outcome else {
                panic!("expected the lifetime to end without a result, got {outcome:?}");
            };
            assert_eq!(
                failure.to_string(),
                "OpenCode server lifetime ended without a termination result"
            );
        })
        .await;
}

#[cfg(target_os = "linux")]
const WRAPPED_START: &str = "\
/bin/sleep 60 &\n\
child=$!\n\
trap 'kill -TERM \"$child\"; wait \"$child\"; exit 0' TERM\n\
printf '%s %s' \"$$\" \"$child\" > \"$0.pid\"\n\
[ -e \"$0.hold\" ] || printf 'opencode server listening on http://127.0.0.1:12345\\n'\n\
wait \"$child\"\n";

#[cfg(target_os = "linux")]
fn live_identity(pid: i32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields = stat
        .rsplit_once(") ")?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    (fields.first() != Some(&"Z")).then(|| fields.get(19).unwrap().to_string())
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
enum StopPhase {
    Ready,
    LazyReady,
    Starting,
    Retired,
}

#[cfg(target_os = "linux")]
async fn stop_with_wrapper_and_child(phase: StopPhase) {
    use garcon_interface::services::AgentLifecycle;

    use crate::{runtime::OpenCodeRuntime, runtime_options::OpenCodeRuntimeOptions};

    let (_directory, path) = fake_cli(WRAPPED_START);
    if matches!(phase, StopPhase::Starting) {
        std::fs::write(path.with_extension("hold"), "").unwrap();
    }
    let local = LocalSet::new();
    let identities = local
        .run_until(async {
            let processes = TaskTracker::new();
            let plugin = SessionIdentityPlugin::default();
            let runtime = OpenCodeRuntime::new_with_process_tracker(
                OpenCodeRuntimeOptions {
                    create_instance: Some(Rc::new({
                        let path = path.clone();
                        let processes = processes.clone();
                        let plugin = plugin.clone();
                        move |launch| {
                            let crate::runtime_options::OpenCodeLaunch { signal, proxy } = launch;
                            let path = path.clone();
                            let processes = processes.clone();
                            let plugin = plugin.clone();
                            async move {
                                create_open_code_instance_at(
                                    path.as_os_str(),
                                    signal,
                                    proxy,
                                    &processes,
                                    plugin,
                                )
                                .await
                            }
                            .boxed_local()
                        }
                    })),
                    ..Default::default()
                },
                processes.clone(),
                plugin.clone(),
            );
            let lifecycle = crate::integration::create_lifecycle(runtime.clone());
            if !matches!(phase, StopPhase::LazyReady) {
                lifecycle.start().await.unwrap();
            }
            let mut startup = None;
            let mut prior = None;
            match phase {
                StopPhase::Ready | StopPhase::LazyReady => {
                    runtime.get_client().await.unwrap();
                }
                StopPhase::Starting => {
                    startup = Some(spawn_local(async move { runtime.get_client().await }));
                }
                StopPhase::Retired => {
                    prior = Some(
                        create_open_code_instance_at(
                            path.as_os_str(),
                            AbortSignal::new(),
                            Default::default(),
                            &processes,
                            plugin.clone(),
                        )
                        .await
                        .unwrap(),
                    );
                }
            }
            let pids = timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(pids) = tokio::fs::read_to_string(path.with_extension("pid")).await
                        && pids.split_whitespace().count() == 2
                    {
                        break pids;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let identities = pids
                .split_whitespace()
                .map(|pid| {
                    let pid = pid.parse().unwrap();
                    (
                        pid,
                        live_identity(pid).expect("owned process is alive before stop"),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(identities.len(), 2);
            if let Some(prior) = prior {
                close_open_code_instance(&prior);
            }
            lifecycle.stop().await.unwrap();
            if let Some(startup) = startup {
                let failure = startup
                    .await
                    .unwrap()
                    .err()
                    .expect("shutdown aborts startup");
                assert_eq!(failure.to_string(), "OpenCode runtime shutting down");
            }
            identities
        })
        .await;
    drop(local);
    let mut survivors = Vec::new();
    for (pid, identity) in identities {
        if live_identity(pid).as_deref() == Some(&identity) {
            survivors.push(pid);
            let _ = signal_process(pid, TerminationSignal::Sigkill);
        }
    }
    assert!(
        survivors.is_empty(),
        "OpenCode wrapper or child survived worker exit: {survivors:?}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn lifecycle_stop_reaps_its_real_wrapper_and_child_before_the_worker_exits() {
    stop_with_wrapper_and_child(StopPhase::Ready).await;
    stop_with_wrapper_and_child(StopPhase::LazyReady).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn lifecycle_stop_reaps_a_child_that_never_became_ready() {
    stop_with_wrapper_and_child(StopPhase::Starting).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn lifecycle_stop_joins_a_previously_retired_child() {
    stop_with_wrapper_and_child(StopPhase::Retired).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stops_the_provider_before_shutdown_diagnostics_can_block_supervisor_exit() {
    use std::task::Poll;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let (_directory, path) = fake_cli(
        r#"mkfifo "$0.diagnostics" || exit 78
/bin/sleep 60 &
child=$!
trap 'kill -TERM "$child"; wait "$child" 2>/dev/null; : > "$0.held"; printf stopped > "$0.diagnostics"' TERM
printf '%s\n' "$child"
wait "$child"
"#,
    );
    let mut command = Command::new(&path);
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut wrapper = ServerChild::spawn(command).await.unwrap();
    let wrapper_pid = i32::try_from(wrapper.pid()).unwrap();
    let mut stdout = BufReader::new(wrapper.take_stdout().unwrap());
    let stderr = wrapper.take_stderr().unwrap();
    let mut ready = String::new();
    timeout(Duration::from_secs(5), stdout.read_line(&mut ready))
        .await
        .unwrap()
        .unwrap();
    let provider_pid = ready.trim().parse().unwrap();
    let provider_identity = live_identity(provider_pid).expect("provider alive at readiness");
    let wrapper_identity = live_identity(wrapper_pid).expect("wrapper alive at readiness");

    let (close, closing) = oneshot::channel();
    let mut observed = std::pin::pin!(observe_process(
        wrapper,
        Some(stdout),
        Some(stderr),
        closing
    ));
    close.send(()).unwrap();
    assert!(matches!(futures::poll!(observed.as_mut()), Poll::Pending));

    let held = timeout(Duration::from_secs(5), async {
        let marker = path.with_extension("held");
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let wrapper_waited = live_identity(wrapper_pid).as_deref() == Some(&wrapper_identity);
    let provider_stopped = live_identity(provider_pid).as_deref() != Some(&provider_identity);
    if !provider_stopped {
        let _ = signal_process(provider_pid, TerminationSignal::Sigkill);
    }
    let outcome = timeout(Duration::from_secs(5), observed).await.unwrap();

    held.expect("shutdown reached the blocked diagnostics write");
    assert!(wrapper_waited, "wrapper exited before escalation");
    assert!(provider_stopped, "provider outlived the diagnostic write");
    assert!(matches!(outcome, OpenCodeServerTermination::Exit {
        code: None, signal: Some(signal)
    } if signal == "SIGKILL"));
    assert_ne!(
        live_identity(wrapper_pid).as_deref(),
        Some(wrapper_identity.as_str())
    );
}

#[tokio::test]
async fn reports_early_process_exit_with_startup_output() {
    LocalSet::new().run_until(async {
        let (_directory, path) = fake_cli("printf 'bad configuration\\n' >&2; exit 23\n");
        let result = timeout(Duration::from_secs(5), start_fake_cli(&path)).await.expect("fixture deadline");
        assert_eq!(result.err().expect("startup rejected").to_string(), "OpenCode server exited before startup with code 23\nServer output: bad configuration");
    }).await;
}

#[tokio::test]
async fn closing_the_child_is_idempotent_and_reaps_it() {
    LocalSet::new().run_until(async {
        let (_directory, path) = fake_cli(START);
        let instance = timeout(Duration::from_secs(5), start_fake_cli(&path)).await
            .expect("fixture deadline").expect("fake CLI ready");
        let termination = instance.server.as_ref().and_then(|server| server.termination.clone()).expect("termination promise");
        close_open_code_instance(&instance);
        close_open_code_instance(&instance);
        let outcome = timeout(Duration::from_secs(5), termination).await.expect("observed exit");
        assert!(matches!(outcome, OpenCodeServerTermination::Exit { code: None, signal: Some(signal) } if signal == "SIGTERM"));
    }).await;
}

#[tokio::test]
async fn escalates_after_the_grace_period_when_the_child_ignores_term() {
    LocalSet::new().run_until(async {
        let (_directory, path) = fake_cli(&format!("trap '' TERM\n{START}"));
        let instance = timeout(Duration::from_secs(5), start_fake_cli(&path)).await
            .expect("fixture deadline").expect("fake CLI ready");
        let mut termination = instance.server.as_ref().and_then(|server| server.termination.clone()).expect("termination promise");
        tokio::time::pause();
        close_open_code_instance(&instance);
        tokio::select! {
            biased;
            outcome = &mut termination => panic!("premature process termination: {outcome:?}"),
            () = tokio::time::sleep(Duration::from_millis(499)) => {},
        }
        let outcome = termination.await;
        assert!(matches!(outcome, OpenCodeServerTermination::Exit { code: None, signal: Some(signal) } if signal == "SIGKILL"));
    }).await;
}
