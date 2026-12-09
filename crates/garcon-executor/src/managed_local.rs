//! Controller-managed Local mode (ADR-037). The controller spawns this worker,
//! writes one bootstrap line naming its loopback link to stdin, and holds the
//! pipe open for the worker's lifetime, so end of input means the controller
//! is gone.

use std::fs::File;
use std::io::{self, ErrorKind, Read};

use garcon_base::executor_connection_url::{ExecutorSocketUrlOptions, parse_executor_socket_url};
use garcon_contract::executors::is_executor_secret;
use garcon_interface::resources::ExecutorResult;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Host;

/// Bounds the bootstrap line, newline included, before it is parsed.
pub(crate) const MAX_BOOTSTRAP_BYTES: usize = 4096;

const INVALID_BOOTSTRAP: &str = "Invalid managed-local bootstrap line";

pub(crate) struct ManagedLocalOptions {
    pub(crate) config_dir: String,
    pub(crate) workspace_dir: String,
    pub(crate) project_base_path: String,
    pub(crate) user_shell: String,
}

/// The controller's loopback link and the lifetime of the controller process.
pub(crate) struct ManagedLocalBootstrap {
    pub(crate) url: String,
    pub(crate) secret: String,
    /// Cancelled when the controller closes stdin or the pipe fails.
    pub(crate) parent_exited: CancellationToken,
}

impl ManagedLocalBootstrap {
    /// Reads the bootstrap line from stdin, then watches stdin for the
    /// controller's exit on a thread of its own. A blocked read on that thread
    /// never delays runtime shutdown, unlike Tokio's stdin.
    pub(crate) fn read_from_parent() -> ExecutorResult<Self> {
        let mut pipe =
            parent_pipe().map_err(|_| "--managed-local requires the controller's stdin pipe")?;
        let (url, secret) = read_bootstrap(&mut pipe)?;
        let parent_exited = CancellationToken::new();
        std::thread::Builder::new()
            .name("garcon-parent-watch".into())
            .spawn({
                let parent_exited = parent_exited.clone();
                move || {
                    wait_for_end_of_input(&mut pipe);
                    parent_exited.cancel();
                }
            })?;
        Ok(Self {
            url,
            secret,
            parent_exited,
        })
    }
}

/// Reads stdin without the process-wide buffer, which would keep a copy of
/// the secret, through a duplicate that provider children do not inherit.
fn parent_pipe() -> io::Result<File> {
    #[cfg(unix)]
    let pipe = std::os::fd::AsFd::as_fd(&io::stdin()).try_clone_to_owned()?;
    #[cfg(windows)]
    let pipe = std::os::windows::io::AsHandle::as_handle(&io::stdin()).try_clone_to_owned()?;
    Ok(File::from(pipe))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BootstrapLine {
    url: String,
    secret: String,
}

/// Reads one byte at a time so nothing after the newline is consumed.
fn read_bootstrap(input: &mut impl Read) -> ExecutorResult<(String, String)> {
    let mut line = Vec::with_capacity(MAX_BOOTSTRAP_BYTES);
    let result = read_line(input, &mut line).and_then(|()| parse_bootstrap(&line));
    wipe(&mut line);
    result
}

fn read_line(input: &mut impl Read, line: &mut Vec<u8>) -> ExecutorResult<()> {
    let mut byte = [0];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Err("stdin closed before the managed-local bootstrap line".into()),
            Ok(_) if byte[0] == b'\n' => return Ok(()),
            Ok(_) if line.len() + 1 >= MAX_BOOTSTRAP_BYTES => {
                return Err(format!(
                    "The managed-local bootstrap line exceeds {MAX_BOOTSTRAP_BYTES} bytes"
                )
                .into());
            }
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}

fn parse_bootstrap(line: &[u8]) -> ExecutorResult<(String, String)> {
    let BootstrapLine { url, secret } =
        garcon_js::json::from_slice(line).map_err(|_| INVALID_BOOTSTRAP)?;
    let url = loopback_link_url(&url)
        .ok_or("The managed-local bootstrap URL must be a ws: loopback address")?;
    // The pattern check takes a JSON value; wrapping moves the secret without a copy.
    let secret = Value::String(secret);
    let (true, Value::String(secret)) = (is_executor_secret(&secret), secret) else {
        return Err("The managed-local bootstrap secret is invalid".into());
    };
    Ok((url, secret))
}

/// The controller's Local link never leaves the host and never uses TLS.
fn loopback_link_url(url: &str) -> Option<String> {
    let url = parse_executor_socket_url(
        url,
        ExecutorSocketUrlOptions {
            no_tls: true,
            ..Default::default()
        },
    )
    .ok()?;
    let loopback = match url.host()? {
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
        Host::Domain(_) => false,
    };
    (url.scheme() == "ws" && loopback).then(|| url.into())
}

/// Discards anything after the bootstrap line until end of input or a failed read.
fn wait_for_end_of_input(input: &mut impl Read) {
    let mut discarded = [0; 64];
    loop {
        match input.read(&mut discarded) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Overwrites the bootstrap bytes, which hold the link secret, before release.
fn wipe(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, aligned and exclusive reference into the slice.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use garcon_base::executor_connection_url::create_executor_secret;

    use super::*;

    struct ScriptedInput(VecDeque<io::Result<Vec<u8>>>);

    impl Read for ScriptedInput {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(Err(error)) => Err(error),
                Some(Ok(mut bytes)) => {
                    let count = bytes.len().min(buffer.len());
                    buffer[..count].copy_from_slice(&bytes[..count]);
                    if count < bytes.len() {
                        self.0.push_front(Ok(bytes.split_off(count)));
                    }
                    Ok(count)
                }
            }
        }
    }

    fn line(url: &str, secret: &str) -> Vec<u8> {
        let mut bytes =
            garcon_js::json::to_vec(&serde_json::json!({"url": url, "secret": secret})).unwrap();
        bytes.push(b'\n');
        bytes
    }

    #[test]
    fn reads_one_line_and_leaves_the_rest_of_the_pipe_for_the_watcher() {
        let secret = create_executor_secret().unwrap();
        let mut bytes = line("ws://127.0.0.1:4100/executor/local", &secret);
        bytes.extend_from_slice(b"trailing");
        let mut input = ScriptedInput(VecDeque::from([
            Err(ErrorKind::Interrupted.into()),
            Ok(bytes),
        ]));
        let (url, actual) = read_bootstrap(&mut input).unwrap();
        assert_eq!(url, "ws://127.0.0.1:4100/executor/local");
        assert_eq!(actual, secret);
        let mut rest = Vec::new();
        input.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"trailing");
    }

    #[test]
    fn accepts_ipv6_loopback_and_rejects_remote_tls_and_named_hosts() {
        let secret = create_executor_secret().unwrap();
        let accepted = |url: &str| read_bootstrap(&mut line(url, &secret).as_slice());
        assert_eq!(
            accepted("ws://[::1]:4100/executor/local").unwrap().0,
            "ws://[::1]:4100/executor/local"
        );
        assert!(accepted("ws://127.0.0.2:4100/").is_ok());
        for url in [
            "wss://127.0.0.1:4100/executor/local",
            "ws://localhost:4100/executor/local",
            "ws://192.0.2.1:4100/executor/local",
            "ws://0.0.0.0:4100/executor/local",
            "ws://user:pass@127.0.0.1:4100/",
            "ws://127.0.0.1:4100/#secret=x",
            "http://127.0.0.1:4100/",
            "not a url",
        ] {
            assert_eq!(
                accepted(url).unwrap_err().to_string(),
                "The managed-local bootstrap URL must be a ws: loopback address",
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_malformed_lines_without_echoing_the_secret() {
        let secret = create_executor_secret().unwrap();
        let url = "ws://127.0.0.1:4100/executor/local";
        let mut extra = line(url, &secret);
        extra.splice(1..1, br#""extra":true,"#.iter().copied());
        for (bytes, message) in [
            (b"{}\n".to_vec(), INVALID_BOOTSTRAP),
            (format!("{secret}\n").into_bytes(), INVALID_BOOTSTRAP),
            (
                format!("{{\"url\":\"{url}\",\"secret\":7}}\n").into_bytes(),
                INVALID_BOOTSTRAP,
            ),
            (extra, INVALID_BOOTSTRAP),
            (
                line(url, &secret).split_last().unwrap().1.to_vec(),
                "stdin closed before the managed-local bootstrap line",
            ),
            (
                line(url, &secret[1..]),
                "The managed-local bootstrap secret is invalid",
            ),
            (
                line(url, ""),
                "The managed-local bootstrap secret is invalid",
            ),
            (
                Vec::new(),
                "stdin closed before the managed-local bootstrap line",
            ),
        ] {
            let error = read_bootstrap(&mut bytes.as_slice())
                .unwrap_err()
                .to_string();
            assert_eq!(error, message);
            assert!(!error.contains(&secret[1..]));
        }
    }

    #[test]
    fn bounds_the_line_before_parsing_it() {
        let longest = [vec![b' '; MAX_BOOTSTRAP_BYTES - 1], b"\n".to_vec()].concat();
        assert_eq!(
            read_bootstrap(&mut longest.as_slice())
                .unwrap_err()
                .to_string(),
            INVALID_BOOTSTRAP
        );
        let mut endless = io::repeat(b' ');
        assert_eq!(
            read_bootstrap(&mut endless).unwrap_err().to_string(),
            "The managed-local bootstrap line exceeds 4096 bytes"
        );
    }

    #[test]
    fn the_watcher_returns_only_at_end_of_input_or_a_failed_read() {
        let mut input = ScriptedInput(VecDeque::from([
            Ok(b"ignored".to_vec()),
            Err(ErrorKind::Interrupted.into()),
            Ok(vec![0; 200]),
        ]));
        wait_for_end_of_input(&mut input);
        assert!(input.0.is_empty());
        let mut input = ScriptedInput(VecDeque::from([
            Err(ErrorKind::BrokenPipe.into()),
            Ok(b"unread".to_vec()),
        ]));
        wait_for_end_of_input(&mut input);
        assert_eq!(input.0.len(), 1);
    }

    #[test]
    fn wipe_zeroes_every_byte() {
        let mut bytes = b"secret".to_vec();
        wipe(&mut bytes);
        assert_eq!(bytes, [0; 6]);
    }
}
