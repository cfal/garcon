use std::{ffi::OsStr, io, process::Stdio, sync::LazyLock, time::Duration};

use garcon_js::js::trim;
use regex::Regex;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

use super::installer_environment::Environment;
#[cfg(unix)]
use crate::lifecycle::process_control::{TerminationSignal, signal_group, spawn_in_own_session};
#[cfg(windows)]
use crate::lifecycle::process_group::{ProcessGroupChild, warn_sweep_failure};
use crate::spawn_failure::spawn_failure_in_async;

#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(1);
const MAX_PARTIAL_LINE_CHARS: usize = 4_096;

static REDRAW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[(?:0*1?G|999D)").expect("redraw pattern"));

static VT_CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"[\x1B\x{9B}][\[\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z0-9/#&.:=?%@~_]+)*",
        r"|[a-zA-Z0-9]+(?:;[-a-zA-Z0-9/#&.:=?%@~_]*)*)?(?:\x07|\x1B\\))",
        r"|(?:(?:[0-9]{1,4}(?:;[0-9]{0,4})*)?[0-9A-PR-TZcf-nq-uy=><~]))",
    ))
    .expect("VT control pattern")
});

pub struct BoundedCommandOptions<'a> {
    pub env: &'a Environment,
    pub timeout: Duration,
    pub max_output_bytes: usize,
    pub on_line: Option<&'a dyn Fn(&str)>,
}

#[derive(Debug)]
pub struct BoundedCommandResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
}

pub async fn run_bounded_command(
    executable: &str,
    args: &[String],
    options: BoundedCommandOptions<'_>,
) -> io::Result<BoundedCommandResult> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .env_clear()
        .envs(options.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    let launched = spawn_in_own_session(&mut command);
    #[cfg(windows)]
    let launched = ProcessGroupChild::spawn(command).await;
    let mut child = match launched {
        Ok(child) => child,
        Err(error) => {
            let path = options
                .env
                .get("PATH")
                .or_else(|| options.env.get("Path"))
                .map(OsStr::new);
            return Err(spawn_failure_in_async(executable, path, error).await);
        }
    };
    #[cfg(unix)]
    let pid = child
        .id()
        .ok_or_else(|| io::Error::other("Child did not report a process ID"))?;
    #[cfg(unix)]
    let (stdout, stderr, wait) = (child.stdout.take(), child.stderr.take(), child.wait());
    #[cfg(windows)]
    let job_guard = child.unwind_guard();
    #[cfg(windows)]
    let (stdout, stderr, wait) = (
        child.take_stdout(),
        child.take_stderr(),
        child.reap(warn_sweep_failure),
    );
    let stdout = stdout.ok_or_else(|| io::Error::other("Missing child stdout pipe"))?;
    let stderr = stderr.ok_or_else(|| io::Error::other("Missing child stderr pipe"))?;
    let completion = async {
        tokio::try_join!(
            collect(stdout, options.max_output_bytes, options.on_line),
            collect(stderr, options.max_output_bytes, options.on_line),
            wait,
        )
    };
    tokio::pin!(completion);
    let mut timed_out = false;
    let (stdout, stderr, status) = tokio::select! {
        biased;
        result = &mut completion => result?,
        () = tokio::time::sleep(options.timeout) => {
            timed_out = true;
            #[cfg(windows)]
            {
                drop(job_guard);
                completion.await?
            }
            #[cfg(unix)]
            {
                signal_command(pid, TerminationSignal::Sigterm);
                tokio::select! {
                    biased;
                    result = &mut completion => result?,
                    () = tokio::time::sleep(KILL_GRACE) => {
                        signal_command(pid, TerminationSignal::Sigkill);
                        completion.await?
                    }
                }
            }
        }
    };
    Ok(BoundedCommandResult {
        exit_code: if timed_out { None } else { exit_code(status) },
        stdout: stdout.text,
        stderr: stderr.text,
        timed_out,
        truncated: stdout.truncated || stderr.truncated,
    })
}

fn exit_code(status: std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
    }
    #[cfg(not(unix))]
    status.code()
}

#[cfg(unix)]
fn signal_command(pid: u32, signal: TerminationSignal) {
    if let Ok(pid) = i32::try_from(pid) {
        let _ = signal_group(pid, signal);
    }
}

struct Captured {
    text: String,
    truncated: bool,
}

async fn collect(
    mut stream: impl AsyncRead + Unpin,
    max_bytes: usize,
    on_line: Option<&dyn Fn(&str)>,
) -> io::Result<Captured> {
    let mut tail = Vec::new();
    let mut truncated = false;
    let mut partial = String::new();
    let mut undecoded = Vec::new();
    let mut leading = true;
    let mut buffer = [0; 8192];
    loop {
        let count = stream.read(&mut buffer).await;
        garcon_base::event_loop::microtask_hop().await;
        let count = count?;
        if count == 0 {
            break;
        }
        let chunk = &buffer[..count];
        let excess = (tail.len() + count).saturating_sub(max_bytes);
        let dropped = excess.min(tail.len());
        if excess > 0 {
            truncated = true;
            tail.drain(..dropped);
        }
        tail.extend_from_slice(&chunk[excess - dropped..]);
        if let Some(on_line) = on_line {
            undecoded.extend_from_slice(chunk);
            decode_chunk(&mut undecoded, &mut partial, &mut leading);
            partial = replace_redraw(&partial);
            if let Some(end) = partial.rfind(['\n', '\r']) {
                for line in output_lines(&partial[..=end]) {
                    on_line(&line);
                }
                partial.drain(..=end);
            }
            partial = tail_utf16(&partial, MAX_PARTIAL_LINE_CHARS);
        }
    }
    if let Some(on_line) = on_line {
        partial.push_str(&String::from_utf8_lossy(&undecoded));
        for line in output_lines(&partial) {
            on_line(&line);
        }
    }
    Ok(Captured {
        text: String::from_utf8_lossy(&tail).into_owned(),
        truncated,
    })
}

fn decode_chunk(bytes: &mut Vec<u8>, text: &mut String, leading: &mut bool) {
    let mut consumed = 0;
    while consumed < bytes.len() {
        let remaining = &bytes[consumed..];
        match std::str::from_utf8(remaining) {
            Ok(s) => {
                append_decoded(text, s, leading);
                consumed = bytes.len();
            }
            Err(error) => {
                let valid = error.valid_up_to();
                if let Ok(prefix) = std::str::from_utf8(&remaining[..valid]) {
                    append_decoded(text, prefix, leading);
                }
                consumed += valid;
                let Some(invalid) = error.error_len() else {
                    break;
                };
                consumed += invalid;
                append_decoded(text, "\u{fffd}", leading);
            }
        }
    }
    bytes.drain(..consumed);
}

fn append_decoded(text: &mut String, decoded: &str, leading: &mut bool) {
    if *leading && !decoded.is_empty() {
        *leading = false;
        text.push_str(decoded.strip_prefix('\u{feff}').unwrap_or(decoded));
    } else {
        text.push_str(decoded);
    }
}

pub(super) fn tail_utf16(text: &str, max_chars: usize) -> String {
    let units: Vec<_> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[units.len().saturating_sub(max_chars)..])
}

fn replace_matches(text: &str, pattern: &Regex, replacement: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    for m in pattern.find_iter(text) {
        result.push_str(&text[start..m.start()]);
        result.push_str(replacement);
        start = m.end();
    }
    result.push_str(&text[start..]);
    result
}

fn replace_redraw(text: &str) -> String {
    replace_matches(text, &REDRAW, "\r")
}

pub fn output_lines(text: &str) -> Vec<String> {
    replace_redraw(text)
        .split(['\r', '\n'])
        .filter_map(|line| {
            let stripped = replace_matches(line, &VT_CONTROL, "");
            let line = stripped
                .split(|ch: char| trim(ch.encode_utf8(&mut [0; 4])).is_empty())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (!line.is_empty()).then_some(line)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn strips_control_sequences_with_ascii_digit_parameters_only() {
        assert_eq!(output_lines("a\x1b[31mb\x1b[0m c\x1b]0;t\x07"), ["ab c"]);
        assert_eq!(output_lines("\x1b[\u{663}m"), ["\x1b[\u{663}m"]);
        assert_eq!(output_lines("x\x1b[1Gy"), ["x", "y"]);
    }

    #[tokio::test]
    async fn buffered_output_does_not_drain_in_one_poll() {
        let total = 8192;
        let input = "x\n".repeat(total);
        let lines = Cell::new(0);
        let on_line = |_: &str| lines.set(lines.get() + 1);
        let work = collect(input.as_bytes(), input.len(), Some(&on_line));
        tokio::pin!(work);

        assert!(futures::poll!(work.as_mut()).is_pending());
        assert!(futures::poll!(work.as_mut()).is_pending());
        assert!((1..total).contains(&lines.get()));
        assert_eq!(work.await.unwrap().text, input);
        assert_eq!(lines.get(), total);
    }
}
