use std::{
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use garcon_base::errors::NamedError;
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
        .map_err(|error| spawn_error(&binary, error))?;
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

fn spawn_error(binary: &str, error: io::Error) -> Box<dyn std::error::Error> {
    if error.kind() != io::ErrorKind::NotFound {
        return error.into();
    }
    let explicit = binary.contains('/') || cfg!(windows) && binary.contains('\\');
    let message = if explicit {
        format!("ENOENT: no such file or directory, posix_spawn '{binary}'")
    } else {
        format!("Executable not found in $PATH: \"{binary}\"")
    };
    NamedError {
        name: "Error".into(),
        message,
        code: Some("ENOENT".into()),
    }
    .into()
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
        // SAFETY: the owned child has not been reaped, so its positive PID still refers to it.
        let _ = unsafe { libc::kill(id, libc::SIGTERM) };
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
