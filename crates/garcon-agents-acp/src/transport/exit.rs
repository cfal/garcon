use super::read::ReadTask;
use super::*;

impl TransportInner {
    fn disconnect(&self, error: Rc<dyn Error>) {
        {
            let mut state = self.state.borrow_mut();
            for (_, timer) in state.send_timers.drain(..) {
                timer.abort();
            }
            state.output_holds = 0;
        }
        drop(self.take_held_output());
        self.stdout_lines.replace(LineBuffer::new());
        self.stderr_lines.replace(LineBuffer::new());
        self.reject_all_pending(&error);
        {
            let mut state = self.state.borrow_mut();
            state.process = None;
            state.child = None;
        }
        self.disconnected.notify_one();
    }

    pub(super) fn close_for_release(&self) -> Option<(ExitedFuture, String)> {
        let (process, child) = {
            let state = self.state.borrow();
            (
                state.process.clone(),
                state.child.as_ref().map_or_else(
                    || TRANSPORT_CHILD.to_owned(),
                    |child| child.key().to_owned(),
                ),
            )
        };
        self.close_with_error(shared_error("ACP transport closed"), AcpSignal::Sigterm);
        process.map(|process| (process.wait(), child))
    }

    pub(super) fn close_with_error(&self, error: Rc<dyn Error>, signal: AcpSignal) {
        let (process, child) = {
            let mut state = self.state.borrow_mut();
            if state.process.is_none() {
                state.generation += 1;
            }
            (state.process.take(), state.child.take())
        };
        self.disconnect(error);
        if let Some(child) = child {
            child.terminate(signal);
        } else if let Some(process) = process {
            let _ = process.kill(signal);
        }
    }

    pub(super) fn fail(&self, generation: u64, error: Rc<dyn Error>) {
        if self.is_process(generation) {
            self.close_with_error(error, AcpSignal::Sigkill);
        }
    }

    fn emit_exit(&self, exit_code: i32) {
        for listener in self.listeners.exit.snapshot() {
            deliver_exit(listener.as_ref(), exit_code);
        }
    }

    pub(super) fn spawn_watch_exit(
        &self,
        exited: ExitedFuture,
        generation: u64,
        stdout: Option<ReadTask>,
    ) {
        let transport = self.weak();
        spawn_local(async move {
            let exit_code = match exited.await {
                Ok(exit_code) => exit_code,
                Err(error) => {
                    if let Some(inner) = transport.upgrade()
                        && inner.is_process(generation)
                    {
                        inner.close_with_error(Rc::<dyn Error>::from(error), AcpSignal::Sigkill);
                    }
                    return;
                }
            };
            if let Some(mut stdout) = stdout {
                let cap =
                    tokio::time::sleep_until(tokio::time::Instant::now() + STDOUT_EXIT_DRAIN_LIMIT);
                tokio::pin!(cap);
                let drained = loop {
                    let Some(inner) = transport
                        .upgrade()
                        .filter(|inner| inner.is_process(generation))
                    else {
                        break false;
                    };
                    tokio::select! {
                        _ = &mut stdout.task => break true,
                        _ = &mut cap => break false,
                        _ = inner.disconnected.notified() => {}
                    }
                };
                if !drained {
                    stdout.abandon();
                }
            }
            let Some(inner) = transport.upgrade() else {
                return;
            };
            if inner.generation() != generation {
                return;
            }
            if !inner.state.borrow().held_output.is_empty() {
                let released = {
                    let mut state = inner.state.borrow_mut();
                    let (release, released) = oneshot::channel();
                    state.release_exit = Some(release);
                    released
                };
                let _ = released.await;
                let Some(inner) = transport.upgrade() else {
                    return;
                };
                if inner.generation() != generation {
                    return;
                }
            }
            inner.state.borrow_mut().exit_code = Some(exit_code);
            inner.disconnect(shared_error(format!(
                "ACP transport process exited with code {exit_code}"
            )));
            inner.emit_exit(exit_code);
        });
    }
}

pub(super) fn deliver_exit(listener: &dyn Fn(i32), exit_code: i32) {
    if let Err(report) = contain_sync("acp.transport.on_exit", || listener(exit_code)) {
        report.log_with(
            &create_logger("acp:transport"),
            "ACP exit listener failed",
            &[],
        );
    }
}

pub(super) fn close_generation(
    transport: &Weak<TransportInner>,
    generation: u64,
    error: Rc<dyn Error>,
) {
    if let Some(inner) = transport.upgrade()
        && inner.is_process(generation)
    {
        inner.close_with_error(error, AcpSignal::Sigkill);
    }
}
