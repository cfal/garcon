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
            libraries: vec![],
            source: "return 6 * 7".into(),
            args: decode(b"{}", BEGIN_LIMIT).unwrap(),
            persist: None,
        }),
    }
}

fn pressure() -> Command {
    Command::Begin {
        input: Box::new(PassInput::Interactive {
            libraries: vec![],
            source: "return 1".into(),
            args: vec![0; 350_000].into(),
            persist: None,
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
    for thread in std::fs::read_dir("/proc/self/task").unwrap() {
        let children = thread.unwrap().path().join("children");
        let children = std::fs::read_to_string(children).unwrap();
        assert!(children.trim().is_empty(), "unreaped worker: {children}");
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
