//! Native counterparts to legacy/server/remote/__tests__/producer-delivery.test.ts.

use crate::{remote_fault_test, support::remote_faults};

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use garcon_agents_common::execution::runtime_events::{AgentRuntimeEvent, ProviderRunOutcome};
use garcon_base::{log::Logger, subscription::Subscription};
use garcon_contract::{
    chat_types::ChatMessage, command_output::CommandWorkingDirectory,
    transcript_notice_details::is_publication_gap_notice_detail,
};
use garcon_execution::{TestRemoteProducerBudget, TestRemoteProducerCredit};
use garcon_interface::{
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    producer::{
        AgentProducerControlEvent as Control, AgentProducerEvent as Event,
        AgentProducerNotification,
        AgentProducerNotificationEvent::{self as Notification, Control as ControlEvent, Provider},
        AgentRunFailureDetail, RemoteProducerConsumer, RemoteProducerDisposition,
        RemoteProducerFrame, RemoteProducerOfferRefusal, RemoteProducerReceipt,
        RemoteProducerSettlement,
    },
    resources::AgentProducerBinding,
};
use garcon_ledger::contracts::{LedgerNoticeDetail, LedgerRowData, RunOutcome};
use remote_faults::{
    Fixture, NativeProvider, assistant_row, context, context_for_chat,
    in_both_directions_with_logger, in_both_directions_with_provider, start,
    turns::{Turns, start_options},
};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};

const RUN: &str = "synthetic-run";
const ACK_PEER_CHAT: &str = "2222222222222222";
const ACK_PEER_RUN: &str = "ack-peer";

#[derive(Default)]
struct Log {
    warnings: RefCell<Vec<String>>,
    errors: RefCell<Vec<String>>,
}

impl Logger for Log {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.warnings.borrow_mut().push(message.into());
    }
    fn error(&self, message: &str) {
        self.errors.borrow_mut().push(message.into());
    }
}

async fn running(fixture: &Fixture) -> Rc<AgentIntegration> {
    let integration = fixture.integration().await;
    start_running(fixture, &integration).await;
    integration
}

async fn start_running(fixture: &Fixture, integration: &AgentIntegration) {
    let ctx = context(integration, &fixture.project, RUN).await;
    integration.execution.start(start(ctx), None).await.unwrap();
}

fn row(native: &NativeProvider, content: &str) {
    native.publish(
        0,
        AgentRuntimeEvent::Rows {
            rows: vec![assistant_row(content)],
        },
    );
}

fn collect(integration: &AgentIntegration) -> (Rc<RefCell<Vec<Notification>>>, Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let received = events.clone();
    let subscription = Subscription::new(integration.producers.subscribe(Rc::new(move |event| {
        received.borrow_mut().push(event.event);
        Ok(())
    })));
    (events, subscription)
}

fn deliveries(events: &[Notification]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            Provider(Event::Rows { rows }) => {
                let ChatMessage::Assistant(message) = &rows[0].message else {
                    panic!("expected assistant row");
                };
                Some(format!("rows:{}", message.content))
            }
            ControlEvent(Control::PublicationGap) => Some("gap".into()),
            ControlEvent(Control::PublicationFailed { .. }) => Some("failed".into()),
            _ => None,
        })
        .collect()
}

fn durable_deliveries(rows: &[LedgerRowData]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match row {
            LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(message),
            } => Some(format!("rows:{}", message.content)),
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } if is_publication_gap_notice_detail(detail.as_value()) => Some("gap".into()),
            _ => None,
        })
        .collect()
}

fn watch_sessions(fixture: &Fixture) -> (Rc<Cell<usize>>, Subscription) {
    let sessions = Rc::new(Cell::new(0));
    let seen = sessions.clone();
    let subscription = fixture
        .worker_link
        .on_session(Rc::new(move |_| {
            seen.set(seen.get() + 1);
            Ok(())
        }))
        .unwrap();
    (sessions, subscription)
}

#[derive(Default)]
struct HeldReceipts {
    pending: RefCell<BTreeMap<u64, (RemoteProducerFrame<'static>, RemoteProducerReceipt)>>,
    admitted: RefCell<Vec<u64>>,
    settled: RefCell<Vec<u64>>,
    arrived: Notify,
    ack_peer: RefCell<Option<String>>,
}

fn no_op() -> RemoteProducerSettlement {
    RemoteProducerSettlement {
        disposition: RemoteProducerDisposition::NoOp,
        preceding_gap_registered: false,
        finished_launch: None,
        failure: None,
    }
}

fn wire_seq(value: &Value) -> u64 {
    value.as_f64().unwrap() as u64
}

impl RemoteProducerConsumer for HeldReceipts {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        let event: garcon_js::json::Opaque =
            garcon_js::json::from_str_in_transcript_envelope(frame.raw_event.as_deref().unwrap())
                .unwrap();
        if event["type"] != "rows" || self.ack_peer.borrow().as_ref() == Some(&frame.binding.id) {
            receipt.settle(no_op());
            return Ok(());
        }
        assert!(frame.missing_before.is_none());
        assert!(frame.wire_bytes > frame.raw_event.as_ref().unwrap().len());
        self.admitted.borrow_mut().push(frame.seq);
        assert!(
            self.pending
                .borrow_mut()
                .insert(frame.seq, (frame.into_owned(), receipt))
                .is_none()
        );
        self.arrived.notify_one();
        Ok(())
    }

    fn binding_failed(&self, _: AgentProducerBinding, error: AgentRunFailureDetail) {
        panic!("healthy replay failed: {error:?}");
    }

    fn notify(&self, _: AgentProducerNotification) {}
}

impl HeldReceipts {
    async fn start_ack_peer(&self, fixture: &Fixture, integration: &AgentIntegration) -> String {
        let ctx =
            context_for_chat(integration, &fixture.project, ACK_PEER_CHAT, ACK_PEER_RUN).await;
        let id = ctx.producer_binding.id.clone();
        self.ack_peer.replace(Some(id.clone()));
        integration.execution.start(start(ctx), None).await.unwrap();
        id
    }

    async fn wait_for(&self, seq: u64) {
        while !self.pending.borrow().contains_key(&seq) {
            self.arrived.notified().await;
        }
    }

    fn settle(&self, seq: u64) {
        let (frame, receipt) = self.pending.borrow_mut().remove(&seq).unwrap();
        self.settled.borrow_mut().push(seq);
        drop(frame);
        assert!(receipt.can_settle());
        receipt.settle(no_op());
    }
}

async fn flush_ack_with_peer(
    acks: &mut remote_faults::Frames,
    peer: &str,
    target: u64,
    held: &str,
    ceiling: u64,
) {
    loop {
        let frame = acks.recv().await.unwrap();
        let mut reached = false;
        for entry in frame.body["acknowledgements"].as_array().unwrap() {
            let seq = wire_seq(&entry["seq"]);
            if entry["bindingId"] == held {
                assert!(seq <= ceiling, "ACK crossed the held receipt: {entry}");
            }
            reached |= entry["bindingId"] == peer && seq == target;
        }
        if reached {
            return;
        }
    }
}

remote_fault_test! {
async fn ack_and_resume_do_not_release_an_admitted_but_unsettled_suffix() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let consumer = Rc::new(HeldReceipts::default());
        let _installed = Subscription::new(integration.producers.install_remote_consumer(consumer.clone()).unwrap());
        let (events, _tap) = collect(&integration);
        start_running(fixture, &integration).await;
        let peer = consumer.start_ack_peer(fixture, &integration).await;

        let mut rows = fixture.from_worker.observe("producer", "rows");
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        row(&native, "settled prefix");
        let baseline_row = rows.recv().await.unwrap();
        let binding = baseline_row.body["notification"]["binding"]["id"].as_str().unwrap().to_owned();
        let baseline = wire_seq(&baseline_row.body["seq"]);
        let n = baseline + 1;
        row(&native, "pending first");
        let duplicate = rows.recv().await.unwrap();
        assert_eq!(wire_seq(&duplicate.body["seq"]), n);
        let emitting = duplicate.session.clone();
        duplicate.replay_on(&emitting);
        row(&native, "pending second");
        let duplicate = rows.recv().await.unwrap();
        assert_eq!(wire_seq(&duplicate.body["seq"]), n + 1);
        duplicate.replay_on(&emitting);

        consumer.wait_for(n + 1).await;
        consumer.settle(baseline);
        assert_eq!(deliveries(&events.borrow()), ["rows:settled prefix"]);
        loop {
            let ack = acks.recv().await.unwrap();
            let seq = ack.body["acknowledgements"].as_array().unwrap().iter()
                .find(|entry| entry["bindingId"] == binding)
                .map(|entry| wire_seq(&entry["seq"]));
            if let Some(seq) = seq {
                assert!(seq <= baseline, "ACK crossed an unsettled frame");
                if seq == baseline { break; }
            }
        }
        assert_eq!(*consumer.admitted.borrow(), [baseline, n, n + 1]);

        consumer.settle(n + 1);
        assert!(consumer.pending.borrow().contains_key(&n));
        let mut peer_rows = fixture.from_worker.observe("producer", "rows");
        native.publish(1, AgentRuntimeEvent::Rows { rows: vec![assistant_row("ACK flush peer")] });
        let peer_wire = peer_rows.recv().await.unwrap();
        assert_eq!(peer_wire.body["notification"]["binding"]["id"], peer);
        flush_ack_with_peer(&mut acks, &peer, wire_seq(&peer_wire.body["seq"]), &binding, baseline).await;
        // A fresh observer excludes the peer frame from the held binding's replay census.
        let mut rows = fixture.from_worker.observe("producer", "rows");
        let mut resume_calls = fixture.from_controller.observe("request", "producers.resume");
        let mut resume_replies = fixture.from_worker.hold("result", "producers.resume");
        let (old, description) = fixture.hold_primary_replacement().await;
        description.release();
        let resume = resume_calls.recv().await.unwrap();
        let requested = resume.body["request"]["bindings"].as_array().unwrap().iter()
            .find(|entry| entry["binding"]["id"] == binding).unwrap();
        assert_eq!(wire_seq(&requested["acknowledgedSeq"]), baseline,
            "resume crossed an unsettled frame");
        let first = rows.recv().await.unwrap();
        let second = rows.recv().await.unwrap();
        assert_eq!([wire_seq(&first.body["seq"]), wire_seq(&second.body["seq"])], [n, n + 1]);
        assert_ne!(first.session.id, emitting.id);
        assert_eq!(first.session.id, second.session.id);
        let reply = resume_replies.recv().await.unwrap();
        let report = reply.body["value"]["resumed"].as_array().unwrap().iter()
            .find(|entry| entry["bindingId"] == binding).unwrap();
        assert_eq!(wire_seq(&report["replayThroughSeq"]), n + 1);
        assert_eq!(*consumer.settled.borrow(), [baseline, n + 1], "a receipt settled on replay");
        reply.release();
        fixture.ready_after(Some(&old)).await;
        fixture.round_trip().await;
        assert_eq!(*consumer.admitted.borrow(), [baseline, n, n + 1]);
        assert!(!deliveries(&events.borrow()).contains(&"rows:pending first".to_owned()));

        consumer.settle(n);
        let ack = loop {
            let frame = acks.recv().await.unwrap();
            if frame.body["acknowledgements"].as_array().unwrap().iter()
                .any(|entry| entry["bindingId"] == binding && wire_seq(&entry["seq"]) == n + 1)
            { break frame; }
        };
        assert_eq!(ack.session.id, first.session.id);
        first.replay_on(&second.session);
        second.clone().replay_on(&second.session);
        fixture.round_trip().await;
        assert_eq!(*consumer.admitted.borrow(), [baseline, n, n + 1]);
        assert_eq!(*consumer.settled.borrow(), [baseline, n + 1, n]);
        assert_eq!(deliveries(&events.borrow()), [
            "rows:settled prefix", "rows:pending second", "rows:ACK flush peer", "rows:pending first",
        ]);
        assert!(consumer.pending.borrow().is_empty());
    }).await;
}
}

remote_fault_test! {
async fn remote_budget_refusal_keeps_other_bindings_and_the_authenticated_link_live() {
        let log = Rc::new(Log::default());
        in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
            let integration = fixture.integration().await;
            let consumer = Rc::new(BoundedReceipts::default());
            let _installed = Subscription::new(integration.producers.install_remote_consumer(consumer.clone()).unwrap());
            start_running(fixture, &integration).await;
            fixture.round_trip().await;
            let session = fixture.controller.current().unwrap();
            let mut closes = fixture.from_controller.hold("request", "producers.close");
            let mut close_replies = fixture.from_worker.observe("result", "producers.close");
            let mut aborts = fixture.from_controller.observe("request", "execution.abort");
            let mut acks = fixture.from_controller.observe("producer-ack", "");
            let content = "x".repeat(9 * 1024 * 1024);
            let held_count = 3;
            for expected in 1..=held_count {
                row(&native, &content);
                while consumer.held.borrow().len() < expected {
                    consumer.arrived.notified().await;
                }
            }
            // The relay can evict a batch whose admitted bytes A still holds.
            row(&native, &content);
            let close = closes.recv().await.unwrap();
            assert_eq!(close.body["request"]["id"], format!("binding-{RUN}"));
            assert_eq!(close.session.id, session.id);
            assert_eq!(consumer.failures.borrow().as_slice(), [format!("binding-{RUN}")]);
            assert_eq!(log.warnings.take().iter().filter(|warning| warning.contains("Remote producer intake limit exceeded")).count(), 1);
            assert_eq!(consumer.held.borrow().len(), held_count);
            assert!(consumer.held.borrow().iter().all(|(_, receipt, _)| receipt.can_settle()));
            assert!(consumer.reported.borrow().is_empty());

            let ctx = context_for_chat(&integration, &fixture.project, "2222222222222222", "healthy").await;
            let b = ctx.producer_binding.id.clone();
            integration.execution.start(start(ctx), None).await.unwrap();
            close.release();
            close_replies.recv().await.unwrap();
            assert_eq!(native.aborts.get(), 1);
            assert_eq!(native.last_aborted_session.borrow().as_deref(), Some("synthetic-session-0"),
                "worker close must stop only the overloaded operation");
            let mut rows = fixture.from_worker.observe("producer", "rows");
            native.publish(1, AgentRuntimeEvent::Rows { rows: vec![assistant_row("healthy")] });
            let b_row_seq = loop {
                let row = rows.recv().await.unwrap();
                if row.body["notification"]["binding"]["id"] == b {
                    break wire_seq(&row.body["seq"]);
                }
            };
            let ack = loop {
                let ack = acks.recv().await.unwrap();
                if ack.body["acknowledgements"].as_array().unwrap().iter().any(|entry| {
                    entry["bindingId"] == b && wire_seq(&entry["seq"]) == b_row_seq
                }) {
                    break ack;
                }
            };
            assert_eq!(ack.session.id, session.id);
            fixture.controller.test_ping().unwrap().await.unwrap();
            assert_eq!(fixture.controller.current().unwrap().id, session.id);
            assert_eq!(consumer.healthy_rows.get(), 1);
            assert_eq!(consumer.held.borrow().len(), held_count, "A still holds its admitted prefix");
            let bytes = consumer.held.borrow().iter().map(|(frame, _, _)| frame.wire_bytes).sum::<usize>();
            let prefix = consumer.held.borrow().iter().map(|(frame, _, _)| HeldReport::Row(frame.seq)).collect::<Vec<_>>();
            for settled in 1..=held_count {
                consumer.settle_next();
                if settled < held_count {
                    assert_eq!(consumer.reported.borrow().as_slice(), &prefix[..settled]);
                }
            }
            let mut expected = prefix;
            expected.push(HeldReport::Lost(format!("binding-{RUN}")));
            assert_eq!(*consumer.reported.borrow(), expected);
            fixture.round_trip().await;
            assert_eq!(native.aborts.get(), 1);
            assert!(matches!(closes.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
            assert!(matches!(aborts.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
            assert_eq!(consumer.failures.borrow().len(), 1);
            assert!(consumer.budget.reserve("a", 16 * 1024 * 1024).is_some());
            println!("remote producer pressure: {held_count} held packets / {bytes} wire bytes, one refusal; the prefix remained authorized");
        }).await;
}
}

remote_fault_test! {
async fn closed_producer_admission_drains_the_prefix_without_reporting_binding_loss() {
  for no_consumer in [false, true] {
    let log = Rc::new(Log::default());
    in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let consumer = Rc::new(BoundedReceipts::default());
        let installed = Subscription::new(integration.producers.install_remote_consumer(consumer.clone()).unwrap());
        let (events, _tap) = collect(&integration);
        start_running(fixture, &integration).await;
        fixture.round_trip().await;
        let session = fixture.controller.current().unwrap();
        let mut closes = fixture.from_controller.observe("request", "producers.close");
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        for (index, text) in ["admitted first", "admitted second"].into_iter().enumerate() {
            row(&native, text);
            while consumer.held.borrow().len() <= index {
                consumer.arrived.notified().await;
            }
        }

        let mut rows = fixture.from_worker.observe("producer", "rows");
        if no_consumer {
            drop(installed);
        } else {
            consumer.closed.set(true);
        }
        row(&native, "refused by the closed owner");
        let refused = rows.recv().await.unwrap();
        fixture.round_trip().await;
        let expected_offers = usize::from(!no_consumer);
        assert_eq!(consumer.closed_offers.get(), expected_offers);
        let held = consumer.held.take();
        assert_eq!(held.len(), 2);
        let n = held[0].0.seq;
        assert_eq!(held[1].0.seq, n + 1);
        assert_eq!(wire_seq(&refused.body["seq"]), n + 2);
        assert!(deliveries(&events.borrow()).is_empty());
        let binding = held[0].0.binding.clone();
        for (frame, receipt, credit) in held {
            assert!(receipt.can_settle(), "closing ingress must preserve the admitted prefix");
            drop(frame);
            drop(credit);
            receipt.settle(no_op());
        }
        loop {
            let ack = acks.recv().await.unwrap();
            if let Some(seq) = ack.body["acknowledgements"].as_array().unwrap().iter()
                .find(|entry| entry["bindingId"] == binding.id)
                .map(|entry| wire_seq(&entry["seq"])) {
                assert!(seq <= n + 1, "a refused frame must never be acknowledged");
                if seq == n + 1 {
                    assert_eq!(ack.session.id, session.id);
                    break;
                }
            }
        }

        row(&native, "the relay still owns its binding");
        rows.recv().await.unwrap();
        fixture.round_trip().await;
        assert_eq!(consumer.closed_offers.get(), expected_offers, "fenced ingress must not reach the consumer");
        assert!(matches!(closes.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
        assert!(consumer.failures.borrow().is_empty(), "closed ingress must not report binding loss");
        assert_eq!(deliveries(&events.borrow()), ["rows:admitted first", "rows:admitted second"]);
        assert!(log.warnings.borrow().iter().all(|warning| !warning.contains("Remote producer intake limit exceeded")));
        assert_eq!(fixture.controller.current().unwrap().id, session.id);

        let healthy = context_for_chat(&integration, &fixture.project, "2222222222222222", "healthy").await;
        let mut resumes = fixture.from_controller.observe("request", "producers.resume");
        let (old, description) = fixture.hold_primary_replacement().await;
        description.release();
        let resume = resumes.recv().await.unwrap();
        let resumed = resume.body["request"]["bindings"].as_array().unwrap();
        assert_eq!(resumed.len(), 1, "only open ingress can resume");
        assert_eq!(resumed[0]["binding"]["id"], healthy.producer_binding.id);
        fixture.ready_after(Some(&old)).await;

        integration.producers.close(binding, None).await.unwrap();
        assert_eq!(closes.recv().await.unwrap().body["request"]["id"], format!("binding-{RUN}"));
    }).await;
  }
}
}

#[derive(Default)]
struct BoundedReceipts {
    budget: Rc<TestRemoteProducerBudget>,
    held: RefCell<
        Vec<(
            RemoteProducerFrame<'static>,
            RemoteProducerReceipt,
            TestRemoteProducerCredit,
        )>,
    >,
    healthy_rows: Cell<usize>,
    failures: RefCell<Vec<String>>,
    reported: RefCell<Vec<HeldReport>>,
    closed: Cell<bool>,
    closed_offers: Cell<usize>,
    arrived: Notify,
}

#[derive(Debug, PartialEq, Eq)]
enum HeldReport {
    Row(u64),
    Lost(String),
}

impl BoundedReceipts {
    fn settle_next(&self) {
        let (frame, receipt, credit) = self.held.borrow_mut().remove(0);
        let seq = frame.seq;
        assert!(receipt.can_settle());
        drop(frame);
        drop(credit);
        receipt.settle(no_op());
        let mut reported = self.reported.borrow_mut();
        reported.push(HeldReport::Row(seq));
        // The held consumer models the owner's reserved loss record behind its prefix.
        if self.held.borrow().is_empty() {
            reported.extend(self.failures.borrow().iter().cloned().map(HeldReport::Lost));
        }
    }
}

impl RemoteProducerConsumer for BoundedReceipts {
    fn try_offer(
        &self,
        frame: RemoteProducerFrame<'_>,
        receipt: RemoteProducerReceipt,
    ) -> Result<(), (RemoteProducerOfferRefusal, RemoteProducerReceipt)> {
        let on_a = frame.binding.id == format!("binding-{RUN}");
        let event: garcon_js::json::Opaque =
            garcon_js::json::from_str_in_transcript_envelope(frame.raw_event.as_deref().unwrap())
                .unwrap();
        if event["type"] != "rows" {
            receipt.settle(no_op());
            return Ok(());
        }
        if on_a && self.closed.get() {
            self.closed_offers.set(self.closed_offers.get() + 1);
            return Err((RemoteProducerOfferRefusal::Closed, receipt));
        }
        let Some(credit) = self
            .budget
            .reserve(if on_a { "a" } else { "b" }, frame.wire_bytes)
        else {
            return Err((RemoteProducerOfferRefusal::Overloaded, receipt));
        };
        if on_a {
            self.held
                .borrow_mut()
                .push((frame.into_owned(), receipt, credit));
            self.arrived.notify_one();
        } else {
            self.healthy_rows.set(self.healthy_rows.get() + 1);
            drop(frame);
            drop(credit);
            receipt.settle(no_op());
        }
        Ok(())
    }

    fn binding_failed(&self, _: AgentProducerBinding, error: AgentRunFailureDetail) {
        panic!("unexpected producer publication failure: {error:?}");
    }

    fn binding_lost(&self, binding: AgentProducerBinding, error: AgentRunFailureDetail) {
        assert_eq!(error.code, "OUTCOME_UNKNOWN");
        assert!(
            error
                .message
                .unwrap()
                .contains("Reload from native history")
        );
        self.failures.borrow_mut().push(binding.id);
    }

    fn notify(&self, _: AgentProducerNotification) {}
}

remote_fault_test! {
async fn a_replaced_worker_revokes_a_pending_receipt_even_when_the_binding_id_is_reused() {
    remote_faults::in_both_directions_with_restarts(NativeProvider::install, async |fixture, native| {
        let integration = fixture.integration().await;
        let consumer = Rc::new(HeldReceipts::default());
        let _installed = Subscription::new(integration.producers.install_remote_consumer(consumer.clone()).unwrap());
        start_running(fixture, &integration).await;
        let mut rows = fixture.from_worker.observe("producer", "rows");
        row(&native, "old pending row");
        let old_wire = rows.recv().await.unwrap();
        let seq = wire_seq(&old_wire.body["seq"]);
        consumer.wait_for(seq).await;
        let (old_frame, old_receipt) = consumer.pending.borrow_mut().remove(&seq).unwrap();
        assert!(old_receipt.can_settle());

        let old = fixture.controller.current().unwrap();
        let next_provider = RefCell::new(None);
        let (replacement, replacement_wire) = {
            fixture.stop_worker_for_restart().await;
            fixture.start_replacement_worker_with_wire(|scope, integration| {
                next_provider.replace(Some(NativeProvider::install(scope, integration)));
            }).await
        };
        fixture.ready_after(Some(&old.id)).await;
        assert!(!old_receipt.can_settle());
        let native = next_provider.into_inner().unwrap();
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        running(fixture).await;
        let peer = consumer.start_ack_peer(fixture, &integration).await;
        row(&native, "successor pending row");
        consumer.wait_for(seq).await;
        {
            let pending = consumer.pending.borrow();
            let (frame, receipt) = &pending[&seq];
            assert!(receipt.can_settle());
            assert_eq!(frame.binding.id, old_frame.binding.id);
            assert_ne!(frame.binding.scope.instance_id, old_frame.binding.scope.instance_id);
            assert_ne!(frame.connection_id, old_frame.connection_id);
        }
        old_receipt.settle(no_op());
        let mut peer_rows = replacement_wire.observe("producer", "rows");
        native.publish(1, AgentRuntimeEvent::Rows { rows: vec![assistant_row("replacement ACK flush peer")] });
        let peer_row = peer_rows.recv().await.unwrap();
        assert_eq!(peer_row.body["notification"]["binding"]["id"], peer);
        flush_ack_with_peer(
            &mut acks, &peer, wire_seq(&peer_row.body["seq"]), &old_frame.binding.id, seq - 1,
        ).await;
        assert!(consumer.pending.borrow().contains_key(&seq));
        assert!(consumer.settled.borrow().is_empty());
        consumer.settle(seq);
        loop {
            let ack = acks.recv().await.unwrap();
            let seqs = ack.body["acknowledgements"].as_array().unwrap().iter()
                .filter(|entry| entry["bindingId"] == old_frame.binding.id)
                .map(|entry| wire_seq(&entry["seq"]))
                .collect::<Vec<_>>();
            assert_ne!(ack.session.id, old.id);
            assert!(seqs.iter().all(|ack| *ack <= seq));
            if seqs.contains(&seq) { break; }
        }
        fixture.round_trip().await;
        assert_eq!(*consumer.settled.borrow(), [seq]);
        replacement.dispose().await;
    }).await;
}
}

remote_fault_test! {
async fn completion_preserves_the_executors_windows_cwd() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        let working_directory = Some(CommandWorkingDirectory::Reported {
            path: "C:/workspace".into(),
        });
        native.publish(
            0,
            AgentRuntimeEvent::RunEnded {
                run_id: RUN.into(),
                outcome: ProviderRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: working_directory.clone(),
            },
        );
        fixture.round_trip().await;
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|event| matches!(
                    event,
                    Provider(Event::RunEnded { .. })
                        | ControlEvent(Control::PublicationFailed { .. })
                ))
                .cloned()
                .collect::<Vec<_>>(),
            [Provider(Event::RunEnded {
                run_id: RUN.into(),
                outcome: garcon_interface::producer::AgentRunOutcome::Finished {
                    final_response: None
                },
                working_directory,
            })]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn malformed_and_inherited_message_types_remain_publication_gaps() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let integration = fixture.integration().await;
        let (events, _sub) = collect(&integration);
        let mut held = fixture.from_worker.hold("producer", "rows");
        let mut expected = Vec::new();
        for (index, message) in [
            Value::Null,
            json!(42),
            json!([]),
            json!({"type":"constructor"}),
            json!({"type":"toString"}),
            json!({"type":"__proto__"}),
            json!({"type":"unknown-type"}),
        ]
        .into_iter()
        .enumerate()
        {
            for _ in 0..2 {
                row(&native, "synthetic malformed row");
                held.recv().await.unwrap().release_edited(|frame| {
                    frame["notification"]["event"]["rows"][0]["message"] = message.clone();
                });
            }
            let content = format!("valid-{index}");
            row(&native, &content);
            held.recv().await.unwrap().release();
            expected.extend(["gap".to_owned(), format!("rows:{content}")]);
        }
        native.end(0, turns.run_id());
        turns.wait_for_ends(1).await;
        fixture.round_trip().await;
        assert_eq!(deliveries(&events.borrow()), expected);
        assert_eq!(durable_deliveries(&turns.rows()), expected);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    })
    .await;
}
}

remote_fault_test! {
async fn a_steerable_run_reaches_the_controller_with_its_run_id() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        native.publish(0, AgentRuntimeEvent::Steerable);
        fixture.round_trip().await;
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter_map(|event| match event {
                    ControlEvent(Control::Steerable { run_id }) => Some(run_id.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [RUN]
        );
    })
    .await;
}
}

remote_fault_test! {
async fn unreadable_row_batches_deliver_one_gap_per_streak_and_keep_the_session() {
    let log = Rc::new(Log::default());
    in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (events, _sub) = collect(&integration);
        let (sessions, _sessions) = watch_sessions(fixture);
        let mut held = fixture.from_worker.hold("producer", "rows");
        log.warnings.borrow_mut().clear();
        for (index, content) in ["unreadable", "unreadable", "after", "unreadable"].into_iter().enumerate() {
            row(&native, content);
            let frame = held.recv().await.unwrap();
            if index == 2 {
                frame.release();
            } else {
                frame.release_edited(|frame| {
                    frame["notification"]["event"]["rows"][0]["message"]["type"] = json!("synthetic-unknown-message");
                });
            }
        }
        fixture.round_trip().await;
        assert_eq!(deliveries(&events.borrow()), ["gap", "rows:after", "gap"]);
        assert_eq!(sessions.get(), 1);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
        let warnings = log.warnings.borrow();
        assert_eq!(warnings.len(), 3);
        for warning in warnings.iter() {
            assert!(warning.contains("Executor producer event could not be decoded (fixture, binding=binding-synthetic-run, seq="), "{warning}");
            assert!(warning.contains("type=rows"), "{warning}");
        }
    }).await;
}
}

remote_fault_test! {
async fn an_unreadable_control_fails_only_its_binding_as_unknown() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let integration = fixture.integration().await;
        let (sessions, _sessions) = watch_sessions(fixture);
        for unreadable in [
            json!({"type":"publication-failed", "error":{"code":42}}),
            json!({"type":"permission", "runId":RUN, "lifecycle":{
                "kind":"requested", "permissionOccurrenceId":"11111111-1111-4111-8111-111111111111",
                "options":[], "requestedTool":{"type":"synthetic-unknown-tool","timestamp":"2026-01-01T00:00:00Z"}
            }}),
            json!({"type":"launch-settled", "runId":42}),
        ] {
            let index = native.publishers.borrow().len();
            let chat = format!("178372590000001{index}");
            turns.add_chat(fixture, &chat);
            turns.start_chat(&chat, start_options()).await.unwrap();
            let (events, _sub) = collect(&integration);
            let mut held = fixture.from_worker.hold("producer", "rows");
            native.publish(index, AgentRuntimeEvent::Rows { rows: vec![assistant_row("malformed")] });
            held.recv().await.unwrap().release_edited(|frame| frame["notification"]["event"] = unreadable);
            native.publish(index, AgentRuntimeEvent::Rows { rows: vec![assistant_row("after failure")] });
            held.recv().await.unwrap().release();
            turns.wait_for_ends_for(&chat, 1).await;
            fixture.round_trip().await;
            assert_eq!(deliveries(&events.borrow()), ["failed"]);
            {
                let events = events.borrow();
                let error = events.iter().find_map(|event| match event {
                    ControlEvent(Control::PublicationFailed { error }) => Some(error),
                    _ => None,
                }).unwrap();
                assert_eq!(error.code, "OUTCOME_UNKNOWN");
                assert_eq!(error.message.as_deref(), Some("An event from the executor could not be read, so this turn's outcome is unknown. Native history may contain additional output."));
            }
            let rows = turns.rows_for(&chat);
            assert!(durable_deliveries(&rows).is_empty());
            let errors: Vec<_> = rows.iter().filter_map(|row| match row {
                LedgerRowData::RunEnded { outcome: RunOutcome::Failed, error, .. } => error.as_ref(),
                _ => None,
            }).collect();
            let [error] = errors.as_slice() else { panic!("expected one durable failure: {rows:?}"); };
            assert_eq!(error.code, "OUTCOME_UNKNOWN");
            assert_eq!(error.message.as_deref(), Some("An event from the executor could not be read, so this turn's outcome is unknown. Native history may contain additional output."));
        }
        assert_eq!(sessions.get(), 1);
        assert_eq!(fixture.client.availability(), ExecutorAvailability::Ready);
    }).await;
}
}

remote_fault_test! {
async fn failed_and_owner_closed_bindings_close_through_the_installing_session() {
    for unreadable in [false, true] {
        in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
            let integration = running(fixture).await;
            let prior = fixture.controller.current().unwrap();
            let mut suspended = fixture.from_worker.hold("result", "executor.describe");
            let mut resume = fixture.from_worker.hold("result", "producers.resume");
            let mut replay = fixture.from_worker.hold("producer", "rows");
            let mut closes = fixture
                .from_controller
                .observe("request", "producers.close");
            let (closed, result) = oneshot::channel();
            let closed = RefCell::new(Some(closed));
            let handler = integration.clone();
            let _sub = Subscription::new(integration.producers.subscribe(Rc::new(move |note| {
                if (matches!(note.event, ControlEvent(Control::PublicationFailed { .. }))
                    && unreadable
                    || matches!(note.event, Provider(Event::Rows { .. })) && !unreadable)
                    && let Some(closed) = closed.borrow_mut().take()
                {
                    let handler = handler.clone();
                    tokio::task::spawn_local(async move {
                        closed
                            .send(handler.producers.close(note.binding, None).await)
                            .unwrap();
                    });
                }
                Ok(())
            })));
            prior.close(None);
            let description = suspended.recv().await.unwrap();
            row(&native, "during the gap");
            description.release();
            let report = resume.recv().await.unwrap();
            let row = replay.recv().await.unwrap();
            if unreadable {
                row.release_edited(|frame| {
                    frame["notification"]["event"] = json!({"type":"permission","runId":42});
                });
            } else {
                row.release();
            }
            let close = closes.recv().await.unwrap();
            assert_eq!(close.session.id, report.session.id);
            assert_eq!(
                fixture.client.availability(),
                ExecutorAvailability::Reconnecting
            );
            report.release();
            result.await.unwrap().unwrap();
            fixture.ready_after(Some(&prior.id)).await;
            assert_eq!(native.aborts.get(), 1);
            assert!(closes.try_recv().is_err());
        })
        .await;
    }
}
}

remote_fault_test! {
async fn a_listener_error_neither_retires_the_session_nor_starves_later_listeners() {
    let log = Rc::new(Log::default());
    in_both_directions_with_logger(log.clone(), NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (sessions, _sessions) = watch_sessions(fixture);
        let _broken = Subscription::new(integration.producers.subscribe(Rc::new(|_| Err("Synthetic listener failure".into()))));
        let (events, _sub) = collect(&integration);
        log.errors.borrow_mut().clear();
        row(&native, "one");
        row(&native, "two");
        fixture.round_trip().await;
        assert_eq!(deliveries(&events.borrow()), ["rows:one", "rows:two"]);
        assert_eq!(sessions.get(), 1);
        assert_eq!(*log.errors.borrow(), [
            "Executor producer listener failed (fixture, binding=binding-synthetic-run): Synthetic listener failure";
            2
        ]);
    }).await;
}
}

remote_fault_test! {
async fn a_listener_error_while_installing_does_not_retire_the_replacement_session() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let integration = running(fixture).await;
        let (sessions, _sessions) = watch_sessions(fixture);
        let (events, _sub) = collect(&integration);
        let mut suspended = fixture.from_worker.hold("result", "executor.describe");
        let prior = fixture.controller.current().unwrap();
        prior.close(None);
        let description = suspended.recv().await.unwrap();
        let _broken = Subscription::new(
            integration
                .producers
                .subscribe(Rc::new(|_| Err("Synthetic listener failure".into()))),
        );
        for content in ["gap-0", "gap-1", "gap-2"] {
            row(&native, content);
        }
        description.release();
        fixture.ready_after(Some(&prior.id)).await;
        fixture.round_trip().await;
        assert_eq!(
            deliveries(&events.borrow()),
            ["rows:gap-0", "rows:gap-1", "rows:gap-2"]
        );
        assert_eq!(sessions.get(), 2);
    })
    .await;
}
}
