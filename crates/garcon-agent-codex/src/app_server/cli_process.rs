use std::{ffi::OsStr, io, process::ExitStatus};

#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::{TerminationSignal, signal_group};
#[cfg(windows)]
use garcon_agents_common::lifecycle::process_group::{
    ProcessGroupChild as Child, warn_sweep_failure,
};
use indexmap::IndexMap;
#[cfg(unix)]
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Child,
};
#[cfg(unix)]
use tokio_util::task::task_tracker::TaskTrackerToken;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(crate) async fn spawn_codex_command(
    binary: &str,
    path: Option<&OsStr>,
    signal: Option<&CancellationToken>,
    configure: impl FnOnce(&mut tokio::process::Command),
) -> io::Result<Child> {
    #[cfg(unix)]
    {
        let _ = signal;
        garcon_agents_common::lifecycle::process_control::spawn_with_child_path(
            binary, path, configure,
        )
    }
    #[cfg(windows)]
    {
        let prepared = Child::prepare_with_child_path(binary, path, configure).await?;
        if signal.is_some_and(CancellationToken::is_cancelled) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        prepared.activate().await
    }
}

#[cfg(windows)]
pub(crate) async fn collect_codex_command(child: Child) -> io::Result<(String, String, i32)> {
    let output = child.wait_with_output(warn_sweep_failure).await?;
    Ok((
        decode(&output.stdout),
        decode(&output.stderr),
        exit_code(output.status),
    ))
}

pub(crate) fn process_environment() -> IndexMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            Some((
                key.into_string().ok()?,
                value.to_string_lossy().into_owned(),
            ))
        })
        .collect()
}

pub(crate) async fn collect_tracked_codex_command(
    child: Child,
    pending: &TaskTracker,
) -> io::Result<(String, String, i32)> {
    #[cfg(unix)]
    {
        collect_unix_command(child, Some(pending.token())).await
    }
    #[cfg(windows)]
    {
        let guard = child.unwind_guard();
        let output = pending
            .spawn_local(collect_codex_command(child))
            .await
            .map_err(io::Error::other)?;
        guard.disarm();
        output
    }
}

#[cfg(unix)]
pub(crate) async fn collect_codex_command(child: Child) -> io::Result<(String, String, i32)> {
    collect_unix_command(child, None).await
}

#[cfg(unix)]
async fn collect_unix_command(
    mut child: Child,
    tracking: Option<TaskTrackerToken>,
) -> io::Result<(String, String, i32)> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut child = TerminateOnDrop {
        child: Some(child),
        tracking,
    };
    let (stdout, stderr) = tokio::try_join!(response_text(stdout), response_text(stderr))?;
    Ok((stdout, stderr, exit_code(child.wait().await?)))
}

#[cfg(unix)]
async fn response_text(stream: Option<impl AsyncRead + Unpin>) -> io::Result<String> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        stream.read_to_end(&mut bytes).await?;
    }
    Ok(decode(&bytes))
}

fn decode(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned()
}

fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1)
    }
    #[cfg(not(unix))]
    status.code().unwrap_or(1)
}

#[cfg(unix)]
struct TerminateOnDrop {
    child: Option<Child>,
    tracking: Option<TaskTrackerToken>,
}

#[cfg(unix)]
impl TerminateOnDrop {
    async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self
            .child
            .as_mut()
            .ok_or_else(|| io::Error::other("Codex child already reaped"))?
            .wait()
            .await?;
        self.child.take();
        Ok(status)
    }
}

#[cfg(unix)]
impl Drop for TerminateOnDrop {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let Some(pid) = child.id().and_then(|id| i32::try_from(id).ok()) else {
            return;
        };
        let kill = KillGroupOnDrop(pid);
        let _ = signal_group(pid, TerminationSignal::Sigterm);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let tracking = self.tracking.take();
            runtime.spawn(async move {
                let _tracking = tracking;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                drop(kill);
                let _ = child.wait().await;
            });
        }
    }
}

#[cfg(unix)]
struct KillGroupOnDrop(i32);

#[cfg(unix)]
impl Drop for KillGroupOnDrop {
    fn drop(&mut self) {
        let _ = signal_group(self.0, TerminationSignal::Sigkill);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{process::Stdio, time::Duration};
    use tokio::{
        fs,
        process::Command,
        time::{sleep, timeout},
    };

    use super::*;

    #[tokio::test]
    async fn dropping_a_codex_command_kills_and_reaps_a_term_ignoring_child() {
        let temp = tempfile::tempdir().unwrap();
        let child = Command::new("/bin/sh")
            .args(["-c", "trap '' TERM; : > ready; exec /bin/sleep 6"])
            .current_dir(temp.path())
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let proc = format!("/proc/{}", child.id().unwrap());
        let task = tokio::spawn(collect_codex_command(child));
        timeout(Duration::from_secs(3), async {
            while !fs::try_exists(temp.path().join("ready")).await.unwrap() {
                sleep(Duration::from_millis(5)).await;
            }
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            while fs::try_exists(&proc).await.unwrap() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
}
