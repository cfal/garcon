//! Native PTY I/O for the executor terminal manager.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use encoding_rs::{Decoder, UTF_8};
use garcon_base::log::{Logger, create_logger};
use garcon_interface::resources::ExecutorResult;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
#[cfg(all(test, unix))]
use tokio::sync::Semaphore;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const READ_BYTES: usize = 4096;
const OUTPUT_QUEUE: usize = 16;
const POLL_INTERVAL: Duration = Duration::from_millis(8);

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
}

pub(super) trait PtyControl {
    /// Hands the input to the PTY's writer thread and returns at once, as the original's
    /// synchronous `pty.write` does.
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
    // Dropping the master's writer sends a newline and EOF to the terminal, so it outlives the
    // reader thread: the last holder of the handles releases it.
    writer: Mutex<Writer>,
    stopped: CancellationToken,
}

/// What the writer thread does next, in the order it was handed over.
enum Instruction {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

struct NativePty {
    handles: Arc<Handles>,
    /// The writer thread's inbox; dropping it ends that thread.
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

// The PTY's writer thread, as bun-pty has one: every write and resize is done here, in the
// order handed over, so the caller's loop never waits on the terminal.
fn write_loop(pending: Receiver<Instruction>, handles: Arc<Handles>) {
    for instruction in pending {
        // Input handed over just before a kill is dropped there, as bun-pty's write returns
        // at once while its terminal is closing.
        if handles.stopped.is_cancelled() {
            continue;
        }
        let result = match instruction {
            Instruction::Write(data) => lock(&handles.writer)
                .and_then(|mut writer| write_all(&mut writer, &data, &handles.stopped)),
            Instruction::Resize { cols, rows } => resize(&handles, cols, rows),
        };
        // bun-pty's writer thread drops the chunk that failed and goes on with the next.
        if let Err(error) = result {
            log_write_error(error);
        }
    }
}

fn write_all(writer: &mut Writer, data: &[u8], stopped: &CancellationToken) -> io::Result<()> {
    let mut remaining = data;
    while !remaining.is_empty() && !stopped.is_cancelled() {
        match writer.write(remaining) {
            // Nothing taken for a non-empty buffer is a closed handle, not a full terminal.
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            Ok(n) => remaining = &remaining[n..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            // The terminal's input buffer is full, as it stays while the shell reads nothing.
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

// A failed thread start must still reap the process it was going to supervise.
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

#[cfg(test)]
thread_local! {
    /// The thread `start_thread` refuses, as a start fails for want of a resource.
    static REFUSED_THREAD: std::cell::RefCell<Option<&'static str>> =
        const { std::cell::RefCell::new(None) };
}

fn start_thread(name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()> {
    #[cfg(test)]
    if REFUSED_THREAD.with(|refused| refused.borrow().is_some_and(|refused| refused == name)) {
        return Err(io::Error::other(format!(
            "synthetic refusal of the {name} thread"
        )));
    }
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map(|_| ())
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
    });
    let (sender, receiver) = mpsc::channel(OUTPUT_QUEUE);
    let instructions = start(Arc::clone(&handles), reader, child, sender)?;
    Ok((
        NativePty {
            handles,
            instructions,
        },
        receiver,
    ))
}

// Starts the reader and the writer of an opened terminal.
fn start(
    handles: Arc<Handles>,
    reader: Reader,
    child: ReapChild,
    sender: mpsc::Sender<PtyEvent>,
) -> io::Result<Sender<Instruction>> {
    let (instructions, pending) = std::sync::mpsc::channel();
    let started = start_reader(reader, child, Arc::clone(&handles), sender).and_then(|()| {
        start_thread("garcon-pty-send", {
            let handles = Arc::clone(&handles);
            move || write_loop(pending, handles)
        })
    });
    // A thread that did start stops on the stop signal and the closed master, and the one
    // holding the child reaps it.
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
}

impl Output {
    fn new(sender: mpsc::Sender<PtyEvent>) -> Self {
        Self {
            sender,
            decoder: UTF_8.new_decoder(),
        }
    }

    fn data(&mut self, bytes: &[u8], last: bool) -> bool {
        // A replacement character can use three bytes for every byte received,
        // including the incomplete sequence held across reads.
        let mut text = String::with_capacity(bytes.len() * 3 + 12);
        let _ = self.decoder.decode_to_string(bytes, &mut text, last);
        text.is_empty() || self.sender.blocking_send(PtyEvent::Output(text)).is_ok()
    }

    fn exit(mut self, code: u32) {
        if self.data(&[], true) {
            let _ = self.sender.blocking_send(PtyEvent::Exited(code));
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
    mut reader: std::fs::File,
    mut child: ReapChild,
    handles: Arc<Handles>,
    sender: mpsc::Sender<PtyEvent>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("garcon-pty".into())
        .spawn(move || {
            use rustix::event::{PollFd, PollFlags, Timespec, poll};

            let mut output = Output::new(sender);
            let run = || -> io::Result<()> {
                let mut buffer = [0; READ_BYTES];
                let mut read_open = true;
                loop {
                    if handles.stopped.is_cancelled() || output.sender.is_closed() {
                        return Ok(());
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
                                        return Ok(());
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
                        output.exit(status.exit_code());
                        return Ok(());
                    }
                }
            };
            if let Err(error) = run() {
                log_read_error(error);
            }
        })?;
    Ok(())
}

#[cfg(windows)]
fn open_reader(master: &dyn MasterPty) -> io::Result<Box<dyn Read + Send>> {
    master.try_clone_reader().map_err(io::Error::other)
}

#[cfg(windows)]
fn start_reader(
    mut reader: Box<dyn Read + Send>,
    mut child: ReapChild,
    handles: Arc<Handles>,
    sender: mpsc::Sender<PtyEvent>,
) -> io::Result<()> {
    let (done, status) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("garcon-pty-read".into())
        .spawn(move || {
            let mut output = Output::new(sender);
            let mut buffer = [0; READ_BYTES];
            let mut delivering = true;
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    // ClosePseudoConsole can wait for its final output to be drained.
                    Ok(count) if delivering => delivering = output.data(&buffer[..count], false),
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        log_read_error(error);
                        return;
                    }
                }
            }
            if let Ok(Some(code)) = status.recv() {
                output.exit(code);
            }
        })?;
    std::thread::Builder::new()
        .name("garcon-pty-wait".into())
        .spawn(move || {
            let code = loop {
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
            drop(child);
            // Closing ConPTY lets the reader drain and reach EOF, even if the
            // terminal's retained metadata still holds its control handle.
            let master = lock(&handles.master).ok().and_then(|mut slot| slot.take());
            drop(master);
            let _ = done.send(code);
        })?;
    Ok(())
}

/// Held by every test that opens a real PTY, so that tests counting PTY threads in this
/// process see only their own.
#[cfg(all(test, unix))]
pub(super) static REAL_PTY: Semaphore = Semaphore::const_new(1);

#[cfg(all(test, unix))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use portable_pty::ChildKiller;
    use tokio::time::timeout;

    use super::*;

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

    /// A child that never exits on its own and records whether it was killed.
    #[derive(Debug)]
    struct RunningChild(Arc<AtomicBool>);

    impl ChildKiller for RunningChild {
        fn kill(&mut self) -> io::Result<()> {
            self.0.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
            Box::new(Self(Arc::clone(&self.0)))
        }
    }

    impl Child for RunningChild {
        fn try_wait(&mut self) -> io::Result<Option<portable_pty::ExitStatus>> {
            Ok(None)
        }

        fn wait(&mut self) -> io::Result<portable_pty::ExitStatus> {
            Err(io::Error::other(
                "the synthetic child exits only when killed",
            ))
        }

        fn process_id(&self) -> Option<u32> {
            None
        }
    }

    #[tokio::test]
    async fn a_refused_writer_thread_stops_the_reader_and_reaps_the_child() {
        let _real = REAL_PTY.acquire().await.unwrap();
        let killed = Arc::new(AtomicBool::new(false));
        let handles = Arc::new(Handles {
            master: Mutex::new(None),
            writer: Mutex::new(Box::new(io::sink())),
            stopped: CancellationToken::new(),
        });
        let (sender, receiver) = mpsc::channel(OUTPUT_QUEUE);
        REFUSED_THREAD.with(|refused| *refused.borrow_mut() = Some("garcon-pty-send"));
        // The reader of /dev/null is at once at its end, so it only waits for the child and the
        // stop signal.
        let error = start(
            Arc::clone(&handles),
            std::fs::File::open("/dev/null").unwrap(),
            ReapChild(Box::new(RunningChild(Arc::clone(&killed)))),
            sender,
        )
        .expect_err("the start fails");
        assert!(error.to_string().contains("refusal"), "{error}");
        assert!(
            handles.stopped.is_cancelled(),
            "the stop is signalled for the thread that did start"
        );
        // The receiver stays open, so nothing but the stop signal ends the reader.
        timeout(Duration::from_secs(5), async {
            while !killed.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("the reader reaps the child before it leaves");
        drop(receiver);
    }

    #[tokio::test]
    async fn a_full_terminal_input_queue_reports_would_block_and_never_nothing_written() {
        let _real = REAL_PTY.acquire().await.unwrap();
        let (pty, mut events) = launch(shell(
            "/bin/sh",
            "stty -echo -icanon; printf 'RAW\\n'; exec sleep 30",
        ))
        .unwrap();
        // In canonical mode the terminal discards what does not fit and goes on taking input.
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
        // Nothing reads from the terminal now, so its input queue fills and stays full.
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
        /// Takes nothing, as a writer on a closed handle does.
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
        // Ends the write should it retry instead of failing, so that a regression cannot hang.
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
                None => panic!("shell closed without an exit status"),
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
        // The shell is gone, so nothing can take its input: the hand-off still succeeds and
        // the writer thread drops the chunks that fail.
        pty.control.write("x".into()).unwrap();
        pty.control.resize(80, 24).unwrap();
        pty.control.kill();
        let error = pty.control.write("late".into()).unwrap_err();
        assert_eq!(error.to_string(), "Terminal PTY is closed");
        assert!(pty.control.resize(80, 24).is_err());
    }
}
