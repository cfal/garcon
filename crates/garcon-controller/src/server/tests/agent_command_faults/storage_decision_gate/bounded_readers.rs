use garcon_chats::{
    agent_ownership_journal::DecideHandoff,
    agent_ownership_journal_format::{
        AgentHandoffIntent, HandoffSource, ResolvedAgentHandoffTarget,
        TranscriptWatermark as JournalWatermark,
    },
};
use garcon_contract::{agent_integration::AgentSettingsEnvelope, chat_activity::ChatRunOutcome};
use garcon_ledger::{
    contracts::{
        LedgerAgentSwitchDetail, LedgerNoticeDetail, RunOrigin, RunOutcome, transcript_view_id,
    },
    errors::{LedgerError, safe_fence_diagnostic},
    storage_gate::{IoKind, TailScanContinuation, TailScanObservation, TailScanPage},
    store::{LedgerKey, StageViewInput},
};
use rusqlite::{Connection, OpenFlags, params};

use super::{
    held::{
        BoundedScanEvidence, CellEvidence, CellTrial, EnteredHold, TailPageEvidence, TrialSpec,
        observe_sqlite, run_cell, wait_for_sqlite_hold,
    },
    lifecycle_report::{LifecycleCapture, ScanBoundary, ScanRejection, ScanRejectionEvidence},
    physical_lifecycle::{seed_writer, serving_gate, start_managed_controller},
    *,
};

const TAIL_NOTICES: usize = 1_002;
const TARGET_AGENT: &str = "codex";
const HANDOFF_REQUEST: &str = "bounded-tail-handoff";

pub(super) async fn capture_last_run_outcome(
    gate: &Gate<'_>,
    healthy_view: &str,
    capture: &mut LifecycleCapture,
) {
    run_cell(
        gate,
        healthy_view,
        "last_run_outcome",
        &[],
        async |trial| arm_activity(gate, trial).await,
        |trial| capture.save_trial(trial),
    )
    .await;
}

pub(super) async fn capture_rows_after(
    gate: &Gate<'_>,
    healthy_view: &str,
    capture: &mut LifecycleCapture,
) {
    let mut decisions = Vec::new();
    run_cell(
        gate,
        healthy_view,
        "rows_after",
        &[],
        async |trial| {
            let (cell, operation_id) = arm_tail(gate, trial).await;
            decisions.push(operation_id);
            cell
        },
        |trial| capture.save_trial(trial),
    )
    .await;
    for id in decisions {
        discharge_tail(gate, &id).await;
    }
    for (chat, stale) in [("1111111111111241", true), ("1111111111111242", false)] {
        capture.save_scan_rejection(rejected_tail(gate, chat, stale).await);
    }
}

fn notice() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic tail notice".into(),
            detail: LedgerNoticeDetail::Other(json!({}).into()),
        },
    }
}

fn trial_chat(prefix: u64, spec: TrialSpec) -> String {
    (prefix + spec.number as u64 + if spec.held { 0 } else { 20 }).to_string()
}

async fn arm_activity<'a>(gate: &'a Gate<'_>, spec: TrialSpec) -> CellTrial<'a> {
    assert!(
        !spec.force_inline,
        "last_run_outcome inline inverse is not implemented"
    );
    let chat = trial_chat(1_111_111_111_111_100, spec);
    let (key, view) = seed_writer(gate, &chat).await;
    let pin = gate.store.pin_installed(&key).unwrap();
    let mut rows = vec![LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Provider,
            error: None,
        },
    }];
    rows.extend(std::iter::repeat_with(notice).take(256));
    gate.store.append(&chat, &view, &rows).unwrap();
    let (tell_loop, live) = oneshot::channel();
    let entered = if spec.held {
        wait_for_sqlite_hold(
            gate.store
                .hold_next_activity_between_pages_for_test(&chat)
                .unwrap(),
        )
    } else {
        observe_sqlite(
            &gate.recorder,
            gate.database(&chat),
            IoKind::ActivityBetweenPages,
        )
    };
    CellTrial {
        entered: Box::pin(async move {
            let entered = entered.await;
            if spec.held {
                tell_loop.send(()).unwrap();
            }
            entered
        }),
        run: Box::pin(async move {
            let _pin = pin;
            let mut read = std::pin::pin!(gate.store.last_run_outcome(&chat, &view));
            if spec.held {
                tokio::select! {
                    entered = live => entered.unwrap(),
                    outcome = &mut read => panic!("Activity read settled before the live hold: {outcome:?}"),
                }
                let mut retire = std::pin::pin!(gate.store.retire_activity_readers(&chat));
                assert!(
                    futures::poll!(retire.as_mut()).is_pending(),
                    "retirement overtook the live reader"
                );
                assert_eq!(
                    gate.store
                        .last_run_outcome(&chat, &view)
                        .await
                        .unwrap_err()
                        .to_string(),
                    "Ledger activity read was retired"
                );
                let _retired = retire.await;
                assert_eq!(
                    read.await.unwrap_err().to_string(),
                    "Ledger activity read was retired"
                );
            } else {
                assert_eq!(read.await.unwrap(), Some(ChatRunOutcome::Finished));
            }
            CellEvidence::Sqlite
        }),
    }
}

struct Tail {
    intent: AgentHandoffIntent,
    key: LedgerKey,
    view: TranscriptViewId,
    marker: u64,
    head: u64,
}

async fn seed_tail(gate: &Gate<'_>, chat: &str) -> Tail {
    let (key, view) = seed_writer(gate, chat).await;
    let _pin = gate.store.pin_installed(&key).unwrap();
    let watermark = gate.store.high_watermark(chat).unwrap();
    let chats = gate.controller.chats();
    let source = chats.registry().get_chat(chat).unwrap();
    let intent = chats
        .ownership
        .decide_handoff(DecideHandoff {
            operation_id: format!("bounded-handoff-{chat}"),
            client_request_id: HANDOFF_REQUEST.into(),
            submitted_target_hash: "a".repeat(64),
            chat_id: chat.into(),
            source: HandoffSource {
                agent_id: source.agent_id.clone(),
                agent_ownership_epoch: source.agent_ownership_epoch,
                executor_id: source.executor_id.clone(),
            },
            target: ResolvedAgentHandoffTarget {
                executor_id: source.executor_id,
                project_path: None,
                agent_id: TARGET_AGENT.into(),
                model: MODEL.into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                permission_mode: source.permission_mode,
                thinking_mode: source.thinking_mode,
                agent_settings: AgentSettingsEnvelope {
                    owner_id: TARGET_AGENT.into(),
                    ..settings()
                },
            },
            target_agent_ownership_epoch: format!("bounded-handoff-epoch-{chat}"),
            watermark: JournalWatermark {
                view_id: view.to_string(),
                ordinal: watermark.ordinal,
            },
        })
        .await
        .unwrap();
    let mut rows = vec![LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::AgentSwitch {
            detail: LedgerAgentSwitchDetail {
                from_executor_id: Some("local".into()),
                to_executor_id: Some("local".into()),
                from_agent_id: source.agent_id,
                to_agent_id: TARGET_AGENT.into(),
                from_model: Some(source.model),
                to_model: Some(MODEL.into()),
            },
        },
    }];
    rows.extend(std::iter::repeat_with(notice).take(TAIL_NOTICES));
    gate.store.append(chat, &view, &rows).unwrap();
    Tail {
        intent,
        key,
        view,
        marker: watermark.ordinal + 1,
        head: gate.store.high_watermark(chat).unwrap().ordinal,
    }
}

async fn apply_boundary(
    gate: &Gate<'_>,
    chat: &str,
) -> garcon_ledger::sqlite_operations::LedgerResult<()> {
    gate.controller
        .chats()
        .execution
        .handoffs
        .apply_pending_boundary_for_test(chat, HANDOFF_REQUEST)
        .await
}

fn assert_page(page: TailScanPage, tail: &Tail) {
    assert!(page.entered_on_loop);
    assert!(
        (1..=1_000).contains(&page.rows),
        "tail page exceeded its SQL row bound"
    );
    assert_eq!(page.after_ordinal, tail.intent.watermark.ordinal);
    assert_eq!(page.last_ordinal - page.after_ordinal, page.rows as u64);
    assert_eq!(page.through_ordinal, tail.head);
    assert!(page.last_ordinal < page.through_ordinal);
}

fn assert_continuation(resumed: &TailScanContinuation, tail: &Tail) {
    assert_page(resumed.page, tail);
    assert!(resumed.page.completed <= resumed.resumed);
    assert!(resumed.resumed <= resumed.next_page_entered);
    assert_eq!(resumed.next_page_after_ordinal, resumed.page.last_ordinal);
}

async fn arm_tail<'a>(gate: &'a Gate<'_>, spec: TrialSpec) -> (CellTrial<'a>, String) {
    assert!(
        !spec.force_inline,
        "tail controls plant the page bound or yield, not an inline SQL hold"
    );
    let chat = trial_chat(1_111_111_111_111_200, spec);
    let tail = seed_tail(gate, &chat).await;
    let TailScanObservation {
        entered,
        release,
        continued,
    } = gate
        .recorder
        .observe_next_tail_scan(&chat, spec.held)
        .unwrap();
    let operation_id = tail.intent.operation_id.clone();
    let cell = CellTrial {
        entered: Box::pin(async move {
            let first = entered
                .await
                .expect("tail did not enter a nonterminal page boundary");
            EnteredHold {
                at: first.at,
                release: Box::new(move || {
                    if let Some(release) = release {
                        release.send(()).unwrap();
                    }
                }),
            }
        }),
        run: Box::pin(async move {
            apply_boundary(gate, &chat).await.unwrap();
            let completed = Instant::now();
            let observed = continued
                .await
                .expect("tail did not enter the next SQL page");
            assert_continuation(&observed, &tail);
            assert_boundary_applied(gate, &chat, &tail).await;
            let page = observed.page;
            CellEvidence::BoundedScan(BoundedScanEvidence {
                page: TailPageEvidence {
                    started: page.started,
                    completed: page.completed,
                    entered_on_loop: page.entered_on_loop,
                    rows: page.rows,
                    after_ordinal: page.after_ordinal,
                    last_ordinal: page.last_ordinal,
                    through_ordinal: page.through_ordinal,
                },
                resumed: observed.resumed,
                next_page_entered: observed.next_page_entered,
                next_page_after_ordinal: observed.next_page_after_ordinal,
                completed,
            })
        }),
    };
    (cell, operation_id)
}

async fn discharge_tail(gate: &Gate<'_>, operation_id: &str) {
    let ownership = &gate.controller.chats().ownership;
    ownership
        .apply_handoff_decision(operation_id)
        .await
        .unwrap();
    ownership.complete_handoff(operation_id).await.unwrap();
}

async fn durable_boundary(gate: &Gate<'_>, chat: &str) -> (ScanBoundary, u64) {
    let path = gate.database(chat);
    tokio::task::spawn_blocking(move || {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.query_row(
            "SELECT view_id, content_start_ordinal,
                (SELECT coalesce(max(ordinal), 0) FROM transcript_rows WHERE view_id = v.view_id)
         FROM transcript_views AS v WHERE status = 'current'",
            [],
            |row| {
                Ok((
                    ScanBoundary {
                        view_id: row.get(0)?,
                        ordinal: row.get::<_, i64>(1)? as u64,
                    },
                    row.get::<_, i64>(2)? as u64,
                ))
            },
        )
        .unwrap()
    })
    .await
    .unwrap()
}

async fn assert_boundary_applied(gate: &Gate<'_>, chat: &str, tail: &Tail) {
    let (boundary, head) = durable_boundary(gate, chat).await;
    assert_eq!(boundary.view_id, tail.view.as_str());
    assert_eq!(boundary.ordinal, tail.marker + 1);
    assert_eq!(head, tail.head, "matching marker was not reused");
}

async fn rejected_tail(gate: &Gate<'_>, chat: &str, stale: bool) -> ScanRejectionEvidence {
    let tail = seed_tail(gate, chat).await;
    let mut replacement = if stale {
        let view = transcript_view_id(&format!("replacement-{chat}")).unwrap();
        Some(
            gate.store
                .stage_view_for_key(
                    &tail.key,
                    &tail.view,
                    StageViewInput {
                        view_id: view,
                        content_start_ordinal: 1,
                        rows: &[notice(), notice()],
                    },
                    None,
                )
                .await
                .unwrap(),
        )
    } else {
        None
    };
    let pin = gate.store.pin_installed(&tail.key).unwrap();
    let TailScanObservation {
        entered, release, ..
    } = gate.recorder.observe_next_tail_scan(chat, true).unwrap();
    let mut scan = std::pin::pin!(apply_boundary(gate, chat));
    let entry = tokio::select! {
        entry = timeout(WAIT, entered) => entry.unwrap().unwrap(),
        result = &mut scan => panic!("tail scan settled before its held first page: {result:?}"),
    };
    assert_page(entry.page, &tail);
    let successor = if let Some(staged) = &mut replacement {
        Some(
            gate.ledger
                .replace_managed_current_view(staged, &pin)
                .unwrap(),
        )
    } else {
        let db =
            Connection::open_with_flags(gate.database(chat), OpenFlags::SQLITE_OPEN_READ_WRITE)
                .unwrap();
        assert!(tail.head > entry.page.last_ordinal);
        assert_eq!(
            db.execute(
                "UPDATE transcript_rows SET payload_json = ?
             WHERE view_id = ? AND ordinal = ? AND kind = 'notice'",
                params![
                    r#"{"providerMeta":null,"value":{}}"#,
                    tail.view.as_str(),
                    tail.head as i64
                ],
            )
            .unwrap(),
            1
        );
        None
    };
    let (before, head_before) = durable_boundary(gate, chat).await;
    release.unwrap().send(()).unwrap();
    let error = timeout(WAIT, scan).await.unwrap().unwrap_err();
    let rejection = if let Some(view) = successor {
        assert!(matches!(error.downcast_ref(),
            Some(LedgerError::StaleView { requested_view_id, current_view_id, .. })
                if requested_view_id == tail.view.as_str() && current_view_id == view.view_id.as_str()));
        assert_eq!(before.view_id, view.view_id.as_str());
        assert_eq!(before.ordinal, 1);
        assert_eq!(head_before, 2);
        ScanRejection::StaleView
    } else {
        assert_eq!(
            safe_fence_diagnostic(error.as_ref()).cause_code,
            "UNDECODABLE_LEDGER_ROW"
        );
        assert_eq!(before.view_id, tail.view.as_str());
        ScanRejection::CorruptNotice { ordinal: tail.head }
    };
    let (after, head_after) = durable_boundary(gate, chat).await;
    assert_eq!(before.view_id, after.view_id);
    assert_eq!(before.ordinal, after.ordinal);
    assert_eq!(head_before, head_after, "rejected scan appended a boundary");
    assert!(gate.controller.chats().ownership.has_pending(chat));
    ScanRejectionEvidence {
        rejection,
        scanned_view_id: tail.view.to_string(),
        last_page_ordinal: entry.page.last_ordinal,
        before,
        after,
    }
}

#[tokio::test]
#[ignore = "opt-in storage lifecycle fixture"]
async fn activity_leaf_retires_before_the_driver_releases_the_reader() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            let _loop_marker = gate.recorder.mark_controller_loop();
            let CellTrial {
                mut entered,
                mut run,
            } = arm_activity(
                &gate,
                TrialSpec {
                    number: 1,
                    held: true,
                    variant: None,
                    force_inline: false,
                },
            )
            .await;
            let entered = tokio::select! {
                held = timeout(WAIT, &mut entered) => held.unwrap(),
                _ = &mut run => panic!("activity leaf finished before entering its hold"),
            };
            assert!(futures::poll!(&mut run).is_pending());
            assert!(gate.recorder.take_io().is_empty());
            let released = Instant::now();
            (entered.release)();
            assert!(matches!(
                timeout(WAIT, run).await.unwrap(),
                CellEvidence::Sqlite
            ));
            let receipts = gate.recorder.take_io();
            let [receipt] = receipts.as_slice() else {
                panic!("expected a single activity receipt")
            };
            assert_eq!(receipt.kind, IoKind::ActivityBetweenPages);
            assert!(!receipt.entered_on_loop && receipt.success);
            assert_eq!(receipt.entered_us, gate.recorder.micros(entered.at));
            assert!(receipt.completed_us >= gate.recorder.micros(released));
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
#[ignore = "opt-in storage lifecycle fixture"]
async fn unlocked_tail_requires_the_real_page_bound_and_yield() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            let _loop_marker = gate.recorder.mark_controller_loop();
            let tail = seed_tail(&gate, CHAT).await;
            let pin = gate.store.pin_installed(&tail.key).unwrap();
            let TailScanObservation {
                mut entered,
                release,
                mut continued,
            } = gate.recorder.observe_next_tail_scan(CHAT, false).unwrap();
            assert!(release.is_none());
            let mut scan = Box::pin(apply_boundary(&gate, CHAT));
            let first_poll = futures::poll!(scan.as_mut());
            let first = entered
                .try_recv()
                .expect("first bounded page did not reach its boundary");
            assert_page(first.page, &tail);
            assert!(
                first_poll.is_pending(),
                "scan completed without its real between-page yield"
            );
            assert!(
                matches!(
                    continued.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ),
                "next SQL page entered without giving the loop a turn"
            );
            timeout(WAIT, scan).await.unwrap().unwrap();
            assert_continuation(&continued.await.unwrap(), &tail);
            assert_boundary_applied(&gate, CHAT, &tail).await;
            drop(pin);
            discharge_tail(&gate, &tail.intent.operation_id).await;
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
#[ignore = "opt-in storage lifecycle fixture"]
async fn tail_rejections_keep_the_actual_durable_boundary() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            let _loop_marker = gate.recorder.mark_controller_loop();
            let stale = rejected_tail(&gate, CHAT, true).await;
            assert!(matches!(stale.rejection, ScanRejection::StaleView));
            let corrupt = rejected_tail(&gate, "1111111111111243", false).await;
            assert!(matches!(
                corrupt.rejection,
                ScanRejection::CorruptNotice { .. }
            ));
            controller.shutdown().await.unwrap();
        })
        .await;
}
