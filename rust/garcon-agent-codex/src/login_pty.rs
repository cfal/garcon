use std::{
    io::{self, Read},
    rc::Rc,
    time::Duration,
};

use encoding_rs::UTF_8;
use garcon_agents_common::auth::cli_login_controller::{
    CliLoginCommand, CliLoginProcessOptions, CliLoginPty, CliLoginPtyEvent,
};
use garcon_interface::resources::ExecutorResult;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

struct StopLogin(CancellationToken);

impl StopLogin {
    fn cancel(&self) {
        self.0.cancel();
    }
}

impl Drop for StopLogin {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) async fn spawn_codex_login_pty(
    command: CliLoginCommand,
    options: CliLoginProcessOptions,
) -> ExecutorResult<CliLoginPty> {
    let (mut child, master, mut reader) = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        let mut spawn = CommandBuilder::new(command.executable);
        spawn.args(command.args);
        spawn.cwd(&options.cwd);
        spawn.env_clear();
        for (key, value) in options.env {
            spawn.env(key, value);
        }
        spawn.env("GARCON_CONTROLLER_URL", "");
        let reader = pair.master.try_clone_reader().map_err(io::Error::other)?;
        let child = pair.slave.spawn_command(spawn).map_err(io::Error::other)?;
        Ok((child, pair.master, reader))
    })
    .await??;
    let stop = StopLogin(CancellationToken::new());
    let (events, receive) = mpsc::unbounded_channel();
    let read = tokio::task::spawn_blocking({
        let events = events.clone();
        move || drain_output(&mut reader, &events)
    });
    let exit = tokio::task::spawn_blocking({
        let stop = stop.0.clone();
        move || {
            let status = loop {
                match child.try_wait() {
                    Ok(None) if stop.is_cancelled() => {
                        let _ = child.kill();
                        break child.wait();
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(8)),
                    Ok(Some(status)) => break Ok(status),
                    Err(error) => break Err(error),
                }
            };
            drop(master);
            status
        }
    });
    let (report_exit, exited) = oneshot::channel();
    tokio::task::spawn_local(async move {
        let status = exit
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)))
            .map(|status| status.exit_code() as i32);
        let code = status.as_ref().copied().unwrap_or(1);
        let _ = report_exit.send(status);
        let _ = read.await;
        let _ = events.send(CliLoginPtyEvent::Exit {
            exit_code: code,
            signal: None,
        });
    });
    Ok(CliLoginPty {
        events: receive,
        exited: Box::pin(async move { exited.await.map_err(io::Error::other)? }),
        kill: Rc::new(move || {
            stop.cancel();
            Ok(())
        }),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use indexmap::IndexMap;
    use std::ffi::OsString;
    use tokio::task::LocalSet;

    #[tokio::test]
    async fn device_login_preserves_pty_size_output_and_natural_exit() {
        LocalSet::new().run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let command = CliLoginCommand {
                executable: "sh".into(),
                args: vec!["-c".into(), "stty size; printf '%s\\n' \"$GARCON_CONTROLLER_URL\"; printf 'synthetic\\n'; exit 7".into()],
            };
            let config = CliLoginProcessOptions { cwd: directory.path().into(), env: IndexMap::from([
                (OsString::from("PATH"), std::env::var_os("PATH").unwrap()),
                (OsString::from("GARCON_CONTROLLER_URL"), OsString::from("synthetic-nonempty")),
            ]) };
            let mut login = spawn_codex_login_pty(command, config).await.unwrap();
            let (output, status) = tokio::time::timeout(Duration::from_secs(3), async {
                let mut output = String::new();
                loop {
                    match login.events.recv().await.unwrap() {
                        CliLoginPtyEvent::Data(chunk) => output.push_str(&chunk),
                        CliLoginPtyEvent::Exit { exit_code, .. } => break (output, exit_code),
                    }
                }
            }).await.unwrap();
            assert_eq!(output, "24 80\r\n\r\nsynthetic\r\n");
            assert_eq!(status, 7);
            assert_eq!(login.exited.await.unwrap(), status);
        }).await;
    }

    #[tokio::test]
    async fn kill_ends_a_device_login_that_waits_for_input() {
        LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let command = CliLoginCommand {
                    executable: "sh".into(),
                    args: vec![
                        "-c".into(),
                        "printf 'https://example.invalid/device\\n  TEST-CODE\\n'; read -r unused"
                            .into(),
                    ],
                };
                let config = CliLoginProcessOptions {
                    cwd: directory.path().into(),
                    env: IndexMap::from([(
                        OsString::from("PATH"),
                        std::env::var_os("PATH").unwrap(),
                    )]),
                };
                let CliLoginPty {
                    mut events, kill, ..
                } = spawn_codex_login_pty(command, config).await.unwrap();
                let printed = async {
                    let mut output = String::new();
                    while !output.contains("TEST-CODE") {
                        match events.recv().await.unwrap() {
                            CliLoginPtyEvent::Data(chunk) => output.push_str(&chunk),
                            CliLoginPtyEvent::Exit { .. } => {
                                panic!("the login ended before it was killed")
                            }
                        }
                    }
                };
                tokio::time::timeout(Duration::from_secs(5), printed)
                    .await
                    .unwrap();
                kill().unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    while let CliLoginPtyEvent::Data(_) = events
                        .recv()
                        .await
                        .expect("a killed login reports its exit")
                    {}
                    assert!(
                        events.recv().await.is_none(),
                        "the PTY reader and the exit watcher both end"
                    );
                })
                .await
                .unwrap();
            })
            .await;
    }
}

fn drain_output(reader: &mut dyn Read, events: &mpsc::UnboundedSender<CliLoginPtyEvent>) {
    let mut decoder = UTF_8.new_decoder_without_bom_handling();
    let mut buffer = [0; 4096];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => 0,
        };
        let mut text = String::with_capacity((count + 4) * 3);
        let (_, consumed, _) = decoder.decode_to_string(&buffer[..count], &mut text, count == 0);
        if !text.is_empty() && events.send(CliLoginPtyEvent::Data(text)).is_err() {
            break;
        }
        if count == 0 || consumed != count {
            break;
        }
    }
}
