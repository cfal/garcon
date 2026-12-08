use std::{rc::Rc, time::Instant};

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, CliRowMessage, ErrorMessage, parse_chat_message},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
};
use serde_json::json;
use tempfile::TempDir;
use tokio::task::LocalSet;

use super::*;
use crate::{
    contracts::{
        AppendInputRequest, InputComposition, LedgerNoticeDetail, LedgerRowDraft,
        LedgerUserInputDetail, RunOrigin,
    },
    errors::{LedgerError, UndecodableLedgerRowError},
    input_submission::input_detail,
    service::{AppendInput, TranscriptLedgerService},
    sqlite_operations::run_transaction,
    store::{InitializeViewInput, StageViewInput, TranscriptLedgerStore},
};

const AT: &str = "2026-01-01T00:00:00.000Z";
const CHAT: &str = "chat";

fn draft(data: LedgerRowData) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data,
    }
}

fn input(literal: bool, steer: bool) -> LedgerUserInputDetail {
    let mut message =
        json!({"type": "user-message", "timestamp": AT, "content": "Synthetic input"});
    if literal {
        message["metadata"] = json!({"contentMode": "literal"});
    }
    let Some(ChatMessage::User(user)) = parse_chat_message(&message).unwrap() else {
        panic!("expected user-message");
    };
    input_detail(user, vec![], None, steer)
}

fn notice() -> LedgerRowDraft {
    draft(LedgerRowData::Notice {
        message: "Synthetic notice".into(),
        detail: LedgerNoticeDetail::Other(json!({"type": "ordinary-notice"}).into()),
    })
}

fn terminal(outcome: RunOutcome) -> LedgerRowDraft {
    draft(LedgerRowData::RunEnded {
        outcome,
        origin: RunOrigin::Provider,
        error: None,
    })
}

fn append_input(
    store: &TranscriptLedgerStore,
    view: &TranscriptViewId,
    detail: &LedgerUserInputDetail,
    excluded: Option<&HashSet<u64>>,
) -> LedgerResult<InputComposition> {
    store.append_input_and_compose(
        CHAT,
        AppendInputRequest {
            view_id: view,
            at: AT,
            detail,
            excluded_ordinals: excluded,
            preamble_boundary: None,
            preambles: &[],
        },
    )
}

fn initialize(store: &TranscriptLedgerStore) -> TranscriptViewId {
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap()
        .view_id
}

fn unmanaged(root: &TempDir) -> TranscriptLedgerStore {
    TranscriptLedgerStore::new(root.path().to_str().unwrap(), Default::default()).unwrap()
}

#[test]
fn idle_candidates_preserve_the_fold_and_steer_and_compose_filter_only_the_projection() {
    let root = tempfile::tempdir().unwrap();
    let store = unmanaged(&root);
    let view = initialize(&store);
    let first = append_input(&store, &view, &input(false, false), None)
        .unwrap()
        .input;
    let steer = append_input(&store, &view, &input(false, true), None).unwrap();
    assert_eq!(steer.prompt, std::slice::from_ref(&steer.input));
    let literal = append_input(&store, &view, &input(true, false), None).unwrap();
    assert_eq!(literal.prompt, [literal.input]);
    for skip in [
        terminal(RunOutcome::Interrupted),
        draft(LedgerRowData::ProviderRow {
            message: ChatMessage::Error(ErrorMessage {
                timestamp: AT.into(),
                content: "Synthetic error".into(),
            }),
        }),
        draft(LedgerRowData::ProviderRow {
            message: ChatMessage::CliRow(CliRowMessage {
                timestamp: AT.into(),
                content: "Synthetic CLI row".into(),
                presentation: json!({"style": "info"}).into(),
                format: CliRowFormat::Plain,
                title: None,
                disclosure: CliBodyDisclosure::Expanded,
            }),
        }),
    ] {
        store.append(CHAT, &view, &[skip, notice()]).unwrap();
        assert_eq!(
            store.resend_candidates(CHAT).unwrap(),
            [first.clone(), steer.input.clone()]
        );
    }

    let excluded = HashSet::from([
        first.ordinal,
        store.high_watermark(CHAT).unwrap().ordinal + 1,
    ]);
    let composed = append_input(&store, &view, &input(false, false), Some(&excluded)).unwrap();
    assert_eq!(
        composed.prompt,
        [steer.input.clone(), composed.input.clone()]
    );
    assert_eq!(
        store.resend_candidates(CHAT).unwrap(),
        [first, steer.input, composed.input]
    );
    assert_eq!(take_rows_visited(), 0);

    for stop in [
        draft(LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: "Synthetic answer".into(),
                questions: None,
            }),
        }),
        terminal(RunOutcome::Finished),
        terminal(RunOutcome::Failed),
    ] {
        append_input(&store, &view, &input(false, false), None).unwrap();
        store
            .append(
                CHAT,
                &view,
                &[stop, terminal(RunOutcome::Interrupted), notice()],
            )
            .unwrap();
        assert!(store.resend_candidates(CHAT).unwrap().is_empty());
        assert_eq!(take_rows_visited(), 0);
    }
}

#[tokio::test]
async fn overtaken_queue_watermark_is_bounded_and_an_evicted_window_falls_back_exactly() {
    LocalSet::new().run_until(check_overtaken_watermark()).await;
}

async fn check_overtaken_watermark() {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(unmanaged(&root));
    let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
    let view = initialize(&store);
    let batch = vec![notice(); 1_000];
    for _ in 0..12 {
        store.append(CHAT, &view, &batch).unwrap();
    }
    let queued = ledger
        .append_queued_input_and_compose(
            CHAT,
            AppendInput {
                view_id: &view,
                detail: &input(false, false),
                excluded_ordinals: None,
                preambles: &[],
                preamble_boundary: None,
            },
        )
        .unwrap()
        .input
        .clone();
    let mark = store.high_watermark(CHAT).unwrap();
    assert_eq!(mark.ordinal, 12_001);
    assert_eq!(
        store.resend_candidates_through(CHAT, &mark).unwrap(),
        std::slice::from_ref(&queued)
    );
    assert_eq!(take_rows_visited(), 0);
    ledger.drain_commit_notifications().await;
    for stop in 1..=RECENT_STOP_WINDOWS {
        store
            .append(CHAT, &view, &[terminal(RunOutcome::Finished)])
            .unwrap();
        assert_eq!(
            store.resend_candidates_through(CHAT, &mark).unwrap(),
            std::slice::from_ref(&queued),
            "stop {stop}"
        );
        assert!(store.resend_candidates(CHAT).unwrap().is_empty());
        assert_eq!(take_rows_visited(), 0);
    }
    store
        .append(CHAT, &view, &[terminal(RunOutcome::Finished)])
        .unwrap();
    assert_eq!(
        store.resend_candidates_through(CHAT, &mark).unwrap(),
        [queued]
    );
    assert_eq!(take_rows_visited(), 12_001);
}

#[tokio::test]
async fn view_replacement_invalidates_the_old_tail_and_rewarms_the_new_view() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(unmanaged(&root));
            let original = initialize(&store);
            append_input(&store, &original, &input(false, false), None).unwrap();
            let stale = store.high_watermark(CHAT).unwrap();
            let mut prior = original;
            let reload = draft(LedgerRowData::UserInput {
                detail: input(false, false),
            });
            for (id, rows) in [
                ("clear", &[][..]),
                ("reload", std::slice::from_ref(&reload)),
            ] {
                let view = crate::contracts::transcript_view_id(id).unwrap();
                store
                    .stage_view(
                        CHAT,
                        StageViewInput {
                            view_id: view.clone(),
                            content_start_ordinal: 1,
                            rows,
                        },
                    )
                    .await
                    .unwrap();
                store.replace_current_view(CHAT, &prior, &view).unwrap();
                assert!(
                    store
                        .resend_candidates_through(CHAT, &stale)
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(store.resend_candidates(CHAT).unwrap().len(), rows.len());
                assert_eq!(take_rows_visited(), rows.len());
                assert_eq!(store.resend_candidates(CHAT).unwrap().len(), rows.len());
                assert_eq!(take_rows_visited(), 0);
                prior = view;
            }
        })
        .await;
}

fn contains_undecodable(mut failure: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if failure.is::<UndecodableLedgerRowError>() {
            return true;
        }
        let Some(cause) = failure.source() else {
            return false;
        };
        failure = cause;
    }
}

#[test]
fn an_uncached_head_scan_still_decodes_rows_above_the_open_watermark() {
    let root = tempfile::tempdir().unwrap();
    let store = unmanaged(&root);
    let view = initialize(&store);
    store.append(CHAT, &view, &[notice()]).unwrap();
    store.close().unwrap();

    let store = unmanaged(&root);
    assert_eq!(store.high_watermark(CHAT).unwrap().ordinal, 1);
    let external = Connection::open(root.path().join("chat/ledger.sqlite")).unwrap();
    external
        .execute(
            "UPDATE transcript_rows SET ordinal = 2, payload_json = '{}'",
            [],
        )
        .unwrap();
    let error = store.resend_candidates(CHAT).unwrap_err();
    assert!(contains_undecodable(error.as_ref()));
    assert_eq!(take_rows_visited(), 1);
}

#[tokio::test]
async fn cold_corruption_does_not_fail_open_and_non_stops_do_not_hide_it() {
    LocalSet::new()
        .run_until(async {
            for corrupt in [
                notice(),
                draft(LedgerRowData::UserInput {
                    detail: input(false, false),
                }),
            ] {
                for compose in [false, true] {
                    let root = tempfile::tempdir().unwrap();
                    let original = unmanaged(&root);
                    let view = initialize(&original);
                    original
                        .append(
                            CHAT,
                            &view,
                            &[terminal(RunOutcome::Finished), corrupt.clone()],
                        )
                        .unwrap();
                    original
                        .read(CHAT, |entry| {
                            entry.db.execute(
                                "UPDATE transcript_rows SET payload_json = '{}' WHERE ordinal = 2",
                                [],
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    original.close().unwrap();

                    let original = unmanaged(&root);
                    assert_eq!(original.current_view(CHAT).unwrap().unwrap().view_id, view);
                    assert_eq!(
                        take_rows_visited(),
                        0,
                        "unmanaged metadata must not hydrate"
                    );
                    original.close().unwrap();

                    let store = Rc::new(
                        TranscriptLedgerStore::new_managed(
                            root.path().to_str().unwrap(),
                            Default::default(),
                        )
                        .unwrap(),
                    );
                    let key = store.register_chat_key(CHAT).unwrap();
                    let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                    assert_eq!(store.current_view(CHAT).unwrap().unwrap().view_id, view);
                    assert_eq!(store.high_watermark(CHAT).unwrap().ordinal, 2);
                    store.append(CHAT, &view, &[notice()]).unwrap();
                    let result = if compose {
                        append_input(&store, &view, &input(false, false), None).unwrap_err()
                    } else {
                        store.resend_candidates(CHAT).unwrap_err()
                    };
                    assert!(matches!(
                        result.downcast_ref(),
                        Some(LedgerError::Fenced { .. })
                    ));
                    assert!(contains_undecodable(result.as_ref()), "{result:?}");
                    assert_eq!(take_rows_visited(), 2);
                    assert!(store.resend_candidates(CHAT).is_err());
                    assert_eq!(take_rows_visited(), 0);
                    drop(pin);
                    store.close_managed_for_shutdown().await.unwrap();
                }
            }
        })
        .await;
}

#[test]
fn rolled_back_write_rehydrates_then_resend_still_reads_through_the_write_fence() {
    let root = tempfile::tempdir().unwrap();
    let store = unmanaged(&root);
    let view = initialize(&store);
    let prior = append_input(&store, &view, &input(false, false), None)
        .unwrap()
        .input;
    let mark = store.high_watermark(CHAT).unwrap();
    store
        .read(CHAT, |entry| {
            let pages: u32 = entry
                .db
                .pragma_query_value(None, "page_count", |row| row.get(0))?;
            entry.db.pragma_update(None, "max_page_count", pages)?;
            Ok(())
        })
        .unwrap();
    let mut huge = notice();
    if let LedgerRowData::Notice { message, .. } = &mut huge.data {
        *message = "x".repeat(256 * 1024);
    }
    let error = store
        .append(CHAT, &view, &[terminal(RunOutcome::Finished), huge])
        .unwrap_err();
    assert_eq!(
        crate::errors::safe_fence_diagnostic(error.as_ref()).cause_code,
        "SQLITE_FULL"
    );
    assert!(matches!(
        append_input(&store, &view, &input(false, false), None)
            .unwrap_err()
            .downcast_ref(),
        Some(LedgerError::Fenced { .. })
    ));
    assert_eq!(store.high_watermark(CHAT).unwrap(), mark);
    assert_eq!(
        store.resend_candidates(CHAT).unwrap(),
        std::slice::from_ref(&prior)
    );
    assert_eq!(
        take_rows_visited(),
        0,
        "rehydrate keeps the committed cache"
    );
    assert_eq!(
        store.resend_candidates_through(CHAT, &mark).unwrap(),
        [prior]
    );
    assert_eq!(take_rows_visited(), 0);
}

#[tokio::test]
async fn managed_seed_and_replacement_compose_and_read_resend_without_sql_scans() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key(CHAT).unwrap();
            let mut rows = vec![draft(LedgerRowData::UserInput {
                detail: input(false, false),
            })];
            rows.extend(std::iter::repeat_with(notice).take(1100));
            rows.push(terminal(RunOutcome::Finished));
            rows.push(draft(LedgerRowData::UserInput {
                detail: input(false, false),
            }));
            rows.push(draft(LedgerRowData::UserInput {
                detail: input(true, false),
            }));
            rows.push(terminal(RunOutcome::Interrupted));
            let candidate_ordinal = rows.len() as u64 - 2;
            let seed = store
                .seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &rows,
                    },
                )
                .await
                .unwrap();

            let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            let candidates = store.resend_candidates(CHAT).unwrap();
            assert_eq!(
                candidates.iter().map(|row| row.ordinal).collect::<Vec<_>>(),
                [candidate_ordinal]
            );
            assert_eq!(
                take_rows_visited(),
                0,
                "managed seed must install the cache"
            );
            drop(pin);
            let mut staged = store
                .stage_view_for_key(
                    &key,
                    &seed.view_id,
                    StageViewInput {
                        view_id: crate::contracts::transcript_view_id("replacement").unwrap(),
                        content_start_ordinal: 1,
                        rows: &rows,
                    },
                    None,
                )
                .await
                .unwrap();
            let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            let view = store
                .replace_managed_current_view(&mut staged, &pin)
                .unwrap();
            let composition =
                append_input(&store, &view.view_id, &input(false, false), None).unwrap();
            assert_eq!(
                composition
                    .prompt
                    .iter()
                    .map(|row| row.ordinal)
                    .collect::<Vec<_>>(),
                [candidate_ordinal, composition.input.ordinal]
            );
            assert_eq!(
                take_rows_visited(),
                0,
                "replacement must install the cache before compose"
            );
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

pub(super) async fn measure_on_managed_writer() {
    LocalSet::new()
        .run_until(async {
            for count in [1_000, 10_000, 100_000] {
                for literal in [true, false] {
                    for stopped in [false, true] {
                        measure_case(count, literal, stopped).await;
                    }
                }
            }
        })
        .await;
}

async fn measure_case(count: usize, literal: bool, stopped: bool) {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let key = store.register_chat_key(CHAT).unwrap();
    let mut pin = store.ensure_open_pinned(&key).await.unwrap();
    let view = initialize(&store);
    if stopped {
        store
            .append(CHAT, &view, &[terminal(RunOutcome::Finished)])
            .unwrap();
    }
    let row = if literal {
        draft(LedgerRowData::UserInput {
            detail: input(true, false),
        })
    } else {
        notice()
    };
    let batch = vec![row; 1_000];
    for _ in 0..count / batch.len() {
        store.append(CHAT, &view, &batch).unwrap();
    }
    let current = crate::staging_views::materialize_rows(
        &view,
        &crate::staging_views::encode_drafts(&[draft(LedgerRowData::UserInput {
            detail: input(false, false),
        })])
        .unwrap(),
        store.high_watermark(CHAT).unwrap().ordinal + 1,
    )
    .unwrap()
    .pop()
    .unwrap();
    let shape = if literal { "literal" } else { "notice" };
    for age in ["fresh", "reopened"] {
        if age == "reopened" {
            drop(pin);
            store.close_managed_chat(&key).await.unwrap();
            pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        }
        store.read(CHAT, |entry| {
            let (mut compose, mut resend) = (Vec::new(), Vec::new());
            for sample in 0..=10 {
                let (elapsed, (prompt, scanned)) = run_transaction(&entry.db, || {
                    let start = Instant::now();
                    let prompt = compose_input_prompt(entry, &view, &current, None)?;
                    Ok((start.elapsed(), prompt))
                })?;
                assert_eq!(prompt, std::slice::from_ref(&current));
                assert!(scanned.is_none());
                assert_eq!(take_rows_visited(), 0);
                let start = Instant::now();
                assert!(read_resend_candidates(entry, &view, None)?.is_empty());
                let resend_time = start.elapsed();
                assert_eq!(take_rows_visited(), 0);
                if sample > 0 {
                    compose.push(elapsed.as_secs_f64() * 1_000.0);
                    resend.push(resend_time.as_secs_f64() * 1_000.0);
                }
            }
            let replays = count + usize::from(stopped);
            let original_compose = run_transaction(&entry.db, || {
                let start = Instant::now();
                let mut prompt = scan(&entry.db, &view, Some(current.ordinal - 1))?.rows;
                prompt.push(current.clone());
                let elapsed = start.elapsed();
                assert_eq!(prompt, std::slice::from_ref(&current));
                Ok(elapsed.as_secs_f64() * 1_000.0)
            })?;
            assert_eq!(take_rows_visited(), replays);
            let start = Instant::now();
            assert!(scan(&entry.db, &view, None)?.rows.is_empty());
            let original_resend = start.elapsed().as_secs_f64() * 1_000.0;
            assert_eq!(take_rows_visited(), replays);
            let stats = |mut points: Vec<f64>| {
                points.sort_by(f64::total_cmp);
                (points[0], (points[4] + points[5]) / 2.0, points[9])
            };
            let compose = stats(compose);
            let resend = stats(resend);
            if literal && !stopped && age == "fresh" {
                println!("{count} rows, min/median/max ms: compose={compose:.3?} resend={resend:.3?}");
            }
            println!("{shape} {age} stop={stopped} {count} rows, min/median/max ms: compose={compose:.6?} resend={resend:.6?} (0 rows each); uncached ms compose={original_compose:.3} resend={original_resend:.3} ({replays} rows each)");
            Ok(())
        }).unwrap();
    }
    drop(pin);
    store.close_managed_for_shutdown().await.unwrap();
}
