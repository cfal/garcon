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
#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::TerminationSignal;
use garcon_agents_common::lifecycle::process_control::exit_signal_name;
use garcon_agents_common::lifecycle::process_group::ProcessGroupChild as ServerChild;
use garcon_agents_common::spawn_failure::spawn_failure_in_async;
use garcon_base::errors::SharedDiagnosticError as SharedError;
use garcon_base::log::{Logger, create_logger};
use garcon_base::panic_containment::{contain_future, test_fault};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::OptionalNullable;
use garcon_js::is_whitespace;
use indexmap::IndexMap;
use serde_json::{Map, Value};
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
    applied_proxy: &ProviderProxyPolicy,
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
    applied_proxy: ProviderProxyPolicy,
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
    applied_proxy: ProviderProxyPolicy,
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
    let command = server_command(executable, &environment, &applied_proxy);
    #[cfg(test)]
    if let Some(attempted) = &plugin.attempted_spawn {
        attempted.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let mut child = launch_server(command, executable, &environment, &signal, processes).await?;
    let (mut stdout, mut stderr) = (child.take_stdout(), child.take_stderr());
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

async fn launch_server(
    command: Command,
    executable: &OsStr,
    environment: &ServerEnvironment,
    signal: &AbortSignal,
    processes: &TaskTracker,
) -> ExecutorResult<ServerChild> {
    let child = match ServerChild::prepare(command).await {
        Ok(prepared) => {
            signal.throw_if_aborted()?;
            if processes.is_closed() {
                return Err(error("Error", "OpenCode runtime is shutting down"));
            }
            prepared.activate().await
        }
        Err(error) => Err(error),
    };
    match child {
        Ok(child) => Ok(child),
        Err(error) => {
            let get = |key| environment.get(key).and_then(|value| value.as_deref());
            let path = get("PATH").or_else(|| get("Path")).map(OsStr::new);
            Err(spawn_failure_in_async(executable, path, error).await.into())
        }
    }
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
        Err(failure) => OpenCodeServerTermination::Error(
            garcon_interface::diagnostics::share_error(Box::new(failure) as Box<dyn Error>),
        ),
    }
}

fn report_sweep_failure(error: io::Error) {
    create_logger("opencode").warn(&format!(
        "Could not signal the exited OpenCode server's process group: {error}"
    ));
}

async fn reap_process(child: &mut ServerChild) -> io::Result<ExitStatus> {
    child.reap(report_sweep_failure).await
}

fn request_process_stop(child: &mut ServerChild) -> io::Result<Option<ExitStatus>> {
    #[cfg(unix)]
    let exit = child.try_reap(report_sweep_failure)?;
    #[cfg(not(unix))]
    let exit = reap_process(child).now_or_never().transpose()?;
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
mod tests;

#[tokio::test]
async fn server_exit_sweeps_descendants() {
    use garcon_test_doubles::process_tree::TreeProbe;
    let Some(probe) = TreeProbe::bind("server_instance::server_exit_sweeps_descendants").await
    else {
        return;
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        let binary = std::env::current_exe().unwrap();
        let mut command = Command::new(&binary);
        command
            .args(probe.args())
            .envs(probe.environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = launch_server(
            command,
            binary.as_os_str(),
            &ServerEnvironment::new(),
            &AbortSignal::new(),
            &TaskTracker::new(),
        )
        .await
        .unwrap();
        let descendant = probe.release_leader().await;
        assert!(reap_process(&mut child).await.unwrap().success());
        descendant.assert_swept().await;
    })
    .await
    .unwrap();
}
