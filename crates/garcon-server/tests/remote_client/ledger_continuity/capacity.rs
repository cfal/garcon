use garcon_interface::producer::REMOTE_PRODUCER_FRAME_OVERHEAD_BYTES as OVERHEAD;
use garcon_link::session_socket::SESSION_MESSAGE_BYTES;

use super::*;

const SECOND: &str = "1783725900000001";
const REFUSED: &str = "1783725900000002";
const HEALTHY: &str = "1783725900000003";
const MIB: usize = 1024 * 1024;

remote_fault_test! {
async fn authenticated_aggregate_limit_preserves_the_paid_prefixes_and_healthy_peer() {
    // The production relay's default soft target is smaller than aggregate controller credit.
    // This test keeps test-provider rows resident so relay eviction is not the refusal under test.
    let limits = FixtureLimits { relay: WorkerFixtureRelayOptions {
        retained_bytes: Some(80 * MIB), ..Default::default()
    }, ..Default::default() };
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let held = LocalSet::new();
        let owners = turns.owners();
        let mut leases = Vec::new();
        for chat in [CHAT, SECOND, REFUSED, HEALTHY] {
            if chat != CHAT { turns.add_chat(fixture, chat); }
            leases.push(if chat == HEALTHY { turns.lease(chat) } else {
                let _entered = held.enter();
                turns.lease(chat)
            });
            turns.start_chat(chat, start_options()).await.unwrap();
        }
        let mut frames = fixture.from_worker.observe("producer", "rows");
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        let mut closes = fixture.from_controller.observe("request", "producers.close");
        let mut closed = fixture.from_worker.observe("result", "producers.close");
        fixture.round_trip().await;

        // Measure the real worker encoder's size before padding the next sequence to its limit.
        output(&native, 0, "x");
        let probe = frames.recv().await.unwrap();
        let binding = probe.body["notification"]["binding"]["id"].clone();
        let seq = wire_seq(&probe.body["seq"]);
        let seq_growth = (seq + 1).to_string().len() - seq.to_string().len();
        let body_len = SESSION_MESSAGE_BYTES - (probe.encoded_len() - 1 + seq_growth);
        held.run_until(acknowledgements_through(&mut acks, &binding, seq)).await;
        assert_eq!(owners.remote_credit_bytes_for_test(), 0);
        output(&native, 0, &"x".repeat(body_len));
        let maximum = frames.recv().await.unwrap();
        assert_eq!(maximum.encoded_len(), SESSION_MESSAGE_BYTES);
        assert_eq!(maximum.body["notification"]["binding"]["id"], binding);
        assert_eq!(wire_seq(&maximum.body["seq"]), seq + 1);
        drop(maximum);
        fixture.round_trip().await;
        assert_eq!(owners.remote_credit_bytes_for_test(), SESSION_MESSAGE_BYTES + OVERHEAD);
        assert_eq!(turns.rows().iter().filter_map(text).collect::<Vec<_>>(), ["x"]);

        for (publisher, bytes) in [(0, 15 * MIB), (1, 15 * MIB), (1, 16 * MIB - 4096)] {
            let charged = owners.remote_credit_bytes_for_test();
            output(&native, publisher, &"y".repeat(bytes));
            let frame = frames.recv().await.unwrap();
            let paid = frame.encoded_len() + OVERHEAD;
            drop(frame);
            fixture.round_trip().await;
            assert_eq!(owners.remote_credit_bytes_for_test(), charged + paid);
        }
        let charged = owners.remote_credit_bytes_for_test();
        assert!((61 * MIB..63 * MIB).contains(&charged), "wrong aggregate precondition: {charged}");
        let peer_progress = std::time::Instant::now();
        output(&native, 2, &"z".repeat(4 * MIB));
        let refused = frames.recv().await.unwrap();
        let refused_binding = refused.body["notification"]["binding"]["id"].clone();
        assert!(refused.encoded_len() + OVERHEAD < 32 * MIB);
        assert!(charged + refused.encoded_len() + OVERHEAD > 64 * MIB);
        drop(refused);
        fixture.round_trip().await;
        assert_eq!(owners.remote_credit_bytes_for_test(), charged, "admitted a fresh binding over 64 MiB workspace capacity");
        let close = closes.recv().await.unwrap();
        assert_eq!(close.body["request"]["id"], refused_binding);
        assert!(leases.iter().all(|lease| !lease.closed()), "refusal fenced paid work before it drained");

        output(&native, 3, "Synthetic healthy peer row");
        let peer = frames.recv().await.unwrap();
        let peer_binding = &peer.body["notification"]["binding"]["id"];
        assert_ne!(peer_binding, &refused_binding);
        let seen = acknowledgements_through(&mut acks, peer_binding, wire_seq(&peer.body["seq"])).await;
        assert_ack_stays_at(&seen, &binding, seq);
        fixture.round_trip().await;
        fixture.controller.test_ping().unwrap().await.unwrap();
        assert!(peer_progress.elapsed() < std::time::Duration::from_secs(8),
            "shared receive path delayed the peer while refusing the saturated binding");
        assert_eq!(turns.rows_for(HEALTHY).iter().filter_map(text).collect::<Vec<_>>(), ["Synthetic healthy peer row"]);
        assert_eq!(owners.remote_credit_bytes_for_test(), charged);

        owners.capture_remote_charge_at_settlement_for_test();
        held.run_until(turns.wait_for_ends_for(REFUSED, 1)).await;
        held.run_until(turns.ledger().drain_commit_notifications()).await;
        let charges = owners.take_remote_charge_at_settlement_for_test();
        assert_eq!(charges.iter().filter(|(chat, _)| chat.as_str() == CHAT || chat.as_str() == SECOND).count(), 4);
        assert_eq!(charges[0].1, charged, "remote credit released at dequeue instead of finish");
        assert_eq!(owners.remote_credit_bytes_for_test(), 0);
        assert_eq!(turns.rows().iter().filter_map(text).map(str::len).collect::<Vec<_>>(), [1, body_len, 15 * MIB]);
        assert_eq!(turns.rows_for(SECOND).iter().filter_map(text).map(str::len).collect::<Vec<_>>(), [15 * MIB, 16 * MIB - 4096]);
        let rejected = turns.rows_for(REFUSED);
        assert!(rejected.iter().all(|row| text(row).is_none()));
        assert!(matches!(rejected.last(), Some(LedgerRowData::RunEnded { outcome: RunOutcome::Failed, error: Some(error), .. })
            if error.code == "OUTCOME_UNKNOWN" && error.message.as_deref().unwrap().contains("controller could not keep up")));
        assert_eq!(closed.recv().await.unwrap().body["id"], close.body["id"]);
        assert_eq!((native.aborts.get(), native.last_aborted_session.borrow().as_deref()), (1, Some("synthetic-session-2")));
        assert!(leases[2].closed());
        assert!(closes.try_recv().is_err());
        assert!(!leases[0].closed() && !leases[1].closed() && !leases[3].closed());
        held.run_until(owners.seal_and_drain()).await;
    }).await;
}
}

remote_fault_test! {
async fn bounded_native_replay_burst_commits_once_through_the_owner_adapter() {
    const COUNT: u64 = 512;
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        let held = LocalSet::new();
        {
            let _entered = held.enter();
            turns.lease(CHAT);
        }
        turns.start(start_options()).await.unwrap();
        let mut frames = fixture.from_worker.observe("producer", "rows");
        let mut acks = fixture.from_controller.observe("producer-ack", "");
        let sample = "Synthetic replay baseline";
        output(&native, 0, sample);
        let first = frames.recv().await.unwrap();
        let binding = first.body["notification"]["binding"]["id"].clone();
        let seq = wire_seq(&first.body["seq"]);
        held.run_until(acknowledgements_through(&mut acks, &binding, seq)).await;
        let (old, description) = fixture.hold_primary_replacement().await;
        let expected: Vec<_> = (0..COUNT).map(|i| format!("Synthetic burst row {i}")).collect();
        for row in &expected { output(&native, 0, row); }
        description.release();
        let mut charge = 0;
        for index in 1..=COUNT {
            let frame = frames.recv().await.unwrap();
            assert_ne!(frame.session.id, old);
            assert_eq!(frame.body["notification"]["binding"]["id"], binding);
            assert_eq!(wire_seq(&frame.body["seq"]), seq + index);
            charge += frame.encoded_len() + OVERHEAD;
        }
        fixture.ready_after(Some(&old)).await;
        fixture.round_trip().await;
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), charge);
        assert_eq!(turns.rows().iter().filter_map(text).collect::<Vec<_>>(), [sample]);
        held.run_until(acknowledgements_through(&mut acks, &binding, seq + COUNT)).await;
        held.run_until(turns.ledger().drain_commit_notifications()).await;
        let disk = disk_output(fixture);
        assert_eq!(disk.len(), COUNT as usize + 1);
        assert_eq!(disk[0], sample);
        assert_eq!(disk[1..], expected);
        assert_eq!(turns.owners().remote_credit_bytes_for_test(), 0);
        eprintln!("owner replay burst: {COUNT} rows, {charge} held bytes");
        held.run_until(turns.owners().seal_and_drain()).await;
    }).await;
}
}
