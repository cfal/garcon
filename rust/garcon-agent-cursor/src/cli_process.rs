use std::{
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};

#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::{TerminationSignal, signal_process};
use garcon_agents_common::spawn_failure::spawn_failure;
use garcon_interface::resources::ExecutorResult;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::sleep,
};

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
    let mut child = Command::new(&binary)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| spawn_failure(&binary, error))?;
    // INFALLIBLE: both streams were configured as pipes.
    let mut stdout = child.stdout.take().expect("stdout pipe");
    let mut stderr = child.stderr.take().expect("stderr pipe");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let (exit, _, _) = tokio::try_join!(
        async { Ok::<_, io::Error>(wait_for_exit(&mut child, timeout).await) },
        stdout.read_to_end(&mut out),
        stderr.read_to_end(&mut err),
    )?;
    Ok(Output {
        stdout: decode(&out),
        stderr: decode(&err),
        exit: exit.map(exit_code),
    })
}

async fn wait_for_exit(child: &mut Child, timeout: Duration) -> io::Result<ExitStatus> {
    tokio::select! {
        biased;
        result = child.wait() => return result,
        _ = sleep(timeout) => terminate(child),
    }
    child.wait().await
}

#[cfg(unix)]
fn terminate(child: &mut Child) {
    if let Some(id) = child.id().and_then(|id| i32::try_from(id).ok()) {
        let _ = signal_process(id, TerminationSignal::Sigterm);
    }
}

#[cfg(not(unix))]
fn terminate(child: &mut Child) {
    let _ = child.start_kill();
}

fn exit_code(exit: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        exit.code()
            .or_else(|| exit.signal().map(|signal| 128 + signal))
            .unwrap_or_default()
    }
    #[cfg(not(unix))]
    exit.code().unwrap_or_default()
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}
