use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use encoding_rs::{Decoder, UTF_8};
use garcon_base::log::{Logger, create_logger};
#[cfg(windows)]
use garcon_base::panic_containment::defer;
use garcon_base::panic_containment::{contain_sync, test_fault};
use garcon_interface::resources::ExecutorResult;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const READ_BYTES: usize = 4096;
const OUTPUT_QUEUE: usize = 16;
const POLL_INTERVAL: Duration = Duration::from_millis(8);
const PTY_THREAD_STACK_BYTES: usize = 2 * 1024 * 1024;

pub(super) struct PtyCommand {
    pub file: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(OsString, OsString)>,
    pub name: String,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug)]
pub(super) enum PtyEvent {
    Output(String),
    Exited(u32),
    Failed,
}

pub(super) trait PtyControl {
    fn write(&self, data: String) -> ExecutorResult<()>;
    fn resize(&self, cols: u16, rows: u16) -> ExecutorResult<()>;
    fn kill(&self);
}

pub(super) struct SpawnedPty {
    pub control: Rc<dyn PtyControl>,
    pub events: mpsc::Receiver<PtyEvent>,
}

pub(super) async fn spawn(command: PtyCommand) -> ExecutorResult<SpawnedPty> {
    let (control, events) = tokio::task::spawn_blocking(move || launch(command)).await??;
    Ok(SpawnedPty {
        control: Rc::new(control),
        events,
    })
}

type NativeChild = Box<dyn Child + Send + Sync>;
type Master = Box<dyn MasterPty + Send>;
type Writer = Box<dyn Write + Send>;
#[cfg(unix)]
type Reader = std::fs::File;
#[cfg(windows)]
type Reader = Box<dyn Read + Send>;

struct Handles {
    master: Mutex<Option<Master>>,
    writer: Mutex<Writer>,
    stopped: CancellationToken,
    failed: AtomicBool,
}

impl Handles {
    fn fail(&self) {
        self.failed.store(true, Ordering::SeqCst);
        self.stopped.cancel();
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

fn contain_thread(site: &'static str, handles: &Handles, body: impl FnOnce()) {
    if let Err(report) = contain_sync(site, || {
        test_fault::maybe_panic(site);
        body();
    }) {
        handles.fail();
        test_fault::maybe_panic(site);
        report.log(
            &create_logger("terminals:manager"),
            "terminal PTY thread failed",
        );
    }
}

enum Instruction {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

struct NativePty {
    handles: Arc<Handles>,
    instructions: Sender<Instruction>,
}

#[derive(Debug, thiserror::Error)]
#[error("Terminal PTY is closed")]
struct PtyClosed;

impl Drop for NativePty {
    fn drop(&mut self) {
        self.handles.stopped.cancel();
    }
}

impl NativePty {
    fn send(&self, instruction: Instruction) -> ExecutorResult<()> {
        if self.handles.stopped.is_cancelled() || self.instructions.send(instruction).is_err() {
            return Err(Box::new(PtyClosed).into());
        }
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> io::Result<MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| io::Error::other("PTY handle lock poisoned"))
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

impl PtyControl for NativePty {
    fn write(&self, data: String) -> ExecutorResult<()> {
        self.send(Instruction::Write(data.into_bytes()))
    }

    fn resize(&self, cols: u16, rows: u16) -> ExecutorResult<()> {
        self.send(Instruction::Resize { cols, rows })
    }

    fn kill(&self) {
        self.handles.stopped.cancel();
    }
}

fn write_loop(pending: Receiver<Instruction>, handles: &Handles) {
    for instruction in pending {
        if handles.stopped.is_cancelled() {
            continue;
        }
        let result = match instruction {
            Instruction::Write(data) => lock(&handles.writer)
                .and_then(|mut writer| write_all(&mut writer, &data, &handles.stopped)),
            Instruction::Resize { cols, rows } => resize(handles, cols, rows),
        };
        if let Err(error) = result {
            log_write_error(error);
        }
    }
}

fn write_all(writer: &mut Writer, data: &[u8], stopped: &CancellationToken) -> io::Result<()> {
    let mut remaining = data;
    while !remaining.is_empty() && !stopped.is_cancelled() {
        match writer.write(remaining) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            Ok(n) => remaining = &remaining[n..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn resize(handles: &Handles, cols: u16, rows: u16) -> io::Result<()> {
    if let Some(master) = lock(&handles.master)?.as_ref() {
        master.resize(size(cols, rows)).map_err(io::Error::other)?;
    }
    Ok(())
}

fn log_write_error(error: io::Error) {
    create_logger("terminals:manager").warn(&format!("terminal PTY write failed: {error}"));
}

struct ReapChild(NativeChild);

impl Drop for ReapChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("PTY spawn failed")]
struct PtySpawnError(#[source] Box<dyn std::error::Error + Send + Sync>);

trait ThreadStarter {
    fn spawn(&self, name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()>;
}

struct NativeThreads;

impl ThreadStarter for NativeThreads {
    fn spawn(&self, name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()> {
        std::thread::Builder::new()
            .name(name.to_owned())
            .stack_size(PTY_THREAD_STACK_BYTES)
            .spawn(body)
            .map(|_| ())
    }
}

fn launch(command: PtyCommand) -> io::Result<(NativePty, mpsc::Receiver<PtyEvent>)> {
    let pair = native_pty_system()
        .openpty(size(command.cols, command.rows))
        .map_err(io::Error::other)?;
    let mut builder = CommandBuilder::new(command.file);
    builder.args(command.args);
    builder.cwd(&command.cwd);
    builder.env_clear();
    for (key, value) in command.env {
        builder.env(key, value);
    }
    if cfg!(unix) {
        builder.env("PWD", &command.cwd);
        builder.env("TERM", &command.name);
    }
    let reader = open_reader(pair.master.as_ref())?;
    let writer = pair.master.take_writer().map_err(io::Error::other)?;
    let child = ReapChild(
        pair.slave
            .spawn_command(builder)
            .map_err(|error| io::Error::other(PtySpawnError(error.into())))?,
    );
    drop(pair.slave);
    let handles = Arc::new(Handles {
        master: Mutex::new(Some(pair.master)),
        writer: Mutex::new(writer),
        stopped: CancellationToken::new(),
        failed: AtomicBool::new(false),
    });
    let (sender, receiver) = mpsc::channel(OUTPUT_QUEUE);
    let instructions = start(&NativeThreads, Arc::clone(&handles), reader, child, sender)?;
    Ok((
        NativePty {
            handles,
            instructions,
        },
        receiver,
    ))
}

fn start(
    threads: &impl ThreadStarter,
    handles: Arc<Handles>,
    reader: Reader,
    child: ReapChild,
    sender: mpsc::Sender<PtyEvent>,
) -> io::Result<Sender<Instruction>> {
    let (instructions, pending) = std::sync::mpsc::channel();
    let reading = start_reader(threads, reader, child, Arc::clone(&handles), sender);
    let started = reading.and_then(|()| {
        threads.spawn("garcon-pty-send", {
            let handles = Arc::clone(&handles);
            move || {
                contain_thread("terminals.pty_writer", &handles, || {
                    write_loop(pending, &handles)
                })
            }
        })
    });
    if let Err(error) = started {
        handles.stopped.cancel();
        drop(lock(&handles.master).ok().and_then(|mut slot| slot.take()));
        return Err(error);
    }
    Ok(instructions)
}

struct Output {
    sender: mpsc::Sender<PtyEvent>,
    decoder: Decoder,
    handles: Arc<Handles>,
    exited: bool,
}

impl Output {
    fn new(sender: mpsc::Sender<PtyEvent>, handles: Arc<Handles>) -> Self {
        Self {
            sender,
            decoder: UTF_8.new_decoder(),
            handles,
            exited: false,
        }
    }

    fn data(&mut self, bytes: &[u8], last: bool) -> bool {
        let mut text = String::with_capacity(bytes.len() * 3 + 12);
        let _ = self.decoder.decode_to_string(bytes, &mut text, last);
        text.is_empty() || self.sender.blocking_send(PtyEvent::Output(text)).is_ok()
    }

    fn exit(mut self, code: u32) {
        self.exited = true;
        if self.data(&[], true) {
            let _ = self.sender.blocking_send(PtyEvent::Exited(code));
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.exited && self.handles.failed() {
            let _ = self.sender.blocking_send(PtyEvent::Failed);
        }
    }
}

fn log_read_error(error: io::Error) {
    create_logger("terminals:manager").warn(&format!("terminal PTY I/O failed: {error}"));
}

#[cfg(unix)]
fn open_reader(master: &dyn MasterPty) -> io::Result<std::fs::File> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use rustix::io::fcntl_dupfd_cloexec;
    use std::os::fd::BorrowedFd;

    let raw = master
        .as_raw_fd()
        .ok_or_else(|| io::Error::other("PTY has no master descriptor"))?;
    // SAFETY: the master owns this descriptor throughout the duplication.
    let reader = fcntl_dupfd_cloexec(unsafe { BorrowedFd::borrow_raw(raw) }, 0)?;
    fcntl_setfl(&reader, fcntl_getfl(&reader)? | OFlags::NONBLOCK)?;
    Ok(reader.into())
}

#[cfg(unix)]
fn start_reader(
    threads: &impl ThreadStarter,
    mut reader: std::fs::File,
    child: ReapChild,
    handles: Arc<Handles>,
    sender: mpsc::Sender<PtyEvent>,
) -> io::Result<()> {
    threads.spawn("garcon-pty", move || {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};

        let mut output = Output::new(sender, Arc::clone(&handles));
        let mut child = child;
        let mut run = || -> io::Result<Option<u32>> {
            let mut buffer = [0; READ_BYTES];
            let mut read_open = true;
            loop {
                if handles.stopped.is_cancelled() || output.sender.is_closed() {
                    return Ok(None);
                }
                let status = child.0.try_wait()?;
                if read_open {
                    let mut fds = [PollFd::new(&reader, PollFlags::IN)];
                    let wait = Timespec {
                        tv_sec: 0,
                        tv_nsec: if status.is_some() {
                            0
                        } else {
                            POLL_INTERVAL.as_nanos() as i64
                        },
                    };
                    match poll(&mut fds, Some(&wait)) {
                        Ok(0) => {}
                        Ok(_) => match reader.read(&mut buffer) {
                            Ok(0) => read_open = false,
                            Ok(count) => {
                                if !output.data(&buffer[..count], false) {
                                    return Ok(None);
                                }
                                continue;
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                            Err(error) if error.raw_os_error() == Some(libc::EIO) => {
                                read_open = false
                            }
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                                continue;
                            }
                            Err(error) => return Err(error),
                        },
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(error) => return Err(error.into()),
                    }
                } else if status.is_none() {
                    std::thread::sleep(POLL_INTERVAL);
                }
                if let Some(status) = status {
                    return Ok(Some(status.exit_code()));
                }
            }
        };
        let mut outcome = Ok(None);
        contain_thread("terminals.pty_reader", &handles, || outcome = run());
        match outcome {
            Ok(Some(code)) => output.exit(code),
            Ok(None) => {}
            Err(error) => log_read_error(error),
        }
    })
}

#[cfg(windows)]
fn open_reader(master: &dyn MasterPty) -> io::Result<Box<dyn Read + Send>> {
    master.try_clone_reader().map_err(io::Error::other)
}

#[cfg(windows)]
fn start_reader(
    threads: &impl ThreadStarter,
    mut reader: Box<dyn Read + Send>,
    child: ReapChild,
    handles: Arc<Handles>,
    sender: mpsc::Sender<PtyEvent>,
) -> io::Result<()> {
    let (done, status) = std::sync::mpsc::sync_channel(1);
    threads.spawn("garcon-pty-read", {
        let handles = Arc::clone(&handles);
        move || {
            let mut output = Output::new(sender, Arc::clone(&handles));
            let mut read = || -> io::Result<()> {
                let mut buffer = [0; READ_BYTES];
                let mut delivering = true;
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => return Ok(()),
                        Ok(count) if delivering => {
                            delivering = output.data(&buffer[..count], false)
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    }
                }
            };
            let mut result = Ok(());
            contain_thread("terminals.pty_reader", &handles, || result = read());
            drop(reader);
            if let Err(error) = result {
                log_read_error(error);
                return;
            }
            if let Ok(Some(code)) = status.recv() {
                output.exit(code);
            }
        }
    })?;
    threads.spawn("garcon-pty-wait", move || {
        let close = defer(|| drop(lock(&handles.master).ok().and_then(|mut slot| slot.take())));
        let mut child = child;
        let mut code = None;
        contain_thread("terminals.pty_wait", &handles, || {
            code = loop {
                match child.0.try_wait() {
                    Ok(Some(status)) => break Some(status.exit_code()),
                    Ok(None) if handles.stopped.is_cancelled() => break None,
                    Ok(None) => std::thread::sleep(POLL_INTERVAL),
                    Err(error) => {
                        log_read_error(error);
                        break None;
                    }
                }
            };
        });
        drop(child);
        drop(close);
        let _ = done.send(code);
    })
}

#[cfg(test)]
mod thread_refusal_tests {
    use portable_pty::{ChildKiller, ExitStatus};
    use tokio::sync::Notify;
    use tokio::time::timeout;

    use super::*;
    #[cfg(unix)]
    use crate::terminals::tests::REAL_PTY;

    enum ThreadFault {
        Refuse(&'static str),
        Panic(&'static str, usize),
    }

    impl ThreadStarter for ThreadFault {
        fn spawn(&self, name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()> {
            match *self {
                Self::Refuse(target) if target == name => Err(io::Error::other(format!(
                    "synthetic refusal of the {name} thread"
                ))),
                Self::Refuse(_) => NativeThreads.spawn(name, body),
                Self::Panic(site, times) => NativeThreads.spawn(name, move || {
                    let _fault = test_fault::arm_times(site, times);
                    body();
                }),
            }
        }
    }

    #[derive(Clone, Debug)]
    struct RunningChild {
        killed: bool,
        reaped: Arc<Notify>,
    }

    impl ChildKiller for RunningChild {
        fn kill(&mut self) -> io::Result<()> {
            self.killed = true;
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
            Box::new(self.clone())
        }
    }

    impl Child for RunningChild {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            Ok(None)
        }

        fn wait(&mut self) -> io::Result<ExitStatus> {
            assert!(
                self.killed,
                "the running child must be killed before it can exit"
            );
            self.reaped.notify_one();
            Ok(ExitStatus::with_exit_code(1))
        }

        fn process_id(&self) -> Option<u32> {
            None
        }

        #[cfg(windows)]
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            None
        }
    }

    async fn assert_refused_thread(name: &'static str) {
        let reaped = Arc::new(Notify::new());
        let child = ReapChild(Box::new(RunningChild {
            killed: false,
            reaped: Arc::clone(&reaped),
        }));
        let handles = Arc::new(Handles {
            master: Mutex::new(None),
            writer: Mutex::new(Box::new(io::sink())),
            stopped: CancellationToken::new(),
            failed: AtomicBool::new(false),
        });
        let (sender, mut receiver) = mpsc::channel(OUTPUT_QUEUE);
        #[cfg(unix)]
        let reader = std::fs::File::open("/dev/null").unwrap();
        #[cfg(windows)]
        let reader = Box::new(io::empty());
        let fault = ThreadFault::Refuse(name);
        let result = start(&fault, Arc::clone(&handles), reader, child, sender);
        let Err(error) = result else {
            handles.stopped.cancel();
            panic!("the {name} thread start must fail");
        };
        assert_eq!(
            error.to_string(),
            format!("synthetic refusal of the {name} thread")
        );
        assert!(handles.stopped.is_cancelled());
        timeout(Duration::from_secs(5), async {
            reaped.notified().await;
            assert!(receiver.recv().await.is_none());
        })
        .await
        .expect("the child is reaped and no output thread remains");
    }

    #[cfg(target_os = "linux")]
    fn fill(writer: &mut io::PipeWriter, chunk: &[u8]) -> usize {
        let mut written = 0;
        loop {
            match writer.write(chunk) {
                Ok(count) => written += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return written,
                Err(error) => panic!("{error}"),
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_stalled_consumer_back_pressures_the_terminal_producer() {
        use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
        use std::os::fd::{AsFd, AsRawFd, OwnedFd};

        const CHANNEL_CHUNKS: usize = 16;
        assert_eq!(OUTPUT_QUEUE, CHANNEL_CHUNKS);
        let _real = REAL_PTY.acquire().await.unwrap();
        let (reader, mut writer) = io::pipe().unwrap();
        for end in [reader.as_fd(), writer.as_fd()] {
            fcntl_setfl(end, fcntl_getfl(end).unwrap() | OFlags::NONBLOCK).unwrap();
        }
        let probe = reader.try_clone().unwrap();
        let unread = || {
            let mut bytes: libc::c_int = 0;
            // SAFETY: probe is a live open pipe descriptor, and FIONREAD writes
            // one c_int through the valid, aligned pointer to bytes.
            let status = unsafe { libc::ioctl(probe.as_raw_fd(), libc::FIONREAD, &mut bytes) };
            assert_eq!(status, 0);
            usize::try_from(bytes).unwrap()
        };
        let handles = Arc::new(Handles {
            master: Mutex::new(None),
            writer: Mutex::new(Box::new(io::sink())),
            stopped: CancellationToken::new(),
            failed: AtomicBool::new(false),
        });
        let child = ReapChild(Box::new(RunningChild {
            killed: false,
            reaped: Arc::new(Notify::new()),
        }));
        let (sender, mut receiver) = mpsc::channel(OUTPUT_QUEUE);
        let reader = std::fs::File::from(OwnedFd::from(reader));
        let instructions =
            start(&NativeThreads, Arc::clone(&handles), reader, child, sender).unwrap();

        let chunk = [b'x'; READ_BYTES];
        let taken = timeout(Duration::from_secs(20), async {
            let mut written = 0;
            let mut previous = None;
            loop {
                written += fill(&mut writer, &chunk);
                let taken = written - unread();
                if receiver.len() >= CHANNEL_CHUNKS && previous == Some(taken) {
                    break taken;
                }
                previous = Some(taken);
                std::thread::yield_now();
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the reader kept draining behind a stalled consumer");
        assert_eq!(receiver.len(), CHANNEL_CHUNKS);
        assert!(
            taken <= (CHANNEL_CHUNKS + 1) * READ_BYTES,
            "the reader took {taken} bytes behind a stalled consumer"
        );

        timeout(Duration::from_secs(20), async {
            let mut drained = 0;
            while drained < 2 * READ_BYTES {
                let Some(PtyEvent::Output(text)) = receiver.recv().await else {
                    panic!("the reader stopped before its output was drained");
                };
                drained += text.len();
            }
            while fill(&mut writer, &chunk) == 0 {
                let _ = receiver.recv().await;
            }
        })
        .await
        .expect("the producer did not resume once the consumer drained");
        handles.stopped.cancel();
        drop(receiver);
        drop(instructions);
    }

    async fn assert_failed_thread(site: &'static str, panics: usize) {
        let reaped = Arc::new(Notify::new());
        let child = ReapChild(Box::new(RunningChild {
            killed: false,
            reaped: Arc::clone(&reaped),
        }));
        let handles = Arc::new(Handles {
            master: Mutex::new(None),
            writer: Mutex::new(Box::new(io::sink())),
            stopped: CancellationToken::new(),
            failed: AtomicBool::new(false),
        });
        let (sender, mut receiver) = mpsc::channel(OUTPUT_QUEUE);
        #[cfg(unix)]
        let reader = std::fs::File::open("/dev/null").unwrap();
        #[cfg(windows)]
        let reader = Box::new(io::empty());
        let fault = ThreadFault::Panic(site, panics);
        let started = start(&fault, Arc::clone(&handles), reader, child, sender);
        let pty = NativePty {
            handles: Arc::clone(&handles),
            instructions: started.unwrap(),
        };
        timeout(Duration::from_secs(5), async {
            reaped.notified().await;
            assert!(matches!(receiver.recv().await, Some(PtyEvent::Failed)));
            assert!(receiver.recv().await.is_none());
        })
        .await
        .expect("the child is reaped and one exit without a code is reported");
        assert!(handles.stopped.is_cancelled());
        assert!(handles.failed());
        assert_eq!(
            pty.write("late".into()).unwrap_err().to_string(),
            "Terminal PTY is closed"
        );
    }

    #[tokio::test]
    async fn a_panicking_writer_thread_reaps_the_child_and_reports_one_exit_without_a_code() {
        #[cfg(unix)]
        let _real = REAL_PTY.acquire().await.unwrap();
        for panics in [1, 2] {
            assert_failed_thread("terminals.pty_writer", panics).await;
        }
    }

    #[tokio::test]
    async fn a_panicking_reader_thread_reaps_the_child_and_reports_one_exit_without_a_code() {
        #[cfg(unix)]
        let _real = REAL_PTY.acquire().await.unwrap();
        for panics in [1, 2] {
            assert_failed_thread("terminals.pty_reader", panics).await;
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_panicking_windows_wait_thread_reaps_the_child_and_reports_one_exit_without_a_code() {
        for panics in [1, 2] {
            assert_failed_thread("terminals.pty_wait", panics).await;
        }
    }

    #[tokio::test]
    async fn a_refused_writer_thread_stops_the_reader_and_reaps_the_child() {
        #[cfg(unix)]
        let _real = REAL_PTY.acquire().await.unwrap();
        assert_refused_thread("garcon-pty-send").await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_refused_windows_reader_thread_reaps_the_child() {
        assert_refused_thread("garcon-pty-read").await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_refused_windows_wait_thread_stops_the_reader_and_reaps_the_child() {
        assert_refused_thread("garcon-pty-wait").await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use tokio::time::timeout;

    use super::*;
    use crate::terminals::tests::REAL_PTY;

    fn shell(file: &str, program: &str) -> PtyCommand {
        PtyCommand {
            file: file.to_owned(),
            args: vec!["-c".to_owned(), program.to_owned()],
            cwd: std::env::current_dir()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            env: std::env::vars_os().collect(),
            name: "xterm-256color".to_owned(),
            cols: 80,
            rows: 24,
        }
    }

    async fn event(pty: &mut SpawnedPty) -> Option<PtyEvent> {
        timeout(Duration::from_secs(5), pty.events.recv())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn reports_bun_pty_diagnostic_when_the_shell_cannot_start() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing-shell");
        let Err(error) = spawn(shell(missing.to_str().unwrap(), "true")).await else {
            panic!("the missing PTY shell must not start");
        };
        assert_eq!(error.to_string(), "PTY spawn failed");
    }

    #[tokio::test]
    async fn a_full_terminal_input_queue_reports_would_block_and_never_nothing_written() {
        let _real = REAL_PTY.acquire().await.unwrap();
        let (pty, mut events) = launch(shell(
            "/bin/sh",
            "stty -echo -icanon; printf 'RAW\\n'; exec sleep 30",
        ))
        .unwrap();
        let mut announced = String::new();
        while !announced.contains("RAW") {
            match timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap()
            {
                Some(PtyEvent::Output(data)) => announced.push_str(&data),
                other => panic!("the shell left before raw mode: {other:?}"),
            }
        }
        let mut blocked = false;
        for _ in 0..64 {
            match lock(&pty.handles.writer)
                .unwrap()
                .write(&[b'x'; READ_BYTES])
            {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    blocked = true;
                    break;
                }
                Ok(0) => panic!("a full terminal reported nothing written"),
                Ok(_) => {}
                Err(error) => panic!("a write to a full terminal failed: {error}"),
            }
        }
        pty.kill();
        assert!(
            blocked,
            "a write to a full terminal reports WouldBlock, which write_all retries"
        );
    }

    #[test]
    fn a_write_that_takes_nothing_fails_at_once_as_write_zero() {
        struct Closed;

        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Ok(0)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let stopped = CancellationToken::new();
        let backstop = {
            let stopped = stopped.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                stopped.cancel();
            })
        };
        let started = std::time::Instant::now();
        let mut writer: Writer = Box::new(Closed);
        let error = write_all(&mut writer, b"typed", &stopped).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero, "{error}");
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "the failure waits for no retry"
        );
        backstop.join().unwrap();
    }

    #[tokio::test]
    async fn native_shell_echoes_and_resizes_and_drains_utf8_before_exit() {
        let _real = REAL_PTY.acquire().await.unwrap();
        let mut pty = spawn(shell(
            "/bin/sh",
            r#"
printf '\357\273\277'
stty size
IFS= read -r input
stty size
printf '%s\n' "$input"
printf '\033[31m\342'
sleep 0.03
printf '\224\200\033[0m\n'
exit 7
"#,
        ))
        .await
        .unwrap();
        let mut text = String::new();
        while !text.contains("24 80\r\n") {
            let Some(PtyEvent::Output(data)) = event(&mut pty).await else {
                panic!("shell exited before accepting input");
            };
            text.push_str(&data);
        }
        pty.control.resize(111, 37).unwrap();
        pty.control.write("typed\n".into()).unwrap();
        loop {
            match event(&mut pty).await {
                Some(PtyEvent::Output(data)) => text.push_str(&data),
                Some(PtyEvent::Exited(code)) => {
                    assert_eq!(code, 7);
                    break;
                }
                Some(PtyEvent::Failed) | None => panic!("shell closed without an exit status"),
            }
        }
        assert_eq!(
            text,
            "24 80\r\ntyped\r\n37 111\r\ntyped\r\n\x1b[31m\u{2500}\x1b[0m\r\n"
        );
        assert!(event(&mut pty).await.is_none());
    }

    #[tokio::test]
    async fn native_signal_exit_reports_one_and_explicit_kill_closes_delivery() {
        let _real = REAL_PTY.acquire().await.unwrap();
        let mut signalled = spawn(shell("/bin/bash", "kill -TERM $$")).await.unwrap();
        assert!(matches!(
            event(&mut signalled).await,
            Some(PtyEvent::Exited(1))
        ));
        assert!(event(&mut signalled).await.is_none());

        let mut killed = spawn(shell("/bin/sh", "exec sleep 60")).await.unwrap();
        killed.control.kill();
        let event = event(&mut killed).await;
        assert!(
            event.is_none(),
            "a killed terminal reports nothing: {event:?}"
        );
    }

    #[tokio::test]
    async fn a_closed_pty_refuses_a_write_at_once_while_a_failed_write_is_only_dropped() {
        let _real = REAL_PTY.acquire().await.unwrap();
        let mut pty = spawn(shell("/bin/sh", "exit 0")).await.unwrap();
        assert!(matches!(event(&mut pty).await, Some(PtyEvent::Exited(0))));
        pty.control.write("x".into()).unwrap();
        pty.control.resize(80, 24).unwrap();
        pty.control.kill();
        let error = pty.control.write("late".into()).unwrap_err();
        assert_eq!(error.to_string(), "Terminal PTY is closed");
        assert!(pty.control.resize(80, 24).is_err());
    }
}
