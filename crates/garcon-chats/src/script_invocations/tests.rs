use garcon_contract::{
    script::{ScriptObject, ScriptValue},
    script_result::ScriptResultStatus,
};
use garcon_ledger::{
    contracts::transcript_view_id,
    store::{TranscriptLedgerStore, TranscriptLedgerStoreOptions},
};
use tokio::{sync::Notify, task::LocalSet};

use super::*;

#[derive(Default)]
struct Fake {
    requests: RefCell<Vec<(String, ScriptStepRequest)>>,
    replies: RefCell<VecDeque<ScriptStepReply>>,
    results: RefCell<Vec<(u64, ScriptResultEnvelope)>>,
    next: Notify,
    pause: Cell<bool>,
    stale: Cell<bool>,
    gate: Notify,
    signal: RefCell<Option<CancellationToken>>,
    host_outcome: RefCell<Option<ScriptHostOutcome>>,
    finish_gate: RefCell<Option<Rc<Notify>>>,
}

#[async_trait(?Send)]
impl ScriptInvocationPorts for Fake {
    fn is_current(&self, _origin: &ScriptInvocationOrigin) -> bool {
        !self.stale.get()
    }

    fn allows_chat_id(&self, _origin: &ScriptInvocationOrigin) -> bool {
        true
    }

    fn allows_persist(&self, _origin: &ScriptInvocationOrigin) -> bool {
        false
    }

    async fn call(&self, _request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
        self.host_outcome
            .take()
            .unwrap_or_else(ScriptHostOutcome::disabled)
    }

    async fn step(
        &self,
        origin: &ScriptInvocationOrigin,
        request: ScriptStepRequest,
        options: ExecutorCallOptions,
    ) -> ExecutorResult<ScriptStepReply> {
        self.requests
            .borrow_mut()
            .push((origin.scope.executor_id.clone(), request));
        self.signal.replace(options.signal);
        self.next.notify_one();
        if self.pause.get() {
            self.gate.notified().await;
        }
        Ok(self
            .replies
            .borrow_mut()
            .pop_front()
            .expect("scripted step"))
    }

    async fn finish(
        &self,
        invocation: &ScriptInvocation,
        result: ScriptResultEnvelope,
        _disclosures: Vec<ScriptDisclosureGuard>,
        _signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.results.borrow_mut().push((invocation.ordinal, result));
        self.next.notify_one();
        let gate = self.finish_gate.take();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        Ok(())
    }
}

#[tokio::test]
async fn early_child_evidence_waits_until_parent_result_delivery_settles() {
    use garcon_contract::{
        chat_id::ChatId,
        script::{ScriptStopAgent, ScriptStoppedAgent},
        script_result::ScriptEffectStatus,
    };
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let target = ChatId::parse_str("1796000000000002").unwrap();
            let gate = Rc::new(Notify::new());
            ports.finish_gate.replace(Some(gate.clone()));
            let notified = Rc::new(Cell::new(false));
            ports.host_outcome.replace(Some(ScriptHostOutcome {
                answer: Ok(ScriptCallResult::StopAgent(ScriptStoppedAgent {
                    chat_id: target.clone(),
                    removed: false,
                })),
                effect: Some(ScriptEffect::StopAgent {
                    call_index: 0,
                    status: ScriptEffectStatus::Accepted,
                    chat_id: target.clone(),
                    removed: Some(false),
                }),
                disclosure: None,
                after_result: Some(Box::new({
                    let notified = notified.clone();
                    move || notified.set(true)
                })),
            }));
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    index: 0,
                    call: ScriptCall::StopAgent(ScriptStopAgent {
                        chat_id: target,
                        remove: false,
                    }),
                },
                done(ScriptReturn::Value(ScriptValue::Bool(true))),
            ]);
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(scripts.enqueue(&origin("run"), 1, "", Ok("return true")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert!(!notified.get());
            gate.notify_one();
            scripts.tasks.close();
            scripts.drain().await;
            assert!(notified.get());
        })
        .await;
}

fn origin(run: &str) -> ScriptInvocationOrigin {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptLedgerStore::new_managed(
        root.path().to_str().unwrap(),
        TranscriptLedgerStoreOptions::default(),
    )
    .unwrap();
    ScriptInvocationOrigin {
        ledger_key: store.register_chat_key("1796000000000001").unwrap(),
        view_id: transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap(),
        run_id: run.to_owned(),
        ownership_epoch: "owner-1".into(),
        lifetime: CancellationToken::new(),
        profile: ScriptTurnProfile::Interactive,
        policy_revision: "1".into(),
        permissions: ScriptPermissions::default(),
        scope: AgentResourceScope {
            executor_id: "remote-1".into(),
            instance_id: "worker-1".into(),
            integration_id: "synthetic-provider".into(),
        },
    }
}

fn done(result: ScriptReturn) -> ScriptStepReply {
    ScriptStepReply::Done {
        result,
        persist: None,
    }
}

async fn wait_for(ports: &Fake, ready: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while !ready() {
            ports.next.notified().await;
        }
    })
    .await
    .expect("script task progressed");
}

#[tokio::test]
async fn two_pass_chat_id_preserves_origin_and_fifo_order() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            let chat = origin("first-run");
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    index: 0,
                    call: ScriptCall::ChatId,
                },
                done(ScriptReturn::Value(ScriptValue::String(
                    chat.ledger_key.chat_id().into(),
                ))),
                done(ScriptReturn::Null),
            ]);
            let scripts = ScriptInvocations::new(ports.clone());
            assert!(scripts.enqueue(&chat, 7, "", Ok("return chat_id()")));
            assert!(scripts.enqueue(&origin("second-run"), 9, "", Ok("return nil")));
            wait_for(&ports, || ports.results.borrow().len() == 2).await;
            let requests = ports.requests.borrow();
            assert_eq!(requests.len(), 3);
            assert!(requests.iter().all(|(id, _)| id == "remote-1"));
            assert!(requests[0].1.answers.is_empty());
            assert_eq!(
                requests[1].1.answers,
                vec![ScriptAnswer {
                    index: 0,
                    call_digest: ScriptCall::ChatId.digest().unwrap(),
                    outcome: ScriptOutcome::Success(ScriptCallResult::ChatId {
                        chat_id: chat.ledger_key.chat_id().into(),
                    }),
                }]
            );
            assert_eq!(requests[2].1.source, "return nil");
            assert!(requests[2].1.answers.is_empty());
            let results = ports.results.borrow();
            assert_eq!(
                results
                    .iter()
                    .map(|(ordinal, _)| *ordinal)
                    .collect::<Vec<_>>(),
                [7, 9]
            );
            assert_eq!(
                results[0].1.value,
                ScriptReturn::Value(ScriptValue::String(chat.ledger_key.chat_id().into()))
            );
        })
        .await;
}

#[tokio::test]
async fn invalid_index_call_profile_and_unrequested_state_fail_without_another_step() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.replies.borrow_mut().extend([
                ScriptStepReply::Need {
                    index: 1,
                    call: ScriptCall::ChatId,
                },
                ScriptStepReply::Need {
                    index: 0,
                    call: ScriptCall::Children {
                        limit: 0,
                        offset: 0,
                    },
                },
                ScriptStepReply::Emitted { items: Vec::new() },
                ScriptStepReply::Done {
                    result: ScriptReturn::Silent,
                    persist: Some(ScriptObject::new()),
                },
            ]);
            let scripts = ScriptInvocations::new(ports.clone());
            for ordinal in 1..=4 {
                assert!(scripts.enqueue(&origin("run"), ordinal, "", Ok("return chat_id()")));
            }
            wait_for(&ports, || ports.results.borrow().len() == 4).await;
            assert_eq!(ports.requests.borrow().len(), 4);
            for (_, result) in ports.results.borrow().iter() {
                assert_eq!(result.status, ScriptResultStatus::Error);
                assert_eq!(result.error.as_ref().unwrap().code, "INVALID_STEP_REPLY");
            }
        })
        .await;
}

#[tokio::test]
async fn cancellation_removes_matching_pending_work_and_interrupts_active_step() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            let scripts = ScriptInvocations::new(ports.clone());
            let chat = origin("run");
            assert!(scripts.enqueue(&chat, 1, "", Ok("return chat_id()")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            for ordinal in 2..=MAX_CHAT_REQUESTS as u64 {
                assert!(scripts.enqueue(&chat, ordinal, "", Ok("return chat_id()")));
            }
            assert!(!scripts.enqueue(&chat, 99, "", Ok("return chat_id()")));
            scripts.discard_run(chat.ledger_key.chat_id(), "run");
            assert!(ports.signal.borrow().as_ref().unwrap().is_cancelled());
            ports.pause.set(false);
            ports
                .replies
                .borrow_mut()
                .push_back(done(ScriptReturn::Silent));
            assert!(scripts.enqueue(&origin("new-run"), 100, "", Ok("return")));
            wait_for(&ports, || ports.results.borrow().len() == 1).await;
            assert_eq!(ports.results.borrow()[0].0, 100);
            assert_eq!(ports.requests.borrow().len(), 2);
            scripts.shutdown();
            scripts.drain().await;
        })
        .await;
}

#[tokio::test]
async fn ownership_drift_while_the_executor_waits_discards_the_reply() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(Fake::default());
            ports.pause.set(true);
            ports
                .replies
                .borrow_mut()
                .extend([done(ScriptReturn::Null), done(ScriptReturn::Silent)]);
            let scripts = ScriptInvocations::new(ports.clone());
            let chat = origin("run");
            assert!(scripts.enqueue(&chat, 1, "", Ok("return nil")));
            wait_for(&ports, || ports.requests.borrow().len() == 1).await;
            ports.stale.set(true);
            ports.gate.notify_one();
            tokio::task::yield_now().await;
            assert!(ports.results.borrow().is_empty());
            assert!(!scripts.enqueue(&chat, 2, "", Ok("return")));
            scripts.shutdown();
            scripts.drain().await;
        })
        .await;
}
