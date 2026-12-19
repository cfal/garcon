use garcon_chats::{
    agent_ownership_journal::DecideHandoff,
    agent_ownership_journal_format::{
        HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark as JournalWatermark,
    },
};
use garcon_contract::{
    script_frame::{ScriptKind, ScriptSource},
    script_result::{ScriptOutcomeStored, ScriptRequestStored, ScriptResultStatus},
};
use garcon_execution::managed_operation::{
    ManagedSignalScript, ManagedTurnKey, dispatch::ManagedOperations, observer::ManagedTurnObserver,
};
use garcon_ledger::contracts::{LedgerCheckpoint, LedgerNoticeDetail, RunOrigin};

use super::*;
use crate::workflows::test_support::{ManagedExecution, ManagedExecutionAdapter};

const TURN: &str = "signal-turn";
const INVOCATION: &str = "00000000-0000-4000-8000-000000000004";
const SOURCE: &str = "emit_signal('finding', 'A', {'claim':'one'})";
const REQUEST: &str = "signal-handoff-request";
const OPERATION: &str = "signal-handoff";

fn adapter(f: &Fixture) -> ManagedExecutionAdapter {
    let chats = f.controller.chats();
    let runtime = &chats.execution.runtime;
    ManagedExecutionAdapter::new(
        Rc::new(ManagedOperations {
            start: chats.execution.start_commands.clone(),
            fork: chats.fork_handoff.fork.clone(),
            ledger: runtime.command_ledger.clone(),
            execution: runtime.coordinator.clone(),
        }),
        ManagedTurnObserver::new(
            chats.registry(),
            f.ledger.clone(),
            runtime.coordinator.as_ref(),
        ),
        chats.agent_registry().clone(),
        Rc::new(|| true),
        chats.script_activities.clone(),
    )
}

fn request_signal(f: &Fixture) -> ManagedSignalScript {
    let request = ScriptRequestStored::Current {
        invocation_id: INVOCATION.into(),
        source: ScriptSource::Code(SOURCE.into()),
        kind: ScriptKind::Signal,
    };
    let rows = f
        .append(
            CHAT,
            &f.view,
            &[LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Signal requested".into(),
                    detail: LedgerNoticeDetail::Other(request.to_detail_value().into()),
                },
            }],
        )
        .unwrap();
    ManagedSignalScript {
        turn: ManagedTurnKey {
            chat_id: ChatId::parse_str(CHAT).unwrap(),
            turn_id: TURN.into(),
        },
        invocation_id: INVOCATION.into(),
        transcript_view_id: f.view.to_string(),
        request_ordinal: rows[0].ordinal,
        agent_ownership_epoch: "synthetic-epoch".into(),
        executor_id: "local".into(),
        source: Ok(SOURCE.into()),
    }
}

pub(super) async fn decide(f: &Fixture, checkpoint: LedgerCheckpoint) {
    let chats = f.controller.chats();
    let source = chats.registry().get_chat(CHAT).unwrap();
    let mut agent_settings = settings();
    agent_settings.owner_id = "codex".into();
    chats
        .ownership
        .decide_handoff(DecideHandoff {
            operation_id: OPERATION.into(),
            client_request_id: REQUEST.into(),
            submitted_target_hash: "a".repeat(64),
            chat_id: CHAT.into(),
            source: HandoffSource {
                agent_id: source.agent_id,
                agent_ownership_epoch: source.agent_ownership_epoch,
                executor_id: source.executor_id.clone(),
            },
            target: ResolvedAgentHandoffTarget {
                executor_id: source.executor_id,
                project_path: None,
                agent_id: "codex".into(),
                model: MODEL.into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                permission_mode: source.permission_mode,
                thinking_mode: source.thinking_mode,
                agent_settings,
            },
            target_agent_ownership_epoch: "target-epoch".into(),
            watermark: JournalWatermark {
                view_id: checkpoint.view_id.to_string(),
                ordinal: checkpoint.ordinal,
            },
        })
        .await
        .unwrap();
    assert!(chats.ownership.has_pending(CHAT));
}

#[derive(Clone, Copy, PartialEq)]
enum Completion {
    BeforeDecision,
    AfterMarker,
    PendingUnlocked,
    Aborted,
    Evicted,
    Cancelled,
}

async fn exercise(window: Completion) {
    let target = Rc::new(Provider::default());
    let f = Fixture::open_fixture(
        false,
        Rc::new(Provider::default()),
        Some((&target, "codex")),
    )
    .await;
    let chats = f.controller.chats();
    let managed = adapter(&f);
    let occurrence = request_signal(&f);
    let (captured, activity) = managed.start_signal_script(&occurrence);
    assert_eq!(chats.script_activities.len(), 1);
    f.append(
        CHAT,
        &f.view,
        &[LedgerRowDraft {
            at: RESULT_AT.into(),
            provider_meta: None,
            data: LedgerRowData::RunEnded {
                outcome: RunOutcome::Finished,
                origin: RunOrigin::Provider,
                error: None,
            },
        }],
    )
    .unwrap();
    assert!(f.ledger.active_run_id(CHAT).is_none());
    let prefix = f.rows(CHAT).unwrap();
    let key = f.store.capture_chat_key(CHAT).unwrap();
    let lock = &chats.execution.start_commands.support.chat_mutation_lock;
    let cancel = CancellationToken::new();
    let mut completion = Box::pin(async {
        drop(activity);
        managed
            .record_signal_script(
                &occurrence,
                captured,
                ScriptResultStatus::Ok,
                None,
                &cancel,
                &CancellationToken::new(),
            )
            .await;
    });
    if window == Completion::Cancelled {
        lock.run_exclusive(
            &format!("chat:{CHAT}"),
            || async {
                let _reader = f.store.pin_installed(&key).unwrap();
                assert!(futures::poll!(&mut completion).is_pending());
                assert!(chats.script_activities.is_empty());
                cancel.cancel();
                completion.as_mut().await;
                assert_eq!(f.rows(CHAT).unwrap(), prefix);
            },
            None,
        )
        .await
        .unwrap();
    } else if window == Completion::Evicted {
        f.store.evict_if_idle(&key).await.unwrap();
        assert!(f.store.pin_installed(&key).is_err());
        let mut opening = f.store.hold_next_cold_open_for_test(CHAT).unwrap();
        tokio::select! {
            entered = opening.entered() => { entered.unwrap(); }
            () = &mut completion => panic!("signal completed without reopening the ledger"),
        }
        lock.run_exclusive_with_wait(
            &format!("chat:{CHAT}"),
            || panic!("signal held the chat lock across a cold open"),
            async {
                opening.release();
                drop(probe_fixture_writer(&f.store, CHAT).await);
                assert!(futures::poll!(&mut completion).is_pending());
                f.store
                    .checkpoint_managed_for_handoff(&key, f.watermark(CHAT).unwrap())
                    .await
                    .unwrap();
                assert_eq!(f.rows(CHAT).unwrap(), prefix);
            },
        )
        .await;
    } else {
        lock.run_exclusive(
            &format!("chat:{CHAT}"),
            || async {
                let checkpoint = f
                    .store
                    .checkpoint_managed_for_handoff(&key, f.watermark(CHAT).unwrap())
                    .await
                    .unwrap();
                let writer = f.store.pin_installed(&key).unwrap();
                assert!(!chats.ownership.has_pending(CHAT));
                if matches!(window, Completion::BeforeDecision | Completion::Aborted) {
                    let result = futures::poll!(&mut completion);
                    assert_eq!(f.rows(CHAT).unwrap(), prefix);
                    assert!(result.is_pending());
                }
                if window == Completion::Aborted {
                    return;
                }
                decide(&f, checkpoint).await;
                drop(writer);
                if window == Completion::PendingUnlocked {
                    return;
                }
                apply_marker(&f).await;
                assert_eq!(chats.registry().get_chat(CHAT).unwrap().agent_id, AGENT);
                if window == Completion::AfterMarker {
                    let _reader = f.store.pin_installed(&key).unwrap();
                    let result = futures::poll!(&mut completion);
                    assert_eq!(f.rows(CHAT).unwrap().len(), prefix.len() + 1);
                    assert!(result.is_pending());
                }
                install_target(&f).await;
            },
            None,
        )
        .await
        .unwrap();
    }
    let pending_pin =
        (window == Completion::PendingUnlocked).then(|| f.store.pin_installed(&key).unwrap());
    if window != Completion::Cancelled {
        timeout(WAIT, &mut completion).await.unwrap();
    }
    drop(completion);
    drop(pending_pin);
    assert!(chats.script_activities.is_empty());
    assert_eq!(f.provider.start_count.get(), 0);
    assert_eq!(target.start_count.get(), 0);
    let reader = probe_fixture_writer(&f.store, CHAT).await;
    let rows = f.rows(CHAT).unwrap();
    assert_eq!(&rows[..prefix.len()], prefix.as_slice());
    assert_eq!(f.watermark(CHAT).unwrap().view_id, f.view);
    let tail = &rows[prefix.len()..];
    match window {
        Completion::Cancelled => assert!(tail.is_empty()),
        Completion::PendingUnlocked => {
            assert!(chats.ownership.has_pending(CHAT));
            assert!(tail.is_empty());
        }
        Completion::BeforeDecision | Completion::AfterMarker => {
            assert_eq!(chats.registry().get_chat(CHAT).unwrap().agent_id, "codex");
            assert_eq!(tail.len(), 1);
            assert_eq!(tail[0].ordinal, prefix.last().unwrap().ordinal + 1);
            let view = f
                .store
                .current_view_for_pin(&key, &reader)
                .unwrap()
                .unwrap();
            assert_eq!(view.content_start_ordinal, tail[0].ordinal + 1);
            assert!(
                matches!(&tail[0].data, LedgerRowData::AgentSwitch { detail } if detail.from_agent_id == AGENT && detail.to_agent_id == "codex")
            );
        }
        Completion::Aborted | Completion::Evicted => {
            assert_eq!(tail.len(), 1);
            let LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(value),
                ..
            } = &tail[0].data
            else {
                panic!("expected signal outcome")
            };
            let outcome = ScriptOutcomeStored::parse_detail_value(value.as_value()).unwrap();
            assert_eq!(outcome.invocation_id.as_deref(), Some(INVOCATION));
            assert_eq!(outcome.request_view_id, occurrence.transcript_view_id);
            assert_eq!(outcome.request_ordinal, occurrence.request_ordinal);
            assert_eq!(outcome.executor_id.as_deref(), Some("local"));
            assert_eq!(outcome.status, ScriptResultStatus::Ok);
        }
    }
    drop(reader);
    drop(managed);
    f.close().await;
}

async fn run(window: Completion) {
    LocalSet::new()
        .run_until(timeout(WAIT, exercise(window)))
        .await
        .unwrap();
}

#[tokio::test]
async fn signal_after_checkpoint_cannot_move_the_switch() {
    run(Completion::BeforeDecision).await;
}

#[tokio::test]
async fn signal_after_switch_cannot_use_a_readers_pin() {
    run(Completion::AfterMarker).await;
}

#[tokio::test]
async fn signal_rechecks_pending_ownership_without_a_lock_holder() {
    run(Completion::PendingUnlocked).await;
}

#[tokio::test]
async fn signal_survives_an_aborted_handoff() {
    run(Completion::Aborted).await;
}

#[tokio::test]
async fn signal_reopens_an_idle_evicted_ledger() {
    run(Completion::Evicted).await;
}

pub(super) async fn apply_marker(f: &Fixture) {
    f.controller
        .chats()
        .execution
        .handoffs
        .apply_pending_boundary_for_test(CHAT, REQUEST)
        .await
        .unwrap();
}

pub(super) async fn install_target(f: &Fixture) {
    let ownership = &f.controller.chats().ownership;
    ownership.apply_handoff_decision(OPERATION).await.unwrap();
    ownership.complete_handoff(OPERATION).await.unwrap();
}

#[tokio::test]
async fn cancelled_signal_clears_activity_and_exits_while_mutation_is_locked() {
    run(Completion::Cancelled).await;
}

#[tokio::test]
async fn stop_during_signal_evaluation_records_unknown_immediately_on_the_pinned_run() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let managed = adapter(&f);
            let producer = f.producer().unwrap();
            f.ledger.begin_run(CHAT, Some(TURN)).unwrap();
            f.ledger.mark_managed_run(CHAT, TURN).unwrap();
            let occurrence = request_signal(&f);
            let before = f.rows(CHAT).unwrap();
            let stop = CancellationToken::new();
            let (captured, activity) = managed.start_signal_script(&occurrence);
            assert_eq!(f.controller.chats().script_activities.len(), 1);

            stop.cancel();
            drop(activity);
            assert_eq!(f.ledger.active_run_id(CHAT).as_deref(), Some(TURN));
            managed
                .record_signal_script(
                    &occurrence,
                    captured,
                    ScriptResultStatus::Unknown,
                    None,
                    &stop,
                    &CancellationToken::new(),
                )
                .now_or_never()
                .expect("an uncontended pinned outcome must not wait");

            assert!(f.controller.chats().script_activities.is_empty());
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(rows.len(), before.len() + 1);
            assert_eq!(&rows[..before.len()], before.as_slice());
            let last = rows.last().unwrap();
            assert_eq!(last.ordinal, occurrence.request_ordinal + 1);
            assert_eq!(last.view_id, f.view);
            let outcome =
                ScriptOutcomeStored::parse_detail_value(&notice_value(last).unwrap()).unwrap();
            assert_eq!(outcome.status, ScriptResultStatus::Unknown);
            assert_eq!(outcome.code, None);
            assert_eq!(outcome.invocation_id.as_deref(), Some(INVOCATION));
            assert_eq!(outcome.request_view_id, occurrence.transcript_view_id);
            assert_eq!(outcome.request_ordinal, occurrence.request_ordinal);
            assert_eq!(outcome.executor_id.as_deref(), Some("local"));
            assert_eq!(f.provider.start_count.get(), 0);
            assert!(f.provider.resumed.borrow().is_empty());
            producer.close().unwrap();
            drop(managed);
            f.close().await;
        })
        .await;
}
