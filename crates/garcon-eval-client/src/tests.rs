use super::platform;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

#[test]
fn native_worker_startup() {
    let executable = env::current_exe().unwrap();
    let worker = format!("garcon-monty-worker{}", env::consts::EXE_SUFFIX);
    if executable.file_name().unwrap() == worker.as_str() {
        let mut output = io::stdout().lock();
        writeln!(output, "worker entered").unwrap();
        if let Err(error) = platform::confine() {
            writeln!(output, "worker confinement failed: {error:?}").unwrap();
            process::exit(1);
        }
        writeln!(output, "worker confined").unwrap();
        process::exit(0);
    }
    #[cfg(unix)]
    platform::tests::assert_missing_either_pipe_reaps_the_child_before_returning();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(worker);
    fs::copy(&executable, &path).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let mut process = platform::spawn(&path, empty.path()).expect("native worker launch failed");
    drop(process.input);
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = process.child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = process.child.kill();
            process.child.wait().unwrap();
            panic!("native worker startup timed out");
        }
        thread::sleep(Duration::from_millis(10));
    };
    let mut output = String::new();
    process.output.read_to_string(&mut output).unwrap();
    assert!(status.success(), "worker exited with {status:?}: {output}");
    assert!(output.contains("worker confined"), "{output}");
}
