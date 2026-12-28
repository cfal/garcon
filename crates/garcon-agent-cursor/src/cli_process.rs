use std::{io, process::Stdio, time::Duration};

use garcon_agents_common::{
    lifecycle::process_control::probe_executable_async, shared::shared_probe::wait_unless_aborted,
    spawn_failure::spawn_failure_async,
};

use garcon_agents_acp::{shutdown::AcpShutdown, transport::AcpCommand};
use garcon_interface::resources::ExecutorResult;
use tokio::{io::AsyncReadExt, process::Command, time::sleep};

use crate::config::CursorConfig;

const TERMINATION_GRACE: Duration = Duration::from_millis(500);
const REAP_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(crate) struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit: io::Result<i32>,
}

pub(crate) async fn ensure_binary(config: &CursorConfig) -> ExecutorResult<()> {
    let binary = config.binary()?;
    let path = std::env::var_os("PATH");
    if let Err(error) = probe_executable_async(&binary, path.as_deref()).await {
        return Err(spawn_failure_async(&binary, error).await.into());
    }
    Ok(())
}

pub(crate) async fn output(
    config: &CursorConfig,
    arguments: &[&str],
    timeout: Duration,
) -> ExecutorResult<Output> {
    let binary = config.binary()?;
    let shutdown = config.shutdown.as_ref();
    let _admitted = shutdown.map(AcpShutdown::admit).transpose()?;
    let mut command = Command::new(&binary);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.kill_on_drop(true);
    let child = match AcpCommand::spawn(command, shutdown, Into::into).await {
        Ok(child) => child,
        Err(error) => {
            return Err(match error.downcast::<io::Error>() {
                Ok(error) => spawn_failure_async(&binary, *error).await.into(),
                Err(error) => error,
            });
        }
    };
    let mut stdout = child.take_stdout().expect("stdout pipe");
    let mut stderr = child.take_stderr().expect("stderr pipe");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stopping = shutdown.map(AcpShutdown::signal);
    let completion = async {
        tokio::try_join!(
            async {
                child
                    .wait()
                    .await
                    .map_err(|error| io::Error::other(error.to_string()))
            },
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
        )
        .map(|(exit, _, _)| (exit, out, err))
    };
    tokio::pin!(completion);
    let (exit, out, err) = wait_unless_aborted(
        async {
            tokio::select! {
                biased;
                result = &mut completion => result,
                _ = sleep(timeout) => {
                    child.terminate();
                    tokio::select! {
                        biased;
                        _ = &mut completion => {}
                        _ = sleep(TERMINATION_GRACE) => {
                            child.kill();
                            let _ = tokio::time::timeout(REAP_TIMEOUT, &mut completion).await;
                        }
                    }
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("Cursor CLI timed out after {} ms", timeout.as_millis()),
                    ))
                }
            }
        },
        stopping.as_ref(),
    )
    .await?;
    Ok(Output {
        stdout: decode(&out),
        stderr: decode(&err),
        exit: Ok(exit),
    })
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

#[cfg(test)]
mod tests;
