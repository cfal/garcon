use garcon_eval_client::{WORKER_ARG, confine, install_host, open, probe, probe_with_cancel};
use garcon_eval_protocol::*;
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

fn main() {
    let exe = std::env::current_exe().unwrap();
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    if let Some(mode) = mode.as_deref().and_then(OsStr::to_str)
        && matches!(mode, WORKER_ARG | "control" | "startup")
    {
        assert!(args.next().is_none());
        return worker(&exe, mode);
    }
    install_host(&exe).unwrap();
    match exe.file_stem().unwrap().to_str().unwrap() {
        "driver" => {
            assert!(mode.is_none());
            assert!(std::env::var_os("GARCON_TEST_EVALUATOR_PARENT").is_some());
            driver()
        }
        "orphan" => {
            assert!(mode.is_none());
            assert!(std::env::var_os("GARCON_TEST_EVALUATOR_PARENT").is_some());
            let mut pass = start();
            let Event::Call { request } = pass.advance(begin("active")).unwrap() else {
                panic!()
            };
            let [Argument::Data { value }] = request.args.as_slice() else {
                panic!()
            };
            let pid = u32::try_from(value.as_u64().unwrap()).unwrap();
            let mut output = io::stdout().lock();
            output.write_all(&pid.to_be_bytes()).unwrap();
            output.flush().unwrap();
            io::stdin().read_exact(&mut [0]).unwrap();
            process::exit(0)
        }
        _ => {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let temp = tempfile::tempdir().unwrap();
            let dir = temp
                .path()
                .join(listener.local_addr().unwrap().port().to_string());
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("sentinel"), "synthetic").unwrap();
            let binary = |name: &str| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            for name in ["driver", "orphan"] {
                fs::copy(&exe, binary(name)).unwrap();
            }
            assert!(
                process::Command::new(binary("driver"))
                    .arg("control")
                    .env("GARCON_TEST_EVALUATOR_PARENT", "synthetic")
                    .status()
                    .unwrap()
                    .success()
            );
            listener.accept().unwrap();
            #[cfg(unix)]
            check_worker_startup(&binary("driver"), temp.path());
            assert!(
                process::Command::new(binary("driver"))
                    .env("GARCON_TEST_EVALUATOR_PARENT", "synthetic")
                    .status()
                    .unwrap()
                    .success()
            );
            parent_loss(&binary("orphan"), temp.path());
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
    }
}
#[cfg(unix)]
fn check_worker_startup(exe: &Path, temp: &Path) {
    for attempt in 1..=100 {
        let output = process::Command::new(exe)
            .arg("startup")
            .env_clear()
            .env("EVAL_PARENT", process::id().to_string())
            .current_dir(temp)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "worker startup {attempt} exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn parent_loss(exe: &Path, temp: &Path) {
    #[cfg(target_os = "linux")]
    // SAFETY: This test process becomes the reaper for its own orphaned probe.
    unsafe {
        assert_eq!(libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1), 0);
    }
    let mut parent = process::Command::new(exe)
        .env("GARCON_TEST_EVALUATOR_PARENT", "synthetic")
        .env("TMPDIR", temp)
        .env("TEMP", temp)
        .stdin(process::Stdio::piped())
        .stdout(process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut bytes = [0; 4];
    parent
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    let pid = u32::from_be_bytes(bytes);
    assert!(pid > 0 && pid != parent.id());
    let exit_parent = move || {
        parent.stdin.take().unwrap().write_all(&[1]).unwrap();
        assert!(parent.wait().unwrap().success());
    };
    assert_retired(pid, exit_parent);
}

#[cfg(unix)]
fn assert_retired(pid: u32, exit_parent: impl FnOnce()) {
    let pid = libc::pid_t::try_from(pid).unwrap();
    // SAFETY: Signal zero checks only the existence of the reported child.
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    exit_parent();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        #[cfg(target_os = "linux")]
        {
            let mut status = 0;
            // SAFETY: The subreaper waits only for the reported PID with a valid status buffer.
            let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if result == pid {
                assert!(libc::WIFSIGNALED(status));
                assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
                return;
            }
            assert_eq!(result, 0);
        }
        #[cfg(target_os = "macos")]
        {
            // SAFETY: Signal zero checks for disappearance without delivering a signal.
            if unsafe { libc::kill(pid, 0) } == -1 {
                assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "active evaluator survived parent exit"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn assert_retired(pid: u32, exit_parent: impl FnOnce()) {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: The synchronization handle is checked before taking ownership and kept live for both waits.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        assert!(!handle.is_null(), "{}", io::Error::last_os_error());
        let child = OwnedHandle::from_raw_handle(handle);
        assert_eq!(WaitForSingleObject(child.as_raw_handle(), 0), WAIT_TIMEOUT);
        exit_parent();
        assert_eq!(
            WaitForSingleObject(child.as_raw_handle(), 5000),
            WAIT_OBJECT_0
        );
    }
}

fn start() -> Box<dyn EvaluatorPass> {
    open(
        Profile::EmitOnly,
        Instant::now() + Duration::from_secs(3),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap()
}
fn begin(mode: &str) -> Command {
    Command::Begin {
        input: Box::new(PassInput::EmitOnly {
            source: mode.into(),
        }),
    }
}
fn driver() {
    assert!(std::env::var_os("GARCON_TEST_EVALUATOR_PARENT").is_some());
    let cancelled = Arc::new(AtomicBool::new(false));
    let token = cancelled.clone();
    let cancel = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        token.store(true, Ordering::Release);
    });
    assert_eq!(
        open(
            Profile::Inspect,
            Instant::now() + Duration::from_secs(3),
            cancelled
        )
        .err(),
        Some(PassFailure::Cancelled)
    );
    cancel.join().unwrap();
    assert_eq!(
        open(
            Profile::Inspect,
            Instant::now() + Duration::from_millis(500),
            Arc::new(AtomicBool::new(false))
        )
        .err(),
        Some(PassFailure::DeadlineExceeded)
    );
    assert!(!probe_with_cancel(Arc::new(AtomicBool::new(true))));
    assert!(probe());
    for length in [256, 257, 512, 513] {
        let file = format!("{}é.py", "a".repeat(length - 5));
        assert_eq!(file.len(), length);
        let mut pass = start();
        let result = pass.advance(begin(&file));
        if length > 512 {
            assert_eq!(result, Err(PassFailure::Protocol));
        } else {
            assert!(matches!(result, Ok(Event::Failed { diagnostic })
                if diagnostic.code == DiagnosticCode::Syntax
                    && diagnostic.file == file
                    && diagnostic.detail.is_none()
                    && diagnostic.message == "Python evaluation failed (Syntax)"));
            pass.close().unwrap();
        }
    }
    for mode in [
        "oversize",
        "nonce",
        "revision",
        "sequence",
        "phase",
        "diagnostic",
        "detail",
    ] {
        assert_eq!(
            start().advance(begin(mode)),
            Err(PassFailure::Protocol),
            "{mode}"
        );
    }
    assert_eq!(
        start().advance(begin("memory")),
        Err(PassFailure::MemoryLimit)
    );
    for mode in ["mid_crash", "abort"] {
        assert_eq!(
            start().advance(begin(mode)),
            Err(PassFailure::Crash),
            "{mode}"
        );
    }
    #[cfg(unix)]
    assert_eq!(start().advance(begin("broken_pipe")), Err(PassFailure::Io));
    for mode in ["crash", "extra", "ok"] {
        let mut pass = start();
        assert!(matches!(
            pass.advance(begin(mode)),
            Ok(Event::Finished { .. })
        ));
        assert_eq!(
            pass.close(),
            match mode {
                "crash" => Err(PassFailure::Crash),
                "extra" => Err(PassFailure::Protocol),
                _ => Ok(()),
            }
        );
    }
    let mut repeated = start();
    assert!(matches!(
        repeated.advance(begin("repeat")),
        Ok(Event::Call { .. })
    ));
    assert_eq!(
        repeated.advance(Command::Reply {
            call: 1,
            value: HostValue::Ack {}
        }),
        Err(PassFailure::Protocol)
    );
    #[cfg(unix)]
    {
        let token = Arc::new(AtomicBool::new(false));
        let mut pass = open(
            Profile::EmitOnly,
            Instant::now() + Duration::from_secs(3),
            token.clone(),
        )
        .unwrap();
        assert!(matches!(
            pass.advance(begin("stall_after_eof")),
            Ok(Event::Finished { .. })
        ));
        let cancel = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            token.store(true, Ordering::Release);
        });
        assert_eq!(pass.close(), Err(PassFailure::Cancelled));
        cancel.join().unwrap();
    }
    let mut no_eof = open(
        Profile::EmitOnly,
        Instant::now() + Duration::from_secs(3),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert!(matches!(
        no_eof.advance(begin("no_eof")),
        Ok(Event::Finished { .. })
    ));
    assert_eq!(no_eof.close(), Err(PassFailure::DeadlineExceeded));
    let token = Arc::new(AtomicBool::new(false));
    let mut pass = open(
        Profile::EmitOnly,
        Instant::now() + Duration::from_secs(3),
        token.clone(),
    )
    .unwrap();
    let cancel = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        token.store(true, Ordering::Release);
    });
    assert_eq!(pass.advance(begin("stall")), Err(PassFailure::Cancelled));
    cancel.join().unwrap();
    let mut pass = open(
        Profile::Interactive,
        Instant::now() + Duration::from_secs(3),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert_eq!(
        pass.advance(Command::Begin {
            input: Box::new(PassInput::Interactive {
                answered: 0,
                libraries: vec![],
                source: "a".repeat(2 << 20),
                args: Default::default(),
                chat_data: None
            })
        }),
        Err(PassFailure::DeadlineExceeded)
    );
    for _ in 0..8 {
        drop(start());
    }
    #[cfg(unix)]
    {
        assert_eq!(
            // SAFETY: No child status is requested and the call is nonblocking.
            unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }
}
#[cfg(unix)]
fn stall_without_stdout() -> ! {
    // SAFETY: This probe never accesses stdout again or returns to Rust cleanup.
    unsafe {
        libc::close(libc::STDOUT_FILENO);
    }
    stall()
}
fn stall() -> ! {
    loop {
        std::hint::spin_loop()
    }
}
fn worker(exe: &Path, mode: &str) {
    let dir = exe.parent().unwrap();
    let port = dir
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let control = mode == "control";
    if !control {
        confine().unwrap();
    }
    assert_eq!(
        std::env::var_os("GARCON_TEST_EVALUATOR_PARENT").is_some(),
        control
    );
    assert_eq!(fs::read(dir.join("sentinel")).is_ok(), control);
    assert_eq!(TcpStream::connect(("127.0.0.1", port)).is_ok(), control);
    if control {
        return;
    }
    #[cfg(unix)]
    {
        // SAFETY: An anonymous mapping is requested without a fixed address and never dereferenced.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                512 << 20,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_eq!(mapping, libc::MAP_FAILED);
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: fork is denied under the production filter. Exit immediately if unexpectedly permitted.
        unsafe {
            match libc::fork() {
                -1 => (),
                0 => libc::_exit(1),
                _ => panic!(),
            }
        }
    }
    if mode == "startup" {
        return;
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0; HEADER_LEN];
    input.read_exact(&mut header).unwrap();
    if header[36] == Profile::Inspect as u8 {
        stall()
    }
    output.write_all(&header).unwrap();
    output.flush().unwrap();
    if header[36] == Profile::Interactive as u8 {
        let mut prefix = [0; 4];
        input.read_exact(&mut prefix).unwrap();
        if u32::from_be_bytes(prefix) > FRAME_LIMIT as u32 {
            stall()
        }
        return respond(&mut input, &mut output, prefix, "ok");
    }
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix).unwrap();
    respond(&mut input, &mut output, prefix, "ok")
}
fn respond(input: &mut impl Read, output: &mut impl Write, prefix: [u8; 4], previous: &str) {
    let mut bytes = vec![0; u32::from_be_bytes(prefix) as usize];
    input.read_exact(&mut bytes).unwrap();
    let packet: Packet<Command> = decode(&bytes, FRAME_LIMIT).unwrap();
    let end = matches!(packet.body, Command::End {});
    let mode = match packet.body {
        Command::Begin { input } => match *input {
            PassInput::EmitOnly { source } => source,
            _ => panic!(),
        },
        Command::End {} | Command::Reply { .. } => previous.to_string(),
        _ => panic!(),
    };
    let mut reply = Packet {
        pass_id: packet.pass_id,
        revision: REVISION,
        sequence: packet.sequence,
        body: if end {
            Event::Closed {}
        } else {
            Event::Finished {
                output: Box::new(PassOutput::EmitOnly {}),
            }
        },
    };
    match mode.as_str() {
        "repeat" | "active" => {
            reply.body = Event::Call {
                request: Box::new(ProposedCall {
                    call: 1,
                    file: "main.py".into(),
                    line: 1,
                    column: 1,
                    receiver: None,
                    method: Method::Emit {},
                    args: vec![Argument::Data {
                        value: process::id().into(),
                    }],
                }),
            }
        }
        "stall" => stall(),
        "memory" => process::exit(65),
        "mid_crash" => process::exit(3),
        "abort" => process::abort(),
        #[cfg(unix)]
        "broken_pipe" => stall_without_stdout(),
        "oversize" => {
            output.write_all(&u32::MAX.to_be_bytes()).unwrap();
            output.flush().unwrap();
            stall()
        }
        "revision" => reply.revision += 1,
        "nonce" => reply.pass_id.clear(),
        "sequence" => reply.sequence += 1,
        "phase" => reply.body = Event::Closed {},
        file if !end && (file == "diagnostic" || file == "detail" || file.ends_with(".py")) => {
            reply.body = Event::Failed {
                diagnostic: EvalDiagnostic {
                    code: DiagnosticCode::Syntax,
                    file: if file == "detail" {
                        "main.py".into()
                    } else {
                        file.into()
                    },
                    line: 1,
                    column: 1,
                    message: if file == "diagnostic" {
                        "bad\ntext"
                    } else {
                        "syntax error"
                    }
                    .into(),
                    detail: (file == "detail").then(|| ScriptFailureDetail::ValueType {
                        name: "bad name\n".into(),
                        key: false,
                    }),
                },
            }
        }
        _ => (),
    }
    let bytes = encode(&reply, FRAME_LIMIT).unwrap();
    output
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .unwrap();
    for part in bytes.chunks(7) {
        output.write_all(part).unwrap();
        output.flush().unwrap();
    }
    if mode == "active" {
        stall()
    }
    if end {
        #[cfg(unix)]
        if mode == "stall_after_eof" {
            stall_without_stdout()
        }
        if mode == "no_eof" {
            stall()
        }
        if mode == "crash" {
            process::exit(3)
        }
        if mode == "extra" {
            output.write_all(b"x").unwrap();
            output.flush().unwrap();
        }
    } else if mode.ends_with(".py")
        || matches!(
            mode.as_str(),
            "crash" | "extra" | "ok" | "repeat" | "no_eof" | "stall_after_eof"
        )
    {
        let mut prefix = [0; 4];
        input.read_exact(&mut prefix).unwrap();
        respond(input, output, prefix, &mode)
    }
}
