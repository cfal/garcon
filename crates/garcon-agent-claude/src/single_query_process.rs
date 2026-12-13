use std::{ffi::OsString, path::PathBuf, process::Stdio, time::Duration};

use futures::future::FutureExt;
use garcon_agents_common::lifecycle::process_control::terminate_gracefully;
use garcon_base::errors::abort_error;
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::{
    cli_environment::build_claude_cli_environment,
    cli_process_transport::{
        ClaudeExitStatus, ClaudeProcessOptions, KillProcess, ProcessOutput,
        spawn_claude_subprocess_with_stdin, wait_for_exit, wait_for_exit_by,
    },
};

pub(crate) const MAX_SINGLE_QUERY_STDOUT_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_SINGLE_QUERY_STDERR_BYTES: usize = 16 * 1024;
const SINGLE_QUERY_EXIT_GRACE: Duration = Duration::from_secs(1);

pub(crate) struct ClaudeSingleQueryProcessOptions<'a> {
    pub proxy: garcon_contract::provider_proxy::ProviderProxyPolicy,
    pub binary: OsString,
    pub args: Vec<OsString>,
    pub model: Option<&'a str>,
    pub cwd: PathBuf,
    pub env_overrides: IndexMap<OsString, OsString>,
    pub signal: &'a CancellationToken,
    pub logger: &'a dyn AgentLogger,
}

pub(crate) async fn run_claude_single_query_process(
    options: ClaudeSingleQueryProcessOptions<'_>,
) -> ExecutorResult<String> {
    let environment = build_claude_cli_environment(
        options.model.unwrap_or_default(),
        std::env::vars_os(),
        options.env_overrides,
    )?;
    check_aborted(options.signal)?;
    let process = spawn_claude_subprocess_with_stdin(
        ClaudeProcessOptions {
            proxy: options.proxy,
            executable: options.binary,
            arguments: options.args,
            cwd: options.cwd,
            environment,
        },
        Stdio::null,
    )
    .await?;
    let exited = process.exited.shared();
    let result = {
        let status = exited.clone();
        let output = async move {
            tokio::try_join!(
                read_bounded_output(process.stdout, MAX_SINGLE_QUERY_STDOUT_BYTES, "stdout"),
                read_bounded_output(process.stderr, MAX_SINGLE_QUERY_STDERR_BYTES, "stderr"),
                async {
                    status
                        .await
                        .map_err(|error| -> Box<dyn std::error::Error> { error.into() })
                },
            )
        };
        tokio::pin!(output);
        tokio::select! {
            biased;
            result = &mut output => result,
            () = options.signal.cancelled() => Err(abort_error()),
        }
    };
    let (stdout, stderr, exit_code) = match result {
        Ok(output) => output,
        Err(error) => {
            if let Err(teardown) = terminate_failed_process(exited, process.kill.as_ref()).await {
                return Err(SingleQueryTeardownError {
                    source: error,
                    teardown: teardown.to_string(),
                }
                .into());
            }
            return Err(error);
        }
    };
    check_aborted(options.signal)?;
    if exit_code != 0 {
        let stderr_bytes = stderr.len();
        let digest = (!stderr.is_empty()).then(|| {
            let digest = Sha256::digest(stderr.as_bytes());
            digest[..8]
                .iter()
                .fold(String::with_capacity(16), |mut hex, byte| {
                    use std::fmt::Write;
                    let _ = write!(hex, "{byte:02x}");
                    hex
                })
        });
        let fields = IndexMap::from([
            ("exitCode".to_owned(), Opaque::from_value(json!(exit_code))),
            (
                "stderrBytes".to_owned(),
                Opaque::from_value(json!(stderr_bytes)),
            ),
            ("stderrDigest".to_owned(), Opaque::from_value(json!(digest))),
        ]);
        options
            .logger
            .warn("Claude one-shot process failed", Some(&fields));
        let message = match digest {
            Some(digest) => {
                format!("Claude CLI exited with code {exit_code} (stderr digest {digest})")
            }
            None => format!("Claude CLI exited with code {exit_code}"),
        };
        return Err(message.into());
    }
    Ok(stdout)
}

#[derive(Debug, thiserror::Error)]
#[error("{source} Claude one-shot teardown failed: {teardown}")]
struct SingleQueryTeardownError {
    #[source]
    source: Box<dyn std::error::Error>,
    teardown: String,
}

fn check_aborted(signal: &CancellationToken) -> ExecutorResult<()> {
    if !signal.is_cancelled() {
        return Ok(());
    }
    Err(abort_error())
}

async fn terminate_failed_process(
    exit: ClaudeExitStatus,
    kill: &KillProcess,
) -> ExecutorResult<()> {
    if wait_for_exit(exit.clone(), Duration::ZERO).await {
        return Ok(());
    }
    let observed = terminate_gracefully(
        SINGLE_QUERY_EXIT_GRACE,
        SINGLE_QUERY_EXIT_GRACE,
        kill,
        |deadline| wait_for_exit_by(exit.clone(), deadline),
    )
    .await?;
    if observed.is_some() {
        return Ok(());
    }
    Err("Claude one-shot process did not exit after SIGKILL".into())
}

async fn read_bounded_output(
    stream: Option<ProcessOutput>,
    max_bytes: usize,
    name: &'static str,
) -> ExecutorResult<String> {
    let Some(mut stream) = stream else {
        return Ok(String::new());
    };
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        if output.len() + read > max_bytes {
            return Err(format!("Claude one-shot {name} exceeded {max_bytes} bytes").into());
        }
        output.extend_from_slice(&buffer[..read]);
    }
    let text = String::from_utf8_lossy(&output);
    Ok(text
        .strip_prefix('\u{feff}')
        .unwrap_or(text.as_ref())
        .to_owned())
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::Path};

    use garcon_base::errors::NamedError;

    use super::*;

    #[derive(Default)]
    struct Logger(RefCell<Vec<(String, IndexMap<String, Opaque>)>>);
    impl AgentLogger for Logger {
        fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
        fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
        fn warn(&self, text: &str, fields: Option<&IndexMap<String, Opaque>>) {
            self.0
                .borrow_mut()
                .push((text.to_owned(), fields.cloned().unwrap_or_default()));
        }
        fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    }

    fn fixture<'a>(
        cwd: &Path,
        script: &str,
        signal: &'a CancellationToken,
        logger: &'a Logger,
    ) -> ClaudeSingleQueryProcessOptions<'a> {
        ClaudeSingleQueryProcessOptions {
            proxy: Default::default(),
            binary: "bun".into(),
            args: vec!["-e".into(), script.into()],
            cwd: cwd.to_owned(),
            model: None,
            env_overrides: IndexMap::new(),
            signal,
            logger,
        }
    }

    #[tokio::test]
    async fn returns_stdout_and_keeps_stderr_private_on_nonzero_exit() {
        let root = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let log = Logger::default();
        let ran = run_claude_single_query_process(fixture(
            root.path(),
            "process.stdout.write('synthetic');",
            &token,
            &log,
        ))
        .await
        .unwrap();
        assert_eq!(ran, "synthetic");
        let failed = run_claude_single_query_process(fixture(
            root.path(),
            "process.stderr.write('synthetic-private', () => process.exit(7));",
            &token,
            &log,
        ))
        .await
        .unwrap_err();
        assert!(
            failed
                .to_string()
                .starts_with("Claude CLI exited with code 7 (stderr digest ")
        );
        assert!(!failed.to_string().contains("synthetic-private"));
        let warned = log.0.borrow();
        assert_eq!(warned.len(), 1);
        assert_eq!(warned[0].1["stderrBytes"].as_value().as_f64(), Some(17.0));
        assert!(
            !serde_json::to_string(&warned[0].1)
                .unwrap()
                .contains("synthetic-private")
        );
    }

    #[tokio::test]
    async fn rejects_stdout_and_stderr_overflows_without_waiting_on_the_other_pipe() {
        let root = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let log = Logger::default();
        for (pipe, cap) in [
            ("stdout", MAX_SINGLE_QUERY_STDOUT_BYTES),
            ("stderr", MAX_SINGLE_QUERY_STDERR_BYTES),
        ] {
            let script = format!(
                "setInterval(() => {{}}, 60_000); process.{pipe}.write('x'.repeat({}));",
                cap + 1
            );
            let result = tokio::time::timeout(
                Duration::from_secs(8),
                run_claude_single_query_process(fixture(root.path(), &script, &token, &log)),
            )
            .await
            .unwrap();
            assert_eq!(
                result.unwrap_err().to_string(),
                format!("Claude one-shot {pipe} exceeded {cap} bytes")
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn kills_and_reaps_a_process_after_oversized_output() {
        use crate::cli_process_transport::{
            ClaudeProcessSignal, ClaudeSubprocess, override_subprocess_spawn,
        };
        use std::rc::Rc;
        use tokio::sync::{mpsc, oneshot};

        let root = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        let log = Logger::default();
        let (exit, exited) = oneshot::channel();
        let (sent, mut signal) = mpsc::unbounded_channel();
        let process = RefCell::new(Some(ClaudeSubprocess {
            stdin: None,
            stdout: Some(Box::pin(
                tokio::io::repeat(b'x').take(MAX_SINGLE_QUERY_STDOUT_BYTES as u64 + 1),
            )),
            stderr: None,
            exited: Box::pin(async move { exited.await.unwrap() }),
            pid: None,
            kill: Rc::new(move |signal| {
                sent.send(signal).unwrap();
                Ok(())
            }),
        }));
        let _spawn = override_subprocess_spawn(Rc::new(move |_| Ok(process.take().unwrap())));
        let query = run_claude_single_query_process(fixture(root.path(), "", &token, &log));
        tokio::pin!(query);
        tokio::select! {
            sent = signal.recv() => assert_eq!(sent, Some(ClaudeProcessSignal::Sigterm)),
            result = &mut query => panic!("query returned before waiting for the child: {result:?}"),
        }
        assert!(futures::poll!(&mut query).is_pending());
        exit.send(Ok(143)).unwrap();
        assert_eq!(
            query.await.unwrap_err().to_string(),
            format!("Claude one-shot stdout exceeded {MAX_SINGLE_QUERY_STDOUT_BYTES} bytes"),
        );
        assert!(signal.try_recv().is_err());
    }

    #[tokio::test]
    async fn an_already_cancelled_query_never_spawns_its_binary() {
        let root = tempfile::tempdir().unwrap();
        let token = CancellationToken::new();
        token.cancel();
        let log = Logger::default();
        let mut options = fixture(root.path(), "unknown", &token, &log);
        options.binary = root.path().join("does-not-exist").into_os_string();
        let error = run_claude_single_query_process(options).await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<NamedError>().unwrap().name,
            "AbortError"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn abort_escalates_after_a_live_child_traps_sigterm() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let socket_path = serde_json::to_string(path.to_str().unwrap()).unwrap();
        let script = format!(
            r#"
            const s = require('node:net').createConnection({socket_path});
            process.on('SIGTERM', () => s.write('term\n'));
            s.on('connect', () => s.write('ready\n'));
            s.on('data', () => process.exit(0));
        "#
        );
        let token = CancellationToken::new();
        let log = Logger::default();
        let observe_child = async {
            let (stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert_eq!(line, "ready\n");
            token.cancel();
            line.clear();
            tokio::time::timeout(Duration::from_secs(3), stream.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(line, "term\n");
            line.clear();
            let exit =
                tokio::time::timeout(Duration::from_secs(3), stream.read_line(&mut line)).await;
            if exit.is_err() {
                stream.get_mut().write_all(b"cleanup").await.unwrap();
                stream.read_line(&mut line).await.unwrap();
            }
            assert_eq!(exit.expect("child survived the TERM grace").unwrap(), 0);
        };
        let ((), result) = tokio::join!(
            observe_child,
            run_claude_single_query_process(fixture(root.path(), &script, &token, &log)),
        );
        let error = result.unwrap_err();
        assert_eq!(
            error.downcast_ref::<NamedError>().unwrap().name,
            "AbortError"
        );
    }
}
