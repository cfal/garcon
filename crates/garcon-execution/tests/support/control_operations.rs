use std::{
    cell::RefCell,
    error::Error,
    future::{self, Future},
    io::Write,
    net::TcpStream,
    rc::Rc,
    task::{Context, Waker},
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{errors::ErrorInput, keyed_lock::KeyedLock};
use garcon_contract::{error_codes::ErrorCode, project_resolution::ProjectUnavailableReason};
use garcon_execution::{
    chat_execution_control_operations::*,
    chat_execution_control_repository::{
        ChatExecutionControlRepository, ForeignExecutionControl,
        InMemoryChatExecutionControlRepository,
    },
    types::{
        ExecutionOperationResult, ProjectAdmissionPort, QueueEntryMutationError,
        QueuePauseChangedError, QueuedAttachmentAdmissionPort, execution_error_input,
    },
};
use garcon_interface::{
    diagnostics::diagnostic_error_code,
    domain_error::{DomainError, as_domain_error},
};
use garcon_js::clock::ManualClock;

use super::*;

struct TestPorts {
    repository: Rc<InMemoryChatExecutionControlRepository>,
    exists: Cell<bool>,
    project_available: Cell<bool>,
    attachment_supported: Cell<bool>,
    publish_works: Cell<bool>,
    owner_changed: Cell<bool>,
    wake_after_load: RefCell<Option<TcpStream>>,
    effects: RefCell<Vec<Value>>,
}

impl TestPorts {
    fn record(&self, effect: Value) {
        self.effects.borrow_mut().push(effect);
    }
}

impl ChatExecutionControlRepository for TestPorts {
    fn load(&self, chat: &str) -> Rc<StoredChatExecutionControlState> {
        let loaded = self.repository.load(chat);
        if let Some(mut peer) = self.wake_after_load.borrow_mut().take() {
            peer.write_all(b"x").unwrap();
        }
        loaded
    }

    fn save(
        &self,
        chat: &str,
        control: Rc<StoredChatExecutionControlState>,
    ) -> Result<Rc<StoredChatExecutionControlState>, ForeignExecutionControl> {
        self.repository.save(chat, control)
    }

    fn delete(&self, chat: &str) {
        self.repository.delete(chat);
    }
}

impl ChatExecutionControlOperationsHost for TestPorts {
    fn queued_owner_differs(
        &self,
        _: &str,
        _: &garcon_contract::chat_command_contracts::AgentHandoffTarget,
    ) -> bool {
        self.owner_changed.get()
    }

    fn chat_exists(&self, chat: &str) -> bool {
        self.record(json!(["exists", chat]));
        self.exists.get()
    }

    fn unsettled_queue_receipt_keys(&self, chat: &str) -> HashSet<String> {
        self.record(json!(["receipt-keys", chat]));
        HashSet::new()
    }

    fn publish(
        &self,
        chat: &str,
        control: &StoredChatExecutionControlState,
    ) -> ExecutionOperationResult<()> {
        self.record(json!([
            "publish",
            chat,
            control.version,
            self.repository.load(chat).version
        ]));
        if !self.publish_works.get() {
            return Err(Box::new(std::io::Error::other("listener failed")));
        }
        Ok(())
    }

    fn input_accepted(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.record(json!(["accepted", chat]));
        Ok(())
    }
}

#[async_trait(?Send)]
impl ProjectAdmissionPort for TestPorts {
    async fn resolve_available(
        &self,
        chat: &str,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<String> {
        self.record(json!(["project", chat, deadline]));
        if !self.project_available.get() {
            return Err(Box::new(DomainError::new_project_unavailable(
                "/workspace/missing",
                ProjectUnavailableReason::NotFound,
            )));
        }
        Ok("/workspace".into())
    }
}

impl QueuedAttachmentAdmissionPort for TestPorts {
    fn assert_supported(
        &self,
        chat: &str,
        images: &[AgentCommandImage],
    ) -> ExecutionOperationResult<()> {
        self.record(json!(["attachments", chat, images.len()]));
        if !self.attachment_supported.get() {
            return Err(Box::new(DomainError::new(
                ErrorCode::UNSUPPORTED_AGENT,
                "Attachments unsupported",
                422,
                false,
            )));
        }
        Ok(())
    }
}

struct Harness {
    operations: ChatExecutionControlOperations,
    ports: Rc<TestPorts>,
    lock: Rc<KeyedLock>,
    id_calls: Rc<Cell<usize>>,
}

impl Harness {
    fn new() -> Self {
        let repository = Rc::new(InMemoryChatExecutionControlRepository::new("server".into()));
        let ports = Rc::new(TestPorts {
            repository,
            exists: Cell::new(true),
            project_available: Cell::new(true),
            attachment_supported: Cell::new(true),
            publish_works: Cell::new(true),
            owner_changed: Cell::new(false),
            wake_after_load: RefCell::new(None),
            effects: RefCell::new(Vec::new()),
        });
        let id_calls = Rc::new(Cell::new(0));
        let next_id = Rc::clone(&id_calls);
        let lock = Rc::new(KeyedLock::new());
        let operations = ChatExecutionControlOperations::new(
            ports.clone(),
            Rc::clone(&lock),
            ports.clone(),
            ports.clone(),
            ports.clone(),
            Rc::new(ManualClock::new(60_123)),
            move || {
                let next = next_id.get() + 1;
                next_id.set(next);
                format!("id-{next}")
            },
        );
        Self {
            operations,
            ports,
            lock,
            id_calls,
        }
    }
}

fn operation_result(value: ExecutionOperationResult<impl Serialize>) -> Value {
    match value {
        Ok(value) => serialized(value),
        Err(error) => operation_error(error.as_ref()),
    }
}

fn operation_error(error: &(dyn Error + 'static)) -> Value {
    let concrete = if let Some(error) = error.downcast_ref::<QueueEntryMutationError>() {
        Some((&error.domain, Some(error.control.as_ref())))
    } else if let Some(error) = error.downcast_ref::<QueuePauseChangedError>() {
        Some((&error.domain, Some(error.control.as_ref())))
    } else {
        as_domain_error(error).map(|error| (error, None))
    };
    if let Some((domain, control)) = concrete {
        let name = match execution_error_input(error) {
            ErrorInput::Diagnostic(diagnostic) => diagnostic.diagnostic_metadata().name,
            _ => domain.kind.name(),
        };
        return json!({"error":{
            "name":name,
            "message":domain.message,
            "code":domain.code.as_str(),
            "status":domain.status,
            "control": control.map(serialized),
        }});
    }
    json!({"error":{"name":"Error","message":error.to_string(),"code":null,"status":null,"control":null}})
}

async fn trace(steps: &Value) -> Result<Value, CaseError> {
    let harness = Harness::new();
    let ops = &harness.operations;
    let ports = &harness.ports;
    let mut results = Vec::new();
    for step in steps
        .as_array()
        .ok_or_else(|| CaseError::undeliverable("expected operation steps"))?
    {
        let chat = step[1].as_str().unwrap_or_default();
        let arg = &step[2];
        results.push(match step[0].as_str().unwrap_or_default() {
            "exists" => {
                ports.exists.set(typed(&step[1])?);
                Value::Null
            }
            "projectAvailable" => {
                ports.project_available.set(typed(&step[1])?);
                Value::Null
            }
            "attachmentSupported" => {
                ports.attachment_supported.set(typed(&step[1])?);
                Value::Null
            }
            "publishWorks" => {
                ports.publish_works.set(typed(&step[1])?);
                Value::Null
            }
            "create" => operation_result(
                ops.create(
                    chat,
                    &QueueEntryInput {
                        owner: None,
                        content: typed(&arg["content"])?,
                        images: images(&arg["images"])?,
                        command: typed(&arg["command"])?,
                        submission: optional(&arg["submission"], submission)?,
                    },
                    typed(&step[3])?,
                )
                .await,
            ),
            "createSteer" => operation_result(
                ops.create_steer(
                    chat,
                    &typed::<String>(arg)?,
                    &typed(&step[3])?,
                    &submission(&step[4])?,
                )
                .await,
            ),
            "markSteer" => operation_result(ops.mark_steer(chat, &typed(arg)?).await),
            "move" => operation_result(
                ops.move_entry(
                    chat,
                    &MoveQueueEntryInput {
                        entry_id: typed(&arg["entryId"])?,
                        target_entry_id: typed(&arg["targetEntryId"])?,
                        placement: match arg["placement"].as_str() {
                            Some("before") => QueueEntryPlacement::Before,
                            Some("after") => QueueEntryPlacement::After,
                            _ => return Err(CaseError::undeliverable("invalid queue placement")),
                        },
                        expected_reorder_revision: typed(&arg["expectedReorderRevision"])?,
                        expected_source_revision: typed(&arg["expectedSourceRevision"])?,
                        expected_target_revision: typed(&arg["expectedTargetRevision"])?,
                        command: typed(&step[3])?,
                    },
                )
                .await,
            ),
            "replace" => operation_result(
                ops.replace(
                    chat,
                    &ReplaceQueueEntryInput {
                        entry_id: typed(arg)?,
                        content: typed(&step[3])?,
                        expected_revision: typed(&step[4])?,
                        command: typed(&step[5])?,
                    },
                )
                .await,
            ),
            "delete" => operation_result(
                ops.delete(
                    chat,
                    &DeleteQueueEntryInput {
                        entry_id: typed(arg)?,
                        command: typed(&step[3])?,
                    },
                )
                .await,
            ),
            "clear" => operation_result(ops.clear(chat).await),
            "discardPendingInput" => operation_result(ops.discard_pending_input(chat).await),
            "enqueueControl" => {
                operation_result(ops.enqueue_control(chat, &control_input(arg)?).await)
            }
            "pause" => operation_result(ops.pause(chat).await),
            "pauseForUnavailableProject" => {
                operation_result(ops.pause_for_unavailable_project(chat).await)
            }
            "resume" => operation_result(ops.resume(chat, &typed::<String>(arg)?).await),
            "reserveSteer" => operation_result(ops.reserve_steer(chat, &typed(arg)?).await),
            "reservePendingSteer" => {
                operation_result(ops.reserve_pending_steer(chat, &typed(arg)?).await)
            }
            "releaseSteer" => {
                operation_result(ops.release_steer(chat, &typed::<String>(arg)?).await)
            }
            "consumeSteer" => {
                operation_result(ops.consume_steer(chat, &typed::<String>(arg)?, None).await)
            }
            "dequeueNextTurn" => {
                let admission = if arg == "throw" {
                    None
                } else {
                    Some(typed(arg)?)
                };
                operation_result(
                    ops.dequeue_next_turn(chat, |input| {
                        let (kind, entry) = match input {
                            DequeuedTurnInput::User { entry } => ("user", &entry.id),
                            DequeuedTurnInput::Control { entry } => ("control", &entry.id),
                        };
                        ports.record(json!(["admit", chat, kind, entry]));
                        admission.ok_or_else(|| {
                            Box::new(std::io::Error::other("admission failed")) as Box<dyn Error>
                        })
                    })
                    .await,
                )
            }
            "requeueAndPause" => {
                let kind = match step[3].as_str() {
                    Some("queued-turn-failed") => AutomaticQueuePauseKind::QueuedTurnFailed,
                    Some("completion-uncertain") => AutomaticQueuePauseKind::CompletionUncertain,
                    _ => return Err(CaseError::undeliverable("invalid automatic pause kind")),
                };
                operation_result(
                    ops.requeue_and_pause(chat, &typed::<String>(arg)?, kind)
                        .await,
                )
            }
            "pauseAfterFailure" => {
                operation_result(ops.pause_after_failure(chat, &typed(arg)?).await)
            }
            "withControl" => {
                operation_result(ops.with_control(chat, |state| async { Ok(state) }).await)
            }
            "read" => {
                operation_result(ops.read(chat).await.map(|control| control.as_ref().clone()))
            }
            "deleteStored" => {
                ops.delete_stored(chat);
                Value::Null
            }
            name => return Err(CaseError::unhandled(name)),
        });
    }
    Ok(json!({
        "results": results,
        "effects": ports.effects.borrow().as_slice(),
        "idCalls": harness.id_calls.get(),
    }))
}

#[test]
fn control_operations_recordings() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    replay(directory("control-operations"), |function, args| {
        if function != "controlOperationsTrace" {
            return Err(CaseError::unhandled(function));
        }
        let steps = unknown(function, args.first())?;
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), trace(&steps))
                .await
                .map_err(|_| CaseError::undeliverable("operation trace timed out"))?
        })
    });
}

fn create_input(entry: &str, images: Vec<AgentCommandImage>) -> QueueEntryInput {
    QueueEntryInput {
        owner: None,
        content: "queued work".into(),
        images,
        submission: None,
        command: Some(QueueCommandIdentity {
            key: entry.into(),
            entry_id: entry.into(),
        }),
    }
}

#[tokio::test]
async fn control_operations_share_the_controller_chat_lock_without_serializing_other_chats() {
    let harness = Harness::new();
    let mut holder = Box::pin(
        harness
            .lock
            .run_exclusive("chat:held", future::pending::<()>, None),
    );
    tokio::select! { biased;
        _ = &mut holder => panic!("the lock holder should stay pending"),
        () = future::ready(()) => {},
    }
    let input = create_input("entry", vec![]);
    let mut blocked = Box::pin(harness.operations.create("held", &input, Some(99.5)));
    tokio::select! { biased;
        _ = &mut blocked => panic!("the same chat should wait for the shared lock"),
        () = future::ready(()) => {},
    }
    assert_eq!(
        harness
            .operations
            .create("other", &input, None)
            .await
            .unwrap()
            .control
            .version,
        1
    );
    assert_eq!(harness.ports.repository.load("held").version, 0);
    assert!(
        !harness
            .ports
            .effects
            .borrow()
            .contains(&json!(["project", "held", 99.5]))
    );
    drop(holder);
    assert_eq!(blocked.await.unwrap().control.version, 1);
    assert!(
        harness
            .ports
            .effects
            .borrow()
            .contains(&json!(["project", "held", 99.5]))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn queue_mutation_validates_and_commits_before_later_chat_deletion_io() {
    use tokio::{io::AsyncReadExt, net::TcpListener, sync::oneshot, task::LocalSet};

    LocalSet::new()
        .run_until(async {
            let Harness {
                operations,
                ports,
                lock,
                ..
            } = Harness::new();
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (mut socket, _) = listener.accept().await.unwrap();
            let (armed, waiting) = oneshot::channel();
            let deletion = tokio::task::spawn_local({
                let ports = ports.clone();
                async move {
                    let mut byte = [0];
                    let mut read = std::pin::pin!(socket.read_exact(&mut byte));
                    assert!(futures::poll!(&mut read).is_pending());
                    armed.send(()).unwrap();
                    read.await.unwrap();
                    let version_at_deletion = ports.repository.load("chat").version;
                    ports.exists.set(false);
                    version_at_deletion
                }
            });
            waiting.await.unwrap();
            ports.wake_after_load.replace(Some(peer));

            let mut holder = Box::pin(lock.run_exclusive("chat:chat", future::pending::<()>, None));
            assert!(futures::poll!(&mut holder).is_pending());
            let (queued, entered) = oneshot::channel();
            let mutation = tokio::task::spawn_local(async move {
                let input = create_input("entry", vec![]);
                let mut operation = std::pin::pin!(operations.create("chat", &input, None));
                assert!(futures::poll!(&mut operation).is_pending());
                queued.send(()).unwrap();
                operation.await
            });
            entered.await.unwrap();
            assert!(ports.wake_after_load.borrow().is_some());
            drop(holder);

            let result = mutation.await.unwrap();
            assert_eq!(deletion.await.unwrap(), 1, "queue mutation: {result:?}");
            let committed = result.unwrap();
            assert_eq!(committed.value.entry_id, "entry");
            assert_eq!(committed.control.version, 1);
            assert!(
                ports
                    .effects
                    .borrow()
                    .contains(&json!(["publish", "chat", 1, 1])),
                "queued entry must be published from the committed version",
            );
        })
        .await;
}

#[tokio::test]
async fn control_operations_preflight_only_new_entries_and_preserve_admission_errors() {
    let harness = Harness::new();
    let ops = &harness.operations;
    let ports = &harness.ports;
    let image = AgentCommandImage {
        data: "AAAA".into(),
        name: None,
        mime_type: None,
    };
    let input = create_input("entry", vec![image.clone()]);
    ports.project_available.set(false);
    let unavailable = ops.create("chat", &input, Some(42.5)).await.unwrap_err();
    assert_eq!(
        unavailable.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::PROJECT_UNAVAILABLE
    );
    let refused = ports.repository.load("chat");
    assert_eq!(refused.version, 0);
    assert!(refused.entries.is_empty());
    assert!(refused.applied_commands.is_empty());
    assert_eq!(
        &*ports.effects.borrow(),
        &[
            json!(["receipt-keys", "chat"]),
            json!(["project", "chat", 42.5])
        ]
    );

    ports.project_available.set(true);
    let committed = ops.create("chat", &input, None).await.unwrap();
    assert!(!committed.value.duplicate);
    ports.project_available.set(false);
    ports.attachment_supported.set(false);
    ports.effects.borrow_mut().clear();
    let duplicate = ops.create("chat", &input, None).await.unwrap();
    assert!(duplicate.value.duplicate);
    assert!(ports.effects.borrow().is_empty());

    ports.project_available.set(true);
    let unsupported = ops
        .create("chat", &create_input("other", vec![image]), None)
        .await
        .unwrap_err();
    assert_eq!(
        unsupported.downcast_ref::<DomainError>().unwrap().code,
        ErrorCode::UNSUPPORTED_AGENT
    );
    assert_eq!(ports.repository.load("chat").entries.len(), 1);
    assert_eq!(ports.repository.load("chat").applied_commands.len(), 1);
    ports.effects.borrow_mut().clear();
    ops.create("text-chat", &create_input("text-only", Vec::new()), None)
        .await
        .unwrap();
    assert!(
        !ports
            .effects
            .borrow()
            .iter()
            .any(|effect| effect[0] == "attachments")
    );
}

#[tokio::test]
async fn control_operations_do_not_publish_private_work_or_announce_a_duplicate() {
    let harness = Harness::new();
    let ops = &harness.operations;
    let ports = &harness.ports;
    let input = create_input("first", Vec::new());
    ops.create("chat", &input, None).await.unwrap();
    let paused = ops.pause("chat").await.unwrap();
    ports.effects.borrow_mut().clear();
    let new = create_input("second", Vec::new());
    ops.create("chat", &new, None).await.unwrap();
    ops.create("chat", &new, None).await.unwrap();
    let queued = ops
        .enqueue_control(
            "chat",
            &StoredControlInput {
                content: "system guidance".into(),
                transcript_view_id: "view".into(),
                created_at: "now".into(),
                receipt: None,
                inter_agent_message: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(queued.control.version, paused.control.version + 1);
    assert_eq!(queued.control.control_entries.len(), 1);
    {
        let effects = ports.effects.borrow();
        assert_eq!(
            effects
                .iter()
                .filter(|effect| effect[0] == "publish")
                .count(),
            1
        );
        assert_eq!(
            effects
                .iter()
                .filter(|effect| effect[0] == "accepted")
                .count(),
            2
        );
    }
    ops.resume("chat", &paused.control.pause.unwrap().id)
        .await
        .unwrap();
    ports.effects.borrow_mut().clear();
    let result = ops
        .dequeue_next_turn("chat", |_| Ok(DequeuedTurnAdmission::Inserted))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result.input, DequeuedTurnInput::Control { .. }));
    assert_eq!(result.control.version, queued.control.version + 1);
    assert!(result.control.control_entries.is_empty());
    assert!(
        !ports
            .effects
            .borrow()
            .iter()
            .any(|effect| effect[0] == "publish")
    );
}

#[tokio::test]
async fn control_operations_commit_before_publish_and_keep_the_reserved_entry_on_listener_failure()
{
    let harness = Harness::new();
    let input = create_input("entry", Vec::new());
    harness
        .operations
        .create("chat", &input, None)
        .await
        .unwrap();
    harness.ports.publish_works.set(false);
    let observed = ObservedQueueEntry {
        entry_id: "entry".into(),
        expected_revision: 1,
        expected_reorder_revision: 0,
    };
    let reserved = harness
        .operations
        .reserve_steer("chat", &observed)
        .await
        .unwrap();
    assert_eq!(reserved.entry.status, StoredQueueEntryStatus::Steering);
    assert_eq!(
        harness.ports.repository.load("chat").as_ref(),
        &reserved.control
    );
    assert!(
        harness
            .ports
            .effects
            .borrow()
            .contains(&json!(["publish", "chat", 2, 2]))
    );
}

#[tokio::test]
async fn control_operations_rejections_keep_concrete_error_types_after_erasure() {
    let harness = Harness::new();
    let input = create_input("entry", Vec::new());
    harness
        .operations
        .create("chat", &input, None)
        .await
        .unwrap();
    harness.ports.effects.borrow_mut().clear();
    let error = harness
        .operations
        .replace(
            "chat",
            &ReplaceQueueEntryInput {
                entry_id: "entry".into(),
                content: String::new(),
                expected_revision: 1,
                command: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::VALIDATION_FAILED
    );

    let error = harness
        .operations
        .replace(
            "chat",
            &ReplaceQueueEntryInput {
                entry_id: "entry".into(),
                content: "stale".into(),
                expected_revision: 9,
                command: None,
            },
        )
        .await
        .unwrap_err();
    let typed = error.downcast_ref::<QueueEntryMutationError>().unwrap();
    assert_eq!(typed.control.version, 1);
    assert_eq!(
        diagnostic_error_code(execution_error_input(&*error)),
        "QUEUE_ENTRY_REVISION_CONFLICT"
    );
    assert_eq!(harness.ports.repository.load("chat").version, 1);
    assert!(harness.ports.effects.borrow().is_empty());

    let pause = harness.operations.pause("chat").await.unwrap();
    let error = harness
        .operations
        .resume("chat", "stale")
        .await
        .unwrap_err();
    let typed = error.downcast_ref::<QueuePauseChangedError>().unwrap();
    assert_eq!(*typed.control, pause.control);
    assert_eq!(
        diagnostic_error_code(execution_error_input(error.as_ref())),
        "QUEUE_PAUSE_CHANGED"
    );
}

#[tokio::test]
async fn control_operations_announce_the_entry_even_if_the_caller_drops_after_commit() {
    let harness = Harness::new();
    let input = create_input("entry", Vec::new());
    let mut operation = Box::pin(harness.operations.create("chat", &input, None));
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        let poll = operation.as_mut().poll(&mut cx);
        if harness.ports.repository.load("chat").version == 1 {
            drop(operation);
            break;
        }
        assert!(poll.is_pending(), "create returned without committing");
    }
    let effects = harness.ports.effects.borrow();
    assert!(
        effects.ends_with(&[
            json!(["publish", "chat", 1, 1]),
            json!(["accepted", "chat"])
        ]),
        "{effects:?}",
    );
}

#[tokio::test]
async fn commits_kind_under_the_chat_lock_only_when_input_remains() {
    for cause in [
        FailurePauseCause::QueuedTurnFailed {
            entry_id: "failed-entry".into(),
        },
        FailurePauseCause::TurnFailed {
            turn_id: "failed-turn".into(),
        },
    ] {
        let harness = Harness::new();
        let ops = &harness.operations;
        let ports = &harness.ports;
        ops.pause_after_failure("chat", &cause).await.unwrap();
        assert_eq!(ports.repository.load("chat").version, 0);
        assert!(
            !ports
                .effects
                .borrow()
                .iter()
                .any(|effect| effect[0] == "publish")
        );

        ops.create("chat", &create_input("tail", Vec::new()), None)
            .await
            .unwrap();
        ports.effects.borrow_mut().clear();
        let mut held = Box::pin(harness.lock.run_exclusive(
            "chat:chat",
            future::pending::<()>,
            None,
        ));
        assert!(futures::poll!(&mut held).is_pending());
        let mut pause = std::pin::pin!(ops.pause_after_failure("chat", &cause));
        assert!(futures::poll!(&mut pause).is_pending());
        assert!(ports.repository.load("chat").pause.is_none());
        assert!(ports.effects.borrow().is_empty());
        drop(held);
        pause.await.unwrap();

        let stored = ports.repository.load("chat");
        assert_eq!(stored.version, 2);
        let kind = stored.pause.as_ref().unwrap().kind.clone();
        match (&cause, kind) {
            (
                FailurePauseCause::QueuedTurnFailed { entry_id },
                QueuePauseKind::QueuedTurnFailed {
                    entry_id: stored, ..
                },
            ) => assert_eq!(&stored, entry_id),
            (
                FailurePauseCause::TurnFailed { turn_id },
                QueuePauseKind::TurnFailed {
                    turn_id: stored, ..
                },
            ) => assert_eq!(&stored, turn_id),
            pair => panic!("unexpected pause: {pair:?}"),
        }
        let publications: Vec<_> = ports
            .effects
            .borrow()
            .iter()
            .filter(|effect| effect[0] == "publish")
            .cloned()
            .collect();
        assert_eq!(publications, [json!(["publish", "chat", 2, 2])]);
    }
}

#[tokio::test]
async fn commits_private_control_mutations_without_publishing_public_queue_revisions() {
    let harness = Harness::new();
    let input = StoredControlInput {
        content: "<garcon-message>\nmessage\n</garcon-message>".into(),
        transcript_view_id: "view-1".into(),
        created_at: "2026-08-29T00:00:00.000Z".into(),
        receipt: Some(StoredControlReceipt {
            title: "Inter-agent message".into(),
            content: "message".into(),
            detail: Box::new(
                parse_transcript_notice_detail(
                    &json!({"type":"inter-agent-message-received","fromChatId":null}),
                )
                .unwrap(),
            ),
        }),
        inter_agent_message: None,
    };
    let queued = harness
        .operations
        .enqueue_control("chat", &input)
        .await
        .unwrap();
    assert_eq!(queued.control.version, 0);
    assert!(matches!(&queued.control.control_entries[..], [entry] if entry.input == input));
    assert!(
        !harness
            .ports
            .effects
            .borrow()
            .iter()
            .any(|effect| effect[0] == "publish")
    );

    let dequeued = harness
        .operations
        .dequeue_next_turn("chat", |turn| {
            assert!(matches!(turn, DequeuedTurnInput::Control { entry } if entry.input == input));
            Ok(DequeuedTurnAdmission::Inserted)
        })
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(dequeued.input, DequeuedTurnInput::Control { .. }));
    assert!(dequeued.control.control_entries.is_empty());
    assert_eq!(dequeued.control.version, 0);
    assert!(
        !harness
            .ports
            .effects
            .borrow()
            .iter()
            .any(|effect| effect[0] == "publish")
    );
}

#[tokio::test]
async fn queues_a_steer_ahead_of_queued_turns_and_publishes_it_once() {
    let harness = Harness::new();
    let ops = &harness.operations;
    ops.create("chat", &create_input("turn", Vec::new()), None)
        .await
        .unwrap();
    let command = QueueCommandIdentity {
        key: "steer-command".into(),
        entry_id: "steer".into(),
    };
    let submission = StoredQueueSubmissionIdentity {
        expected_queue_destination: None,
        handoff: None,
        client_message_id: "message-steer".into(),
        transcript_view_id: "view".into(),
        excluded_resend_ordinals: None,
        script_profile: Default::default(),
    };
    let first = ops
        .create_steer("chat", "guidance", &command, &submission)
        .await
        .unwrap();
    let duplicate = ops
        .create_steer("chat", "guidance", &command, &submission)
        .await
        .unwrap();
    assert!(!first.duplicate);
    assert!(duplicate.duplicate);
    assert_eq!(first.entry_id, "steer");
    assert_eq!(duplicate.entry_id, first.entry_id);
    assert_eq!(
        first
            .control
            .entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry.kind))
            .collect::<Vec<_>>(),
        [
            ("steer", QueueEntryKind::Steer),
            ("turn", QueueEntryKind::Turn)
        ]
    );
    let publications: Vec<_> = harness
        .ports
        .effects
        .borrow()
        .iter()
        .filter(|effect| effect[0] == "publish")
        .cloned()
        .collect();
    assert_eq!(
        publications,
        [
            json!(["publish", "chat", 1, 1]),
            json!(["publish", "chat", 2, 2])
        ]
    );
}

#[tokio::test]
async fn marking_a_steer_rechecks_the_pinned_owner_without_reordering() {
    let harness = Harness::new();
    let ops = &harness.operations;
    ops.create("chat", &create_input("first", vec![]), None)
        .await
        .unwrap();
    let request: garcon_contract::chat_command_contracts::AgentHandoffRequest =
        serde_json::from_value(json!({
            "expectedAgentOwnershipEpoch": "epoch",
            "target": { "agentId": "synthetic", "model": "original", "executorId": "local" }
        }))
        .unwrap();
    let mut input = create_input("second", vec![]);
    input.owner = Some(QueueOwnerPlan {
        entry: request.target.into(),
        pin_inherited: None,
    });
    ops.create("chat", &input, None).await.unwrap();
    let before = ops.read("chat").await.unwrap();
    let observed = ObservedQueueEntry {
        entry_id: before.entries[1].id.clone(),
        expected_revision: before.entries[1].revision,
        expected_reorder_revision: before.reorder_revision,
    };
    let mut holder = Box::pin(
        harness
            .lock
            .run_exclusive("chat:chat", future::pending::<()>, None),
    );
    assert!(futures::poll!(&mut holder).is_pending());
    let mut mark = Box::pin(ops.mark_steer("chat", &observed));
    assert!(futures::poll!(&mut mark).is_pending());
    harness.ports.owner_changed.set(true);
    drop(holder);
    let error = mark.await.unwrap_err();
    let reserve_error = ops.reserve_steer("chat", &observed).await.unwrap_err();
    assert_eq!(
        as_domain_error(reserve_error.as_ref()).unwrap().code,
        ErrorCode::OPERATION_UNSUPPORTED
    );
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::OPERATION_UNSUPPORTED
    );
    assert_eq!(ops.read("chat").await.unwrap(), before);
}

#[tokio::test]
async fn turns_the_queue_head_into_a_steer() {
    let harness = Harness::new();
    let ops = &harness.operations;
    let created = ops
        .create("chat", &create_input("head", Vec::new()), None)
        .await
        .unwrap();
    let marked = ops
        .mark_steer(
            "chat",
            &ObservedQueueEntry {
                entry_id: created.value.entry_id,
                expected_revision: 1,
                expected_reorder_revision: 0,
            },
        )
        .await
        .unwrap();
    assert!(matches!(&marked.entries[..], [entry] if entry.id == "head"
        && entry.kind == QueueEntryKind::Steer && entry.status == StoredQueueEntryStatus::Queued
        && entry.revision == 1));
}

#[tokio::test]
async fn discarding_a_dequeue_preserves_earlier_dispatch_receipts_without_adding_one_for_the_discard()
 {
    let harness = Harness::new();
    let controls = &harness.operations;
    for entry in ["first", "second"] {
        controls
            .create("chat", &create_input(entry, Vec::new()), None)
            .await
            .unwrap();
    }
    controls
        .dequeue_next_turn("chat", |_| Ok(DequeuedTurnAdmission::Inserted))
        .await
        .unwrap();
    let before = controls.read("chat").await.unwrap();
    assert!(matches!(&before.recently_dispatched[..], [receipt] if receipt.entry_id == "first"));

    controls
        .dequeue_next_turn("chat", |_| Ok(DequeuedTurnAdmission::Discarded))
        .await
        .unwrap();
    let after = controls.read("chat").await.unwrap();
    assert!(after.entries.is_empty());
    assert_eq!(after.recently_dispatched, before.recently_dispatched);
}

#[tokio::test]
async fn tlv5_l04_03_dequeue_composes_and_removes_the_entry_in_one_poll() {
    tokio::task::LocalSet::new()
        .run_until(dequeue_composes_and_removes_the_entry_in_one_poll())
        .await;
}

async fn dequeue_composes_and_removes_the_entry_in_one_poll() {
    use garcon_contract::chat_types::UserMessage;
    use garcon_ledger::{
        contracts::{LedgerUserInputDetail, transcript_view_id},
        service::{AppendInput, TranscriptLedgerService},
        store::{InitializeViewInput, TranscriptLedgerStore},
    };

    let harness = Harness::new();
    let control = &harness.operations;
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let view = transcript_view_id("dequeue-view").unwrap();
    let _pin = store.pin_chat_for_test("chat").await.unwrap();
    store
        .initialize_current_view(
            "chat",
            InitializeViewInput {
                view_id: Some(view.clone()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let service = TranscriptLedgerService::new(store.clone(), Default::default());
    let detail = |id: &str, content: &str| LedgerUserInputDetail {
        client_message_id: Some(id.into()),
        message: UserMessage {
            timestamp: "2030-01-01T00:00:00.000Z".into(),
            content: content.into(),
            images: None,
            presentation: None,
            metadata: None,
        },
        attachments: vec![],
        steer: false,
        preamble_boundary: None,
        preamble_prefix_receipt: None,
    };
    fn input<'a>(
        view: &'a garcon_ledger::contracts::TranscriptViewId,
        detail: &'a LedgerUserInputDetail,
    ) -> AppendInput<'a> {
        AppendInput {
            view_id: view,
            detail,
            excluded_ordinals: None,
            preamble_boundary: None,
            preambles: &[],
        }
    }
    let open = service
        .append_input_and_compose("chat", input(&view, &detail("open", "Unanswered input")))
        .unwrap();
    control
        .create("chat", &create_input("queued-id", vec![]), None)
        .await
        .unwrap();
    assert!(
        store
            .find_submission_row("chat", &view, "queued-id")
            .unwrap()
            .is_none()
    );

    let mut dequeue = std::pin::pin!(control.dequeue_next_turn("chat", |entry| {
        let DequeuedTurnInput::User { entry } = entry else {
            panic!("expected a user entry")
        };
        let result = service.append_queued_input_and_compose(
            "chat",
            input(&view, &detail(&entry.id, &entry.content)),
        )?;
        assert!(result.inserted);
        Ok(DequeuedTurnAdmission::Inserted)
    }));
    let std::task::Poll::Ready(dequeued) = futures::poll!(&mut dequeue) else {
        panic!("dequeue yielded between the ready lock and the committed transition");
    };
    let dequeued = dequeued.unwrap().unwrap();
    assert!(dequeued.control.entries.is_empty());
    assert!(harness.ports.repository.load("chat").entries.is_empty());
    let durable = store
        .find_submission_row("chat", &view, "queued-id")
        .unwrap()
        .unwrap();
    let prepared = service
        .take_prepared_input("chat", Some("queued-id"))
        .unwrap();
    assert_eq!(prepared.prompt, [open.input.clone(), durable]);
}
