use std::{os::unix::process::ExitStatusExt, path::Path, time::Duration};

use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::host::AgentEnvironmentReader;
use garcon_js::ManualClock;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    task::LocalSet,
    time::timeout,
};

use super::*;

struct Binary(String);

impl AgentEnvironmentReader for Binary {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "AMP_BINARY").then(|| self.0.clone()))
    }
}

fn make_runtime(path: &Path) -> AmpCliRuntime {
    let host = conformance_host("amp", path).unwrap();
    let binary = path.join("amp.ts");
    garcon_cases::fixtures::write_executable(
        &binary,
        include_bytes!("../../tests/fixtures/amp.ts"),
        0o700,
    )
    .unwrap();
    AmpCliRuntime::new(
        Rc::new(crate::config::create_amp_config(Rc::new(Binary(
            binary.to_str().unwrap().to_owned(),
        )))),
        host.logger,
        Rc::new(ManualClock::new(0)),
        TerminationTimings {
            term_ms: 1_000,
            kill_ms: 100,
        },
    )
}

#[tokio::test]
async fn escalates_retains_unconfirmed_admission_and_recovers_on_late_exit() {
    LocalSet::new().run_until(timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let runtime = make_runtime(root.path());
        let mut child = Command::new("bun")
            .args(["-e", "process.on('SIGTERM', () => console.log('term')); console.log('ready'); setInterval(() => {}, 1000)"])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("ready"));
        let (observe, exited) = watch::channel(None);
        let process = Rc::new(AmpChild { pid: child.id(), exited });
        let session = runtime.session("T-00000000-0000-4000-8000-000000000001", "synthetic-chat");
        let operation = AgentRuntimeOperation {
            run_id: "prior".into(),
            publish: Rc::new(|_| {}),
        };
        let turn = runtime.turn(&session.id, operation.clone());
        turn.process.replace(Some(process));
        session.active.replace(Some(turn.clone()));
        session.sources.borrow_mut().push(turn.clone());
        runtime.0.sessions.borrow_mut().insert(session.id.clone(), session.clone());

        let resume = || AmpResumeRequest {
            agent_session_id: session.id.clone(),
            start: AmpStartRequest {
                command: "fence-next".into(),
                on_session_activated: None,
                execution: AmpExecutionRequest {
                    chat_id: session.chat_id.clone(),
                    project_path: root.path().to_str().unwrap().into(),
                    model: String::new(),
                    permission_mode: PermissionMode::Default,
                    attachments: Vec::new(),
                    admission: None,
                    operation: operation.clone(),
                },
            },
        };
        assert!(!runtime.abort(&session.id).await.unwrap());
        let status = child.wait().await.unwrap();
        assert_eq!(status.signal(), Some(9));
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("term"));
        assert_eq!(output.next_line().await.unwrap(), None);
        assert_eq!(runtime.running_sessions().len(), 1);
        let error = runtime.run_turn(resume()).await.unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        assert!(!runtime.abort(&session.id).await.unwrap());

        observe.send_replace(Some(exit_code(status)));
        turn.completed.cancelled().await;
        assert!(runtime.running_sessions().is_empty());
        runtime.run_turn(resume()).await.unwrap();
        assert!(root.path().join("next-ready").exists());
    })).await.unwrap();
}
