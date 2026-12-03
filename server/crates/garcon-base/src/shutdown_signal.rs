//! Process signals that start orderly server or executor shutdown.

use std::io;

#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};

pub struct ShutdownSignal {
    #[cfg(unix)]
    terminate: Signal,
    #[cfg(unix)]
    interrupt: Signal,
    #[cfg(unix)]
    hangup: Signal,
    #[cfg(unix)]
    quit: Signal,
    #[cfg(windows)]
    interrupt: tokio::signal::windows::CtrlC,
}

impl ShutdownSignal {
    pub fn register() -> io::Result<Self> {
        #[cfg(unix)]
        {
            Ok(Self {
                terminate: signal(SignalKind::terminate())?,
                interrupt: signal(SignalKind::interrupt())?,
                hangup: signal(SignalKind::hangup())?,
                quit: signal(SignalKind::quit())?,
            })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                interrupt: tokio::signal::windows::ctrl_c()?,
            })
        }
    }

    /// On Unix, Tokio keeps the installed handlers after these receivers are dropped,
    /// so a subsequent signal does not interrupt or restart shutdown.
    pub async fn wait(mut self) {
        #[cfg(unix)]
        tokio::select! {
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
            _ = self.hangup.recv() => {}
            _ = self.quit.recv() => {}
        }
        #[cfg(windows)]
        let _ = self.interrupt.recv().await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use garcon_cases::child_test::run_child_test;
    use tokio::process::Command;

    const CHILD: &str = "GARCON_SHUTDOWN_SIGNAL_TEST_CHILD";

    #[tokio::test]
    async fn additional_unix_signals_do_not_interrupt_shutdown() {
        if std::env::var_os(CHILD).is_some() {
            let signal = ShutdownSignal::register().unwrap();
            raise(libc::SIGTERM);
            signal.wait().await;
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
                raise(signal);
            }
            println!("shutdown finished");
            return;
        }

        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "shutdown_signal::tests::additional_unix_signals_do_not_interrupt_shutdown",
                "--nocapture",
            ])
            .env(CHILD, "1");
        let output = run_child_test(child).await;
        assert!(
            output.status.success(),
            "{:?}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("shutdown finished"));
    }

    fn raise(signal: libc::c_int) {
        // SAFETY: Sends a valid signal to this test thread in an isolated process.
        assert_eq!(unsafe { libc::raise(signal) }, 0);
    }
}
