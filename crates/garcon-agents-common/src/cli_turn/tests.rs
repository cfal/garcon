use std::{
    cell::{Cell, RefCell},
    future::Future,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::Stdio,
    rc::Rc,
    time::Duration,
};

use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{ChatMessage, ThinkingMessage},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::ManualClock;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::watch,
    task::{LocalSet, spawn_local},
    time::{sleep, timeout},
};

use super::{
    CliTurnProtocol, TurnEnd,
    request::{
        CliExecutionRequest, CliResumeRequest, CliStartRequest, CliStartedSession,
        OnSessionActivated,
    },
    runtime::{CliSession, CliTurn, CliTurnRuntime, PendingStart},
};
use crate::{
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, runtime_event_type,
    },
    lifecycle::{
        command_runner::{
            CommandChild, CommandDiagnostics, CommandStdin, exit_code, spawn_command,
        },
        process_exit_fence::{DEFAULT_TIMINGS, TerminationTimings},
        process_group::ProcessGroupChild,
    },
};
use garcon_test_doubles::RecordingLogger;

const ID: &str = "synthetic-session";
const CHAT: &str = "synthetic-chat";
const DIAGNOSTICS: CommandDiagnostics = CommandDiagnostics {
    provider: "Scripted",
    stdout_site: "scripted.read_stdout",
    abandoned_reader_site: "scripted.abandoned_reader",
    termination_site: "scripted.termination",
};

#[derive(Default)]
struct Scripted {
    ends: RefCell<Vec<String>>,
}

type Runtime = CliTurnRuntime<Scripted>;

impl CliTurnProtocol for Scripted {
    type Turn = ();

    const DIAGNOSTICS: &'static CommandDiagnostics = &DIAGNOSTICS;
    const MISSING_STDOUT: &'static str = "Scripted process stdout is unavailable";

    async fn start_session(
        runtime: &Runtime,
        request: CliStartRequest,
    ) -> ExecutorResult<CliStartedSession> {
        let execution = &request.execution;
        let id = format!("{}-session", execution.chat_id);
        let session = runtime.new_session(&id, &execution.chat_id);
        let turn = runtime.new_turn(execution.operation.clone(), (), None);
        session.activate(turn.clone());
        runtime.insert_session(id.clone(), session.clone());
        launch(runtime, &session, &turn, &request).await?;
        runtime.retire_superseded(&session);
        Ok(CliStartedSession {
            agent_session_id: id,
            native_path: None,
        })
    }

    async fn run_turn(runtime: &Runtime, request: CliResumeRequest) -> ExecutorResult<()> {
        let id = &request.agent_session_id;
        let execution = &request.start.execution;
        runtime
            .exits()
            .wait(id, execution.admission.as_deref())
            .await?;
        runtime.exits().assert_clear(id)?;
        runtime.check_resumable(id, &execution.chat_id)?;
        let session = runtime.session(id).unwrap_or_else(|| {
            let session = runtime.new_session(id, &execution.chat_id);
            runtime.insert_session(id.clone(), session.clone());
            session
        });
        let turn = runtime.new_turn(execution.operation.clone(), (), None);
        session.activate(turn.clone());
        launch(runtime, &session, &turn, &request.start).await?;
        turn.completed().await;
        Ok(())
    }

    async fn route(
        runtime: &Runtime,
        session: &Rc<CliSession<Self>>,
        turn: &Rc<CliTurn<Self>>,
        frame: &Value,
    ) -> ExecutorResult<()> {
        if turn.is_source_retired() {
            return Ok(());
        }
        match frame["type"].as_str() {
            Some("row") => runtime.publish_rows(
                session,
                turn,
                [ChatMessage::Thinking(ThinkingMessage {
                    timestamp: "2000-01-01T00:00:00.000Z".to_owned(),
                    content: frame["text"].as_str().unwrap_or_default().to_owned(),
                })],
            ),
            Some("end") => {
                runtime.end_turn(
                    session,
                    turn,
                    ProviderRunOutcome::Finished {
                        final_response: None,
                    },
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn exited_before_end(code: i32) -> String {
        format!("Scripted process exited before end (code {code})")
    }

    fn turn_ended(runtime: &Runtime, _turn: &CliTurn<Self>, end: TurnEnd<'_>) {
        let end = match end {
            TurnEnd::Completed => "completed".to_owned(),
            TurnEnd::Failed(message) => format!("failed: {message}"),
            TurnEnd::Aborted => "aborted".to_owned(),
            TurnEnd::Retired => "retired".to_owned(),
            TurnEnd::SourceRetired => "source retired".to_owned(),
            TurnEnd::ReaderFailed(message) => format!("reader failed: {message}"),
            TurnEnd::ProcessExited(code) => format!("exited {code}"),
        };
        runtime.protocol().ends.borrow_mut().push(end);
    }
}

async fn launch(
    runtime: &Runtime,
    session: &Rc<CliSession<Scripted>>,
    turn: &Rc<CliTurn<Scripted>>,
    request: &CliStartRequest,
) -> ExecutorResult<()> {
    request.execution.mark_started().await?;
    let path = std::env::var_os("PATH");
    let mut child = spawn_command("sh", path.as_deref(), CommandStdin::Piped, |command| {
        command
            .args(["-c", &request.command])
            .current_dir(&request.execution.project_path);
    })
    .await?;
    drop(child.take_stdin());
    runtime.spawn_turn(session, turn, child)?;
    Ok(())
}

fn runtime(timings: TerminationTimings) -> Runtime {
    CliTurnRuntime::new(
        Scripted::default(),
        Rc::new(RecordingLogger::default()),
        Rc::new(ManualClock::new(0)),
        timings,
    )
}

fn operation(run_id: &str, publish: Rc<dyn Fn(AgentRuntimeEvent)>) -> AgentRuntimeOperation {
    AgentRuntimeOperation {
        run_id: run_id.to_owned(),
        publish,
    }
}

fn recorder(events: &Rc<RefCell<Vec<&'static str>>>) -> Rc<dyn Fn(AgentRuntimeEvent)> {
    let events = events.clone();
    Rc::new(move |event| events.borrow_mut().push(runtime_event_type(&event)))
}

fn request(
    root: &Path,
    chat_id: &str,
    command: &str,
    operation: AgentRuntimeOperation,
) -> CliStartRequest {
    CliStartRequest {
        execution: CliExecutionRequest {
            chat_id: chat_id.to_owned(),
            project_path: root.to_str().unwrap().to_owned(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            operation,
            admission: None,
        },
        command: command.to_owned(),
        attachments: Vec::new(),
        on_session_activated: None,
    }
}

fn active_turn(
    runtime: &Runtime,
    id: &str,
    process: Rc<CommandChild>,
    publish: Rc<dyn Fn(AgentRuntimeEvent)>,
) -> Rc<CliTurn<Scripted>> {
    let session = runtime.new_session(id, CHAT);
    let turn = runtime.new_turn(operation(id, publish), (), None);
    turn.attach_process(process);
    session.activate(turn.clone());
    session.sources.borrow_mut().push(turn.clone());
    runtime.insert_session(id.to_owned(), session);
    turn
}

fn lost_process() -> Rc<CommandChild> {
    let (_, exited) = watch::channel(None);
    Rc::new(CommandChild::with_exit_observer(None, exited))
}

async fn stubborn_child() -> (
    tokio::process::Child,
    tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) {
    let mut child = Command::new("bun")
        .args(["-e", "process.on('SIGTERM', () => console.log('term')); console.log('ready'); setInterval(() => {}, 1000)"])
        .stdout(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(output.next_line().await.unwrap().as_deref(), Some("ready"));
    (child, output)
}

async fn scenario(test: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), test))
        .await
        .unwrap();
}

#[tokio::test]
async fn escalates_retains_unconfirmed_admission_and_recovers_on_late_exit() {
    scenario(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = runtime(TerminationTimings {
            term_ms: 1_000,
            kill_ms: 100,
        });
        let (mut child, mut output) = stubborn_child().await;
        let (observe, exited) = watch::channel(None);
        let process = Rc::new(CommandChild::with_exit_observer(child.id(), exited));
        let turn = active_turn(&runtime, ID, process, Rc::new(|_| {}));
        let resume = || CliResumeRequest {
            agent_session_id: ID.to_owned(),
            start: request(
                root.path(),
                CHAT,
                r#"touch next-ready; echo '{"type":"end"}'"#,
                operation("next", Rc::new(|_| {})),
            ),
        };

        assert!(!runtime.abort(ID).await.unwrap());
        let status = child.wait().await.unwrap();
        assert_eq!(status.signal(), Some(9));
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("term"));
        assert_eq!(output.next_line().await.unwrap(), None);
        assert_eq!(runtime.running_sessions().len(), 1);
        let error = runtime.run_turn(resume()).await.unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        assert!(!runtime.abort(ID).await.unwrap());

        observe.send_replace(Some(exit_code(status)));
        turn.completed().await;
        assert!(runtime.running_sessions().is_empty());
        runtime.run_turn(resume()).await.unwrap();
        assert!(root.path().join("next-ready").exists());
    })
    .await;
}

#[tokio::test]
async fn a_retired_turn_releases_its_waiter_while_its_unconfirmed_exit_still_fences_the_session() {
    scenario(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = runtime(TerminationTimings {
            term_ms: 1_000,
            kill_ms: 100,
        });
        let (mut child, mut output) = stubborn_child().await;
        let (observe, exited) = watch::channel(None);
        let process = Rc::new(CommandChild::with_exit_observer(child.id(), exited));
        let retired_events = Rc::default();
        let turn = active_turn(&runtime, ID, process, recorder(&retired_events));
        let next_events = Rc::default();
        let resume = || CliResumeRequest {
            agent_session_id: ID.to_owned(),
            start: request(
                root.path(),
                CHAT,
                r#"touch next-ready; echo '{"type":"end"}'"#,
                operation("next", recorder(&next_events)),
            ),
        };
        let waiter = spawn_local({
            let turn = turn.clone();
            async move { turn.completed().await }
        });
        runtime.release_session(CHAT, Some(ID));
        let fenced = spawn_local({
            let runtime = runtime.clone();
            let request = resume();
            async move { runtime.run_turn(request).await }
        });
        let termination = turn.termination().unwrap();
        assert_eq!(termination.await, Ok(false));
        assert_eq!(child.wait().await.unwrap().signal(), Some(9));
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("term"));
        waiter.await.unwrap();

        let error = fenced.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        let error = runtime.run_turn(resume()).await.unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        assert!(!root.path().join("next-ready").exists());

        observe.send_replace(Some(137));
        while runtime.exits().assert_clear(ID).is_err() {
            tokio::task::yield_now().await;
        }
        runtime.run_turn(resume()).await.unwrap();
        assert!(root.path().join("next-ready").exists());
        assert!(retired_events.borrow().is_empty());
        assert_eq!(*next_events.borrow(), ["run-ended"]);
    })
    .await;
}

#[tokio::test]
async fn oversized_stdout_drains_accepted_frames_then_fails_and_reaps() {
    scenario(async {
        let runtime = runtime(DEFAULT_TIMINGS);
        let events = Rc::new(RefCell::new(Vec::new()));
        let session = runtime.new_session(ID, CHAT);
        let turn = runtime.new_turn(
            operation(
                "frame-limit",
                Rc::new({
                    let events = events.clone();
                    move |event| events.borrow_mut().push(event)
                }),
            ),
            (),
            None,
        );
        session.activate(turn.clone());
        let mut command = Command::new("cat"); command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .kill_on_drop(true); let mut child = ProcessGroupChild::spawn(command).await
        .unwrap();
        let _keep_child_alive = child.take_stdin().unwrap();
        let child = Rc::new(CommandChild::supervise(child, None));
        let frame = br#"{"type":"row","text":"at cap"}"#;
        let (mut stdout, read) = tokio::io::duplex(256);
        stdout.write_all(frame).await.unwrap();
        stdout.write_all(b"\n").await.unwrap();
        stdout.write_all(&vec![b'x'; frame.len() + 1]).await.unwrap();
        timeout(
            Duration::from_secs(5),
            runtime.read_stdout(session, turn.clone(), child.clone(), read, frame.len()),
        )
        .await
        .expect("the oversized frame was not refused");
        assert!(matches!(
            events.borrow().as_slice(),
            [
                AgentRuntimeEvent::Rows { .. },
                AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Failed { error: Some(detail) }, .. }
            ] if detail.code == "PROVIDER_FAILURE"
                && detail.message.as_deref() == Some("Scripted CLI emitted an oversized JSON frame")
        ));
        assert!(turn.is_completed());
        assert!(turn.is_source_retired());
        timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("the child was not reaped after its stdout overflowed")
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn strips_a_byte_order_mark_from_the_first_frame_only() {
    scenario(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = runtime(DEFAULT_TIMINGS);
        let events = Rc::default();
        runtime
            .run_turn(CliResumeRequest {
                agent_session_id: ID.to_owned(),
                start: request(
                    root.path(),
                    CHAT,
                    r#"printf '\357\273\277{"type":"row"}\n\357\273\277{"type":"row"}\n{"type":"end"}\n'"#,
                    operation("bom", recorder(&events)),
                ),
            })
            .await
            .unwrap();
        assert_eq!(*events.borrow(), ["rows", "run-ended"]);
    })
    .await;
}

#[tokio::test]
async fn shutdown_reports_lost_registered_retired_and_provisional_exit_observations() {
    scenario(async {
        let runtime = runtime(DEFAULT_TIMINGS);
        active_turn(&runtime, "retired", lost_process(), Rc::new(|_| {}));
        runtime.release_session(CHAT, Some("retired"));
        active_turn(&runtime, "current", lost_process(), Rc::new(|_| {}));
        let provisional = runtime.new_session("", CHAT);
        let turn = runtime.new_turn(operation("provisional", Rc::new(|_| {})), (), None);
        turn.attach_process(lost_process());
        provisional.sources.borrow_mut().push(turn);
        runtime.add_provisional(&provisional);

        let error = timeout(Duration::from_secs(2), runtime.shutdown())
            .await
            .expect("a lost exit observation blocked shutdown")
            .unwrap_err();
        assert_eq!(
            error.keys(),
            [
                "current",
                &format!("provisional start for chat {CHAT}"),
                "retired"
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn shutdown_releases_waiters_when_exit_observation_is_lost() {
    scenario(async {
        for release_before_shutdown in [false, true] {
            let runtime = runtime(DEFAULT_TIMINGS);
            let (observe, exited) = watch::channel(None);
            let process = Rc::new(CommandChild::with_exit_observer(None, exited));
            let turn = active_turn(&runtime, ID, process, Rc::new(|_| {}));
            let waiter = spawn_local(async move { turn.completed().await });
            if release_before_shutdown {
                runtime.release_session(CHAT, Some(ID));
            }
            let shutdown = runtime.shutdown();
            assert!(!waiter.is_finished());
            drop(observe);

            let error = timeout(Duration::from_secs(2), shutdown)
                .await
                .expect("shutdown waited for a lost exit observation")
                .unwrap_err();
            assert_eq!(error.keys(), [ID]);
            timeout(Duration::from_secs(2), waiter)
                .await
                .unwrap()
                .unwrap();
            assert!(runtime.exits().assert_clear(ID).is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn retires_released_sources_without_disturbing_a_peer() {
    scenario(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = runtime(DEFAULT_TIMINGS);
        let peer_rows = Rc::new(Cell::new(0));
        let peer_start = request(
            root.path(),
            "peer-chat",
            "touch ready-peer; exec sleep 30",
            operation(
                "peer",
                Rc::new({
                    let peer_rows = peer_rows.clone();
                    move |event| {
                        if matches!(event, AgentRuntimeEvent::Rows { .. }) {
                            peer_rows.set(peer_rows.get() + 1);
                        }
                    }
                }),
            ),
        );
        let peer_run = spawn_local({
            let runtime = runtime.clone();
            async move {
                runtime
                    .run_turn(CliResumeRequest {
                        agent_session_id: "peer".to_owned(),
                        start: peer_start,
                    })
                    .await
                    .unwrap();
            }
        });
        while !root.path().join("ready-peer").exists() {
            sleep(Duration::from_millis(5)).await;
        }
        let peer_session = runtime.session("peer").unwrap();
        let peer = peer_session.active_turn().unwrap();
        let peer_process = peer.process().unwrap();
        let row = json!({"type":"row","text":"synthetic row"});

        for round in 1..=8 {
            let published = Rc::new(Cell::new(0));
            let weak_published = Rc::downgrade(&published);
            let chat = format!("retired-{round}");
            let id = runtime
                .start_session(request(
                    root.path(),
                    &chat,
                    "exec sleep 30",
                    operation(
                        &chat,
                        Rc::new({
                            let published = published.clone();
                            move |_| published.set(published.get() + 1)
                        }),
                    ),
                ))
                .await
                .unwrap()
                .agent_session_id;
            let old = runtime.session(&id).unwrap();
            let turn = old.active_turn().unwrap();
            let process = turn.process().unwrap();
            let weak_turn = Rc::downgrade(&turn);
            let weak_process = Rc::downgrade(&process);

            let before = published.get();
            runtime.release_session(&chat, Some(&id));
            assert!(runtime.exits().assert_clear(&id).is_err());
            let termination = turn.termination().unwrap();
            assert_eq!(termination.await, Ok(true));
            assert!(process.exit_observed());
            runtime.exits().assert_clear(&id).unwrap();

            assert!(!runtime.abort(&id).await.unwrap());
            Scripted::route(&runtime, &old, &turn, &row).await.unwrap();
            assert_eq!(published.get(), before);
            assert!(old.sources.borrow().is_empty());
            assert!(!turn.has_process());
            drop((old, turn, process, published));
            while weak_turn.strong_count() != 0 {
                sleep(Duration::from_millis(1)).await;
            }
            assert!(weak_published.upgrade().is_none());
            assert!(weak_process.upgrade().is_none());

            assert_eq!(runtime.running_sessions().len(), 1);
            assert_eq!(peer_session.sources.borrow().len(), 1);
            assert!(!peer_process.exit_observed());
            Scripted::route(&runtime, &peer_session, &peer, &row)
                .await
                .unwrap();
            assert_eq!(peer_rows.get(), round);
        }
        runtime.release_session("peer-chat", Some("peer"));
        let termination = peer.termination().unwrap();
        assert_eq!(termination.await, Ok(true));
        assert!(peer_process.exit_observed());
        peer_run.await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn retirement_settles_a_pending_start_and_releases_its_activation() {
    scenario(async {
        let runtime = runtime(DEFAULT_TIMINGS);
        let activation: OnSessionActivated = Rc::new(|_| Ok(()));
        let weak_activation = Rc::downgrade(&activation);
        let (start, established) = PendingStart::new(Some(activation));
        let session = runtime.new_session("", CHAT);
        let turn = runtime.new_turn(operation("pending", Rc::new(|_| {})), (), Some(start));
        session.activate(turn.clone());
        runtime.add_provisional(&session);

        runtime.shutdown().await.unwrap();
        let Err(error) = established.await.unwrap() else {
            panic!("a retired start was established");
        };
        assert_eq!(error.to_string(), "Scripted session source retired");
        assert!(turn.is_completed());
        drop((session, turn));
        assert!(weak_activation.upgrade().is_none());
    })
    .await;
}

#[tokio::test]
async fn reports_turn_ends_to_the_protocol_in_settlement_order() {
    scenario(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = runtime(DEFAULT_TIMINGS);
        runtime
            .run_turn(CliResumeRequest {
                agent_session_id: ID.to_owned(),
                start: request(
                    root.path(),
                    CHAT,
                    "exit 3",
                    operation("early", Rc::new(|_| {})),
                ),
            })
            .await
            .unwrap();
        assert_eq!(
            *runtime.protocol().ends.borrow(),
            [
                "completed",
                "failed: Scripted process exited before end (code 3)",
                "exited 3",
                "source retired",
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn a_reader_that_ends_during_the_launch_leaves_its_failure_to_the_launch_outcome() {
    #[derive(Clone, Copy)]
    enum Outcome {
        Failed,
        Launched,
        Abandoned,
    }
    scenario(async {
        let root = tempfile::tempdir().unwrap();
        for outcome in [Outcome::Failed, Outcome::Launched, Outcome::Abandoned] {
            let runtime = runtime(DEFAULT_TIMINGS);
            let events = Rc::new(RefCell::new(Vec::new()));
            let session = runtime.new_session(ID, CHAT);
            let turn = runtime.new_turn(
                operation(
                    "early-exit",
                    Rc::new({
                        let events = events.clone();
                        move |event| events.borrow_mut().push(event)
                    }),
                ),
                (),
                None,
            );
            session.activate(turn.clone());
            let reader_ended = || async {
                while !turn.is_source_retired() {
                    sleep(Duration::from_millis(5)).await;
                }
            };
            let launching = runtime.launch(&session, &turn, async {
                let path = std::env::var_os("PATH");
                let child = spawn_command("sh", path.as_deref(), CommandStdin::Piped, |command| {
                    command.args(["-c", "exit 3"]).current_dir(root.path());
                })
                .await?;
                let child = runtime.spawn_turn(&session, &turn, child)?;
                runtime
                    .deliver_prompt(&session, &turn, &child, None, async {
                        reader_ended().await;
                        assert!(events.borrow().is_empty());
                        match outcome {
                            Outcome::Failed => Some("synthetic prompt write failure".into()),
                            Outcome::Launched => None,
                            Outcome::Abandoned => std::future::pending().await,
                        }
                    })
                    .await
            });
            match outcome {
                Outcome::Failed => {
                    assert_eq!(
                        launching.await.unwrap_err().to_string(),
                        "Scripted process exited while receiving its prompt (code 3)"
                    );
                    drop(runtime.terminate(&session, &turn));
                }
                Outcome::Launched => launching.await.unwrap(),
                Outcome::Abandoned => tokio::select! {
                    _ = launching => panic!("the abandoned launch settled"),
                    () = reader_ended() => {}
                },
            }
            let ends = events
                .borrow()
                .iter()
                .map(|event| match event {
                    AgentRuntimeEvent::RunEnded {
                        outcome: ProviderRunOutcome::Failed { error: Some(error) },
                        ..
                    } => error.message.clone().unwrap_or_default(),
                    other => runtime_event_type(other).to_owned(),
                })
                .collect::<Vec<_>>();
            let expected: &[&str] = match outcome {
                Outcome::Failed => &[],
                Outcome::Launched | Outcome::Abandoned => {
                    &["Scripted process exited before end (code 3)"]
                }
            };
            assert_eq!(ends, expected);
            assert!(turn.is_completed());
        }
    })
    .await;
}

#[test]
fn takes_sources_in_order_and_only_appends_an_unlisted_active_turn() {
    let runtime = runtime(DEFAULT_TIMINGS);
    let turn = |name: &str| runtime.new_turn(operation(name, Rc::new(|_| {})), (), None);
    let (older, newer, active) = (turn("older"), turn("newer"), turn("active"));
    for (current, expected) in [
        (newer.clone(), vec![&older, &newer]),
        (active.clone(), vec![&older, &newer, &active]),
    ] {
        let session = runtime.new_session(ID, CHAT);
        session
            .sources
            .borrow_mut()
            .extend([older.clone(), newer.clone()]);
        session.activate(current);
        let sources = session.take_sources();
        assert!(session.sources.borrow().is_empty());
        assert_eq!(sources.len(), expected.len());
        assert!(
            sources
                .iter()
                .zip(expected)
                .all(|(source, expected)| Rc::ptr_eq(source, expected))
        );
    }
}

struct ReadsTurnOnDrop {
    turn: std::rc::Weak<CliTurn<Scripted>>,
    reads: Rc<Cell<usize>>,
}

impl Drop for ReadsTurnOnDrop {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.upgrade() {
            turn.is_terminating();
            turn.is_aborted();
            self.reads.set(self.reads.get() + 1);
        }
    }
}

#[test]
fn a_replaced_termination_drops_after_the_lifecycle_borrow_is_released() {
    use futures::FutureExt;

    let runtime = runtime(DEFAULT_TIMINGS);
    let turn = runtime.new_turn(operation("terminating", Rc::new(|_| {})), (), None);
    let reads = Rc::new(Cell::new(0));
    let termination = || {
        let guard = ReadsTurnOnDrop {
            turn: Rc::downgrade(&turn),
            reads: reads.clone(),
        };
        async move {
            drop(guard);
            Ok(true)
        }
        .boxed_local()
        .shared()
    };
    turn.store_termination(termination());
    turn.store_termination(termination());
    assert_eq!(reads.get(), 1);
}
