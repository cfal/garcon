use std::{io, process::ExitStatus};

#[cfg(unix)]
use garcon_agents_common::lifecycle::process_control::{TerminationSignal, signal_process};
use indexmap::IndexMap;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Child,
};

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

pub(crate) async fn collect_codex_command(mut child: Child) -> io::Result<(String, String, i32)> {
    #[cfg(unix)]
    let mut terminate = TerminateOnDrop(child.id().and_then(|id| i32::try_from(id).ok()));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let wait = async {
        let status = child.wait().await?;
        #[cfg(unix)]
        {
            terminate.0 = None;
        }
        Ok(exit_code(status))
    };
    tokio::try_join!(response_text(stdout), response_text(stderr), wait)
}

async fn response_text(stream: Option<impl AsyncRead + Unpin>) -> io::Result<String> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        stream.read_to_end(&mut bytes).await?;
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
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
struct TerminateOnDrop(Option<i32>);

#[cfg(unix)]
impl Drop for TerminateOnDrop {
    fn drop(&mut self) {
        if let Some(child) = self.0 {
            let _ = signal_process(child, TerminationSignal::Sigterm);
        }
    }
}
