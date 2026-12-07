use std::{io, process::Stdio, time::Duration};

use garcon_agents_common::{
    acp::{shutdown::AcpShutdown, transport::AcpCommand},
    lifecycle::process_control::probe_executable_async,
    shared::shared_probe::wait_unless_aborted,
    spawn_failure::spawn_failure_async,
};
use garcon_interface::resources::ExecutorResult;
use tokio::{io::AsyncReadExt, process::Command, time::sleep};

use crate::config::CursorConfig;

pub(crate) struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit: io::Result<i32>,
}

pub(crate) async fn output(
    config: &CursorConfig,
    arguments: &[&str],
    timeout: Duration,
) -> ExecutorResult<Output> {
    let binary = config.binary()?;
    let shutdown = config.shutdown.as_ref();
    let _admitted = shutdown.map(AcpShutdown::admit).transpose()?;
    let path = std::env::var_os("PATH");
    if let Err(error) = probe_executable_async(&binary, path.as_deref()).await {
        return Err(spawn_failure_async(&binary, error).await.into());
    }
    let mut command = Command::new(&binary);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = match AcpCommand::spawn(&mut command, shutdown, Into::into) {
        Ok(child) => child,
        Err(error) => {
            return Err(match error.downcast::<io::Error>() {
                Ok(error) => spawn_failure_async(&binary, *error).await.into(),
                Err(error) => error,
            });
        }
    };
    // INFALLIBLE: both streams were configured as pipes.
    let mut stdout = child.take_stdout().expect("stdout pipe");
    let mut stderr = child.take_stderr().expect("stderr pipe");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stopping = shutdown.map(AcpShutdown::signal);
    let (exit, _, _) = wait_unless_aborted(
        async {
            tokio::try_join!(
                async { Ok::<_, io::Error>(wait_for_exit(&child, timeout).await) },
                stdout.read_to_end(&mut out),
                stderr.read_to_end(&mut err),
            )
        },
        stopping.as_ref(),
    )
    .await?;
    Ok(Output {
        stdout: decode(&out),
        stderr: decode(&err),
        exit,
    })
}

async fn wait_for_exit(child: &AcpCommand, timeout: Duration) -> io::Result<i32> {
    let waited = child.wait();
    tokio::pin!(waited);
    tokio::select! {
        biased;
        result = &mut waited => return result.map_err(|error| io::Error::other(error.to_string())),
        _ = sleep(timeout) => child.terminate(),
    }
    waited
        .await
        .map_err(|error| io::Error::other(error.to_string()))
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}
