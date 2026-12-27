#[cfg(target_os = "linux")]
use garcon_eval_client::WORKER_ARG;
use garcon_eval_client::{install_host, open, probe};
use garcon_eval_protocol::*;
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

fn begin() -> Command {
    Command::Begin {
        input: Box::new(PassInput::Interactive {
            answered: 0,
            libraries: vec![],
            source: "return 6 * 7".into(),
            args: decode(b"{}", BEGIN_LIMIT).unwrap(),
            chat_data: None,
        }),
    }
}

fn pressure() -> Command {
    Command::Begin {
        input: Box::new(PassInput::Interactive {
            answered: 0,
            libraries: vec![],
            source: "return 1".into(),
            args: vec![0; 3_900_000].into(),
            chat_data: None,
        }),
    }
}

fn step(command: Command) -> Result<Event, PassFailure> {
    let mut pass = open(
        Profile::Interactive,
        Instant::now() + Duration::from_secs(15),
        Arc::new(AtomicBool::new(false)),
    )?;
    let event = pass.advance(command)?;
    pass.close()?;
    Ok(event)
}

fn assert_reaped() {
    #[cfg(target_os = "linux")]
    linux::assert_no_children(std::path::Path::new("/proc/self/task"), |path| {
        std::fs::read_to_string(path)
    });
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{fs, io, path::Path, thread};

    pub(super) fn assert_no_children(
        tasks: &Path,
        mut read: impl FnMut(&Path) -> io::Result<String>,
    ) {
        const MAX_SCANS: usize = 256;
        'scan: for attempt in 1..=MAX_SCANS {
            let scan = format!("scan {attempt}/{MAX_SCANS}");
            let entries = fs::read_dir(tasks)
                .unwrap_or_else(|error| panic!("{scan} opening {}: {error}", tasks.display()));
            let mut count = 0;
            for entry in entries {
                let task = entry.unwrap_or_else(|error| {
                    panic!("{scan} iterating {}: {error}", tasks.display())
                });
                count += 1;
                let path = task.path().join("children");
                let children = match read(&path) {
                    Ok(children) => children,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        assert!(
                            attempt < MAX_SCANS,
                            "{scan} exhausted at {}: {error}",
                            path.display()
                        );
                        continue 'scan;
                    }
                    Err(error) => panic!("{scan} reading {}: {error:?}", path.display()),
                };
                assert!(
                    children.trim().is_empty(),
                    "{scan} {} unreaped worker: {children}",
                    path.display()
                );
            }
            assert!(count > 0, "{scan} empty task directory {}", tasks.display());
            return;
        }
    }

    #[test]
    #[should_panic(expected = "scan 1/256 empty task directory")]
    fn empty_task_directory_fails() {
        let tasks = tempfile::tempdir().unwrap();
        assert_no_children(tasks.path(), |path| fs::read_to_string(path));
    }

    #[test]
    #[should_panic(expected = "scan 256/256 exhausted at ")]
    fn persistent_disappearance_exhausts_the_scan_limit() {
        let tasks = tempfile::tempdir().unwrap();
        fs::create_dir(tasks.path().join("1")).unwrap();
        assert_no_children(tasks.path(), |path| fs::read_to_string(path));
    }

    #[test]
    #[should_panic(expected = "PermissionDenied")]
    fn permission_error_fails_on_the_first_read() {
        let tasks = tempfile::tempdir().unwrap();
        fs::create_dir(tasks.path().join("1")).unwrap();
        let mut attempted = false;
        assert_no_children(tasks.path(), |_| {
            assert!(!attempted, "unexpected retry");
            attempted = true;
            Err(io::ErrorKind::PermissionDenied.into())
        });
    }

    #[test]
    fn vanished_task_restarts_the_directory_scan() {
        let tasks = tempfile::tempdir().unwrap();
        let gone = tasks.path().join("1");
        let live = tasks.path().join("2");
        fs::create_dir(&gone).unwrap();
        fs::write(gone.join("children"), "").unwrap();
        let mut visited_live = false;
        assert_no_children(tasks.path(), |path| {
            if path == gone.join("children") {
                fs::remove_dir_all(&gone).unwrap();
                fs::create_dir(&live).unwrap();
                fs::write(live.join("children"), "").unwrap();
            } else {
                assert_eq!(path, live.join("children"));
                visited_live = true;
            }
            fs::read_to_string(path)
        });
        assert!(visited_live);
    }

    #[test]
    #[should_panic(expected = "unreaped worker: 1234")]
    fn live_task_with_an_unreaped_child_fails() {
        let tasks = tempfile::tempdir().unwrap();
        let live = tasks.path().join("1");
        fs::create_dir(&live).unwrap();
        fs::write(live.join("children"), "1234 ").unwrap();
        assert_no_children(tasks.path(), |path| fs::read_to_string(path));
    }

    fn two_tasks() -> tempfile::TempDir {
        let tasks = tempfile::tempdir().unwrap();
        for id in ["1", "2"] {
            fs::create_dir(tasks.path().join(id)).unwrap();
        }
        tasks
    }

    #[test]
    #[should_panic(expected = "unreaped worker: 4567")]
    fn rescan_detects_a_child_on_the_previously_checked_task() {
        let tasks = two_tasks();
        let mut survivor = None;
        let mut reads = 0;
        assert_no_children(tasks.path(), |path| {
            reads += 1;
            match reads {
                1 => {
                    survivor = Some(path.to_owned());
                    Ok(String::new())
                }
                2 => {
                    fs::remove_dir(path.parent().unwrap()).unwrap();
                    fs::write(survivor.as_ref().unwrap(), "4567 ").unwrap();
                    fs::read_to_string(path)
                }
                3 => {
                    assert_eq!(Some(path), survivor.as_deref());
                    fs::read_to_string(path)
                }
                _ => panic!("unexpected retry"),
            }
        });
    }

    #[test]
    #[should_panic(expected = "unreaped worker: 5678")]
    fn observed_child_fails_before_reading_another_task() {
        let tasks = two_tasks();
        let mut first = true;
        assert_no_children(tasks.path(), |_| {
            assert!(first, "continued after observing a child");
            first = false;
            Ok("5678 ".into())
        });
    }

    fn run_isolated(test: &str) -> bool {
        const KEY: &str = "GARCON_ISOLATED_TASK_SCAN";
        if std::env::var(KEY).as_deref() == Ok(test) {
            return false;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env(KEY, test)
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "{output:?}"
        );
        true
    }

    #[test]
    fn live_child_is_detected_then_reaped() {
        if run_isolated("linux::live_child_is_detected_then_reaped") {
            return;
        }
        let mut child = std::process::Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let result = std::panic::catch_unwind(super::assert_reaped);
        let killed = child.kill();
        child.wait().unwrap();
        killed.unwrap();
        super::assert_reaped();
        let failure = result.unwrap_err().downcast::<String>().unwrap();
        assert!(
            failure.contains("/proc/self/task/")
                && failure
                    .trim_end()
                    .ends_with(&format!("/children unreaped worker: {pid}")),
            "{failure}"
        );
    }

    #[test]
    fn concurrent_thread_exits_allow_a_complete_proc_scan() {
        if run_isolated("linux::concurrent_thread_exits_allow_a_complete_proc_scan") {
            return;
        }
        thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..128 {
                    thread::spawn(|| {}).join().unwrap();
                }
            });
            for _ in 0..128 {
                super::assert_reaped();
            }
        });
    }
}

fn assert_result() {
    let Event::Finished { output } = step(begin()).unwrap() else {
        panic!("worker did not finish the packaged step");
    };
    assert!(matches!(*output, PassOutput::Interactive { silent: false, value, .. } if value == 42));
    assert_reaped();
}

#[cfg(target_os = "linux")]
fn assert_allocator_exit(host: &std::path::Path) {
    use std::io::{Read, Write};
    use std::process::{self, Stdio};
    let mut child = process::Command::new(host)
        .arg(WORKER_ARG)
        .env_clear()
        .env("EVAL_PARENT", process::id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let id = "0123456789abcdef0123456789abcdef";
    let hello = header(Profile::Interactive, id);
    input.write_all(&hello).unwrap();
    let mut echo = [0; HEADER_LEN];
    output.read_exact(&mut echo).unwrap();
    assert_eq!(echo, hello);
    let payload = encode(
        &Packet {
            revision: REVISION,
            pass_id: id.into(),
            sequence: 1,
            body: pressure(),
        },
        BEGIN_LIMIT,
    )
    .unwrap();
    input
        .write_all(&u32::try_from(payload.len()).unwrap().to_be_bytes())
        .unwrap();
    input.write_all(&payload).unwrap();
    drop(input);
    assert_eq!(output.read(&mut [0]).unwrap(), 0);
    assert_eq!(child.wait().unwrap().code(), Some(65));
    assert_reaped();
}

#[test]
#[ignore = "requires PACKAGED_WORKER pointing to a packaged host"]
fn packaged_worker() {
    let host = std::fs::canonicalize(std::env::var_os("PACKAGED_WORKER").unwrap()).unwrap();
    install_host(&host).unwrap();
    assert!(probe());
    assert_result();
    #[cfg(target_os = "linux")]
    assert_allocator_exit(&host);
    assert_eq!(step(pressure()), Err(PassFailure::MemoryLimit));
    assert_reaped();
    assert_result();
}
