use std::path::PathBuf;

use tokio::{
    io::AsyncWriteExt,
    net::{UnixListener, UnixStream},
    task::{JoinHandle, LocalSet},
    time::{Instant, timeout},
};

use super::*;
use crate::instance_lifecycle::{OpenCodeTermination, close_open_code_instance};

const LIMIT: Duration = Duration::from_secs(10);
const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/oracles/server-process-group.ts"
);

struct Fixture {
    _directory: tempfile::TempDir,
    executable: PathBuf,
    listener: UnixListener,
}

impl Fixture {
    fn new(mode: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("opencode");
        let socket = directory.path().join("peer.sock");
        let fixture = FIXTURE.replace('\'', "'\\''");
        garcon_cases::fixtures::write_executable(
            &executable,
            format!("#!/bin/sh\nexec bun '{fixture}' \"${{0%/*}}/peer.sock\" {mode} \"$@\"\n"),
            0o700,
        )
        .unwrap();
        let listener = UnixListener::bind(socket).unwrap();
        Self {
            _directory: directory,
            executable,
            listener,
        }
    }

    fn start(&self) -> JoinHandle<ExecutorResult<Rc<OpenCodeInstance>>> {
        let executable = self.executable.clone();
        spawn_local(async move {
            create_open_code_instance_at(
                executable.as_os_str(),
                AbortSignal::new(),
                Default::default(),
                &TaskTracker::new(),
                SessionIdentityPlugin::default(),
            )
            .await
        })
    }

    async fn peer(&self, tag: u8) -> UnixStream {
        let (mut peer, _) = self.listener.accept().await.unwrap();
        assert_eq!(peer.read_u8().await.unwrap(), tag);
        peer
    }
}

fn termination(instance: &OpenCodeInstance) -> OpenCodeTermination {
    instance
        .server
        .as_ref()
        .unwrap()
        .termination
        .clone()
        .unwrap()
}

async fn assert_swept(mut peer: UnixStream) {
    let mut byte = [0];
    assert_eq!(
        peer.read(&mut byte).await.unwrap(),
        0,
        "group member sent {byte:?}"
    );
}

async fn assert_responsive(peer: &mut UnixStream) {
    peer.write_u8(b'!').await.unwrap();
    assert_eq!(peer.read_u8().await.unwrap(), b'!');
}

#[tokio::test]
async fn startup_refusal_and_early_exit_sweep_the_group() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            for (command, message) in [
                (b'R', "Failed to parse OpenCode server URL"),
                (b'X', "OpenCode server exited before startup with code 9"),
            ] {
                let fixture = Fixture::new("not-ready");
                let startup = fixture.start();
                let member = fixture.peer(b'G').await;
                let mut leader = fixture.peer(b'L').await;
                leader.write_u8(command).await.unwrap();
                let error = startup.await.unwrap().err().expect("startup must fail");
                assert!(error.to_string().starts_with(message), "{error}");
                assert_swept(member).await;
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn normal_stop_sweeps_the_group_but_leaves_detached_helpers() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new("ready-detached");
            let startup = fixture.start();
            let member = fixture.peer(b'G').await;
            let mut detached = fixture.peer(b'D').await;
            let _leader = fixture.peer(b'L').await;
            let instance = startup.await.unwrap().unwrap();
            close_open_code_instance(&instance);
            assert!(matches!(
                termination(&instance).await,
                OpenCodeServerTermination::Exit {
                    code: Some(8),
                    signal: None
                }
            ));
            assert_swept(member).await;
            assert_responsive(&mut detached).await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn uncooperative_leader_gets_term_before_group_kill() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new("term-held");
            let startup = fixture.start();
            let member = fixture.peer(b'G').await;
            let mut leader = fixture.peer(b'L').await;
            let instance = startup.await.unwrap().unwrap();
            let closing = Instant::now();
            close_open_code_instance(&instance);
            assert_eq!(leader.read_u8().await.unwrap(), b'T');
            assert!(matches!(
                termination(&instance).await,
                OpenCodeServerTermination::Exit { code: None, signal: Some(signal) }
                    if signal == "SIGKILL"
            ));
            assert!(closing.elapsed() >= PROCESS_STOP_GRACE);
            assert_swept(member).await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_retired_process_group_cannot_sweep_the_replacement() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let old = Fixture::new("ready");
            let startup = old.start();
            let member = old.peer(b'G').await;
            let mut leader = old.peer(b'L').await;
            let old_instance = startup.await.unwrap().unwrap();

            let replacement = Fixture::new("ready");
            let startup = replacement.start();
            let mut replacement_member = replacement.peer(b'G').await;
            let _replacement_leader = replacement.peer(b'L').await;
            let replacement_instance = startup.await.unwrap().unwrap();

            leader.write_u8(b'K').await.unwrap();
            assert!(matches!(
                termination(&old_instance).await,
                OpenCodeServerTermination::Exit { code: None, signal: Some(signal) }
                    if signal == "SIGKILL"
            ));
            assert_swept(member).await;
            close_open_code_instance(&old_instance);
            assert_responsive(&mut replacement_member).await;
            close_open_code_instance(&replacement_instance);
            assert!(matches!(
                termination(&replacement_instance).await,
                OpenCodeServerTermination::Exit {
                    code: Some(8),
                    signal: None
                }
            ));
            assert_swept(replacement_member).await;
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn an_abandoned_observer_sweeps_its_group() {
    LocalSet::new()
        .run_until(timeout(LIMIT, async {
            let fixture = Fixture::new("ready");
            let _fault = test_fault::arm_once("opencode.server.observe");
            let startup = fixture.start();
            let member = fixture.peer(b'G').await;
            let _leader = fixture.peer(b'L').await;
            let instance = startup.await.unwrap().unwrap();
            let OpenCodeServerTermination::Error(error) = termination(&instance).await else {
                panic!("expected the contained observer panic");
            };
            assert!(crate::errors::error_of::<ContainedPanic>(&error).is_some());
            assert_swept(member).await;
        }))
        .await
        .unwrap();
}
