use std::{
    cell::{Cell, RefCell},
    error::Error,
    io,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::executor_disconnect::{ExecutorSessionLostError, as_agent_call_error};
use garcon_cases::{CaseError, replay, text};
use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_execution::{
    producer_bindings::{
        LaunchSettledEvent, ProducerBindingEvents, ProducerBindingOptions, ProducerBindingTarget,
        ProducerBindings, TranscriptProducerLease,
    },
    turn_terminal_settlement::ProducerLeaseState,
};
use garcon_interface::{
    errors::AgentDeliveryOutcome,
    producer::{
        AgentLaunchOutcome, AgentProducedRow, AgentProducerBindRequest, AgentProducerControlEvent,
        AgentProducerEvent, AgentProducerNotification, AgentProducerNotificationEvent,
        AgentProducerSink, AgentProducers, AgentRunFailureDetail, AgentRunOutcome,
        RemoteProducerConsumer, RemoteProducerDisposition, RemoteProducerFrame,
        RemoteProducerReceipt,
    },
    resources::{AgentProducerBinding, AgentResourceScope, ExecutorCallOptions, ExecutorResult},
};
use garcon_js::performance_now_ms;
use garcon_ledger::{
    contracts::{LedgerRowData, transcript_view_id},
    producer_lease::{ProducerLease, WriterReadiness},
    service::TranscriptLedgerService,
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};
use tokio_util::sync::CancellationToken;

type Listener = Rc<dyn Fn(AgentProducerNotification) -> ExecutorResult<()>>;

#[derive(Default)]
struct Log {
    calls: RefCell<Vec<Value>>,
    errors: RefCell<Vec<Value>>,
    scopes: Cell<usize>,
    subscriptions: Cell<usize>,
    unsubscriptions: Cell<usize>,
}

impl Log {
    fn push(&self, call: Value) {
        self.calls.borrow_mut().push(call);
    }
}

fn record(value: &impl Serialize) -> Value {
    garcon_js::json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

fn error_result(error: &(dyn Error + 'static)) -> Value {
    json!({
        "error": error.to_string(),
        "outcome": as_agent_call_error(error).map(|error| error.outcome.as_str()),
    })
}

fn binding_result(result: ExecutorResult<AgentProducerBinding>) -> Value {
    match result {
        Ok(binding) => json!({"kind": binding.kind}),
        Err(error) => error_result(error.as_ref()),
    }
}

impl ProducerBindingEvents for Log {
    fn on_error(&self, error: &(dyn Error + 'static)) {
        self.errors.borrow_mut().push(error_result(error));
    }

    fn on_publication_failed(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        error: &AgentRunFailureDetail,
    ) -> ExecutorResult<()> {
        self.push(json!(["failure", chat, lease.closed(), error]));
        Err(io::Error::other("Synthetic terminal failure").into())
    }

    fn on_publication_gap(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutorResult<bool> {
        self.push(json!(["gap", chat, lease.closed()]));
        Ok(true)
    }

    fn on_launch_settled(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        agent: &str,
        event: LaunchSettledEvent,
    ) -> ExecutorResult<()> {
        self.push(json!([
            "launch",
            chat,
            lease.closed(),
            agent,
            record(&AgentProducerControlEvent::LaunchSettled {
                run_id: event.run_id,
                outcome: event.outcome
            })
        ]));
        Ok(())
    }

    fn on_steerable(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
        run: &str,
    ) -> ExecutorResult<()> {
        self.push(json!(["steerable", chat, lease.closed(), run]));
        Ok(())
    }
}

struct Lease {
    log: Rc<Log>,
    label: String,
    closed: Cell<bool>,
    on_closed: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl AgentProducerSink for Lease {
    fn publish(&self, event: AgentProducerEvent) -> ExecutorResult<()> {
        if self.closed() {
            return Err(io::Error::other("Closed route received an event").into());
        }
        if self.label == "fenced" {
            return Err(
                io::Error::other("Transcript ledger is fenced for chat fenced-chat").into(),
            );
        }
        self.log
            .push(json!(["publish", self.label, record(&event)]));
        Ok(())
    }
}

impl ProducerLeaseState for Lease {
    fn closed(&self) -> bool {
        self.closed.get()
    }
}

impl Lease {
    fn close(&self) {
        if !self.closed.replace(true) {
            self.log.push(json!(["lease-closed", self.label]));
            for listener in self.on_closed.take() {
                listener();
            }
        }
    }
}

impl TranscriptProducerLease for Lease {
    fn on_closed(self: Rc<Self>, listener: Box<dyn FnOnce()>) {
        if self.closed() {
            listener();
        } else {
            self.on_closed.borrow_mut().push(listener);
        }
    }

    fn close(&self) -> ExecutorResult<()> {
        self.close();
        Ok(())
    }
}

struct Producers {
    log: Rc<Log>,
    scenario: String,
    scope: AgentResourceScope,
    reconnecting: Cell<bool>,
    registering: Notify,
    worker_close: CancellationToken,
    closed: Notify,
    requests: RefCell<Vec<AgentProducerBinding>>,
    listeners: RefCell<Vec<Listener>>,
    consumer: RefCell<Option<Rc<dyn RemoteProducerConsumer>>>,
}

#[async_trait(?Send)]
impl AgentProducers for Producers {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(self.scope.clone())
    }

    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.log.push(json!(["bind", request.chat_id]));
        self.requests.borrow_mut().push(request.binding);
        if self.scenario == "exhausted"
            || (self.scenario == "retry" && self.requests.borrow().len() < 3)
        {
            return Err(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::NotDispatched,
                "session lost",
            )
            .into());
        }
        if matches!(self.scenario.as_str(), "close-during-bind" | "join-cancel") {
            self.registering.notified().await;
        }
        Ok(())
    }

    async fn close(
        &self,
        _: AgentProducerBinding,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.log.push(json!(["close"]));
        if matches!(
            self.scenario.as_str(),
            "close-during-bind" | "replace-while-closing"
        ) {
            self.worker_close.cancelled().await;
        }
        self.closed.notify_one();
        Ok(())
    }

    fn detach(&self, _: AgentProducerBinding) {}

    fn install_remote_consumer(
        &self,
        consumer: Rc<dyn RemoteProducerConsumer>,
    ) -> Option<Box<dyn Fn()>> {
        if self.scenario != "remote" {
            return None;
        }
        self.consumer.replace(Some(consumer));
        Some(Box::new(|| {}))
    }

    fn subscribe(&self, listener: Listener) -> Box<dyn Fn()> {
        self.log.subscriptions.set(self.log.subscriptions.get() + 1);
        self.listeners.borrow_mut().push(listener);
        let log = self.log.clone();
        Box::new(move || log.unsubscriptions.set(log.unsubscriptions.get() + 1))
    }
}

impl Producers {
    fn new(scenario: &str, log: Rc<Log>) -> Self {
        Self {
            log,
            scenario: scenario.into(),
            scope: AgentResourceScope {
                executor_id: "local".into(),
                instance_id: "worker".into(),
                integration_id: "test".into(),
            },
            reconnecting: Cell::default(),
            registering: Notify::new(),
            worker_close: CancellationToken::new(),
            closed: Notify::new(),
            requests: RefCell::default(),
            listeners: RefCell::default(),
            consumer: RefCell::default(),
        }
    }

    fn target(self: &Rc<Self>) -> ProducerBindingTarget {
        let producer = self.clone();
        ProducerBindingTarget {
            agent_id: "test".into(),
            producers: self.clone(),
            read_scope: Rc::new(move || {
                producer.log.scopes.set(producer.log.scopes.get() + 1);
                if producer.reconnecting.get() {
                    return Err(io::Error::other("Executor is reconnecting").into());
                }
                producer.scope()
            }),
        }
    }

    fn emit(&self, binding: &AgentProducerBinding, event: AgentProducerNotificationEvent) {
        for listener in self.listeners.borrow().iter() {
            listener(AgentProducerNotification {
                binding: binding.clone(),
                event: event.clone(),
            })
            .unwrap();
        }
    }

    fn rows(&self, binding: &AgentProducerBinding) {
        self.emit(
            binding,
            AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows { rows: vec![] }),
        );
    }

    fn control(&self, binding: &AgentProducerBinding, event: AgentProducerControlEvent) {
        self.emit(binding, AgentProducerNotificationEvent::Control(event));
    }
}

struct Fixture {
    log: Rc<Log>,
    bindings: Rc<ProducerBindings>,
    producers: Rc<Producers>,
}

impl Fixture {
    fn new(scenario: &str) -> Self {
        let log = Rc::new(Log::default());
        let ids = Cell::new(0);
        let bindings = Rc::new(ProducerBindings::new(log.clone(), move || {
            ids.set(ids.get() + 1);
            format!("binding-{}", ids.get())
        }));
        let producers = Rc::new(Producers::new(scenario, log.clone()));
        Self {
            log,
            bindings,
            producers,
        }
    }

    fn lease(&self, label: &str) -> Rc<dyn TranscriptProducerLease> {
        Rc::new(Lease {
            log: self.log.clone(),
            label: label.into(),
            closed: Cell::default(),
            on_closed: RefCell::default(),
        })
    }

    async fn bind(
        &self,
        chat: &str,
        lease: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutorResult<AgentProducerBinding> {
        self.bindings
            .bind(
                self.producers.target(),
                chat,
                lease.clone(),
                ProducerBindingOptions::default(),
            )
            .await
    }
}

#[tokio::test]
async fn subscription_stays_live_until_the_binding_owner_drops() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("dedup");
            let lease = fixture.lease("chat");
            fixture.bind("chat", &lease).await.unwrap();
            fixture.bind("chat", &lease).await.unwrap();
            assert_eq!(fixture.log.subscriptions.get(), 1);
            assert_eq!(fixture.log.unsubscriptions.get(), 0);
            drop(fixture.bindings);
            assert_eq!(fixture.log.unsubscriptions.get(), 1);
        })
        .await;
}

async fn trace(scenario: &str) -> Value {
    let fixture = Fixture::new(scenario);
    let Fixture {
        log,
        bindings,
        producers,
    } = &fixture;
    let mut result = Vec::new();
    match scenario {
        "dedup" => {
            for _ in 0..3 {
                let lease = fixture.lease("chat");
                let binding = fixture.bind("chat", &lease).await.unwrap();
                result.push(json!(
                    binding == fixture.bind("chat", &lease).await.unwrap()
                ));
                lease.close().unwrap();
            }
        }
        "publication-failed" | "sink-error" => {
            let bad = fixture.lease(if scenario == "sink-error" {
                "fenced"
            } else {
                "failed"
            });
            let good = fixture.lease("healthy");
            let binding = fixture.bind("bad", &bad).await.unwrap();
            let other = fixture.bind("healthy", &good).await.unwrap();
            if scenario == "publication-failed" {
                producers.control(
                    &binding,
                    AgentProducerControlEvent::PublicationFailed {
                        error: AgentRunFailureDetail {
                            code: "OUTCOME_UNKNOWN".into(),
                            message: Some("Synthetic publication failure".into()),
                        },
                    },
                );
            }
            producers.rows(&binding);
            producers.rows(&other);
            result.extend([json!(bad.closed()), json!(good.closed())]);
            bad.close().unwrap();
            good.close().unwrap();
        }
        "scope-unavailable" => {
            let lease = fixture.lease("chat");
            let binding = fixture.bind("chat", &lease).await.unwrap();
            producers.reconnecting.set(true);
            producers.rows(&binding);
            for slot in 0..4 {
                let mut other = binding.clone();
                *match slot {
                    0 => &mut other.scope.instance_id,
                    1 => &mut other.scope.executor_id,
                    2 => &mut other.scope.integration_id,
                    _ => &mut other.id,
                } = "another".into();
                producers.rows(&other);
            }
            result.push(binding_result(
                fixture.bind("offline", &fixture.lease("offline")).await,
            ));
            lease.close().unwrap();
        }
        "close-during-bind" => {
            let lease = fixture.lease("chat");
            let (first, second, ()) = tokio::join!(biased;
            fixture.bind("chat", &lease), fixture.bind("chat", &lease), async {
                lease.close().unwrap();
                producers.registering.notify_one();
            });
            result.extend([
                binding_result(first),
                binding_result(second),
                binding_result(fixture.bind("chat", &lease).await),
            ]);
            producers.worker_close.cancel();
        }
        "replace-while-closing" => {
            let old = fixture.lease("old");
            let previous = fixture.bind("chat", &old).await.unwrap();
            old.close().unwrap();
            let lease = fixture.lease("new");
            let next = fixture.bind("chat", &lease).await.unwrap();
            producers.rows(&previous);
            producers.rows(&next);
            result.push(binding_result(fixture.bind("chat", &old).await));
            lease.close().unwrap();
            producers.worker_close.cancel();
        }
        "control-events" => {
            let lease = fixture.lease("chat");
            let binding = fixture.bind("chat", &lease).await.unwrap();
            let effects = log.clone();
            bindings.on_started("run".into(), move || {
                effects.push(json!(["started"]));
                Some(Box::pin(async {
                    Err(io::Error::other("Synthetic start failure").into())
                }))
            });
            result.push(json!(bindings.has_started("run")));
            for _ in 0..2 {
                producers.control(
                    &binding,
                    AgentProducerControlEvent::Started {
                        run_id: "run".into(),
                    },
                );
            }
            result.push(json!(bindings.has_started("run")));
            producers.control(
                &binding,
                AgentProducerControlEvent::Steerable {
                    run_id: "run".into(),
                },
            );
            producers.control(&binding, AgentProducerControlEvent::PublicationGap);
            producers.control(
                &binding,
                AgentProducerControlEvent::LaunchSettled {
                    run_id: "run".into(),
                    outcome: AgentLaunchOutcome::Failed {
                        error: AgentRunFailureDetail {
                            code: "OUTCOME_UNKNOWN".into(),
                            message: None,
                        },
                    },
                },
            );
            producers.emit(
                &binding,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    run_id: "run".into(),
                    outcome: AgentRunOutcome::Interrupted,
                    working_directory: None,
                }),
            );
            result.push(json!(bindings.has_started("run")));
            lease.close().unwrap();
        }
        "join-cancel" => {
            let lease = fixture.lease("chat");
            let (first, ()) = tokio::join!(biased; fixture.bind("chat", &lease), async {
                let expired = bindings.bind(producers.target(), "chat", lease.clone(), ProducerBindingOptions {
                    call: ExecutorCallOptions { dispatch_deadline: Some(performance_now_ms() + 10.0), ..Default::default() },
                    ..Default::default()
                }).await;
                result.push(binding_result(expired));
                let signal = CancellationToken::new();
                let stopped = bindings.bind(producers.target(), "chat", lease.clone(), ProducerBindingOptions {
                    call: ExecutorCallOptions { signal: Some(signal.clone()), ..Default::default() },
                    abort_reason: Some(Rc::new(|| io::Error::other("Synthetic stop").into())),
                });
                let (stopped, ()) = tokio::join!(biased; stopped, async { signal.cancel() });
                result.push(binding_result(stopped));
                producers.registering.notify_one();
            });
            result.push(binding_result(first));
            lease.close().unwrap();
        }
        "retry" => {
            let lease = fixture.lease("chat");
            result.push(binding_result(fixture.bind("chat", &lease).await));
            let requests = producers.requests.borrow();
            assert_eq!(requests.len(), 3);
            assert_ne!(requests[0].id, requests[1].id);
            assert_ne!(requests[1].id, requests[2].id);
            lease.close().unwrap();
        }
        _ => panic!("unknown scenario {scenario}"),
    }
    tokio::task::yield_now().await;
    json!({ "result": result, "calls": *log.calls.borrow(), "errors": *log.errors.borrow(),
        "scopes": log.scopes.get(), "subscriptions": log.subscriptions.get() })
}

#[test]
fn producer_binding_recordings() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/producer-bindings"),
        |function, args| {
            if function != "producerBindingsTrace" {
                return Err(CaseError::unhandled(function));
            }
            let scenario = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing bindings scenario"))?;
            local
                .block_on(&runtime, async {
                    tokio::time::timeout(Duration::from_secs(2), trace(scenario)).await
                })
                .map_err(|error| CaseError::undeliverable(error.to_string()))
        },
    );
}

#[tokio::test]
async fn does_not_retain_replaced_integrations_after_their_final_binding_closes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("live");
            for _ in 0..10 {
                let producer = Rc::new(Producers::new("retiring", fixture.log.clone()));
                let weak = Rc::downgrade(&producer);
                let lease = fixture.lease("chat");
                fixture
                    .bindings
                    .bind(
                        producer.target(),
                        "chat",
                        lease.clone(),
                        ProducerBindingOptions::default(),
                    )
                    .await
                    .unwrap();
                lease.close().unwrap();
                producer.closed.notified().await;
                drop(producer);
                assert!(weak.upgrade().is_none());
            }
            let lease = fixture.lease("replacement");
            fixture.bind("chat", &lease).await.unwrap();
            lease.close().unwrap();
            fixture.producers.closed.notified().await;
        })
        .await;
}

#[tokio::test]
async fn dropping_the_first_waiter_does_not_drop_worker_registration() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("join-cancel");
            let lease = fixture.lease("chat");
            {
                let first = fixture.bind("chat", &lease);
                tokio::pin!(first);
                tokio::select! {
                    biased;
                    _ = &mut first => panic!("registration settled early"),
                    () = std::future::ready(()) => {},
                }
            }
            assert_eq!(fixture.producers.requests.borrow().len(), 1);
            fixture.producers.registering.notify_one();
            let binding = fixture.bind("chat", &lease).await.unwrap();
            assert_eq!(fixture.producers.requests.borrow().as_slice(), [binding]);
            lease.close().unwrap();
            fixture.producers.closed.notified().await;
        })
        .await;
}

#[tokio::test]
async fn concurrent_waiters_keep_the_concrete_session_loss_after_exhausted_retries() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("exhausted");
            let lease = fixture.lease("chat");
            let (first, second) =
                tokio::join!(fixture.bind("chat", &lease), fixture.bind("chat", &lease),);
            for result in [first, second] {
                let error = result.unwrap_err();
                assert!(error.is::<ExecutorSessionLostError>());
                assert_eq!(
                    as_agent_call_error(error.as_ref()).unwrap().outcome,
                    AgentDeliveryOutcome::NotDispatched,
                );
            }
            assert_eq!(fixture.producers.requests.borrow().len(), 3);
            lease.close().unwrap();
        })
        .await;
}

#[tokio::test]
async fn closing_a_real_ledger_lease_closes_its_executor_binding() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("dedup");
            let lease: Rc<dyn TranscriptProducerLease> =
                ProducerLease::new(|_, _| Ok(()), |_| Ok(()));
            fixture.bind("chat", &lease).await.unwrap();
            lease.close().unwrap();
            tokio::time::timeout(Duration::from_secs(2), fixture.producers.closed.notified())
                .await
                .expect("executor binding cleanup did not run");
        })
        .await;
}

#[tokio::test]
async fn started_callback_panics_stay_local_to_their_run() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new("control-events");
            let Fixture {
                log,
                bindings,
                producers,
            } = &fixture;
            let lease = fixture.lease("chat");
            let binding = fixture.bind("chat", &lease).await.unwrap();
            let started = |run: &str| {
                producers.control(
                    &binding,
                    AgentProducerControlEvent::Started { run_id: run.into() },
                );
            };
            let calls = Rc::new(Cell::new(0));
            bindings.on_started("callback".into(), {
                let calls = calls.clone();
                move || {
                    calls.set(calls.get() + 1);
                    panic!("synthetic callback panic")
                }
            });
            started("callback");
            started("callback");
            assert_eq!(
                calls.get(),
                1,
                "a repeated Started does not replay the callback"
            );
            assert!(bindings.has_started("callback"));

            bindings.on_started("inline".into(), || {
                Some(Box::pin(async { panic!("synthetic inline panic") }))
            });
            started("inline");

            let (release, held) = tokio::sync::oneshot::channel::<()>();
            bindings.on_started("held".into(), move || {
                Some(Box::pin(async move {
                    held.await.unwrap();
                    panic!("synthetic continuation panic")
                }))
            });
            started("held");
            release.send(()).unwrap();
            tokio::task::yield_now().await;

            let ran = Rc::new(Cell::new(false));
            bindings.on_started("other".into(), {
                let ran = ran.clone();
                move || {
                    ran.set(true);
                    Some(Box::pin(async { Ok(()) }))
                }
            });
            started("other");
            tokio::task::yield_now().await;
            assert!(ran.get(), "later notifications still reach their runs");
            assert!(
                log.errors.borrow().is_empty(),
                "a contained panic is not reported as an error"
            );
            lease.close().unwrap();
        })
        .await;
}

struct IdleLedger {
    _root: tempfile::TempDir,
    _service: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    lease: Rc<ProducerLease>,
}

impl IdleLedger {
    /// Opens a session lease on an idle chat, then evicts the chat's writer.
    async fn evicted(chat: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(),
                TranscriptLedgerStoreOptions {
                    connection_cache_size: Some(1),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        store
            .seed_view_for_test(
                chat,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("view").unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
        let service = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        ));
        let key = store.capture_chat_key(chat).unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let lease = service.open_producer(chat, "test").unwrap();
        drop(pin);
        store.evict_if_idle(&key).await.unwrap();
        assert!(store.installed_writers_for_test().is_empty());
        assert!(matches!(lease.ready_writer(), WriterReadiness::Cold));
        Self {
            _root: root,
            _service: service,
            store,
            lease,
        }
    }

    fn installed(&self) -> bool {
        !self.store.installed_writers_for_test().is_empty()
    }

    async fn assistant_rows(&self, chat: &str, count: usize) -> Vec<String> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let rows = self
                    .store
                    .with_pin_for_test(chat, |pinned| pinned.current_rows(chat))
                    .await
                    .unwrap();
                let contents: Vec<_> = rows
                    .into_iter()
                    .filter_map(|row| match row.data {
                        LedgerRowData::ProviderRow {
                            message: ChatMessage::Assistant(message),
                        } => Some(message.content),
                        _ => None,
                    })
                    .collect();
                if contents.len() >= count {
                    return contents;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("queued rows did not commit")
    }
}

fn assistant(content: &str) -> AgentProducerEvent {
    AgentProducerEvent::Rows {
        rows: vec![AgentProducedRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: "2026-12-01T00:00:00.000Z".into(),
                content: content.into(),
                questions: None,
            }),
            provider_meta: None,
        }],
    }
}

#[tokio::test]
async fn late_events_on_an_evicted_writer_rewarm_it_off_the_loop_and_commit_in_order() {
    LocalSet::new()
        .run_until(async {
            let ledger = IdleLedger::evicted("late").await;
            let fixture = Fixture::new("warm");
            let lease: Rc<dyn TranscriptProducerLease> = ledger.lease.clone();
            let binding = fixture.bind("late", &lease).await.unwrap();
            for content in ["late 1", "late 2", "late 3"] {
                fixture.producers.emit(
                    &binding,
                    AgentProducerNotificationEvent::Provider(assistant(content)),
                );
            }
            // Nothing opened on the loop: the route queued behind an off-loop warm.
            assert!(!ledger.installed());
            assert_eq!(
                ledger.assistant_rows("late", 3).await,
                ["late 1", "late 2", "late 3"]
            );
            // With the writer warm again, delivery is inline.
            fixture.producers.emit(
                &binding,
                AgentProducerNotificationEvent::Provider(assistant("inline")),
            );
            assert_eq!(
                ledger
                    .store
                    .with_installed_pin_for_test("late", |pinned| pinned.current_rows("late"))
                    .unwrap()
                    .len(),
                4
            );
            assert!(fixture.log.errors.borrow().is_empty());
            lease.close().unwrap();
            ledger.store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn remote_frames_for_an_evicted_writer_settle_only_after_they_commit() {
    LocalSet::new()
        .run_until(async {
            let ledger = IdleLedger::evicted("remote").await;
            let fixture = Fixture::new("remote");
            let lease: Rc<dyn TranscriptProducerLease> = ledger.lease.clone();
            let binding = fixture.bind("remote", &lease).await.unwrap();
            let consumer = fixture.producers.consumer.borrow().clone().unwrap();
            let settled = Rc::new(RefCell::new(Vec::new()));
            let lifetime = CancellationToken::new();
            for (seq, content) in [(1, "remote 1"), (2, "remote 2")] {
                let raw = serde_json::to_string(&AgentProducerNotificationEvent::Provider(
                    assistant(content),
                ))
                .unwrap();
                let settled = settled.clone();
                let receipt = RemoteProducerReceipt::new(lifetime.clone(), move |settlement| {
                    settled.borrow_mut().push((seq, settlement.disposition));
                });
                let frame = RemoteProducerFrame {
                    binding: binding.clone(),
                    connection_id: "connection".into(),
                    seq,
                    missing_before: None,
                    wire_bytes: raw.len(),
                    raw_event: Some(raw.into()),
                };
                assert!(consumer.try_offer(frame, receipt).is_ok());
            }
            // The worker keeps both frames until their commits settle them.
            assert!(settled.borrow().is_empty());
            assert!(!ledger.installed());
            assert_eq!(
                ledger.assistant_rows("remote", 2).await,
                ["remote 1", "remote 2"]
            );
            assert_eq!(
                settled.borrow().as_slice(),
                [
                    (1, RemoteProducerDisposition::Registered),
                    (2, RemoteProducerDisposition::Registered),
                ]
            );
            lease.close().unwrap();
            ledger.store.close_for_test().await.unwrap();
        })
        .await;
}
