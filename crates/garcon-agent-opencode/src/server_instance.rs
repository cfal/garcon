use std::{
    cell::{Cell, RefCell},
    error::Error,
    ffi::OsStr,
    io,
    process::{ExitStatus, Stdio},
    rc::Rc,
    time::Duration,
};

use futures::{FutureExt, future::pending};
use garcon_agents_common::lifecycle::process_control::exit_signal_name;
#[cfg(unix)]
use garcon_agents_common::lifecycle::{
    process_control::TerminationSignal, process_group::ProcessGroupChild as ServerChild,
};
use garcon_agents_common::spawn_failure::spawn_failure_in_async;
use garcon_base::errors::SharedDiagnosticError as SharedError;
#[cfg(unix)]
use garcon_base::log::{Logger, create_logger};
use garcon_base::panic_containment::{contain_future, test_fault};
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::OptionalNullable;
use garcon_js::is_whitespace;
use indexmap::IndexMap;
use serde_json::{Map, Value};
#[cfg(not(unix))]
use tokio::process::Child as ServerChild;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::oneshot,
    task::spawn_local,
    time::{Sleep, sleep},
};
use tokio_util::task::TaskTracker;

use super::instance_lifecycle::{OpenCodeInstance, OpenCodeServer, OpenCodeServerTermination};
use super::jsonc::{self, ParseOptions};
use super::sdk_client::OpenCodeSdkClient;
use super::session_identity_plugin::SessionIdentityPlugin;
use crate::errors::{ContainedPanic, error, shared_error};

const PROCESS_STOP_GRACE: Duration = Duration::from_millis(500);

pub type ServerEnvironment = IndexMap<String, OptionalNullable<String>>;

pub fn process_environment() -> ServerEnvironment {
    std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                OptionalNullable::some(value.to_string_lossy().into_owned()),
            )
        })
        .collect()
}

fn plugin_specifier(entry: &Value) -> Option<&str> {
    if let Some(specifier) = entry.as_str() {
        return Some(specifier);
    }
    let entry = entry.as_array()?;
    if entry.len() != 2 {
        return None;
    }
    let specifier = entry[0].as_str()?;
    let options = &entry[1];
    if !options.is_object() {
        return None;
    }
    Some(specifier)
}

pub fn merge_open_code_config_content(
    inherited_content: Option<&str>,
    session_identity_plugin_url: &str,
) -> Result<String, Box<dyn Error>> {
    let invalid = |detail: &str| {
        error(
            "Error",
            format!("Invalid inherited OPENCODE_CONFIG_CONTENT{detail}"),
        )
    };
    let mut inherited = Value::Object(Map::new());
    if let Some(content) = inherited_content.filter(|content| !garcon_js::trim(content).is_empty())
    {
        let (parsed, errors) = jsonc::parse(
            content,
            ParseOptions {
                disallow_comments: false,
                allow_trailing_comma: true,
                allow_empty_content: false,
            },
        );
        if let Some(first) = errors.first() {
            return Err(error(
                "Error",
                format!(
                    "Invalid inherited OPENCODE_CONFIG_CONTENT at offset {}: {}.",
                    first.offset,
                    first.code.name()
                ),
            ));
        }
        inherited = parsed.unwrap_or(Value::Null);
    }
    let mut config = match inherited {
        Value::Object(config) => config,
        _ => return Err(invalid(": expected a JSONC object.")),
    };

    if config
        .get("plugin")
        .is_some_and(|plugin| !plugin.is_array())
    {
        return Err(invalid(": \"plugin\" must be an array."));
    }
    let plugins: &[Value] = config
        .get("plugin")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    if let Some(invalid_plugin_index) = plugins
        .iter()
        .position(|entry| plugin_specifier(entry).is_none())
    {
        return Err(error(
            "Error",
            format!(
                "Invalid inherited OPENCODE_CONFIG_CONTENT: \"plugin[{invalid_plugin_index}]\" must be a string or [specifier, options] tuple."
            ),
        ));
    }
    let session_identity_plugin_entry = plugins
        .iter()
        .rev()
        .find(|entry| plugin_specifier(entry) == Some(session_identity_plugin_url))
        .cloned()
        .unwrap_or_else(|| Value::String(session_identity_plugin_url.to_owned()));
    let mut plugins_kept: Vec<Value> = plugins
        .iter()
        .filter(|entry| plugin_specifier(entry) != Some(session_identity_plugin_url))
        .cloned()
        .collect();
    plugins_kept.push(session_identity_plugin_entry);
    config.insert("plugin".to_owned(), Value::Array(plugins_kept));
    Ok(garcon_js::json::stringify(&Value::Object(config)))
}

pub fn build_open_code_server_env(
    base_env: Option<&ServerEnvironment>,
    session_identity_plugin_url: &str,
    platform: Option<&str>,
) -> Result<ServerEnvironment, Box<dyn Error>> {
    let process_env;
    let base_env = match base_env {
        Some(base_env) => base_env,
        None => {
            process_env = process_environment();
            &process_env
        }
    };
    let platform = platform.unwrap_or(process_platform());
    let mut server_env = base_env.clone();
    let mut inherited_config_content = server_env
        .get("OPENCODE_CONFIG_CONTENT")
        .and_then(|value| value.as_deref())
        .map(str::to_owned);
    for key in base_env.keys() {
        let normalized_key = if platform == "win32" {
            key.to_uppercase()
        } else {
            key.clone()
        };
        if normalized_key == "OPENCODE_CONFIG_CONTENT" {
            if inherited_config_content.is_none() {
                inherited_config_content = server_env
                    .shift_remove(key)
                    .and_then(|value| value.as_deref().map(str::to_owned));
            } else {
                server_env.shift_remove(key);
            }
        } else if normalized_key == "OPENCODE_PURE" || normalized_key == "OPENCODE_SESSION_ID" {
            server_env.shift_remove(key);
        }
    }
    server_env.insert(
        "OPENCODE_CONFIG_CONTENT".to_owned(),
        OptionalNullable::some(merge_open_code_config_content(
            inherited_config_content.as_deref(),
            session_identity_plugin_url,
        )?),
    );
    server_env.insert(
        "OPENCODE_DISABLE_AUTOUPDATE".to_owned(),
        OptionalNullable::some("1".to_owned()),
    );
    Ok(server_env)
}

fn process_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    }
}

fn server_command(
    executable: &OsStr,
    environment: &ServerEnvironment,
    applied_proxy: &garcon_contract::provider_proxy::ProviderProxyPolicy,
) -> Command {
    let mut command = Command::new(executable);
    command
        .args(["serve", "--hostname=127.0.0.1", "--port=0"])
        .env_clear()
        .envs(
            environment
                .iter()
                .filter_map(|(key, value)| value.as_deref().map(|value| (key, value))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    garcon_agents_common::execution::provider_proxy::apply_proxy(&mut command, applied_proxy);
    command
}

pub(super) async fn create_open_code_instance(
    signal: AbortSignal,
    applied_proxy: garcon_contract::provider_proxy::ProviderProxyPolicy,
    processes: TaskTracker,
    plugin: SessionIdentityPlugin,
) -> ExecutorResult<Rc<OpenCodeInstance>> {
    create_open_code_instance_at(
        OsStr::new("opencode"),
        signal,
        applied_proxy,
        &processes,
        plugin,
    )
    .await
}

async fn create_open_code_instance_at(
    executable: &OsStr,
    signal: AbortSignal,
    applied_proxy: garcon_contract::provider_proxy::ProviderProxyPolicy,
    processes: &TaskTracker,
    plugin: SessionIdentityPlugin,
) -> ExecutorResult<Rc<OpenCodeInstance>> {
    signal.throw_if_aborted()?;
    if processes.is_closed() {
        return Err(error("Error", "OpenCode runtime is shutting down"));
    }
    let lifetime = processes.token();
    let url = plugin.resolve().await;
    signal.throw_if_aborted()?;
    if processes.is_closed() {
        return Err(error("Error", "OpenCode runtime is shutting down"));
    }
    let environment = build_open_code_server_env(None, &url?, None)?;
    let mut command = server_command(executable, &environment, &applied_proxy);
    #[cfg(test)]
    if let Some(attempted) = &plugin.attempted_spawn {
        attempted.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(unix)]
    let child = ServerChild::spawn(&mut command);
    #[cfg(not(unix))]
    let child = command.spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            let get = |key| environment.get(key).and_then(|value| value.as_deref());
            let path = get("PATH").or_else(|| get("Path")).map(OsStr::new);
            return Err(spawn_failure_in_async(executable, path, error).await.into());
        }
    };
    #[cfg(unix)]
    let (mut stdout, mut stderr) = (child.take_stdout(), child.take_stderr());
    #[cfg(not(unix))]
    let mut stdout = child.stdout.take();
    #[cfg(not(unix))]
    let mut stderr = child.stderr.take();
    let url = match wait_for_startup(&mut child, &mut stdout, &mut stderr, &signal).await {
        Ok(url) => url,
        Err(failure) => {
            let stopping = request_process_stop(&mut child);
            drop(stdout);
            drop(stderr);
            if matches!(stopping, Ok(None)) {
                let escalation = sleep(PROCESS_STOP_GRACE);
                spawn_local(async move {
                    let _lifetime = lifetime;
                    let _plugin = plugin;
                    let _ = wait_after_process_stop(&mut child, escalation).await;
                });
            }
            return Err(failure);
        }
    };

    let (close, closing) = oneshot::channel();
    let close = RefCell::new(Some(close));
    let (terminated, termination) = oneshot::channel();
    let exit_observed = Rc::new(Cell::new(false));
    spawn_local({
        let exit_observed = exit_observed.clone();
        async move {
            let _lifetime = lifetime;
            let _plugin = plugin;
            let outcome = contain_future(
                "opencode.server.observe",
                observe_process(child, stdout, stderr, closing),
            )
            .await
            .unwrap_or_else(|report| {
                OpenCodeServerTermination::Error(SharedError::from_diagnostic(ContainedPanic(
                    report,
                )))
            });
            test_fault::maybe_panic("opencode.server.observe.settled");
            exit_observed.set(true);
            let _ = terminated.send(outcome);
        }
    });
    let termination = async move {
        termination.await.unwrap_or_else(|_| {
            OpenCodeServerTermination::Error(shared_error(
                "Error",
                "OpenCode server lifetime ended without a termination result",
            ))
        })
    }
    .boxed_local()
    .shared();
    Ok(Rc::new(OpenCodeInstance {
        applied_proxy,
        client: Rc::new(OpenCodeSdkClient::new(&url)),
        base_url: Some(url),
        server: Some(OpenCodeServer {
            close: Some(Rc::new(move || {
                if let Some(close) = close.take() {
                    let _ = close.send(());
                }
                Ok(())
            })),
            termination: Some(termination),
            exit_observed: Some(Rc::new(move || exit_observed.get())),
        }),
        close: None,
    }))
}

async fn wait_for_startup<Out: AsyncRead + Unpin, Err: AsyncRead + Unpin>(
    child: &mut ServerChild,
    stdout: &mut Option<Out>,
    stderr: &mut Option<Err>,
    signal: &AbortSignal,
) -> ExecutorResult<String> {
    let mut output = String::new();
    let mut stdout_bytes = [0; 8192];
    let mut stderr_bytes = [0; 8192];
    loop {
        tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            size = read_open_pipe(stdout, &mut stdout_bytes) => {
                let size = size?;
                if size > 0 {
                    output.push_str(&String::from_utf8_lossy(&stdout_bytes[..size]));
                    if let Some(url) = startup_url(&output)? {
                        return Ok(url);
                    }
                }
            }
            size = read_open_pipe(stderr, &mut stderr_bytes) => {
                output.push_str(&String::from_utf8_lossy(&stderr_bytes[..size?]));
            }
            exit = reap_process(child) => {
                let exit = exit?;
                #[cfg(unix)]
                {
                    garcon_base::event_loop::yield_to_event_loop().await;
                    append_available_startup_output(stdout, &mut stdout_bytes, &mut output);
                    append_available_startup_output(stderr, &mut stderr_bytes, &mut output);
                }
                let code = exit.code().map(|code| code.to_string()).or_else(|| exit_signal_name(exit).map(str::to_owned)).unwrap_or_else(|| "null".to_owned());
                let output = garcon_js::trim(&output);
                let detail = if output.is_empty() { String::new() } else { format!("\nServer output: {output}") };
                return Err(error("Error", format!("OpenCode server exited before startup with code {code}{detail}")));
            }
        }
    }
}

#[cfg(unix)]
fn append_available_startup_output<T: AsyncRead + Unpin>(
    pipe: &mut Option<T>,
    buffer: &mut [u8],
    output: &mut String,
) {
    for _ in 0..16 {
        match read_open_pipe(pipe, buffer).now_or_never() {
            Some(Ok(size)) if size > 0 => {
                output.push_str(&String::from_utf8_lossy(&buffer[..size]))
            }
            _ => break,
        }
    }
}

fn startup_url(output: &str) -> ExecutorResult<Option<String>> {
    for line in output.split('\n') {
        if !line.starts_with("opencode server listening") {
            continue;
        }
        for (index, _) in line.match_indices("on") {
            let tail = &line[index + 2..];
            let candidate = garcon_js::trim_start(tail);
            if tail.len() == candidate.len() {
                continue;
            }
            let url = candidate.split(is_whitespace).next().unwrap_or_default();
            if url
                .strip_prefix("http://")
                .or_else(|| url.strip_prefix("https://"))
                .is_some_and(|tail| !tail.is_empty())
            {
                return Ok(Some(url.to_owned()));
            }
        }
        return Err(error(
            "Error",
            format!("Failed to parse OpenCode server URL from output: {line}"),
        ));
    }
    Ok(None)
}

async fn read_open_pipe<T: AsyncRead + Unpin>(
    pipe: &mut Option<T>,
    buffer: &mut [u8],
) -> io::Result<usize> {
    let Some(reader) = pipe.as_mut() else {
        return pending().await;
    };
    let read = reader.read(buffer).await;
    if !matches!(read, Ok(size) if size > 0) {
        *pipe = None;
    }
    read
}

async fn observe_process<Out: AsyncRead + Unpin, Err: AsyncRead + Unpin>(
    mut child: ServerChild,
    mut stdout: Option<Out>,
    mut stderr: Option<Err>,
    mut close: oneshot::Receiver<()>,
) -> OpenCodeServerTermination {
    test_fault::maybe_panic("opencode.server.observe");
    let mut stdout_bytes = [0; 8192];
    let mut stderr_bytes = [0; 8192];
    let outcome = loop {
        tokio::select! {
            biased;
            result = reap_process(&mut child) => break result,
            _ = &mut close => {
                let stopping = request_process_stop(&mut child);
                drop(stdout);
                drop(stderr);
                break match stopping {
                    Ok(Some(exit)) => Ok(exit),
                    Ok(None) => wait_after_process_stop(&mut child, sleep(PROCESS_STOP_GRACE)).await,
                    Err(failure) => Err(failure),
                };
            }
            _ = read_open_pipe(&mut stdout, &mut stdout_bytes) => {},
            _ = read_open_pipe(&mut stderr, &mut stderr_bytes) => {},
        }
    };
    match outcome {
        Ok(exit) => OpenCodeServerTermination::Exit {
            code: exit.code(),
            signal: exit_signal_name(exit).map(str::to_owned),
        },
        Err(failure) => OpenCodeServerTermination::Error(garcon_base::errors::share_error(
            Box::new(failure) as Box<dyn Error>,
        )),
    }
}

#[cfg(unix)]
fn report_sweep_failure(error: io::Error) {
    create_logger("opencode").warn(&format!(
        "Could not signal the exited OpenCode server's process group: {error}"
    ));
}

async fn reap_process(child: &mut ServerChild) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    return child.reap(report_sweep_failure).await;
    #[cfg(not(unix))]
    child.wait().await
}

fn request_process_stop(child: &mut ServerChild) -> io::Result<Option<ExitStatus>> {
    #[cfg(unix)]
    let exit = child.try_reap(report_sweep_failure)?;
    #[cfg(not(unix))]
    let exit = child.try_wait()?;
    if let Some(exit) = exit {
        return Ok(Some(exit));
    }
    #[cfg(unix)]
    let _ = child.signal_leader(TerminationSignal::Sigterm);
    #[cfg(not(unix))]
    child.start_kill()?;
    Ok(None)
}

async fn wait_after_process_stop(
    child: &mut ServerChild,
    escalation: Sleep,
) -> io::Result<ExitStatus> {
    tokio::select! {
        biased;
        exit = reap_process(child) => exit,
        () = escalation => {
            #[cfg(unix)]
            child.signal_group(TerminationSignal::Sigkill)?;
            #[cfg(not(unix))]
            child.start_kill()?;
            reap_process(child).await
        }
    }
}

#[cfg(all(test, unix))]
mod process_tests;

#[cfg(all(test, unix))]
mod tests {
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
        use garcon_contract::provider_proxy::ProviderProxyPolicy;
        let (_directory, path) = fake_cli("exec /usr/bin/env");
        let keys = [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
            "ALL_PROXY",
            "all_proxy",
        ];
        let mut base = ServerEnvironment::new();
        for key in keys {
            base.insert(key.into(), OptionalNullable::some(format!("old-{key}")));
        }
        base.insert("SENTINEL".into(), OptionalNullable::some("keep".into()));
        let environment =
            build_open_code_server_env(Some(&base), "file:///plugin.js", None).unwrap();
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
            for key in keys {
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
                plugin.attempted_spawn = Some(attempted.clone());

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
                                let crate::runtime_options::OpenCodeLaunch { signal, proxy } =
                                    launch;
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
                        if let Ok(pids) =
                            tokio::fs::read_to_string(path.with_extension("pid")).await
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
        let mut wrapper = ServerChild::spawn(&mut command).unwrap();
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
}
