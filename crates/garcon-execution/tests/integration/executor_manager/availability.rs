use std::{cell::RefCell, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_cases::{CaseError, replay, text};
use garcon_contract::queue_state::QueueEntryKind;
use garcon_execution::{
    control_state::{
        StoredChatExecutionControlState, StoredControlInput, StoredControlInputEntry,
        StoredQueueEntry, StoredQueueEntryStatus, empty_stored_chat_execution_control,
    },
    executor_availability_wiring::{
        ExecutorAvailabilityChats, ExecutorAvailabilityObservers, ExecutorAvailabilityOwnership,
        ExecutorAvailabilityQueue, ExecutorAvailabilitySessions, ExecutorAvailabilityWiring,
        recover_executor_queue, wire_executor_availability, wire_executor_availability_observers,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::execution_runtime::ExecutorAvailability;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{
    sync::oneshot,
    task::{LocalSet, yield_now},
    time::timeout,
};
use tokio_util::task::TaskTracker;

use garcon_remote_client::executor_manager_fixture::{ID, fixture};

struct Effects {
    chats: RefCell<IndexMap<String, String>>,
    effects: RefCell<Vec<Value>>,
    scenario: String,
}

impl Effects {
    fn push(&self, operation: &str, subject: &str) {
        self.effects.borrow_mut().push(json!([operation, subject]));
    }
}

impl ExecutorAvailabilitySessions for Effects {
    fn execution_session_lost(&self, executor_id: &str) {
        self.push("lost", executor_id);
    }
    fn execution_session_resumed(&self, executor_id: &str) {
        self.push("resumed", executor_id);
    }
}

impl ExecutorAvailabilityChats for Effects {
    fn list_chat_ids(&self) -> Vec<String> {
        self.chats.borrow().keys().cloned().collect()
    }
    fn chat_executor_id(&self, chat_id: &str) -> Option<String> {
        self.chats.borrow().get(chat_id).cloned()
    }
}

#[async_trait(?Send)]
impl ExecutorAvailabilityOwnership for Effects {
    async fn retry_provider_cleanup(
        self: Rc<Self>,
        executor_id: &str,
    ) -> ExecutionOperationResult<()> {
        self.push("cleanup", executor_id);
        if self.scenario == "cleanup-error" && executor_id == ID {
            return Err("Synthetic native cleanup failure".into());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl ExecutorAvailabilityQueue for Effects {
    async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.push("read", chat_id);
        yield_now().await;
        match self.scenario.as_str() {
            "retarget" => {
                self.chats
                    .borrow_mut()
                    .insert(chat_id.into(), "local".into());
            }
            "deleted" => {
                self.chats.borrow_mut().shift_remove(chat_id);
            }
            _ => {}
        }
        let mut control = empty_stored_chat_execution_control("synthetic");
        if self.scenario == "control" {
            control.control_entries.push(StoredControlInputEntry {
                id: "pending-control".into(),
                script_guard: None,
                input: StoredControlInput {
                    content: "Synthetic control input".into(),
                    transcript_view_id: "current".into(),
                    created_at: "2026-01-01T00:00:00Z".into(),
                    receipt: None,
                    inter_agent_message: None,
                },
            });
        } else if self.scenario != "empty" {
            control.entries.push(StoredQueueEntry {
                owner: None,
                id: "queue-1".into(),
                content: "synthetic".into(),
                kind: QueueEntryKind::Turn,
                images: Vec::new(),
                revision: 1,
                status: StoredQueueEntryStatus::Queued,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                submission: None,
            });
        }
        Ok(control)
    }

    fn retry_queued_steers(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.push("steer", chat_id);
        Ok(())
    }

    async fn trigger_drain(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.push("drain", chat_id);
        Ok(())
    }
}

async fn trace(scenario: &str) -> Value {
    let (_root, manager, remote) = fixture().await;
    let effects = Rc::new(Effects {
        chats: RefCell::new(IndexMap::from([
            ("target".into(), ID.into()),
            ("different".into(), "local".into()),
        ])),
        effects: RefCell::default(),
        scenario: scenario.into(),
    });
    let stop = wire_executor_availability(ExecutorAvailabilityWiring {
        executors: manager.clone(),
        sessions: effects.clone(),
        chats: effects.clone(),
        ownership: effects.clone(),
        queue: effects.clone(),
        publish_processing: Rc::new({
            let effects = effects.clone();
            move |executor| effects.push("processing", executor)
        }),
        logger: Rc::new(create_logger("executor-availability-test")),
    });
    yield_now().await;
    remote.set_availability(ExecutorAvailability::Reconnecting);
    remote.set_availability(ExecutorAvailability::Ready);
    for _ in 0..4 {
        yield_now().await;
    }
    remote.set_availability(ExecutorAvailability::Offline);
    drop(stop);
    remote.set_availability(ExecutorAvailability::Ready);
    yield_now().await;
    manager.dispose().await.unwrap();
    Value::Array(effects.effects.take())
}

#[tokio::test]
async fn settles_executor_loss_and_drains_only_when_ready() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["empty", "pending", "control", "cleanup-error"] {
                let (_root, manager, remote) = fixture().await;
                let effects = Rc::new(Effects {
                    chats: RefCell::new(IndexMap::from([
                        ("local-chat".into(), "local".into()),
                        ("remote-chat".into(), ID.into()),
                        ("other-chat".into(), "other".into()),
                    ])),
                    effects: RefCell::default(),
                    scenario: scenario.into(),
                });
                let tasks = TaskTracker::new();
                let logger: Rc<dyn garcon_base::log::Logger> =
                    Rc::new(create_logger("executor-availability-test"));
                let (ready, ready_observed) = oneshot::channel();
                let ready = RefCell::new(Some(ready));
                let _off = wire_executor_availability_observers(ExecutorAvailabilityObservers {
                    executors: manager.clone(),
                    sessions: effects.clone(),
                    ownership: effects.clone(),
                    publish_processing: Rc::new({
                        let effects = effects.clone();
                        move |id| effects.push("processing", id)
                    }),
                    on_ready: Rc::new({
                        let chats: Rc<dyn ExecutorAvailabilityChats> = effects.clone();
                        let queue: Rc<dyn ExecutorAvailabilityQueue> = effects.clone();
                        let (logger, tasks) = (logger.clone(), tasks.clone());
                        move |id| {
                            recover_executor_queue(id, &chats, &queue, &logger, &tasks);
                            ready
                                .take()
                                .expect("one ready transition")
                                .send(())
                                .unwrap();
                        }
                    }),
                    logger,
                    tasks: tasks.clone(),
                });
                assert_eq!(
                    tasks.len(),
                    1,
                    "only already-ready Local gets startup cleanup"
                );

                remote.set_availability(ExecutorAvailability::Offline);
                assert_eq!(*effects.effects.borrow(), [json!(["lost", ID])]);
                remote.set_availability(ExecutorAvailability::Reconnecting);
                assert_eq!(
                    *effects.effects.borrow(),
                    [json!(["lost", ID]), json!(["processing", ID])]
                );
                assert_eq!(tasks.len(), 1, "neither loss nor reconnect schedules work");

                let (release, hold) = oneshot::channel();
                remote.hold_info.replace(Some(hold));
                remote.set_availability(ExecutorAvailability::Ready);
                assert!(!manager.is_ready(ID));
                assert_eq!(
                    tasks.len(),
                    1,
                    "readiness must wait for the runtime inventory"
                );
                release.send(()).unwrap();
                timeout(Duration::from_secs(5), ready_observed)
                    .await
                    .unwrap()
                    .unwrap();

                remote.set_availability(ExecutorAvailability::Disposed);
                tasks.close();
                timeout(Duration::from_secs(5), tasks.wait()).await.unwrap();
                let events = effects.effects.borrow().clone();
                let for_operation = |operation: &str| {
                    events
                        .iter()
                        .filter(|event| event[0] == operation)
                        .map(|event| event[1].as_str().unwrap())
                        .collect::<Vec<_>>()
                };
                assert_eq!(for_operation("lost"), [ID]);
                assert_eq!(for_operation("processing"), [ID, ID]);
                assert_eq!(for_operation("resumed"), [ID]);
                assert_eq!(for_operation("cleanup"), ["local", ID]);
                assert_eq!(for_operation("read"), ["remote-chat"]);
                let pending: &[_] = if scenario == "empty" {
                    &[]
                } else {
                    &["remote-chat"]
                };
                assert_eq!(for_operation("steer"), pending);
                assert_eq!(for_operation("drain"), pending);
                manager.dispose().await.unwrap();
            }
        })
        .await;
}

#[test]
fn executor_availability_wiring_matches_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/executor-availability"
        ),
        |function, args| {
            if function != "executorAvailabilityTrace" {
                return Err(CaseError::unhandled(function));
            }
            let scenario = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            Ok(local.block_on(&runtime, trace(scenario)))
        },
    );
}
