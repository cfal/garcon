use super::exit::close_generation;
use super::*;
use garcon_base::event_loop::EventLoopSteps;
use std::borrow::Cow;

impl TransportInner {
    pub(super) fn consume(
        &self,
        stream: Stream,
        value: Option<&[u8]>,
        generation: u64,
    ) -> ExecutorResult<usize> {
        let lines = match stream {
            Stream::Stdout => &self.stdout_lines,
            Stream::Stderr => &self.stderr_lines,
        };
        let mut received = Vec::new();
        let received_all = lines
            .borrow_mut()
            .receive(value, self.max_line_bytes, &mut received);
        for bytes in &received {
            let strict = stream == Stream::Stdout && self.strict_json();
            let decoded = decode_line(bytes, strict)?;
            let line = trim(&decoded);
            if line.is_empty() {
                continue;
            }
            match stream {
                Stream::Stdout => self.handle_stdout_line(line, strict)?,
                Stream::Stderr => self.emit_stderr(line),
            }
        }
        received_all.map_err(|_| AcpLineTooLarge::new(stream, self.max_line_bytes))?;
        if value.is_none() && stream == Stream::Stdout && self.is_process(generation) {
            self.close_with_error(
                shared_error("ACP transport stdout closed"),
                AcpSignal::Sigkill,
            );
        }
        Ok(lines.borrow().pending.len())
    }

    fn strict_json(&self) -> bool {
        self.strict_frames.get()
            || self
                .state
                .borrow()
                .pending
                .iter()
                .any(|(_, request)| request.strict_json_rpc)
    }

    fn handle_stdout_line(&self, line: &str, strict: bool) -> ExecutorResult<()> {
        let message = match AcpJsonRpcMessage::parse(line) {
            Ok(message) => message,
            Err(error) => {
                let diagnostic = format!("ACP transport received invalid JSON: {error}");
                if strict {
                    return Err(plain_error(diagnostic));
                }
                self.emit_stderr(&diagnostic);
                return Ok(());
            }
        };
        if strict && !valid_rpc_envelope(&message) {
            return Err(plain_error(
                "ACP transport received an invalid JSON-RPC message",
            ));
        }
        if let Some(id) = message.read_id()? {
            let error = message.get("error");
            if message.has("error") && error.is_some_and(is_truthy) {
                let rpc = AcpRpcError::new(
                    error.and_then(|error| error.get("message")),
                    error.and_then(|error| error.get("code")).cloned(),
                    error.and_then(|error| error.get("data")).cloned(),
                );
                self.settle_pending(&id, Err(shared(rpc)));
                return Ok(());
            }
            if message.has("result") {
                self.settle_pending(&id, Ok(message["result"].clone()));
                return Ok(());
            }
        }
        self.emit_rpc_message(&message)
    }

    fn emit_rpc_message(&self, message: &AcpJsonRpcMessage) -> ExecutorResult<()> {
        for listener in self.listeners.rpc.snapshot() {
            listener(message)?;
        }
        Ok(())
    }

    fn emit_stderr(&self, line: &str) {
        for listener in self.listeners.stderr.snapshot() {
            listener(line);
        }
    }

    pub(super) fn spawn_read_lines(
        &self,
        stream: Stream,
        mut reader: Box<dyn AsyncRead + Unpin>,
        generation: u64,
    ) -> ReadTask {
        let transport = self.weak();
        let max_line_bytes = self.max_line_bytes;
        let failure: Rc<ReadFailure> = Rc::new(ScopeGuard::new(Box::new({
            let transport = Weak::clone(&transport);
            move || {
                if let Err(report) = contain_sync("acp.transport.read_dropped", || {
                    close_generation(&transport, generation, shared_error(TRANSPORT_FAILED));
                }) {
                    report.log_with(&create_logger("acp:transport"), TRANSPORT_FAILED, &[]);
                }
            }
        })));
        let abandon = Rc::downgrade(&failure);
        let task = spawn_local(async move {
            let read = contain_future(
                "acp.transport.read_lines",
                read_lines(
                    &transport,
                    stream,
                    reader.as_mut(),
                    generation,
                    max_line_bytes,
                ),
            )
            .await;
            test_fault::maybe_panic("acp.transport.read_settled");
            failure.disarm();
            match read {
                Ok(Ok(())) => {}
                Ok(Err(error)) => close_generation(&transport, generation, Rc::from(error)),
                Err(report) => {
                    close_generation(&transport, generation, shared_error(TRANSPORT_FAILED));
                    report.log_with(&create_logger("acp:transport"), TRANSPORT_FAILED, &[]);
                }
            }
        });
        ReadTask {
            task,
            failure: abandon,
        }
    }
}

fn valid_rpc_envelope(message: &AcpJsonRpcMessage) -> bool {
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return false;
    }
    if let Some(method) = message.method() {
        return !method.is_empty()
            && (!message.has("id") || message.id().is_some())
            && !message.has("result")
            && !message.has("error")
            && (!message.has("params")
                || message.params().is_object()
                || message.params().is_array());
    }
    if message.id().is_none() || message.has("method") || message.has("params") {
        return false;
    }
    match (message.get("result"), message.get("error")) {
        (Some(_), None) => true,
        (None, Some(error)) => {
            error["code"]
                .as_f64()
                .is_some_and(garcon_js::is_safe_integer)
                && error["message"].is_string()
        }
        _ => false,
    }
}

type ReadFailure = ScopeGuard<Box<dyn FnOnce()>>;

pub(super) struct ReadTask {
    pub(super) task: JoinHandle<()>,
    failure: Weak<ReadFailure>,
}

impl ReadTask {
    pub(super) fn abandon(&self) {
        if let Some(failure) = self.failure.upgrade() {
            failure.disarm();
        }
        self.task.abort();
    }
}

#[derive(Debug, thiserror::Error)]
#[error("ACP {pipe} line exceeds {limit} bytes")]
pub(super) struct AcpLineTooLarge {
    pub(super) pipe: &'static str,
    pub(super) limit: usize,
}

impl AcpLineTooLarge {
    fn new(stream: Stream, limit: usize) -> Self {
        Self {
            pipe: match stream {
                Stream::Stdout => "stdout",
                Stream::Stderr => "stderr",
            },
            limit,
        }
    }
}

fn count_held_line_bytes(
    bytes: &[u8],
    line_bytes: &mut usize,
    limit: usize,
) -> Result<(), StdoutFrameTooLarge> {
    for part in bytes.split_inclusive(|byte| *byte == b'\n') {
        let lf = part.ends_with(b"\n");
        let len = *line_bytes + part.len() - usize::from(lf);
        if len > limit {
            return Err(StdoutFrameTooLarge);
        }
        *line_bytes = if lf { 0 } else { len };
    }
    Ok(())
}

async fn read_lines(
    transport: &Weak<TransportInner>,
    stream: Stream,
    reader: &mut (dyn AsyncRead + Unpin),
    generation: u64,
    max_line_bytes: usize,
) -> ExecutorResult<()> {
    let mut chunk = vec![0u8; READ_CHUNK];
    let mut line_bytes = 0;
    let mut steps = None;
    loop {
        {
            let Some(inner) = transport.upgrade() else {
                return Ok(());
            };
            if !inner.is_process(generation) {
                return Ok(());
            }
        }
        let count = reader.read(&mut chunk).await?;
        let Some(inner) = transport.upgrade() else {
            return Ok(());
        };
        if !inner.is_process(generation) {
            return Ok(());
        }
        let value = (count > 0).then(|| &chunk[..count]);
        let held = inner.state.borrow().output_holds > 0;
        if held {
            count_held_line_bytes(&chunk[..count], &mut line_bytes, max_line_bytes)
                .map_err(|_| AcpLineTooLarge::new(stream, max_line_bytes))?;
            let mut state = inner.state.borrow_mut();
            state.held_bytes += value.map_or(0, <[u8]>::len).max(64);
            if state.held_bytes > MAX_OUTPUT_DURING_SEND {
                return Err(plain_error("ACP output exceeded the pending send buffer"));
            }
            state.held_output.push(HeldOutput {
                stream,
                value: value.map(<[u8]>::to_vec),
            });
        } else {
            line_bytes = inner.consume(stream, value, generation)?;
        }
        if count == 0 {
            return Ok(());
        }
        if stream == Stream::Stdout {
            let pause = inner
                .state
                .borrow()
                .pending
                .iter()
                .find_map(|(_, request)| request.pause_stdout.clone());
            if pause.is_some() || inner.strict_frames.get() {
                drop(inner);
                steps
                    .get_or_insert_with(|| EventLoopSteps::new("acp-replay"))
                    .next()
                    .await;
            }
            if let Some(mut paused) = pause {
                let _ = paused.wait_for(|paused| !*paused).await;
            }
        }
    }
}

pub(super) struct LineBuffer {
    pub(super) pending: Vec<u8>,
}

impl LineBuffer {
    pub(super) fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    fn receive(
        &mut self,
        value: Option<&[u8]>,
        limit: usize,
        lines: &mut Vec<Vec<u8>>,
    ) -> Result<(), StdoutFrameTooLarge> {
        let Some(bytes) = value else {
            lines.push(std::mem::take(&mut self.pending));
            return Ok(());
        };
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            append_stdout_frame(&mut self.pending, part, limit)?;
            if part.ends_with(b"\n") {
                lines.push(std::mem::take(&mut self.pending));
            }
        }
        Ok(())
    }
}

fn decode_line(bytes: &[u8], strict: bool) -> ExecutorResult<Cow<'_, str>> {
    if strict {
        let line = std::str::from_utf8(bytes)
            .map_err(|_| plain_error("ACP transport received invalid UTF-8"))?;
        return Ok(Cow::Borrowed(line));
    }
    Ok(String::from_utf8_lossy(bytes))
}

#[cfg(test)]
mod tests;
