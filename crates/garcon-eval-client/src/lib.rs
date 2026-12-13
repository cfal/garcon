use PassFailure::*;
use garcon_eval_protocol::*;
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(unix)]
#[path = "unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
pub use platform::confine;

type Input = Box<dyn Write + Send>;
type Output = Box<dyn Read + Send>;
struct Process {
    input: Input,
    output: Output,
    #[cfg(unix)]
    child: std::process::Child,
    #[cfg(windows)]
    child: platform::Child,
}
enum Finish {
    Abort,
    PipeLost,
    Eof,
}
struct Watch {
    wake: mpsc::Sender<Finish>,
    join: Option<thread::JoinHandle<Result<(), PassFailure>>>,
}
impl Watch {
    fn finish(&mut self, reason: Finish) -> Result<(), PassFailure> {
        let join = self.join.take().ok_or(Protocol)?;
        let _ = self.wake.send(reason);
        join.join().map_err(|_| Crash)?
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.finish(Finish::Abort);
    }
}

struct Pass {
    watch: Watch,
    input: Input,
    output: Output,
    profile: Profile,
    id: String,
    sequence: u32,
    remaining: usize,
    events: usize,
    last: u32,
    phase: Phase,
    pending: BTreeSet<u32>,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
}
enum Phase {
    Initial,
    Call(bool),
    Waiting,
    Terminal,
}

fn check(deadline: Instant, cancelled: &AtomicBool) -> Result<(), PassFailure> {
    if cancelled.load(Ordering::Acquire) {
        Err(Cancelled)
    } else if Instant::now() >= deadline {
        Err(DeadlineExceeded)
    } else {
        Ok(())
    }
}

fn classify(exit: std::process::ExitStatus) -> Result<(), PassFailure> {
    match exit.code() {
        Some(0) => Ok(()),
        Some(65) => Err(MemoryLimit),
        _ => Err(Crash),
    }
}

pub fn probe() -> bool {
    probe_with_cancel(Arc::new(AtomicBool::new(false)))
}

pub fn probe_with_cancel(cancelled: Arc<AtomicBool>) -> bool {
    open(
        Profile::Interactive,
        Instant::now() + Duration::from_secs(3),
        cancelled,
    )
    .and_then(|p| p.close())
    .is_ok()
}

pub fn open(
    profile: Profile,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
) -> Result<Box<dyn EvaluatorPass>, PassFailure> {
    let exe = std::env::current_exe().map_err(|_| Unavailable)?;
    let name = match exe.file_name().and_then(|name| name.to_str()) {
        Some("garcon-executor-linux-x86_64-glibc") => {
            "garcon-monty-worker-linux-x86_64-glibc".into()
        }
        Some("garcon-executor-linux-x86_64-musl") => "garcon-monty-worker-linux-x86_64-musl".into(),
        _ => format!("garcon-monty-worker{}", std::env::consts::EXE_SUFFIX),
    };
    let path = exe.with_file_name(name);
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(Unavailable);
    }
    launch(path, profile, deadline, cancelled)
}

fn launch(
    path: PathBuf,
    profile: Profile,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
) -> Result<Box<dyn EvaluatorPass>, PassFailure> {
    check(deadline, &cancelled)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let (wake, signals) = mpsc::channel();
    let token = cancelled.clone();
    let join = thread::Builder::new()
        .name("eval-supervisor".into())
        .spawn(move || {
            let mut builder = tempfile::Builder::new();
            #[cfg(unix)]
            builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
            let dir = builder
                .prefix("garcon-eval-")
                .tempdir()
                .map_err(|_| Unavailable)?;
            check(deadline, &token)?;
            let Process {
                mut child,
                input,
                output,
            } = platform::spawn(&path, dir.path()).map_err(|_| Unavailable)?;
            let _ = tx.send((input, output));
            let mut terminate_at = deadline;
            let mut interval = Duration::from_millis(3);
            loop {
                match child.try_wait() {
                    Ok(Some(exit)) => {
                        check(deadline, &token)?;
                        return classify(exit);
                    }
                    Err(_) => terminate_at = Instant::now(),
                    Ok(None) => {}
                }
                let now = Instant::now();
                if now >= terminate_at || token.load(Ordering::Acquire) {
                    let killed = child.kill().is_ok();
                    let status = child.wait();
                    check(deadline, &token)?;
                    let exit = status.map_err(|_| Io)?;
                    if killed && platform::terminated_by_supervisor(exit) {
                        return Err(Io);
                    }
                    return classify(exit);
                }
                let remaining = terminate_at.saturating_duration_since(now);
                match signals.recv_timeout(interval.min(remaining)) {
                    Ok(Finish::Eof) => interval = Duration::from_micros(100),
                    Ok(Finish::PipeLost) => {
                        interval = Duration::from_micros(100);
                        terminate_at = deadline.min(Instant::now() + Duration::from_millis(3));
                    }
                    Ok(Finish::Abort) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        terminate_at = Instant::now()
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        })
        .map_err(|_| Unavailable)?;
    let mut watch = Watch {
        wake,
        join: Some(join),
    };
    let Ok((input, output)) = rx.recv() else {
        return Err(watch.finish(Finish::Abort).err().unwrap_or(Unavailable));
    };
    let mut pass = Pass {
        watch,
        input,
        output,
        profile,
        id: uuid::Uuid::new_v4().simple().to_string(),
        sequence: 0,
        remaining: TRAFFIC_LIMIT - 2 * HEADER_LEN,
        events: 0,
        last: 0,
        phase: Phase::Initial,
        pending: BTreeSet::new(),
        deadline,
        cancelled,
    };
    let expected = header(profile, &pass.id);
    let mut received = [0; HEADER_LEN];
    if pass
        .input
        .write_all(&expected)
        .and_then(|_| pass.output.read_exact(&mut received))
        .is_err()
        || received != expected
    {
        return Err(pass.fail(Unavailable));
    }
    check(deadline, &pass.cancelled)?;
    Ok(Box::new(pass))
}

impl Pass {
    fn fail(&mut self, error: PassFailure) -> PassFailure {
        let reason = if error == Io {
            Finish::PipeLost
        } else {
            Finish::Abort
        };
        let status = self.watch.finish(reason);
        if let Err(interrupted) = check(self.deadline, &self.cancelled) {
            return interrupted;
        }
        match status {
            Err(e) if e != Io => e,
            _ => error,
        }
    }
    fn command(&mut self, cmd: &Command) -> Result<(), PassFailure> {
        match (&self.phase, cmd) {
            (_, Command::End {}) => (),
            (Phase::Initial, Command::Begin { input })
                if matches!(
                    (self.profile, input.as_ref()),
                    (Profile::Interactive, PassInput::Interactive { .. })
                        | (Profile::EmitOnly, PassInput::EmitOnly { .. })
                        | (Profile::Inspect, PassInput::Inspect { .. })
                        | (Profile::Workflow, PassInput::Workflow { .. })
                ) => {}
            (Phase::Call(_), Command::Reply { call, .. }) if *call == self.last => (),
            (Phase::Call(true), Command::Park { call }) if *call == self.last => {
                self.pending.insert(*call);
            }
            (Phase::Waiting, Command::Resolve { call, .. }) if self.pending.remove(call) => (),
            _ => return Err(Protocol),
        }
        Ok(())
    }
    fn event(&mut self, event: &mut Event, end: bool) -> Result<(), PassFailure> {
        if end {
            return if matches!(event, Event::Closed {}) {
                Ok(())
            } else {
                Err(Protocol)
            };
        }
        self.phase = match event {
            Event::Call { request } if request.call == self.last + 1 => {
                let allowed = match request.method {
                    Method::Script { .. } => self.profile == Profile::Interactive,
                    Method::Emit {} => self.profile == Profile::EmitOnly,
                    Method::Declaration { .. } => {
                        matches!(self.profile, Profile::Inspect | Profile::Workflow)
                    }
                    _ => self.profile == Profile::Workflow,
                };
                if !allowed {
                    return Err(Protocol);
                }
                self.last = request.call;
                Phase::Call(matches!(
                    request.method,
                    Method::Operation { .. } | Method::Delivery {}
                ))
            }
            Event::Waiting { pending }
                if !pending.is_empty()
                    && pending.len() == self.pending.len()
                    && pending.iter().copied().collect::<BTreeSet<_>>() == self.pending =>
            {
                Phase::Waiting
            }
            Event::Finished { output }
                if self.pending.is_empty()
                    && matches!(
                        (self.profile, output.as_ref()),
                        (Profile::Interactive, PassOutput::Interactive { .. })
                            | (Profile::EmitOnly, PassOutput::EmitOnly {})
                            | (Profile::Inspect, PassOutput::Inspect {})
                            | (Profile::Workflow, PassOutput::Workflow { .. })
                    ) =>
            {
                Phase::Terminal
            }
            Event::Failed { diagnostic } => {
                if diagnostic.file.len() > 512
                    || diagnostic.message.len() > 1024
                    || diagnostic
                        .file
                        .chars()
                        .chain(diagnostic.message.chars())
                        .any(char::is_control)
                {
                    return Err(Protocol);
                }
                diagnostic.message = format!("Python evaluation failed ({:?})", diagnostic.code);
                Phase::Terminal
            }
            _ => return Err(Protocol),
        };
        if !matches!(self.phase, Phase::Terminal) {
            self.events += 1;
            if self.events > self.profile.event_limit() {
                return Err(Protocol);
            }
        }
        Ok(())
    }
    fn exchange(&mut self, cmd: Command) -> Result<Event, PassFailure> {
        check(self.deadline, &self.cancelled)?;
        if self.watch.join.is_none() {
            return Err(Protocol);
        }
        self.command(&cmd)?;
        let end = matches!(cmd, Command::End {});
        let limit = if matches!(cmd, Command::Begin { .. }) {
            BEGIN_LIMIT
        } else {
            FRAME_LIMIT
        };
        self.sequence += 1;
        let packet = Packet {
            revision: REVISION,
            pass_id: self.id.clone(),
            sequence: self.sequence,
            body: cmd,
        };
        let bytes = encode(&packet, limit)?;
        self.remaining = self
            .remaining
            .checked_sub(bytes.len() + 8)
            .ok_or(Protocol)?;
        self.input
            .write_all(&(bytes.len() as u32).to_be_bytes())
            .and_then(|_| self.input.write_all(&bytes))
            .map_err(|_| Io)?;
        let mut prefix = [0; 4];
        self.output.read_exact(&mut prefix).map_err(|_| Io)?;
        let size = u32::from_be_bytes(prefix) as usize;
        if size > FRAME_LIMIT {
            return Err(Protocol);
        }
        self.remaining = self.remaining.checked_sub(size).ok_or(Protocol)?;
        let mut bytes = vec![0; size];
        self.output.read_exact(&mut bytes).map_err(|_| Io)?;
        let mut reply: Packet<Event> = decode(&bytes, FRAME_LIMIT)?;
        if reply.revision != REVISION || reply.sequence != self.sequence || reply.pass_id != self.id
        {
            return Err(Protocol);
        }
        self.event(&mut reply.body, end)?;
        check(self.deadline, &self.cancelled)?;
        Ok(reply.body)
    }
}
impl EvaluatorPass for Pass {
    fn advance(&mut self, command: Command) -> Result<Event, PassFailure> {
        if matches!(command, Command::End {}) {
            return Err(self.fail(Protocol));
        }
        self.exchange(command).map_err(|e| self.fail(e))
    }
    fn close(mut self: Box<Self>) -> Result<(), PassFailure> {
        self.exchange(Command::End {}).map_err(|e| self.fail(e))?;
        match self.output.read(&mut [0]) {
            Ok(0) => {
                let status = self.watch.finish(Finish::Eof);
                check(self.deadline, &self.cancelled)?;
                status
            }
            Ok(_) => Err(self.fail(Protocol)),
            Err(_) => Err(self.fail(Io)),
        }
    }
}
