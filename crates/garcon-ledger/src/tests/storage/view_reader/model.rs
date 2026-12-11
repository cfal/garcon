use std::{future::ready, ops::Range};

use crate::{
    codec::decode_stored_ledger_row,
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptViewId, transcript_view_id},
    errors::LedgerError,
    store::StageViewInput,
    view_reader::TranscriptViewReader,
};
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    chat_view::{CHAT_MESSAGES_MAX_LIMIT, TranscriptMessage},
};
use garcon_js::Number;

use super::{AT, initialize, reader, store, terminal};

#[derive(Clone, Copy)]
enum Sample {
    Hidden,
    Visible(&'static str),
}

impl Sample {
    fn draft(self) -> LedgerRowDraft {
        match self {
            Self::Hidden => terminal(),
            Self::Visible(content) => LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(AssistantMessage {
                        timestamp: AT.into(),
                        content: content.into(),
                        questions: None,
                    }),
                },
            },
        }
    }
}

struct ViewModel {
    view: TranscriptViewId,
    rows: Vec<Sample>,
}

fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
    *state >> 32
}

fn samples(state: &mut u64, count: usize) -> Vec<Sample> {
    (0..count)
        .map(|_| match next(state) % 4 {
            0 => Sample::Visible("distinct"),
            1 => Sample::Hidden,
            _ => Sample::Visible("repeated"),
        })
        .collect()
}

fn drafts(samples: &[Sample]) -> Vec<LedgerRowDraft> {
    samples.iter().copied().map(Sample::draft).collect()
}

fn assert_visible(
    observed: &[TranscriptMessage],
    model: &ViewModel,
    range: Range<usize>,
    case: &str,
) {
    let expected: Vec<_> = range
        .filter_map(|i| match model.rows[i] {
            Sample::Hidden => None,
            Sample::Visible(content) => Some((i + 1, content)),
        })
        .collect();
    let actual: Vec<_> = observed
        .iter()
        .map(|entry| {
            let ChatMessage::Assistant(message) = &entry.message else {
                panic!(
                    "{case}: expected addressed assistant content, got {:?}",
                    entry.message
                );
            };
            (entry.ordinal.0 as usize, message.content.as_str())
        })
        .collect();
    assert_eq!(actual, expected, "{case}");
}

async fn assert_snapshot(reader: &TranscriptViewReader, chat: &str, model: &ViewModel, case: &str) {
    let snapshot = reader
        .with_stored_snapshot(chat, |snapshot| ready(Ok(snapshot)), None)
        .await
        .unwrap();
    assert_eq!(snapshot.transcript_view_id, model.view, "{case}");
    assert_eq!(snapshot.last_ordinal as usize, model.rows.len(), "{case}");
    assert_eq!(snapshot.rows.len(), model.rows.len(), "{case}");
    for (i, (stored, expected)) in snapshot.rows.iter().zip(&model.rows).enumerate() {
        let row = decode_stored_ledger_row(stored).unwrap();
        assert_eq!(
            (&row.view_id, row.ordinal as usize),
            (&model.view, i + 1),
            "{case}"
        );
        assert_eq!(
            row.data,
            expected.draft().data,
            "{case} at ordinal {}",
            i + 1
        );
    }
}

async fn assert_page(
    reader: &TranscriptViewReader,
    chat: &str,
    model: &ViewModel,
    limit: usize,
    before: usize,
    case: &str,
) {
    let end = (before - 1).min(model.rows.len());
    let start = end.saturating_sub(limit);
    let page = reader
        .page(
            chat,
            Number(limit as f64),
            Some(Number(before as f64)),
            Some(model.view.as_str()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(page.transcript_view_id, model.view.as_str(), "{case}");
    assert_eq!(page.last_ordinal as usize, model.rows.len(), "{case}");
    assert_eq!(page.page_newest_ordinal as usize, end, "{case}");
    assert_eq!(
        page.next_before_ordinal,
        (start > 0).then_some(start as u64 + 1),
        "{case}"
    );
    assert_eq!(page.has_more, start > 0, "{case}");
    assert_visible(&page.messages, model, start..end, case);
}

#[tokio::test]
async fn tlv5_test_06_seeded_ledger_model_matches_append_page_replay_snapshot_and_view_rotation() {
    tokio::task::LocalSet::new()
        .run_until(async {
    const CHATS: [&str; 2] = ["model-a", "model-b"];
    for seed in [0xc7c7, 0x8a82] {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let reader = reader(&store);
        let mut random = seed;
        let mut seeded = Vec::new();
        for chat in CHATS {
            let view = transcript_view_id(&format!("{chat}-start")).unwrap();
            let rows = samples(&mut random, CHAT_MESSAGES_MAX_LIMIT as usize + 25);
            drop(initialize(&store, chat, view.as_str(), &drafts(&rows)).await);
            seeded.push(ViewModel { view, rows });
        }
        let mut models: [ViewModel; 2] = seeded.try_into().ok().unwrap();
        let mut obsolete_cleanups = Vec::new();

        for step in 0..72 {
            let selected = (next(&mut random) as usize) % CHATS.len();
            let chat = CHATS[selected];
            let op = next(&mut random) % 6;
            let case = format!("seed={seed:#x} step={step} chat={chat} op={op}");
            let model = &mut models[selected];
            match op {
                0 | 1 => {
                    let count = (next(&mut random) % 8 + 1) as usize;
                    let rows = samples(&mut random, count);
                    let _pin = store.pin_chat_for_test(chat).await.unwrap();
                    store.append(chat, &model.view, &drafts(&rows)).unwrap();
                    model.rows.extend(rows);
                }
                2 => {
                    let through = model.rows.len();
                    let first = reader
                        .replay(chat, &model.view, Number(0.0), None, None)
                        .await
                        .unwrap();
                    assert_eq!(first.through_ordinal.0 as usize, through, "{case}");
                    let late = [Sample::Visible("late"), Sample::Hidden];
                    let pin = store.pin_chat_for_test(chat).await.unwrap();
                    store.append(chat, &model.view, &drafts(&late)).unwrap();
                    drop(pin);
                    model.rows.extend(late);
                    let mut after = 0;
                    let mut page = first;
                    loop {
                        let expected_next = (after + CHAT_MESSAGES_MAX_LIMIT as usize).min(through);
                        assert_eq!(
                            page.append.transcript_view_id,
                            model.view.as_str(),
                            "{case}"
                        );
                        assert_eq!(page.append.first_ordinal.0 as usize, after + 1, "{case}");
                        assert_eq!(page.append.last_ordinal.0 as usize, expected_next, "{case}");
                        assert_eq!(page.next_after_ordinal.0 as usize, expected_next, "{case}");
                        assert_eq!(page.through_ordinal.0 as usize, through, "{case}");
                        assert_eq!(page.has_more, expected_next < through, "{case}");
                        assert_visible(&page.append.messages, model, after..expected_next, &case);
                        if !page.has_more {
                            break;
                        }
                        after = expected_next;
                        page = reader
                            .replay(
                                chat,
                                &model.view,
                                Number(after as f64),
                                Some(Number(through as f64)),
                                None,
                            )
                            .await
                            .unwrap();
                    }
                    let tail = reader
                        .replay(chat, &model.view, Number(through as f64), None, None)
                        .await
                        .unwrap();
                    assert_visible(
                        &tail.append.messages,
                        model,
                        through..model.rows.len(),
                        &case,
                    );
                }
                3 => {
                    let rows = samples(&mut random, (step % 23) + 1);
                    let prior = model.view.clone();
                    let view = transcript_view_id(&format!("{chat}-{step}")).unwrap();
                    let mut staged = store
                        .stage_view_for_test(
                            chat,
                            StageViewInput {
                                view_id: view.clone(),
                                content_start_ordinal: 1,
                                rows: &drafts(&rows),
                            },
                        )
                        .await
                        .unwrap();
                    assert_snapshot(&reader, chat, model, &case).await;
                    let pin = store.pin_chat_for_test(chat).await.unwrap();
                    let (_, cleanup) = store.replace_view_with_cleanup_for_test(&mut staged, &pin).unwrap();
                    obsolete_cleanups.push(cleanup);
                    drop(pin);
                    let stale = reader
                        .replay(
                            chat,
                            &prior,
                            Number(0.0),
                            Some(Number(model.rows.len() as f64)),
                            None,
                        )
                        .await
                        .unwrap_err();
                    assert!(
                        matches!(stale.downcast_ref(), Some(LedgerError::StaleView { current_view_id, .. }) if current_view_id == view.as_str()),
                        "{case}"
                    );
                    *model = ViewModel { view, rows };
                }
                4 => {
                    for cleanup in obsolete_cleanups.drain(..) {
                        cleanup.await.unwrap();
                    }
                    for chat in CHATS {
                        let key = store.capture_chat_key(chat).unwrap();
                        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                        drop(pin);
                        store.close_chat_for_test(chat).await.unwrap();
                    }
                }
                _ => {}
            }
            for (chat, model) in CHATS.iter().zip(&models) {
                assert_snapshot(&reader, chat, model, &case).await;
                let limit = (next(&mut random) % 11 + 1) as usize;
                let before = (next(&mut random) as usize % (model.rows.len() + 4)) + 1;
                assert_page(&reader, chat, model, limit, before, &case).await;
            }
        }
        for cleanup in obsolete_cleanups {
            cleanup.await.unwrap();
        }
    }
})
        .await;
}
