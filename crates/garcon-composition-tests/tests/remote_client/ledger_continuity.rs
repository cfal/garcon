use std::rc::Rc;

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
use garcon_ledger::contracts::{LedgerNoticeDetail, LedgerRowData, RunOrigin, RunOutcome};
use garcon_ledger::{storage_gate::Recorder, store::LedgerAdmissionError};
use serde_json::json;

use crate::{
    remote_fault_test,
    support::remote_faults::{
        FixtureLimits, NativeProvider, assistant_row, in_both_directions_with_limits,
        in_both_directions_with_provider,
        turns::{CHAT, Turns, start_options},
    },
};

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

const OCCURRENCE: &str = "11111111-1111-4111-8111-111111111111";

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
    let recorder = Recorder::install();
    let _controller_loop = recorder.mark_controller_loop();
    in_both_directions_with_limits(limits, NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let run = turns.run_id();
        let store = turns.store();
        let source = store.capture_chat_key(CHAT).unwrap();
        let cold_chat = "1783725900000001";
        let cold = store.register_chat_key(cold_chat).unwrap();
        let mut hold = store.hold_next_cold_open_for_test(cold_chat).unwrap();
        let opener = tokio::task::spawn_local({
            let store = store.clone();
            async move { store.ensure_open_pinned(&cold).await.unwrap() }
        });
        hold.entered().await.unwrap();
        let io_before = recorder.loop_io();
        output(&native, 0, "Synthetic committed prefix");
        fixture.round_trip().await;
        let prefix = turns.rows().await;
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
        assert_eq!(turns.rows().await, prefix, "retained events are not ledger-accepted while disconnected");
        assert!(turns.running());
        let session = replacement.session.id.clone();
        replacement.release();
        fixture.ready_after(Some(&retired)).await;
        turns.wait_for_ends(1).await;
        fixture.round_trip().await;
        assert_eq!(fixture.controller.current().unwrap().id, session);
        let io_after = recorder.loop_io();
        assert_eq!(io_after.opens_in_callback, io_before.opens_in_callback);
        assert_eq!(io_after.closes_in_callback, io_before.closes_in_callback);
        assert_eq!(io_after.opens_on_loop, io_before.opens_on_loop);
        assert_eq!(io_after.closes_on_loop, io_before.closes_on_loop);
        assert_eq!(io_after.handle_drops_on_loop, io_before.handle_drops_on_loop);
        hold.release();
        let _pressure = opener.await.unwrap();
        // The session lease outlives its run without pinning the idle writer.
        store.evict_if_idle(&source).await.unwrap();
        assert_eq!(
            store.pin_installed(&source).err().unwrap().downcast_ref(),
            Some(&LedgerAdmissionError::NotInstalled)
        );

        let rows = turns.rows().await;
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
        assert_eq!(turns.ends().await.len(), 1);
        assert_eq!(turns.rows().await.iter().filter_map(|row| match row {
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
        assert_eq!(turns.rows().await.iter().filter_map(text).collect::<Vec<_>>(), [
            "Synthetic committed by the original source",
            "Synthetic committed by the replacement source",
        ]);
        turns.drain_commits().await;
    }).await;
}
}

remote_fault_test! {
async fn an_interrupted_runs_late_row_commits_after_the_core_terminal_and_a_later_row() {
    in_both_directions_with_provider(NativeProvider::install, async |fixture, native| {
        let turns = Turns::new(fixture).await;
        turns.start(start_options()).await.unwrap();
        let run = turns.run_id();
        let mut held = fixture.from_worker.hold("producer", "rows");
        output(&native, 0, "Synthetic output in flight at the interrupt");
        let late = held.recv().await.unwrap();
        drop(held);
        turns.interrupt();
        let sentinel = turns.append_notice("Synthetic row after the interrupt").await;
        late.release();
        fixture.round_trip().await;
        native.end(0, run);
        fixture.round_trip().await;

        let rows = turns.ledger_rows().await;
        assert!(rows.iter().map(|row| row.ordinal).eq(1..=rows.len() as u64));
        let [terminal, notice, output] = &rows[rows.len() - 3..] else {
            unreachable!("the ledger holds at least the three rows under test")
        };
        assert!(matches!(
            terminal.data,
            LedgerRowData::RunEnded { outcome: RunOutcome::Interrupted, origin: RunOrigin::Core, .. }
        ));
        assert_eq!(notice.ordinal, sentinel.ordinal);
        assert_eq!(output.ordinal, sentinel.ordinal + 1);
        assert_eq!(text(&output.data), Some("Synthetic output in flight at the interrupt"));
        assert_eq!(turns.ends().await.len(), 1, "the provider's own terminal is stale");
        turns.drain_commits().await;
    }).await;
}
}
