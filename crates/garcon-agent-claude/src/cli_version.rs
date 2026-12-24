use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    process::Stdio,
    rc::Rc,
    sync::LazyLock,
    time::Duration,
};

use futures::future::{FutureExt, LocalBoxFuture, Shared};
use garcon_agents_common::lifecycle::process_control::terminate_gracefully;
use garcon_base::{
    log::create_agent_logger,
    panic_containment::{contain_future, defer, test_fault},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Number, trim};
use indexmap::IndexMap;
use regex::Regex;
use tokio::{io::AsyncReadExt, time::Instant};

use crate::cli_process_transport::{
    ClaudeExitStatus, ClaudeExitUnconfirmed, ClaudeProbeTasks, ClaudeProcessOptions,
    ClaudeProcessSignal, ClaudeSubprocess, ProcessOutput, shared_exit,
    spawn_claude_subprocess_with_stdin,
};

pub(crate) type CliVersion = [Number; 3];
pub(crate) const MINIMUM_CLAUDE_CLI_VERSION: CliVersion = [Number(2.0), Number(1.0), Number(238.0)];
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const VERSION_PROBE_EXIT_GRACE: Duration = Duration::from_secs(1);
const MAX_VERSION_OUTPUT_BYTES: usize = 16 * 1024;

static VERSION_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([0-9]+)\.([0-9]+)\.([0-9]+)").expect("Claude CLI version expression")
});

pub(crate) fn parse_claude_cli_version(output: &str) -> Option<CliVersion> {
    let version = VERSION_PATTERN.captures(output)?;
    let component = |group| version.get(group)?.as_str().parse::<f64>().ok().map(Number);
    Some([component(1)?, component(2)?, component(3)?])
}

pub(crate) fn is_version_before(version: CliVersion, threshold: CliVersion) -> bool {
    for (actual, minimum) in version.into_iter().zip(threshold) {
        if actual != minimum {
            return actual.0 < minimum.0;
        }
    }
    false
}

fn version_text(version: CliVersion) -> String {
    format!(
        "{}.{}.{}",
        version[0].to_js_string(),
        version[1].to_js_string(),
        version[2].to_js_string()
    )
}

async fn wait_for_version_exit(
    status: ClaudeExitStatus,
    deadline: Instant,
) -> Option<Result<i32, String>> {
    tokio::select! {
        biased;
        status = status => Some(status),
        () = tokio::time::sleep_until(deadline) => None,
    }
}

async fn read_probe_output(stream: Option<ProcessOutput>) -> Result<String, String> {
    let Some(mut stream) = stream else {
        return Ok(String::new());
    };
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let read = stream
            .read(&mut buffer)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        if output.len() + read > MAX_VERSION_OUTPUT_BYTES {
            return Err("Claude CLI version output exceeded its size limit".to_owned());
        }
        output.extend_from_slice(&buffer[..read]);
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

async fn probe_claude_cli_version(
    binary: OsString,
    tasks: &ClaudeProbeTasks,
) -> Result<CliVersion, String> {
    tasks.assert_open()?;
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    let process = spawn_claude_subprocess_with_stdin(
        ClaudeProcessOptions {
            proxy: Default::default(),
            executable: binary,
            arguments: vec!["--version".into()],
            cwd,
            environment: std::env::vars_os().collect(),
        },
        Stdio::null,
    )
    .await
    .map_err(|error| error.to_string())?;
    let kill = process.kill.clone();
    let kill_on_abandon = defer(move || {
        let _ = kill(ClaudeProcessSignal::Sigkill);
    });
    let result = read_cli_version(process, tasks).await;
    kill_on_abandon.disarm();
    result
}

async fn read_cli_version(
    process: ClaudeSubprocess,
    tasks: &ClaudeProbeTasks,
) -> Result<CliVersion, String> {
    let stdout = tokio::task::spawn_local(read_probe_output(process.stdout));
    let stderr = tokio::task::spawn_local(read_probe_output(process.stderr));
    let exited = shared_exit(process.exited, create_agent_logger("claude"));
    tasks.observe_exit("version probe", exited.clone());
    test_fault::maybe_panic("claude.version.probe");
    let status = tokio::select! {
        biased;
        status = wait_for_version_exit(exited.clone(), Instant::now() + VERSION_PROBE_TIMEOUT) => status,
        () = tasks.cancellation().cancelled() => None,
    };
    let exit_code = match status {
        Some(exit_code) => exit_code?,
        None => terminate_gracefully(
            VERSION_PROBE_EXIT_GRACE,
            VERSION_PROBE_EXIT_GRACE,
            |signal| (process.kill)(signal).map_err(|error| error.to_string()),
            |deadline| wait_for_version_exit(exited.clone(), deadline),
        )
        .await?
        .ok_or_else(|| "Claude CLI version probe did not exit after SIGKILL".to_owned())??,
    };
    let (output, error_output) = tokio::try_join!(
        async { stdout.await.map_err(|error| error.to_string())? },
        async { stderr.await.map_err(|error| error.to_string())? },
    )?;
    if exit_code != 0 {
        let detail = trim(&error_output);
        return Err(if detail.is_empty() {
            format!("Claude CLI version probe exited with code {exit_code}")
        } else {
            format!("Claude CLI version probe exited with code {exit_code}: {detail}")
        });
    }
    parse_claude_cli_version(&output)
        .ok_or_else(|| "Could not parse the installed Claude CLI version".to_owned())
}

type VersionFuture = Shared<LocalBoxFuture<'static, Result<CliVersion, String>>>;

struct VersionEntry {
    token: Rc<()>,
    status: VersionFuture,
}
type VersionCache = Rc<RefCell<IndexMap<OsString, VersionEntry>>>;

#[derive(Default)]
pub(crate) struct ClaudeCliVersionProbe {
    versions: VersionCache,
    tasks: ClaudeProbeTasks,
}

impl ClaudeCliVersionProbe {
    pub(crate) async fn assert_compatible(&self, binary: &OsStr) -> ExecutorResult<CliVersion> {
        self.tasks.assert_open()?;
        let version = self.version(binary).await?;
        if is_version_before(version, MINIMUM_CLAUDE_CLI_VERSION) {
            return Err(format!(
                "Claude Code {} is unsupported. Upgrade to {} or newer.",
                version_text(version),
                version_text(MINIMUM_CLAUDE_CLI_VERSION)
            )
            .into());
        }
        Ok(version)
    }

    pub(crate) fn invalidate(&self) {
        self.versions.borrow_mut().clear();
    }

    pub(crate) async fn shutdown(&self) -> Result<(), ClaudeExitUnconfirmed> {
        let result = self.tasks.shutdown().await;
        self.invalidate();
        result
    }

    fn version(&self, binary: &OsStr) -> VersionFuture {
        if let Some(cached) = self.versions.borrow().get(binary) {
            return cached.status.clone();
        }
        let binary = binary.to_owned();
        let token = Rc::new(());
        let probe_token = token.clone();
        let probe_binary = binary.clone();
        let cache = Rc::downgrade(&self.versions);
        let tasks = self.tasks.clone();
        let version = async move {
            let settled = contain_future("claude.version.probe", async {
                let remove_failed = defer(|| {
                    if let Some(cache) = cache.upgrade()
                        && let Ok(mut cache) = cache.try_borrow_mut()
                        && cache
                            .get(&probe_binary)
                            .is_some_and(|current| Rc::ptr_eq(&current.token, &probe_token))
                    {
                        cache.shift_remove(&probe_binary);
                    }
                });
                let result = probe_claude_cli_version(probe_binary.clone(), &tasks).await;
                if result.is_ok() {
                    remove_failed.disarm();
                }
                result
            })
            .await;
            settled.unwrap_or_else(|report| {
                report.log_agent(
                    create_agent_logger("claude").as_ref(),
                    "Claude CLI version probe failed",
                    &[],
                );
                Err("Claude CLI version probe failed".to_owned())
            })
        }
        .boxed_local()
        .shared();
        self.versions.borrow_mut().insert(
            binary,
            VersionEntry {
                token,
                status: version.clone(),
            },
        );
        let task = version.clone();
        self.tasks.spawn(async move {
            let _ = task.await;
        });
        version
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_first_version_of_ascii_digits() {
        assert_eq!(
            super::parse_claude_cli_version("\u{663}.1.2 3.4.5 (Claude Code)"),
            Some([Number(3.0), Number(4.0), Number(5.0)])
        );
    }

    use garcon_cases::{CaseError, replay, text, unknown};
    use serde_json::{Value, json};

    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn version_probe_panic_wakes_shared_waiters_and_retries() {
        use crate::cli_process_transport::override_subprocess_spawn;
        use std::cell::Cell;
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let calls = Rc::new(Cell::new(0));
                let kills = Rc::new(RefCell::new(Vec::new()));
                let _spawn = override_subprocess_spawn(Rc::new({
                    let calls = calls.clone();
                    let kills = kills.clone();
                    move |_| {
                        if calls.replace(calls.get() + 1) == 0 {
                            let (send, exit) = oneshot::channel();
                            let send = RefCell::new(Some(send));
                            let kills = kills.clone();
                            Ok(ClaudeSubprocess {
                                stdin: None,
                                stdout: None,
                                stderr: None,
                                exited: Box::pin(async move { Ok(exit.await.unwrap()) }),
                                pid: None,
                                kill: Rc::new(move |signal| {
                                    kills.borrow_mut().push(signal);
                                    if let Some(send) = send.take() {
                                        let _ = send.send(137);
                                    }
                                    Ok(())
                                }),
                            })
                        } else {
                            Ok(ClaudeSubprocess {
                                stdin: None,
                                stdout: Some(Box::pin(b"2.1.238\n".as_slice())),
                                stderr: None,
                                exited: Box::pin(async { Ok(0) }),
                                pid: None,
                                kill: Rc::new(|_| panic!("healthy probe requested a kill")),
                            })
                        }
                    }
                }));
                let binary = OsStr::new("synthetic-claude");
                let probe = ClaudeCliVersionProbe::default();
                let _fault = test_fault::arm_once("claude.version.probe");
                let first = probe.version(binary);
                let second = probe.version(binary);
                let (first, second) = tokio::join!(first, second);
                assert_eq!(first, Err("Claude CLI version probe failed".into()));
                assert_eq!(second, first);
                assert_eq!(calls.get(), 1);
                assert_eq!(*kills.borrow(), [ClaudeProcessSignal::Sigkill]);
                assert_eq!(
                    probe.assert_compatible(binary).await.unwrap(),
                    MINIMUM_CLAUDE_CLI_VERSION
                );
                assert_eq!(
                    probe.assert_compatible(binary).await.unwrap(),
                    MINIMUM_CLAUDE_CLI_VERSION
                );
                assert_eq!(calls.get(), 2);
                tokio::time::timeout(Duration::from_secs(5), probe.shutdown())
                    .await
                    .unwrap()
                    .unwrap();
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_cancels_an_unpolled_version_probe() {
        use crate::cli_process_transport::override_subprocess_spawn;

        tokio::task::LocalSet::new()
            .run_until(async {
                let _spawn = override_subprocess_spawn(Rc::new(|_| {
                    panic!("a version probe started after close");
                }));
                let probe = ClaudeCliVersionProbe::default();
                let pending = probe.version(OsStr::new("fake-claude"));
                probe.shutdown().await.unwrap();
                assert_eq!(
                    pending.await.unwrap_err(),
                    "Claude CLI probe owner is shut down"
                );
                assert!(
                    probe
                        .assert_compatible(OsStr::new("fake-claude"))
                        .await
                        .is_err()
                );
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn shutdown_signals_a_hung_version_probe_without_waiting_for_the_timeout() {
        use crate::cli_process_transport::{
            ClaudeProcessSignal, ClaudeSubprocess, override_subprocess_spawn,
        };
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let (child, status) = oneshot::channel();
                let status = RefCell::new(Some(status));
                let term = Rc::new(std::cell::Cell::new(None));
                let _spawn = override_subprocess_spawn(Rc::new({
                    let term = term.clone();
                    move |_| {
                        let status = status.take().unwrap();
                        let term = term.clone();
                        Ok(ClaudeSubprocess {
                            stdin: None,
                            stdout: None,
                            stderr: None,
                            exited: Box::pin(async move { Ok(status.await.unwrap()) }),
                            pid: None,
                            kill: Rc::new(move |signal| {
                                assert_eq!(signal, ClaudeProcessSignal::Sigterm);
                                term.set(Some(Instant::now()));
                                Ok(())
                            }),
                        })
                    }
                }));
                let probe = ClaudeCliVersionProbe::default();
                let mut waiting = Box::pin(probe.assert_compatible(OsStr::new("fake-claude")));
                assert!(futures::poll!(&mut waiting).is_pending());
                drop(waiting);
                let start = Instant::now();
                let mut shutdown = std::pin::pin!(probe.shutdown());
                assert!(futures::poll!(&mut shutdown).is_pending());
                for _ in 0..8 {
                    tokio::task::yield_now().await;
                }
                assert_eq!(term.get(), Some(start));
                assert!(futures::poll!(&mut shutdown).is_pending());
                child.send(0).unwrap();
                shutdown.await.unwrap();
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn shutdown_waits_for_the_version_child_after_the_probe_times_out() {
        use crate::cli_process_transport::{ClaudeSubprocess, override_subprocess_spawn};
        use tokio::sync::oneshot;

        tokio::task::LocalSet::new()
            .run_until(async {
                let (child, status) = oneshot::channel();
                let status = RefCell::new(Some(status));
                let _spawn = override_subprocess_spawn(Rc::new(move |_| {
                    let status = status.take().unwrap();
                    Ok(ClaudeSubprocess {
                        stdin: None,
                        stdout: None,
                        stderr: None,
                        exited: Box::pin(async move { Ok(status.await.unwrap()) }),
                        pid: None,
                        kill: Rc::new(|_| Ok(())),
                    })
                }));
                let probe = ClaudeCliVersionProbe::default();
                let error = probe
                    .assert_compatible(OsStr::new("fake-claude"))
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Claude CLI version probe did not exit after SIGKILL"
                );
                let mut shutdown = std::pin::pin!(probe.shutdown());
                assert!(futures::poll!(&mut shutdown).is_pending());
                child.send(0).unwrap();
                shutdown.await.unwrap();
            })
            .await;
    }

    #[test]
    fn recorded_version_helpers_match() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/cli-version"),
            |function, args| match function {
                "parseClaudeCliVersion" => {
                    let output = text(function, args.first())?.expect("recorded version output");
                    Ok(garcon_js::json::from_slice(
                        &serde_json::to_vec(&parse_claude_cli_version(output)).unwrap(),
                    )
                    .unwrap())
                }
                "isVersionBefore" => {
                    let version = unknown(function, args.first())?;
                    let threshold = unknown(function, args.get(1))?;
                    let components = |value: &Value| {
                        [0, 1, 2].map(|index| Number(value[index].as_f64().unwrap()))
                    };
                    Ok(json!(is_version_before(
                        components(&version),
                        components(&threshold)
                    )))
                }
                _ => Err(CaseError::unhandled(function)),
            },
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn caches_available_versions_retries_failed_probes_and_invalidates_in_place_updates() {
        use garcon_cases::fixtures::write_executable;
        use tokio::{fs, task::LocalSet};

        LocalSet::new().run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let binary = directory.path().join("fake-claude");
            let log = directory.path().join("calls");
            let version = directory.path().join("version");
            let write_binary = format!("#!/bin/sh\nprintf 'probe\\n' >> '{}'\nif [ ! -f '{}' ]; then printf 'transient failure\\n' >&2; exit 1; fi\ncat '{}'\n", log.display(), version.display(), version.display());
            write_executable(&binary, write_binary, 0o700).unwrap();
            let probe = ClaudeCliVersionProbe::default();
            assert_eq!(probe.assert_compatible(binary.as_os_str()).await.unwrap_err().to_string(), "Claude CLI version probe exited with code 1: transient failure");
            fs::write(&version, b"2.1.238 (Claude Code)").await.unwrap();
            let left = probe.assert_compatible(binary.as_os_str());
            let right = probe.assert_compatible(binary.as_os_str());
            let (left, right) = tokio::try_join!(left, right).unwrap();
            assert_eq!(left, MINIMUM_CLAUDE_CLI_VERSION);
            assert_eq!(left, right);
            assert_eq!(fs::read(&log).await.unwrap(), b"probe\nprobe\n");
            fs::write(&version, b"2.1.237 (Claude Code)").await.unwrap();
            assert_eq!(probe.assert_compatible(binary.as_os_str()).await.unwrap(), MINIMUM_CLAUDE_CLI_VERSION);
            probe.invalidate();
            assert_eq!(probe.assert_compatible(binary.as_os_str()).await.unwrap_err().to_string(), "Claude Code 2.1.237 is unsupported. Upgrade to 2.1.238 or newer.");
            assert_eq!(fs::read(&log).await.unwrap(), b"probe\nprobe\nprobe\n");
        }).await;
    }
}
