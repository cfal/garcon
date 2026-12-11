use super::*;

impl TransportInner {
    pub(super) fn take_held_output(&self) -> Vec<HeldOutput> {
        let mut state = self.state.borrow_mut();
        let output = std::mem::take(&mut state.held_output);
        state.held_bytes = 0;
        if let Some(release) = state.release_exit.take() {
            let _ = release.send(());
        }
        output
    }

    pub(super) fn write(
        &self,
        frame: Vec<u8>,
        on_sent: Option<SentCallback>,
        output_during_write: AcpOutputDuringWrite,
    ) -> ExecutorResult<()> {
        let write = self.shutdown.get().map(AcpShutdown::admit).transpose()?;
        let (stdin, generation) = {
            let state = self.state.borrow();
            let generation = state.generation;
            let stdin = state.process.as_ref().and_then(|process| process.stdin());
            (stdin, generation)
        };
        let Some(stdin) = stdin else {
            return Err(plain_error(STDIN_UNAVAILABLE));
        };
        let flushed = match write_frame(&stdin, &frame, on_sent.is_some()) {
            Ok(flushed) => flushed,
            Err(error) => {
                self.fail(generation, Rc::clone(&error));
                return Err(boxed(&error));
            }
        };
        match flushed {
            FrameFlush::Settled => {
                if let Some(on_sent) = on_sent {
                    on_sent()?;
                }
                Ok(())
            }
            FrameFlush::Pending(flushed) => {
                let Some(on_sent) = on_sent else {
                    let transport = self.weak();
                    spawn_local(async move {
                        let _write = write;
                        if let Err(error) = flushed.await
                            && let Some(inner) = transport.upgrade()
                        {
                            inner.fail(generation, error);
                        }
                    });
                    return Ok(());
                };
                let hold = output_during_write == AcpOutputDuringWrite::Hold;
                let timeout_ms = self.request_timeout_ms;
                let timeout_ms = if timeout_ms == 0.0 || timeout_ms.is_nan() {
                    DEFAULT_REQUEST_TIMEOUT_MS
                } else {
                    timeout_ms
                };
                let deadline = sleep(delay(timeout_ms));
                let timer = spawn_local({
                    let transport = self.weak();
                    let error = shared_error("ACP frame write timed out");
                    async move {
                        deadline.await;
                        if let Some(inner) = transport.upgrade() {
                            inner.fail(generation, error);
                        }
                    }
                });
                let timer_id = {
                    let mut state = self.state.borrow_mut();
                    state.next_timer += 1;
                    let timer_id = state.next_timer;
                    state.send_timers.push((timer_id, timer));
                    if hold {
                        state.output_holds += 1;
                    }
                    timer_id
                };
                let transport = self.weak();
                spawn_local(async move {
                    let _write = write;
                    let flushed = flushed.await;
                    let Some(inner) = transport.upgrade() else {
                        return;
                    };
                    if !inner.is_process(generation) {
                        return;
                    }
                    let mut panicked = None;
                    let delivered: Result<(), Rc<dyn Error>> = match flushed {
                        Err(error) => Err(error),
                        Ok(()) => match contain_sync(
                            "acp.transport.confirmed_send",
                            || -> ExecutorResult<()> {
                                inner.send_timer_finished(timer_id);
                                if hold {
                                    inner.state.borrow_mut().output_holds -= 1;
                                }
                                on_sent()?;
                                if inner.state.borrow().output_holds > 0 {
                                    return Ok(());
                                }
                                for held in inner.take_held_output() {
                                    if !inner.is_process(generation) {
                                        break;
                                    }
                                    inner.consume(
                                        held.stream,
                                        held.value.as_deref(),
                                        generation,
                                    )?;
                                }
                                Ok(())
                            },
                        ) {
                            Ok(delivered) => delivered.map_err(Rc::<dyn Error>::from),
                            Err(report) => {
                                panicked = Some(report);
                                Err(shared_error(TRANSPORT_FAILED))
                            }
                        },
                    };
                    if let Err(error) = delivered {
                        inner.fail(generation, error);
                    }
                    if let Some(report) = panicked {
                        report.log_with(&create_logger("acp:transport"), TRANSPORT_FAILED, &[]);
                    }
                });
                Ok(())
            }
        }
    }
}

const STDIN_UNAVAILABLE: &str = "ACP transport stdin is unavailable";

pub(super) enum FrameFlush {
    Settled,
    Pending(LocalBoxFuture<'static, Result<(), Rc<dyn Error>>>),
}

const INCOMPLETE_FRAME_WRITE: &str = "Incomplete ACP frame write";

fn io_shared<T>(result: io::Result<T>) -> Result<T, Rc<dyn Error>> {
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return shared(garcon_base::errors::NamedError {
                name: "Error".to_owned(),
                message: "EPIPE: broken pipe, write".to_owned(),
                code: Some("EPIPE".to_owned()),
            });
        }
        Rc::new(error) as Rc<dyn Error>
    })
}

pub(super) fn write_frame(
    stdin: &AcpStdinHandle,
    frame: &[u8],
    confirm: bool,
) -> Result<FrameFlush, Rc<dyn Error>> {
    let written = io_shared(stdin.borrow_mut().write(frame))?;
    if !confirm {
        return Ok(match written {
            StdinReport::Accepted(_) | StdinReport::Closed => FrameFlush::Settled,
            StdinReport::Pending(written) => {
                FrameFlush::Pending(Box::pin(
                    async move { io_shared(written.await).map(|_| ()) },
                ))
            }
        });
    }
    match written {
        StdinReport::Accepted(bytes) => flush(stdin, bytes, false, frame.len()),
        StdinReport::Closed => flush(stdin, None, true, frame.len()),
        StdinReport::Pending(written) => {
            let stdin = Rc::clone(stdin);
            let length = frame.len();
            Ok(FrameFlush::Pending(Box::pin(async move {
                let bytes = io_shared(written.await)?;
                match flush(&stdin, bytes, false, length)? {
                    FrameFlush::Settled => Ok(()),
                    FrameFlush::Pending(flushed) => flushed.await,
                }
            })))
        }
    }
}

pub(super) fn flush(
    stdin: &AcpStdinHandle,
    bytes: Option<usize>,
    incomplete: bool,
    length: usize,
) -> Result<FrameFlush, Rc<dyn Error>> {
    if incomplete || bytes.is_some_and(|bytes| bytes != length) {
        return Err(shared_error(INCOMPLETE_FRAME_WRITE));
    }
    Ok(match io_shared(stdin.borrow_mut().flush())? {
        StdinReport::Accepted(_) | StdinReport::Closed => FrameFlush::Settled,
        StdinReport::Pending(flushed) => {
            FrameFlush::Pending(Box::pin(
                async move { io_shared(flushed.await).map(|_| ()) },
            ))
        }
    })
}
