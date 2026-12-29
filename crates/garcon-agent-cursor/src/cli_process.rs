use std::{io, process::Stdio, time::Duration};

use garcon_agents_common::{
    execution::admission::check_signal, lifecycle::process_control::probe_executable_async,
    shared::shared_probe::wait_unless_aborted, spawn_failure::spawn_failure_async,
};

use garcon_agents_acp::{shutdown::AcpShutdown, transport::AcpCommand};
use garcon_interface::resources::ExecutorResult;
use tokio::{io::AsyncReadExt, process::Command, time::Instant};

use crate::config::CursorConfig;

const TERMINATION_GRACE: Duration = Duration::from_millis(500);
const REAP_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(crate) struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit: i32,
}

pub(crate) async fn output(
    config: &CursorConfig,
    arguments: &[&str],
    timeout: Duration,
) -> ExecutorResult<Output> {
    let binary = config.binary()?;
    let deadline = Instant::now() + timeout;
    let shutdown = config.shutdown.as_ref();
    let _admitted = shutdown.map(AcpShutdown::admit).transpose()?;
    let stopping = shutdown.map(AcpShutdown::signal);
    let path = std::env::var_os("PATH");
    wait_unless_aborted(
        async {
            tokio::time::timeout_at(deadline, async {
                if let Err(error) = probe_executable_async(&binary, path.as_deref()).await {
                    return Err(spawn_failure_async(&binary, error).await.into());
                }
                Ok::<(), Box<dyn std::error::Error>>(())
            })
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "Cursor binary validation timed out after {} ms",
                        timeout.as_millis()
                    ),
                )
            })?
        },
        stopping.as_ref(),
    )
    .await?;
    let mut command = Command::new(&binary);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    command.kill_on_drop(true);
    let spawned =
        tokio::time::timeout_at(deadline, AcpCommand::spawn(command, shutdown, Into::into)).await;
    let child = match spawned {
        Ok(Ok(child)) => child,
        Ok(Err(error)) => {
            return Err(match error.downcast::<io::Error>() {
                Ok(error) => {
                    tokio::time::timeout_at(deadline, spawn_failure_async(&binary, *error))
                        .await
                        .map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                format!("Cursor CLI timed out after {} ms", timeout.as_millis()),
                            )
                        })?
                        .into()
                }
                Err(error) => error,
            });
        }
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Cursor CLI timed out after {} ms", timeout.as_millis()),
            )
            .into());
        }
    };
    let mut stdout = child.take_stdout().expect("stdout pipe");
    let mut stderr = child.take_stderr().expect("stderr pipe");
    let mut out = Vec::new();
    let mut err = Vec::new();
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
    let completed = wait_unless_aborted(
        async { tokio::time::timeout_at(deadline, &mut completion).await },
        stopping.as_ref(),
    )
    .await;
    let (exit, out, err) = match completed {
        Ok(result) => result?,
        Err(_) => {
            check_signal(stopping.as_ref())?;
            child.terminate();
            let graceful = wait_unless_aborted(
                async { tokio::time::timeout(TERMINATION_GRACE, &mut completion).await },
                stopping.as_ref(),
            )
            .await;
            if graceful.is_err() {
                child.kill();
                let _ = wait_unless_aborted(
                    async { tokio::time::timeout(REAP_TIMEOUT, &mut completion).await },
                    stopping.as_ref(),
                )
                .await;
            }
            check_signal(stopping.as_ref())?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Cursor CLI timed out after {} ms", timeout.as_millis()),
            )
            .into());
        }
    };
    Ok(Output {
        stdout: decode(&out),
        stderr: decode(&err),
        exit,
    })
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

#[cfg(test)]
mod tests;
