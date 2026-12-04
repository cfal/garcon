use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, RuntimePermissionResponse,
};
use garcon_contract::{chat_command_contracts::PermissionDecisionPayload, chat_types::ChatMessage};
use garcon_executor::testing::WorkerFixtureRelayOptions;
use garcon_interface::{
    producer::{
        AgentEstablishedSession, AgentProviderPermissionLifecycle, AgentTerminalPermission,
    },
    resources::ExecutorResult,
};
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, RunOrigin, RunOutcome},
    service::{TranscriptCommitEvent, TranscriptCommitWork},
    store::TranscriptLedgerStore,
};
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};

use crate::{
    remote_fault_test,
    support::remote_faults::{
        Fixture, FixtureLimits, Frames, NativeProvider, assistant_row,
        in_both_directions_with_limits, in_both_directions_with_provider,
        in_both_directions_with_restarts,
        turns::{CHAT, Turns, start_options},
    },
};

mod browsers;
mod capacity;

fn output(native: &NativeProvider, publisher: usize, content: &str) {
    native.publish(
        publisher,
        AgentRuntimeEvent::Rows {
            rows: vec![assistant_row(content)],
        },
    );
}

fn text(row: &LedgerRowData) -> Option<&str> {
    match row {
        LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(message),
        } => Some(&message.content),
        _ => None,
    }
}

fn disk_output(fixture: &Fixture) -> Vec<String> {
    let root = std::path::Path::new(&fixture.project).join("ledger");
    TranscriptLedgerStore::new(root.to_str().unwrap(), Default::default())
        .unwrap()
        .current_rows(CHAT)
        .unwrap()
        .iter()
        .filter_map(|row| text(&row.data))
        .map(str::to_owned)
        .collect()
}

fn capture_output(
    turns: &Turns,
    bodies: Rc<RefCell<Vec<String>>>,
) -> garcon_base::subscription::Subscription {
    turns.ledger().subscribe(Rc::new(move |event| {
        if let TranscriptCommitEvent::Rows { chat_id, rows, .. } = event.as_ref()
            && chat_id == CHAT
        {
            bodies.borrow_mut().extend(
                rows.iter()
                    .filter_map(|row| text(&row.data))
                    .map(str::to_owned),
            );
        }
        TranscriptCommitWork::Complete(Ok(()))
    }))
}

fn wire_seq(value: &Value) -> u64 {
    value.as_f64().unwrap() as u64
}

async fn acknowledgements_through(
    acks: &mut Frames,
    binding: &Value,
    target: u64,
) -> Vec<(Value, u64)> {
    let mut seen = Vec::new();
    loop {
        let frame = acks.recv().await.unwrap();
        let mut reached = false;
        for entry in frame.body["acknowledgements"].as_array().unwrap() {
            let id = &entry["bindingId"];
            let seq = wire_seq(&entry["seq"]);
            if id == binding {
                assert!(
                    seq <= target,
                    "ACK {seq} crossed the expected frontier {target}"
                );
                reached |= seq == target;
            }
            seen.push((id.clone(), seq));
        }
        if reached {
            return seen;
        }
    }
}

fn assert_ack_stays_at(seen: &[(Value, u64)], binding: &Value, ceiling: u64) {
    assert!(
        seen.iter()
            .all(|(id, seq)| id != binding || *seq <= ceiling),
        "ACK crossed the held owner frontier: {seen:?}"
    );
}

async fn reconnect_through_held_suffix(
    fixture: &Fixture,
    binding: &Value,
    baseline: u64,
    last: u64,
) {
    let mut resumes = fixture
        .from_controller
        .observe("request", "producers.resume");
    let mut replay = fixture.from_worker.hold("producer", "rows");
    let mut replies = fixture.from_worker.hold("result", "producers.resume");
    let (old, description) = fixture.hold_primary_replacement().await;
    description.release();
    let resume = resumes.recv().await.unwrap();
    let entries = resume.body["request"]["bindings"].as_array().unwrap();
    let requested = entries
        .iter()
        .find(|entry| entry["binding"]["id"] == *binding)
        .expect("resume request for the held binding");
    assert_eq!(
        wire_seq(&requested["acknowledgedSeq"]),
        baseline,
        "resume crossed the held owner frontier"
    );
    for expected in baseline + 1..=last {
        let frame = replay.recv().await.unwrap();
        assert_ne!(frame.session.id, old);
        assert_eq!(frame.body["notification"]["binding"]["id"], *binding);
        assert_eq!(wire_seq(&frame.body["seq"]), expected);
        frame.release();
    }
    let reply = replies.recv().await.unwrap();
    let reports = reply.body["value"]["resumed"].as_array().unwrap();
    let report = reports
        .iter()
        .find(|entry| entry["bindingId"] == *binding)
        .unwrap();
    assert_eq!(wire_seq(&report["replayThroughSeq"]), last);
    reply.release();
    fixture.ready_after(Some(&old)).await;
    fixture.round_trip().await;
}

remote_fault_test! {
async fn real_owner_overload_disposes_only_the_binding_after_its_charged_prefix() {
    const PEER: &str = "1783725900000001";
    const OTHER: &str = "Synthetic output on the healthy binding";
    const RECOVERY: &str = "The turn was stopped because the controller could not keep up with its output. Reload from native history to recover any output the provider recorded.";
    const BODY_BYTES: usize = 9 * 1024 * 1024;
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let owner_tasks = LocalSet::new();
        let lease = {
            let _entered = owner_tasks.enter();
            turns.lease(CHAT)
        };
        turns.start(start_options()).await.unwrap();
        turns.add_chat(fixture, PEER);
        turns.start_chat(PEER, start_options()).await.unwrap();
        let healthy_lease = turns.lease(PEER);
        let published = Rc::new(RefCell::new(Vec::new()));
        let _publication = turns.ledger().subscribe(Rc::new({
            let published = published.clone();
            move |event| {
                match event.as_ref() {
                    TranscriptCommitEvent::Rows { chat_id, rows, .. } if chat_id == CHAT => {
                        published.borrow_mut().extend(
                            rows.iter().filter_map(|row| text(&row.data))
                                .map(|body| body.split(':').next().unwrap().to_owned()),
                        );
                    }
                    TranscriptCommitEvent::RunEnded { chat_id, .. } if chat_id == CHAT => {
                        published.borrow_mut().push("terminal".into());
                    }
                    _ => {}
                }
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        fixture.round_trip().await;
        let session = fixture.controller.current().unwrap();
        let mut closes = fixture.from_controller.observe("request", "producers.close");
        let mut close_replies = fixture.from_worker.observe("result", "producers.close");
        let mut frames = fixture.from_worker.observe("producer", "rows");
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        let mut charged = turns.owners().remote_credit_bytes_for_test();
        let mut binding = None;
        for marker in ["accepted-1", "accepted-2", "accepted-3"] {
            output(&native, 0, &format!("{marker}:{}", "x".repeat(BODY_BYTES)));
            let frame = frames.recv().await.unwrap();
            let id = &frame.body["notification"]["binding"]["id"];
            assert_eq!(&*binding.get_or_insert_with(|| id.clone()), id);
            drop(frame);
            fixture.round_trip().await;
            let next = turns.owners().remote_credit_bytes_for_test();
            assert!(next - charged > BODY_BYTES);
            charged = next;
        }
        let binding = binding.unwrap();
        assert!(charged < 32 * 1024 * 1024);
        output(&native, 0, &format!("refused:{}", "x".repeat(BODY_BYTES)));
        let refused = frames.recv().await.unwrap();
        assert_eq!(refused.body["notification"]["binding"]["id"], binding);
        drop(refused);
        let close = closes.recv().await.unwrap();
        assert_eq!(close.body["request"]["id"], binding);
        assert_eq!(close.session.id, session.id);
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), charged);
        assert!(!lease.closed(), "the admitted prefix still owns the lease");
        assert!(turns.rows().iter().filter_map(text).next().is_none());
        assert!(turns.ends().is_empty());

        output(&native, 1, OTHER);
        let peer = frames.recv().await.unwrap();
        let peer_binding = &peer.body["notification"]["binding"]["id"];
        assert_ne!(peer_binding, &binding);
        let observed = acknowledgements_through(&mut acks, peer_binding, wire_seq(&peer.body["seq"])).await;
        assert_ack_stays_at(&observed, &binding, 0);
        fixture.round_trip().await;
        fixture.controller.test_ping().unwrap().await.unwrap();
        assert_eq!(fixture.controller.current().unwrap().id, session.id);
        assert_eq!(turns.rows_for(PEER).iter().filter_map(text).collect::<Vec<_>>(), [OTHER]);
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), charged);
        assert!(turns.ends().is_empty());

        owner_tasks.run_until(turns.wait_for_ends(1)).await;
        owner_tasks.run_until(turns.ledger().drain_commit_notifications()).await;
        let durable = turns.rows();
        let retained = durable.iter().filter_map(text).map(|text| {
            let (marker, body) = text.split_once(':').unwrap();
            (marker, body.len())
        }).collect::<Vec<_>>();
        assert_eq!(retained, [
            ("accepted-1", BODY_BYTES),
            ("accepted-2", BODY_BYTES),
            ("accepted-3", BODY_BYTES),
        ]);
        assert!(matches!(
            durable.last(),
            Some(LedgerRowData::RunEnded { outcome: RunOutcome::Failed, error: Some(error), .. })
                if error.code == "OUTCOME_UNKNOWN"
                    && error.message.as_deref() == Some(RECOVERY)
        ));
        assert_eq!(turns.ends().len(), 1);
        let reply = close_replies.recv().await.unwrap();
        assert_eq!(reply.body["id"], close.body["id"]);
        assert_eq!(reply.session.id, session.id);
        output(&native, 0, "Synthetic output after intake close");
        fixture.round_trip().await;
        assert!(lease.closed());
        assert!(!healthy_lease.closed());
        assert_eq!(
            (native.aborts.get(), native.last_aborted_session.borrow().as_deref()),
            (1, Some("synthetic-session-0")),
            "only the saturated binding's native operation must abort exactly once"
        );
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        assert_eq!(*published.borrow(), ["accepted-1", "accepted-2", "accepted-3", "terminal"]);
        assert!(frames.try_recv().is_err(), "the closed worker binding must not emit again");
        assert!(closes.try_recv().is_err());
        owner_tasks.run_until(turns.owners().seal_and_drain()).await;
    })
    .await;
}
}

remote_fault_test! {
async fn the_real_owners_pending_suffix_survives_reconnect_without_early_ack_or_double_charge() {
    const PEER: &str = "1783725900000001";
    const BASELINE: &str = "Synthetic settled prefix";
    const FIRST: &str = "Synthetic pending first";
    const SECOND: &str = "Synthetic pending second";
    const OTHER: &str = "Synthetic independent ACK";
    const RECONNECTED: &str = "Synthetic independent ACK after reconnect";
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let published = Rc::new(RefCell::new(Vec::new()));
        let _capture = capture_output(&turns, published.clone());
        let owner_tasks = LocalSet::new();
        {
            let _entered = owner_tasks.enter();
            turns.lease(CHAT);
        }
        turns.start(start_options()).await.unwrap();
        turns.add_chat(fixture, PEER);
        turns.start_chat(PEER, start_options()).await.unwrap();

        let mut frames = fixture.from_worker.observe("producer", "rows");
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        output(&native, 0, BASELINE);
        let frame = frames.recv().await.unwrap();
        let binding = frame.body["notification"]["binding"]["id"].clone();
        let baseline = wire_seq(&frame.body["seq"]);
        owner_tasks.run_until(acknowledgements_through(&mut acks, &binding, baseline)).await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        assert_eq!(disk_output(fixture), [BASELINE]);

        output(&native, 0, FIRST);
        let first = frames.recv().await.unwrap();
        assert_eq!(wire_seq(&first.body["seq"]), baseline + 1);
        fixture.round_trip().await;
        let first_credit = turns.owners().remote_credit_bytes_for_test();
        assert!(first_credit > 0);
        let original = first.session.clone();
        first.clone().replay_on(&original);
        fixture.round_trip().await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), first_credit);

        reconnect_through_held_suffix(fixture, &binding, baseline, baseline + 1).await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), first_credit);
        assert_eq!(disk_output(fixture), [BASELINE]);

        let mut frames = fixture.from_worker.observe("producer", "rows");
        output(&native, 0, SECOND);
        let second = frames.recv().await.unwrap();
        assert_eq!(wire_seq(&second.body["seq"]), baseline + 2);
        assert_ne!(second.session.id, original.id);
        assert_eq!(second.body["notification"]["binding"]["id"], binding);
        fixture.round_trip().await;
        let held = turns.owners().remote_credit_bytes_for_test();
        assert!(held > first_credit);
        second.clone().replay_on(&second.session);
        fixture.round_trip().await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), held);

        // The healthy ACK forces the real flush while N+1 is eligible to be reported,
        // without polling the synchronous owner for this binding at all.
        let mut frames = fixture.from_worker.observe("producer", "rows");
        output(&native, 1, OTHER);
        let peer = frames.recv().await.unwrap();
        let peer_binding = peer.body["notification"]["binding"]["id"].clone();
        let observed = acknowledgements_through(&mut acks, &peer_binding, wire_seq(&peer.body["seq"])).await;
        assert_ack_stays_at(&observed, &binding, baseline);
        assert_eq!(turns.rows_for(PEER).iter().filter_map(text).collect::<Vec<_>>(), [OTHER]);
        assert_eq!(disk_output(fixture), [BASELINE]);
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), held);

        reconnect_through_held_suffix(fixture, &binding, baseline, baseline + 2).await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), held);
        assert_eq!(disk_output(fixture), [BASELINE]);

        let mut peer_frames = fixture.from_worker.observe("producer", "rows");
        output(&native, 1, RECONNECTED);
        let peer = peer_frames.recv().await.unwrap();
        assert_eq!(peer.body["notification"]["binding"]["id"], peer_binding);
        let observed = acknowledgements_through(&mut acks, &peer_binding, wire_seq(&peer.body["seq"])).await;
        assert_ack_stays_at(&observed, &binding, baseline);
        assert_eq!(turns.rows_for(PEER).iter().filter_map(text).collect::<Vec<_>>(), [OTHER, RECONNECTED]);

        owner_tasks.run_until(acknowledgements_through(&mut acks, &binding, baseline + 2)).await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        assert_eq!(disk_output(fixture), [BASELINE, FIRST, SECOND]);
        let current = fixture.worker_link.current().unwrap();
        first.replay_on(&current);
        second.replay_on(&current);
        fixture.round_trip().await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        owner_tasks.run_until(turns.ledger().drain_commit_notifications()).await;
        assert_eq!(disk_output(fixture), [BASELINE, FIRST, SECOND]);
        assert_eq!(*published.borrow(), [BASELINE, FIRST, SECOND]);
        owner_tasks.run_until(turns.owners().seal_and_drain()).await;
    })
    .await;
}
}

remote_fault_test! {
async fn replacing_the_worker_fences_the_real_owners_pending_row_before_successor_ack() {
    const OLD: &str = "Synthetic old worker pending output";
    const NEW: &str = "Synthetic replacement worker output";
    in_both_directions_with_restarts(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let owner_tasks = LocalSet::new();
        let old_lease = {
            let _entered = owner_tasks.enter();
            turns.lease(CHAT)
        };
        let published = Rc::new(RefCell::new(Vec::new()));
        let _capture = capture_output(&turns, published.clone());
        turns.start(start_options()).await.unwrap();
        let original_run = turns.run_id();
        owner_tasks.run_until(turns.ledger().drain_commit_notifications()).await;
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        let mut rows = fixture.from_worker.observe("producer", "rows");
        output(&native, 0, OLD);
        let old_frame = rows.recv().await.unwrap();
        let old_binding = &old_frame.body["notification"]["binding"];
        fixture.round_trip().await;
        assert!(turns.owners().remote_credit_bytes_for_test() > 0);
        assert!(disk_output(fixture).is_empty());

        let next_provider = RefCell::new(None);
        fixture.stop_worker_for_restart().await;
        let (replacement, worker_wire) = fixture.start_replacement_worker_with_wire(|scope, integration| {
            next_provider.replace(Some(NativeProvider::install(scope, integration)));
        }).await;
        fixture.ready_after(Some(&old_frame.session.id)).await;
        owner_tasks.run_until(turns.wait_for_ends(1)).await;
        turns.ledger().drain_commit_notifications().await;
        assert!(old_lease.closed());
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        assert!(disk_output(fixture).is_empty(), "revoked old worker frame reached SQLite");
        assert!(published.borrow().is_empty());
        assert!(matches!(turns.ends().as_slice(), [(RunOutcome::Failed, RunOrigin::Core, Some(error))] if error.code == "OUTCOME_UNKNOWN"));
        while let Ok(frame) = acks.try_recv() {
            for entry in frame.body["acknowledgements"].as_array().unwrap() {
                if entry["bindingId"] == old_binding["id"] {
                    assert!(wire_seq(&entry["seq"]) < wire_seq(&old_frame.body["seq"]), "old frame was acknowledged after revocation");
                }
            }
        }

        let mut held = worker_wire.hold("producer", "rows");
        turns.start(start_options()).await.unwrap();
        assert_ne!(turns.run_id(), original_run);
        assert!(!Rc::ptr_eq(&old_lease, &turns.lease(CHAT)));
        let next_provider = next_provider.into_inner().unwrap();
        output(&next_provider, 0, NEW);
        let new_frame = held.recv().await.unwrap();
        let new_binding = &new_frame.body["notification"]["binding"];
        let new_id = new_binding["id"].clone();
        let old_scope: garcon_interface::resources::AgentProducerBinding = serde_json::from_value(old_binding.clone()).unwrap();
        let new_scope: garcon_interface::resources::AgentProducerBinding = serde_json::from_value(new_binding.clone()).unwrap();
        assert_eq!(new_scope.scope.executor_id, old_scope.scope.executor_id);
        assert_eq!(new_scope.scope.integration_id, old_scope.scope.integration_id);
        assert_ne!(new_scope.scope.instance_id, old_scope.scope.instance_id);
        assert_ne!(new_frame.session.id, old_frame.session.id);
        let new_seq = wire_seq(&new_frame.body["seq"]);
        fixture.round_trip().await;
        while let Ok(frame) = acks.try_recv() {
            for entry in frame.body["acknowledgements"].as_array().unwrap() {
                assert_ne!(entry["bindingId"], old_binding["id"], "old receipt leaked onto the replacement link");
                if entry["bindingId"] == new_id {
                    assert!(wire_seq(&entry["seq"]) < new_seq, "old frame freed the successor's pending output");
                }
            }
        }
        assert!(disk_output(fixture).is_empty());
        new_frame.release();
        let observed = owner_tasks.run_until(acknowledgements_through(&mut acks, &new_id, new_seq)).await;
        assert!(observed.iter().all(|(id, _)| id != &old_binding["id"]));
        assert_eq!(disk_output(fixture), [NEW]);
        owner_tasks.run_until(turns.ledger().drain_commit_notifications()).await;
        assert_eq!(*published.borrow(), [NEW]);
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        owner_tasks.run_until(turns.owners().seal_and_drain()).await;
        replacement.dispose().await;
    }).await;
}
}

remote_fault_test! {
async fn a_frame_refused_after_seal_cannot_revoke_the_owners_admitted_prefix() {
    const PREFIX: &str = "Synthetic admitted before seal";
    const LATE: &str = "Synthetic offered after seal";
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let owner_tasks = LocalSet::new();
        let lease = {
            let _entered = owner_tasks.enter();
            turns.lease(CHAT)
        };
        let committed = Rc::new(Notify::new());
        let registered = Rc::new(RefCell::new(Vec::new()));
        let _subscription = turns.ledger().subscribe(Rc::new({
            let (committed, registered) = (committed.clone(), registered.clone());
            move |event| {
                if let TranscriptCommitEvent::Rows { chat_id, rows, .. } = event.as_ref()
                    && chat_id == CHAT
                {
                    for body in rows.iter().filter_map(|row| text(&row.data)) {
                        registered.borrow_mut().push(body.to_owned());
                        if body == PREFIX {
                            committed.notify_one();
                        }
                    }
                }
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        turns.start(start_options()).await.unwrap();
        fixture.round_trip().await;
        let before = turns.owners().remote_credit_bytes_for_test();
        let mut rows = fixture.from_worker.hold("producer", "rows");
        let mut closes = fixture.from_controller.observe("request", "producers.close");
        output(&native, 0, PREFIX);
        let first = rows.recv().await.unwrap();
        let binding = first.body["notification"]["binding"].clone();
        first.release();
        fixture.round_trip().await;
        let admitted = turns.owners().remote_credit_bytes_for_test();
        assert!(admitted > before, "the real owner must have charged the prefix");
        assert!(turns.rows().iter().filter_map(text).next().is_none());

        turns.owners().queue_producer_seal_for_test();
        output(&native, 0, LATE);
        let late = rows.recv().await.unwrap();
        assert_eq!(late.body["notification"]["binding"], binding);
        late.release();
        fixture.round_trip().await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), admitted);
        assert!(!lease.closed());
        assert!(closes.try_recv().is_err(), "refusal must not send a close");

        owner_tasks.run_until(committed.notified()).await;
        assert!(lease.closed());
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        assert_eq!(closes.recv().await.unwrap().body["request"], binding);
        owner_tasks.run_until(turns.owners().seal_and_drain()).await;
        turns.ledger().drain_commit_notifications().await;
        assert_eq!(*registered.borrow(), [PREFIX]);
        assert_eq!(turns.rows().iter().filter_map(text).collect::<Vec<_>>(), [PREFIX]);
        assert!(closes.try_recv().is_err());
    })
    .await;
}
}

remote_fault_test! {
async fn remote_terminal_and_stop_each_win_only_when_first_at_the_owner() {
    for terminal_first in [true, false] {
        in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
            let turns = Turns::new(fixture).await;
            let owner_tasks = LocalSet::new();
            {
                let _entered = owner_tasks.enter();
                turns.lease(CHAT);
            }
            turns.start(start_options()).await.unwrap();
            let run = turns.run_id();
            let mut terminals = fixture.from_worker.hold("producer", "run-ended");
            let mut aborts = fixture.from_controller.observe("request", "execution.abort");
            output(&native, 0, "Synthetic prior row");
            fixture.round_trip().await;
            let paid = turns.owners().remote_credit_bytes_for_test();
            assert!(paid > 0);
            native.end(0, run.clone());
            let terminal = terminals.recv().await.unwrap();
            assert_eq!(terminal.body["notification"]["event"]["runId"], run);
            let mut withheld = Some(terminal);
            if terminal_first {
                withheld.take().unwrap().release();
                fixture.round_trip().await;
                assert!(turns.owners().remote_credit_bytes_for_test() > paid);
            }
            assert!(turns.ends().is_empty());
            assert!(turns.rows().iter().filter_map(text).next().is_none());

            assert_eq!(turns.stop_result(CHAT).await, !terminal_first);
            if let Some(terminal) = withheld {
                aborts.recv().await.unwrap();
                terminal.release();
                fixture.round_trip().await;
            }
            owner_tasks.run_until(turns.owners().seal_and_drain()).await;
            owner_tasks.run_until(turns.ledger().drain_commit_notifications()).await;
            let rows = turns.rows();
            assert_eq!(rows.iter().filter_map(text).collect::<Vec<_>>(), ["Synthetic prior row"]);
            assert!(matches!(rows.last(), Some(LedgerRowData::RunEnded { .. })));
            let expected = if terminal_first {
                (RunOutcome::Finished, RunOrigin::Provider, None)
            } else {
                (RunOutcome::Interrupted, RunOrigin::Core, None)
            };
            assert_eq!(turns.ends(), [expected]);
            assert!(aborts.try_recv().is_err());
            if terminal_first {
                assert_eq!(native.aborts.get(), 0);
            }
        })
        .await;
    }
}
}

const OCCURRENCE: &str = "11111111-1111-4111-8111-111111111111";

remote_fault_test! {
async fn coalesced_stops_abort_once_even_when_their_requesters_drop() {
    for dropped in 0..=2 {
        in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
            let turns = Turns::new(fixture).await;
            turns.start(start_options()).await.unwrap();
            let mut aborts = fixture.from_controller.observe("request", "execution.abort");
            let replies = Rc::new(RefCell::new(Vec::new()));
            let positioned = Rc::new(std::cell::Cell::new(0));
            let _observe = turns.ledger().subscribe_session_committed(Rc::new({
                let (turns, replies, positioned) = (turns.clone(), replies.clone(), positioned.clone());
                move |_| {
                    let mut pending = Vec::new();
                    for _ in 0..2 {
                        let mut stop = Box::pin({
                            let (turns, positioned) = (turns.clone(), positioned.clone());
                            async move {
                                turns.registry().runtime_sessions().abort_session_at_marker(
                                    CHAT,
                                    garcon_execution::chat_owner::StopPositioned::publication(
                                        Box::new(move || positioned.set(positioned.get() + 1)),
                                    ),
                                ).await
                            }
                        });
                        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                        assert!(std::future::Future::poll(stop.as_mut(), &mut cx).is_pending());
                        pending.push(stop);
                    }
                    pending.drain(..dropped);
                    replies.replace(pending);
                    Ok(())
                }
            }));
            turns.lease(CHAT).sink().publish(
                garcon_interface::producer::AgentProducerEvent::Session {
                    session: AgentEstablishedSession {
                        agent_session_id: "synthetic-stop-prefix".into(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                }
            ).unwrap();
            assert_eq!(positioned.get(), 1);
            assert_eq!(turns.ends(), [(RunOutcome::Interrupted, RunOrigin::Core, None)]);
            for reply in replies.take() {
                assert!(reply.await.unwrap());
            }
            turns.drain_commits().await;
            fixture.round_trip().await;
            assert!(aborts.try_recv().is_ok(), "coalesced Stop did not send the captured abort");
            assert!(aborts.try_recv().is_err(), "coalesced Stop sent a duplicate abort");
            assert_eq!(native.aborts.get(), 1, "coalesced Stop must abort exactly once");
            assert_eq!(
                native.last_aborted_session.borrow().as_deref(),
                Some("synthetic-session-0"),
            );
        }).await;
    }
}
}

struct PendingPermission;

#[async_trait(?Send)]
impl RuntimePermissionResponse for PendingPermission {
    fn permission_occurrence_id(&self) -> &str {
        OCCURRENCE
    }

    async fn respond(&self, _: PermissionDecisionPayload) -> ExecutorResult<()> {
        Err("Unexpected answer to the synthetic expired permission".into())
    }
}

remote_fault_test! {
async fn tlv5_remote_02_overflow_commits_one_gap_before_retained_rows_and_preserves_lifecycle() {
    const BATCHES: usize = 8;
    const BATCH_SIZE: usize = 2;
    const COUNT: usize = BATCHES * BATCH_SIZE;
    const SESSION: &str = "synthetic-retained-session";
    let limits = FixtureLimits {
        relay: WorkerFixtureRelayOptions { retained_bytes: Some(8192), ..Default::default() },
        ..Default::default()
    };
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let run = turns.run_id();
        output(&native, 0, "Synthetic committed prefix");
        fixture.round_trip().await;
        let prefix = turns.rows();
        assert_eq!(prefix.iter().filter_map(text).collect::<Vec<_>>(), ["Synthetic committed prefix"]);
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        let retired = fixture.controller.current().unwrap().id.clone();
        fixture.controller.current().unwrap().close(None);
        let replacement = descriptions.recv().await.unwrap();
        assert_ne!(replacement.session.id, retired);
        native.publish(0, AgentRuntimeEvent::Session { session: AgentEstablishedSession {
            agent_session_id: SESSION.into(), native_session: None, native_seed_receipt: None,
        } });
        native.publish(0, AgentRuntimeEvent::Permission {
            run_id: run.clone(),
            lifecycle: AgentProviderPermissionLifecycle::Requested(serde_json::from_value(json!({
                "kind":"requested", "permissionOccurrenceId":OCCURRENCE,
                "requestedTool":{"type":"bash-tool-use","timestamp":"2026-01-01T00:00:00.000Z",
                    "toolId":"synthetic-tool","command":"pwd"},
                "options":[],
            })).unwrap()),
            decision: Some(Rc::new(PendingPermission)),
        });
        let padding = "x".repeat(500);
        for batch in 0..BATCHES {
            let rows = (batch * BATCH_SIZE..(batch + 1) * BATCH_SIZE)
                .map(|index| assistant_row(&format!("{index}:{padding}")))
                .collect();
            native.publish(0, AgentRuntimeEvent::Rows { rows });
        }
        native.publish(0, AgentRuntimeEvent::Permission {
            run_id: run.clone(),
            lifecycle: AgentProviderPermissionLifecycle::Terminal(AgentTerminalPermission::Expired {
                permission_occurrence_id: OCCURRENCE.into(),
            }),
            decision: None,
        });
        native.end(0, run);
        assert_eq!(turns.rows(), prefix, "retained events are not ledger-accepted while disconnected");
        assert!(turns.running());
        let session = replacement.session.id.clone();
        replacement.release();
        fixture.ready_after(Some(&retired)).await;
        turns.wait_for_ends(1).await;
        fixture.round_trip().await;
        assert_eq!(fixture.controller.current().unwrap().id, session);

        let rows = turns.rows();
        assert!(rows.starts_with(&prefix));
        let suffix = &rows[prefix.len()..];
        let one = |predicate: &dyn Fn(&LedgerRowData) -> bool| {
            let matches: Vec<_> = suffix.iter().enumerate()
                .filter_map(|(index, row)| predicate(row).then_some(index)).collect();
            let [index] = matches.as_slice() else { panic!("expected one matching fact: {suffix:?}"); };
            *index
        };
        let session_fact = one(&|row| matches!(row, LedgerRowData::Session { detail } if detail.agent_session_id == SESSION));
        let requested = one(&|row| matches!(row, LedgerRowData::PermissionRequested { .. }));
        let expired = one(&|row| matches!(row, LedgerRowData::PermissionExpired { .. }));
        let end = one(&|row| matches!(row, LedgerRowData::RunEnded { outcome: RunOutcome::Finished, .. }));
        let gap = one(&|row| matches!(row, LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. }
            if detail["type"] == "publication-gap"));
        let first_kept = suffix.iter().position(|row| text(row).is_some())
            .expect("the relay budget must retain whole newest row batches alongside lifecycle facts");
        assert!(session_fact < requested && requested < first_kept);
        assert!(gap < first_kept && first_kept < expired && expired < end);
        let kept: Vec<usize> = suffix.iter().filter_map(text)
            .map(|item| item.split_once(':').unwrap().0.parse().unwrap()).collect();
        assert!(!kept.is_empty() && kept.len() < COUNT);
        assert_eq!(kept.len() % BATCH_SIZE, 0);
        assert!(kept.iter().copied().eq(COUNT - kept.len()..COUNT));
        turns.drain_commits().await;
    }).await;
}
}

remote_fault_test! {
async fn tlv5_l05_remote_replay_commits_named_late_rows_once_without_ending_a_successor() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let original = turns.run_id();
        let mut published = fixture.from_worker.observe("producer", "rows");
        output(&native, 0, "Synthetic before disconnect");
        let prior_frame = published.recv().await.unwrap();
        fixture.round_trip().await;
        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        let retired = fixture.controller.current().unwrap().id.clone();
        fixture.controller.current().unwrap().close(None);
        let replacement = descriptions.recv().await.unwrap();
        output(&native, 0, "Synthetic retained before terminal");
        native.end(0, original.clone());
        output(&native, 0, "Synthetic retained after terminal");
        replacement.release();
        fixture.ready_after(Some(&retired)).await;
        turns.wait_for_ends(1).await;
        fixture.round_trip().await;
        prior_frame.replay_on(&fixture.worker_link.current().unwrap());

        turns.start(start_options()).await.unwrap();
        let second = turns.run_id();
        assert_ne!(second, original);
        let mut terminals = fixture.from_worker.observe("producer", "run-ended");
        native.end(0, original.clone());
        let stale = terminals.recv().await.unwrap();
        assert_eq!(stale.body["notification"]["event"]["runId"], original);
        output(&native, 0, "Synthetic old source after successor starts");
        output(&native, 1, "Synthetic successor output");
        fixture.round_trip().await;
        assert!(turns.running());
        assert_eq!(turns.run_id(), second);
        assert_eq!(turns.ends().len(), 1);
        assert_eq!(turns.rows().iter().filter_map(|row| match row {
            LedgerRowData::RunEnded { .. } => Some("terminal"),
            row => text(row),
        }).collect::<Vec<_>>(), [
            "Synthetic before disconnect",
            "Synthetic retained before terminal",
            "terminal",
            "Synthetic retained after terminal",
            "Synthetic old source after successor starts",
            "Synthetic successor output",
        ]);
        native.end(1, second);
        turns.wait_for_ends(2).await;
        turns.drain_commits().await;
    }).await;
}
}

remote_fault_test! {
async fn tlv5_l07_02_a_core_sink_closed_during_disconnect_cannot_publish_to_its_replacement() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let first = turns.run_id();
        output(&native, 0, "Synthetic committed by the original source");
        native.end(0, first.clone());
        turns.wait_for_ends(1).await;

        let mut descriptions = fixture.from_worker.hold("result", "executor.describe");
        let retired = fixture.controller.current().unwrap().id.clone();
        fixture.controller.current().unwrap().close(None);
        let replacement = descriptions.recv().await.unwrap();
        let mut closed = fixture.from_worker.observe("result", "producers.close");
        turns.reopen_producer();
        output(&native, 0, "Synthetic old source after its ledger sink closed");
        replacement.release();
        fixture.ready_after(Some(&retired)).await;
        let closed = closed.recv().await.unwrap();
        assert_eq!(closed.session.id, fixture.controller.current().unwrap().id);

        turns.start(start_options()).await.unwrap();
        let second = turns.run_id();
        assert_ne!(first, second);
        output(&native, 0, "Synthetic old source after the replacement started");
        output(&native, 1, "Synthetic committed by the replacement source");
        native.end(1, second);
        turns.wait_for_ends(2).await;
        fixture.round_trip().await;
        assert_eq!(turns.rows().iter().filter_map(text).collect::<Vec<_>>(), [
            "Synthetic committed by the original source",
            "Synthetic committed by the replacement source",
        ]);
        turns.drain_commits().await;
    }).await;
}
}
