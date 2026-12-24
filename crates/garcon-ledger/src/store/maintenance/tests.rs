use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use rusqlite::{Connection, hooks::Action};

use super::*;
use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, TranscriptViewId, transcript_view_id,
    },
    input_submission::input_detail,
    store::{InitializeViewInput, LedgerAdmissionError, PinInstalledError, StageViewInput},
};

const AT: &str = "2026-12-01T00:00:00.000Z";
const CHAT: &str = "chat";

fn managed(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap())
}

fn noise(seed: u64, length: usize) -> String {
    let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (0..length)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            char::from(b"0123456789abcdefghijklmnopqrstuv"[(state >> 59) as usize])
        })
        .collect()
}

fn notice(seed: u64, length: usize) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: noise(seed, length),
            detail: LedgerNoticeDetail::Other(serde_json::json!({"type": "synthetic"}).into()),
        },
    }
}

fn input(content: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: input_detail(
                garcon_contract::chat_types::UserMessage {
                    timestamp: AT.into(),
                    content: content.into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                Vec::new(),
                None,
                false,
            ),
        },
    }
}

fn rows(seed: u64, count: usize) -> Vec<LedgerRowDraft> {
    (0..count)
        .map(|index| notice(seed * 1_000_003 + index as u64, 1_200))
        .collect()
}

fn ledger_bytes(root: &Path) -> u64 {
    std::fs::metadata(root.join(CHAT).join("ledger-v4.sqlite"))
        .unwrap()
        .len()
}

fn page_report(root: &Path) -> String {
    let db = Connection::open(root.join(CHAT).join("ledger-v4.sqlite")).unwrap();
    let pragma = |name: &str| -> i64 {
        db.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
            .unwrap()
    };
    format!(
        "pages {} free {} auto_vacuum {}",
        pragma("page_count"),
        pragma("freelist_count"),
        pragma("auto_vacuum"),
    )
}

async fn seed(store: &Rc<TranscriptLedgerStore>, view: &str, drafts: &[LedgerRowDraft]) {
    store
        .seed_view_for_test(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(view).unwrap()),
                content_start_ordinal: 1,
                rows: drafts,
            },
        )
        .await
        .unwrap();
}

async fn settle(store: &TranscriptLedgerStore) {
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::task::yield_now().await;
        while !store.lifecycle_tasks().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("ledger lifecycle work did not settle");
}

async fn converge(store: &Rc<TranscriptLedgerStore>) -> usize {
    let key = store.register_chat_key(CHAT).unwrap();
    let mut steps = 0;
    while store.maintain_if_idle(&key).await.unwrap() {
        steps += 1;
        assert!(steps < 10_000, "maintenance did not converge");
    }
    steps
}

async fn surviving_view_bytes(drafts: &[LedgerRowDraft]) -> u64 {
    let root = tempfile::tempdir().unwrap();
    let store = managed(root.path());
    seed(&store, "baseline", drafts).await;
    converge(&store).await;
    store.close_for_test().await.unwrap();
    ledger_bytes(root.path())
}

async fn check_replacement_converges(replacement: Vec<LedgerRowDraft>, restart: bool) {
    let root = tempfile::tempdir().unwrap();
    let mut store = managed(root.path());
    seed(&store, "original", &rows(1, 3_000)).await;
    store.close_chat_for_test(CHAT).await.unwrap();
    let original = ledger_bytes(root.path());
    store
        .replace_view_for_test(
            CHAT,
            StageViewInput {
                view_id: transcript_view_id("replacement").unwrap(),
                content_start_ordinal: 1,
                rows: &replacement,
            },
        )
        .await
        .unwrap();
    settle(&store).await;
    let key = store.register_chat_key(CHAT).unwrap();
    {
        let _pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        assert!(
            !store.maintain_if_idle(&key).await.unwrap(),
            "pinned chats are never maintained"
        );
    }
    assert!(store.maintain_if_idle(&key).await.unwrap());
    if restart {
        store.close_for_test().await.unwrap();
        store = managed(root.path());
        let key = store.register_chat_key(CHAT).unwrap();
        drop(store.probe_existing_pinned(&key).await.unwrap().unwrap());
    }
    converge(&store).await;
    let rows_after = store
        .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
        .await
        .unwrap();
    assert_eq!(rows_after.len(), replacement.len());
    store.close_for_test().await.unwrap();
    let converged = ledger_bytes(root.path());
    let report = page_report(root.path());
    let baseline = surviving_view_bytes(&replacement).await;
    assert!(
        converged <= baseline + baseline / 4 + 64 * 1024,
        "converged {converged} bytes ({report}) against a {baseline}-byte surviving view (original {original}, restart {restart})"
    );
    assert!(original > 4 * converged, "{original} -> {converged}");
}

#[tokio::test]
async fn reload_clear_and_clear_before_converge_to_the_surviving_view_size() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for restart in [false, true] {
                check_replacement_converges(rows(2, 400), restart).await;
                check_replacement_converges(Vec::new(), restart).await;
                check_replacement_converges(rows(1, 3_000)[2_800..].to_vec(), restart).await;
            }
        })
        .await;
}

#[derive(Default)]
struct Deletions {
    current: (usize, usize, usize),
    committed: Vec<(usize, usize, usize)>,
    threads: Vec<std::thread::ThreadId>,
}

#[tokio::test]
async fn a_replaced_view_is_deleted_off_the_loop_in_bounded_transactions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            seed(&store, "original", &rows(3, 6_000)).await;
            let deletions = Arc::new(Mutex::new(Deletions::default()));
            store
                .with_pin_for_test(CHAT, |pinned| {
                    pinned.read(CHAT, |entry| {
                        let observed = deletions.clone();
                        entry.db.update_hook(Some(
                            move |action: Action, _: &str, table: &str, _: i64| {
                                if action != Action::SQLITE_DELETE {
                                    return;
                                }
                                let mut observed = observed.lock().unwrap();
                                observed.threads.push(std::thread::current().id());
                                match table {
                                    "transcript_rows" => observed.current.0 += 1,
                                    "transcript_blocks" => observed.current.1 += 1,
                                    "transcript_views" => observed.current.2 += 1,
                                    _ => {}
                                }
                            },
                        ))?;
                        let committed = deletions.clone();
                        entry.db.commit_hook(Some(move || {
                            let mut observed = committed.lock().unwrap();
                            let current = std::mem::take(&mut observed.current);
                            observed.committed.push(current);
                            false
                        }))?;
                        Ok(())
                    })
                })
                .await
                .unwrap();
            store
                .replace_view_for_test(
                    CHAT,
                    StageViewInput {
                        view_id: transcript_view_id("replacement").unwrap(),
                        content_start_ordinal: 1,
                        rows: &rows(4, 10),
                    },
                )
                .await
                .unwrap();
            settle(&store).await;
            {
                let observed = deletions.lock().unwrap();
                let loop_thread = std::thread::current().id();
                let deleting: Vec<_> = observed
                    .committed
                    .iter()
                    .filter(|(rows, blocks, views)| rows + blocks + views > 0)
                    .collect();
                assert!(deleting.len() > 2, "{deleting:?}");
                for &&(rows, blocks, _) in &deleting {
                    assert!(
                        rows <= 2_000 && blocks <= 32,
                        "{rows} rows and {blocks} blocks"
                    );
                }
                assert!(deleting.last().is_some_and(|(_, _, views)| *views == 1));
                assert!(!observed.threads.is_empty());
                assert!(observed.threads.iter().all(|thread| *thread != loop_thread));
            }
            store.close_for_test().await.unwrap();
        })
        .await;
}

fn pragmas(store: &TranscriptLedgerStore) -> (i64, i64, String) {
    store
        .read(CHAT, |entry| {
            let busy: i64 = entry
                .db
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
            let auto: i64 = entry
                .db
                .query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0))?;
            Ok((busy, auto, format!("{:?}", entry.memory.resend.borrow())))
        })
        .unwrap()
}

fn layout(root: &Path) -> (i64, i64) {
    let db = Connection::open(root.join(CHAT).join("ledger-v4.sqlite")).unwrap();
    db.query_row(
        "SELECT (SELECT count(*) FROM transcript_rows), (SELECT count(*) FROM transcript_blocks)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

#[tokio::test]
async fn sealing_keeps_the_resend_cache_and_warm_pragmas_and_waits_for_appends() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let mut drafts = rows(5, 150);
            drafts.push(input("synthetic pending input"));
            let view: TranscriptViewId = {
                let _pin = store.pin_chat_for_test(CHAT).await.unwrap();
                store
                    .initialize_current_view(
                        CHAT,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &drafts,
                        },
                    )
                    .unwrap()
                    .view_id
            };
            assert_eq!(layout(root.path()), (151, 0));
            let replay = |store: &TranscriptLedgerStore| {
                (
                    store.replay_rows(CHAT, &view, 0, 151, 1000).unwrap(),
                    store.replay_rows(CHAT, &view, 60, 140, 7).unwrap(),
                    store
                        .replay_rows_bounded(CHAT, &view, 63, 151, 1000, 5_000)
                        .unwrap(),
                    store.page(CHAT, &view, 100, Some(130)).unwrap(),
                    store.resend_candidates(CHAT).unwrap(),
                )
            };
            let before = {
                let _pin = store.pin_installed(&key).unwrap();
                (pragmas(&store), store.current_rows(CHAT).unwrap())
            };
            let replayed = {
                let _pin = store.pin_installed(&key).unwrap();
                replay(&store)
            };
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert_eq!(layout(root.path()), (151 - 128, 2));
            let after = {
                let _pin = store.pin_installed(&key).unwrap();
                (pragmas(&store), store.current_rows(CHAT).unwrap())
            };
            assert_eq!(after, before);
            assert_eq!((after.0.0, after.0.1), (0, 0));
            {
                let _pin = store.pin_installed(&key).unwrap();
                assert_eq!(replay(&store), replayed);
            }
            assert_eq!(replayed.4.len(), 1);
            assert!(!store.maintain_if_idle(&key).await.unwrap());

            {
                let _pin = store.pin_installed(&key).unwrap();
                store.append(CHAT, &view, &rows(6, 60)).unwrap();
            }
            let mut maintaining = Box::pin(store.maintain_if_idle(&key));
            assert!(futures::poll!(maintaining.as_mut()).is_pending());
            assert!(matches!(
                store.pin_installed(&key),
                Err(PinInstalledError::Admission(
                    LedgerAdmissionError::CheckoutBusy | LedgerAdmissionError::NotInstalled
                ))
            ));
            let mut pinning = Box::pin(store.probe_existing_pinned(&key));
            assert!(futures::poll!(pinning.as_mut()).is_pending());
            assert!(maintaining.await.unwrap());
            let pin = pinning.await.unwrap().unwrap();
            let appended = store
                .append(CHAT, &view, &[input("after sealing")])
                .unwrap();
            assert_eq!(appended[0].ordinal, 212);
            let all = store.current_rows(CHAT).unwrap();
            assert_eq!(all.len(), 212);
            assert!(
                all.iter()
                    .enumerate()
                    .all(|(index, row)| row.ordinal == index as u64 + 1)
            );
            assert_eq!(all[..151], before.1[..]);
            drop(pin);
            assert_eq!(layout(root.path()).1, 3);
            store.close_for_test().await.unwrap();
        })
        .await;
}

fn wal_bytes(root: &Path) -> u64 {
    std::fs::metadata(root.join(CHAT).join("ledger-v4.sqlite-wal"))
        .map_or(0, |metadata| metadata.len())
}

async fn large_wal_ledger(root: &Path) -> (Rc<TranscriptLedgerStore>, LedgerKey) {
    let store = managed(root);
    let key = store.register_chat_key(CHAT).unwrap();
    let drafts: Vec<_> = (0..70).map(|index| notice(9_000 + index, 70_000)).collect();
    {
        let _pin = store.pin_chat_for_test(CHAT).await.unwrap();
        store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &drafts,
                },
            )
            .unwrap();
    }
    settle(&store).await;
    assert!(wal_bytes(root) > crate::ledger_v4::WAL_TRUNCATE_BYTES);
    (store, key)
}

#[tokio::test]
async fn a_seal_truncates_a_large_wal_when_no_reader_holds_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (store, key) = large_wal_ledger(root.path()).await;
            let before = {
                let _pin = store.pin_installed(&key).unwrap();
                (pragmas(&store), store.current_rows(CHAT).unwrap())
            };
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert_eq!(wal_bytes(root.path()), 0);
            assert!(layout(root.path()).1 > 0);
            let after = {
                let _pin = store.pin_installed(&key).unwrap();
                (pragmas(&store), store.current_rows(CHAT).unwrap())
            };
            assert_eq!(after, before);
            assert_eq!((after.0.0, after.0.1), (0, 0));
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_held_reader_leaves_the_wal_in_place_and_the_seal_completes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (store, key) = large_wal_ledger(root.path()).await;
            let before = {
                let _pin = store.pin_installed(&key).unwrap();
                pragmas(&store)
            };
            let reader = Connection::open(root.path().join(CHAT).join("ledger-v4.sqlite")).unwrap();
            reader.execute_batch("BEGIN").unwrap();
            let views: i64 = reader
                .query_row("SELECT count(*) FROM transcript_views", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(views, 1);
            let held = wal_bytes(root.path());
            let started = std::time::Instant::now();
            let maintained =
                tokio::time::timeout(Duration::from_secs(5), store.maintain_if_idle(&key))
                    .await
                    .expect("maintenance waited on a held reader");
            assert!(maintained.unwrap());
            assert!(started.elapsed() < Duration::from_secs(2));
            let (tail, blocks) = layout(root.path());
            assert!(tail > 0 && blocks > 0);
            assert!(wal_bytes(root.path()) >= held);
            let after = {
                let _pin = store.pin_installed(&key).unwrap();
                pragmas(&store)
            };
            assert_eq!(after, before);
            assert_eq!((after.0, after.1), (0, 0));
            reader.execute_batch("COMMIT").unwrap();
            reader.close().unwrap();
            settle(&store).await;
            assert!(wal_bytes(root.path()) > crate::ledger_v4::WAL_TRUNCATE_BYTES);
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert!(layout(root.path()).1 > blocks);
            assert_eq!(wal_bytes(root.path()), 0);
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn maintenance_waits_for_its_idle_delay() {
    tokio::time::pause();
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            {
                let _pin = store.pin_chat_for_test(CHAT).await.unwrap();
                store
                    .initialize_current_view(
                        CHAT,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &rows(7, 70),
                        },
                    )
                    .unwrap();
            }
            assert!(matches!(store.next_maintenance(), MaintenanceWake::At(_)));
            tokio::time::advance(MAINTENANCE_IDLE_DELAY).await;
            let MaintenanceWake::Now(candidate) = store.next_maintenance() else {
                panic!("an idle chat with a full tail is due after its delay");
            };
            assert_eq!(candidate, key);
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert!(matches!(store.next_maintenance(), MaintenanceWake::Idle));
            store.close_for_test().await.unwrap();
        })
        .await;
}

fn managed_with_cache(root: &Path, size: usize) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            crate::store::TranscriptLedgerStoreOptions {
                connection_cache_size: Some(size),
                ..Default::default()
            },
        )
        .unwrap(),
    )
}

async fn seed_chat(
    store: &Rc<TranscriptLedgerStore>,
    chat: &str,
    drafts: &[LedgerRowDraft],
) -> TranscriptViewId {
    let _pin = store.pin_chat_for_test(chat).await.unwrap();
    store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: drafts,
            },
        )
        .unwrap()
        .view_id
}

fn ledger_path(root: &Path, chat: &str) -> std::path::PathBuf {
    root.join(chat).join("ledger-v4.sqlite")
}

async fn settle_writers(store: &TranscriptLedgerStore, size: usize) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let mut installed = store.installed_writers_for_test();
            if installed.len() <= size {
                installed.sort();
                return installed;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("idle writers did not retire to the cache size before maintenance was due")
}

fn deny_insert_into(
    table: &'static str,
) -> impl FnMut(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization
+ Send
+ std::panic::RefUnwindSafe
+ 'static {
    use rusqlite::hooks::{AuthAction, Authorization};
    move |context| match context.action {
        AuthAction::Insert { table_name } if table_name == table => Authorization::Deny,
        _ => Authorization::Allow,
    }
}

#[tokio::test]
async fn a_briefly_held_lock_delays_sealing_without_fencing_the_chat() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let view = seed_chat(&store, CHAT, &rows(11, 70)).await;
            let path = ledger_path(root.path(), CHAT);
            let (locked, lock_taken) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || {
                let db = Connection::open(path).unwrap();
                db.execute_batch("BEGIN IMMEDIATE").unwrap();
                locked.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                db.execute_batch("COMMIT").unwrap();
            });
            lock_taken.recv().unwrap();
            assert!(store.maintain_if_idle(&key).await.unwrap());
            holder.join().unwrap();
            assert!(layout(root.path()).1 > 0);
            {
                let _pin = store.pin_installed(&key).unwrap();
                store
                    .append(CHAT, &view, &[input("after the lock")])
                    .unwrap();
            }
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_step_that_rolls_back_suspends_maintenance_without_fencing_the_chat() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let view = seed_chat(&store, CHAT, &rows(12, 70)).await;
            {
                let _pin = store.pin_installed(&key).unwrap();
                store
                    .read(CHAT, |entry| {
                        entry
                            .db
                            .authorizer(Some(deny_insert_into("transcript_blocks")))?;
                        Ok(())
                    })
                    .unwrap();
            }
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert_eq!(layout(root.path()).1, 0);
            assert!(matches!(
                store.maintenance_candidate(
                    tokio::time::Instant::now() + MAINTENANCE_IDLE_DELAY * 2,
                    MAINTENANCE_IDLE_DELAY
                ),
                Err(None)
            ));
            {
                let _pin = store.pin_installed(&key).unwrap();
                store
                    .append(CHAT, &view, &[input("after the rollback")])
                    .unwrap();
            }
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_corrupt_tail_found_by_maintenance_fences_the_chat() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let view = seed_chat(&store, CHAT, &rows(13, 70)).await;
            Connection::open(ledger_path(root.path(), CHAT))
                .unwrap()
                .execute("DELETE FROM transcript_rows WHERE id & 4294967295 = 10", [])
                .unwrap();
            let error = store.maintain_if_idle(&key).await.unwrap_err();
            assert_eq!(error.to_string(), format!("Transcript ledger is fenced for chat {CHAT}"));
            assert!(
                matches!(
                    &error,
                    MaintenanceError::Access(StoreAccessError::Fenced { chat_id, .. }) if chat_id == CHAT
                ),
                "{error:?}"
            );
            let _pin = store.pin_installed(&key).unwrap();
            assert!(store.append(CHAT, &view, &[input("refused")]).is_err());
        })
        .await;
}

#[tokio::test]
async fn idle_eviction_counts_due_chats_and_prefers_chats_without_due_maintenance() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed_with_cache(root.path(), 2);
            seed_chat(&store, "due-a", &rows(21, 70)).await;
            seed_chat(&store, "quiet-b", &rows(22, 3)).await;
            seed_chat(&store, "due-c", &rows(23, 70)).await;
            assert_eq!(
                store
                    .idle_eviction_candidate()
                    .map(|key| key.chat_id().to_owned()),
                Some("quiet-b".to_owned())
            );
            let trim = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.trim_idle_writers().await }
            });
            assert_eq!(settle_writers(&store, 2).await, ["due-a", "due-c"]);
            seed_chat(&store, "due-d", &rows(24, 70)).await;
            let due_wal = ledger_path(root.path(), "due-a").with_file_name("ledger-v4.sqlite-wal");
            assert!(std::fs::metadata(&due_wal).unwrap().len() > 0);
            assert_eq!(settle_writers(&store, 2).await, ["due-c", "due-d"]);
            tokio::time::timeout(Duration::from_secs(3), async {
                while std::fs::metadata(&due_wal).map_or(0, |metadata| metadata.len()) > 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("a chat evicted with due maintenance kept its WAL");
            trim.abort();
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn write_fenced_due_chats_are_evicted_and_never_maintained() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed_with_cache(root.path(), 1);
            for (seed_value, chat) in [(31, "fenced-a"), (32, "fenced-b")] {
                let view = seed_chat(&store, chat, &rows(seed_value, 70)).await;
                let key = store.register_chat_key(chat).unwrap();
                let _pin = store.pin_installed(&key).unwrap();
                store
                    .read(chat, |entry| {
                        entry
                            .db
                            .authorizer(Some(deny_insert_into("transcript_rows")))?;
                        Ok(())
                    })
                    .unwrap();
                assert!(store.append(chat, &view, &[input("refused")]).is_err());
            }
            assert!(matches!(
                store.maintenance_candidate(
                    tokio::time::Instant::now() + MAINTENANCE_IDLE_DELAY * 2,
                    MAINTENANCE_IDLE_DELAY
                ),
                Err(None)
            ));
            assert_eq!(
                store
                    .idle_eviction_candidate()
                    .map(|key| key.chat_id().to_owned()),
                Some("fenced-a".to_owned())
            );
            let trim = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.trim_idle_writers().await }
            });
            assert_eq!(settle_writers(&store, 1).await, ["fenced-b"]);
            trim.abort();
        })
        .await;
}

#[tokio::test]
async fn a_step_that_reclaims_nothing_is_suspended_instead_of_retried() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            {
                let store = managed(root.path());
                seed_chat(&store, CHAT, &rows(41, 3)).await;
                store.close_for_test().await.unwrap();
            }
            {
                let db = Connection::open(ledger_path(root.path(), CHAT)).unwrap();
                db.execute_batch(
                    "PRAGMA auto_vacuum = NONE; VACUUM;
                     CREATE TABLE filler(value BLOB);
                     WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200)
                       INSERT INTO filler SELECT zeroblob(3000) FROM n;
                     DROP TABLE filler;",
                )
                .unwrap();
                let free: i64 = db
                    .query_row("PRAGMA freelist_count", [], |row| row.get(0))
                    .unwrap();
                assert!(free > 64, "{free}");
                assert!(!crate::ledger_v4::reclaims_free_pages(&db).unwrap());
            }
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            drop(store.pin_chat_for_test(CHAT).await.unwrap());
            let later = tokio::time::Instant::now() + MAINTENANCE_IDLE_DELAY * 2;
            assert_eq!(
                store
                    .maintenance_candidate(later, MAINTENANCE_IDLE_DELAY)
                    .ok(),
                Some(key.clone())
            );
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert!(matches!(
                store.maintenance_candidate(later, MAINTENANCE_IDLE_DELAY),
                Err(None)
            ));
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn maintenance_waits_for_its_idle_delay_after_the_last_pin_drops() {
    tokio::time::pause();
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let pin = store.pin_chat_for_test(CHAT).await.unwrap();
            store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &rows(51, 70),
                    },
                )
                .unwrap();
            tokio::time::advance(MAINTENANCE_IDLE_DELAY + Duration::from_secs(1)).await;
            drop(pin);
            assert!(matches!(store.next_maintenance(), MaintenanceWake::At(_)));
            tokio::time::advance(MAINTENANCE_IDLE_DELAY).await;
            assert!(matches!(store.next_maintenance(), MaintenanceWake::Now(_)));
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn suspending_a_retired_key_leaves_the_recreated_chat_maintainable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let retired = store.register_chat_key(CHAT).unwrap();
            seed_chat(&store, CHAT, &rows(61, 70)).await;
            store.delete_chat_for_test(CHAT).await.unwrap();
            let recreated = store.register_chat_key(CHAT).unwrap();
            assert_ne!(retired, recreated);
            seed_chat(&store, CHAT, &rows(62, 70)).await;
            store.suspend_maintenance(&retired);
            let later = tokio::time::Instant::now() + MAINTENANCE_IDLE_DELAY * 2;
            assert_eq!(
                store
                    .maintenance_candidate(later, MAINTENANCE_IDLE_DELAY)
                    .ok(),
                Some(recreated)
            );
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn idle_writers_are_evicted_between_maintenance_steps() {
    use garcon_base::panic_containment::test_fault;
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed_with_cache(root.path(), 1);
            seed_chat(&store, "draining", &rows(81, 64 * 8 * 2 + 10)).await;
            let mut held = Vec::new();
            for (seed_value, chat) in [(82, "late-a"), (83, "late-b"), (84, "late-c")] {
                seed_chat(&store, chat, &rows(seed_value, 3)).await;
                let key = store.register_chat_key(chat).unwrap();
                held.push(store.pin_installed(&key).unwrap());
            }
            let step = store.ledger_directory_for_test("draining");
            let mut first = test_fault::hold(crate::fault_points::MAINTENANCE_STEP, &step);
            let trim = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.trim_idle_writers().await }
            });
            tokio::time::timeout(Duration::from_secs(20), first.entered())
                .await
                .expect("the first maintenance step did not start");
            drop(held);
            let mut second = test_fault::hold(crate::fault_points::MAINTENANCE_STEP, &step);
            first.release();
            tokio::time::timeout(Duration::from_secs(20), second.entered())
                .await
                .expect("the second maintenance step did not start");
            let installed = store.installed_writers_for_test();
            second.release();
            assert!(
                installed.iter().all(|chat| !chat.starts_with("late-")),
                "{installed:?}"
            );
            trim.abort();
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_returned_checkout_keeps_the_time_its_last_pin_dropped() {
    tokio::time::pause();
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let pin = store.pin_chat_for_test(CHAT).await.unwrap();
            store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &rows(91, 70),
                    },
                )
                .unwrap();
            let watermark = store.high_watermark(CHAT).unwrap();
            tokio::time::advance(MAINTENANCE_IDLE_DELAY + Duration::from_secs(1)).await;
            drop(pin);
            store
                .checkpoint_managed_for_handoff(&key, watermark)
                .await
                .unwrap();
            assert!(matches!(store.next_maintenance(), MaintenanceWake::At(_)));
            tokio::time::advance(MAINTENANCE_IDLE_DELAY).await;
            assert!(matches!(store.next_maintenance(), MaintenanceWake::Now(_)));
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn handoff_preserves_the_maintenance_delay_with_a_pending_open_waiter() {
    tokio::time::pause();
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let mut pending = Box::pin(store.ensure_open_pinned(&key));
            assert!(futures::poll!(pending.as_mut()).is_pending());
            seed_chat(&store, CHAT, &rows(92, 70)).await;
            let pin = store.pin_installed(&key).unwrap();
            let watermark = store.high_watermark(CHAT).unwrap();
            drop(pin);

            store
                .checkpoint_managed_for_handoff(&key, watermark)
                .await
                .unwrap();
            assert!(matches!(store.next_maintenance(), MaintenanceWake::At(_)));
            tokio::time::advance(MAINTENANCE_IDLE_DELAY).await;
            assert!(
                matches!(store.next_maintenance(), MaintenanceWake::Now(candidate) if candidate == key)
            );
            drop(pending);
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn damaged_interior_blocks_and_misdirected_lookups_fence_only_the_affected_chat() {
    use crate::errors::LedgerError;
    use garcon_contract::preambles::PendingPreambleBoundary;

    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let store = managed(root.path());
        let healthy = seed_chat(&store, "healthy", &rows(1, 2)).await;
        let mut drafts = rows(2, 132);
        for (draft, id) in drafts.iter_mut().zip(["first", "second"]) {
            *draft = input("same text");
            let LedgerRowData::UserInput { detail } = &mut draft.data else { unreachable!() };
            detail.client_message_id = Some(id.to_owned());
        }
        let LedgerRowData::UserInput { detail } = &drafts[0].data else { unreachable!() };
        for chat in ["block", "session", "hot", "sealed", "proof-hot", "proof-sealed"] {
            let view = seed_chat(&store, chat, &drafts).await;
            if !chat.ends_with("hot") {
                let key = store.capture_chat_key(chat).unwrap();
                assert!(store.maintain_if_idle(&key).await.unwrap());
            }
            let pin = store.pin_chat_for_test(chat).await.unwrap();
            let db = Connection::open(ledger_path(root.path(), chat)).unwrap();
            let error = match chat {
                "block" => {
                    let (id, mut frame): (i64, Vec<u8>) = db.query_row(
                        "SELECT id, payload_zstd FROM transcript_blocks ORDER BY id LIMIT 1", [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    ).unwrap();
                    *frame.last_mut().unwrap() ^= 1;
                    db.execute("UPDATE transcript_blocks SET payload_zstd = ? WHERE id = ?", rusqlite::params![frame, id]).unwrap();
                    assert_eq!(store.page(chat, &view, 1, None).unwrap().rows.len(), 1);
                    store.page(chat, &view, 132, None).unwrap_err().into()
                }
                "session" => {
                    db.execute("INSERT INTO transcript_sessions(view_seq, ordinal) SELECT view_seq, 1 FROM transcript_views", []).unwrap();
                    store.current_session(chat).unwrap_err().into()
                }
                "proof-hot" | "proof-sealed" => {
                    db.execute(
                        "INSERT INTO transcript_preamble_boundaries(view_seq, boundary_kind, ownership_epoch, ordinal, selection_revision)
                         SELECT view_seq, 'selection-change', 'epoch', 1, 5 FROM transcript_views", []
                    ).unwrap();
                    let boundary = PendingPreambleBoundary::SelectionChange {
                        ownership_epoch: "epoch".into(),
                        selection_revision: 5,
                    };
                    store.has_preamble_boundary_proof(chat, &boundary).unwrap_err()
                }
                _ => {
                    db.execute_batch(
                        "UPDATE transcript_submissions SET client_message_id = 'tmp' WHERE ordinal = 1;
                         UPDATE transcript_submissions SET client_message_id = 'first' WHERE ordinal = 2;
                         UPDATE transcript_submissions SET client_message_id = 'second' WHERE ordinal = 1;"
                    ).unwrap();
                    store.has_matching_input_submission(chat, &view, detail).unwrap_err().into()
                }
            };
            assert!(matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. })), "{chat}: {error}");
            assert!(store.page(chat, &view, 1, None).is_err());
            assert!(store.append(chat, &view, &[notice(3, 4)]).is_err());
            drop(pin);
        }
        let pin = store.pin_chat_for_test("healthy").await.unwrap();
        store.append("healthy", &healthy, &[notice(3, 4)]).unwrap();
        assert_eq!(store.page("healthy", &healthy, 3, None).unwrap().rows.len(), 3);
        drop(pin);
        store.close_for_test().await.unwrap();
    }).await;
}

#[tokio::test]
async fn bounded_replay_defers_an_over_budget_sealed_singleton_until_continuation() {
    use crate::errors::{LedgerError, UNDECODABLE_LEDGER_ROW, transcript_failure_metadata};

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let view = seed_chat(
                &store,
                CHAT,
                &[notice(1, 128), notice(2, 600 * 1024), notice(3, 128)],
            )
            .await;
            let key = store.capture_chat_key(CHAT).unwrap();
            assert!(store.maintain_if_idle(&key).await.unwrap());
            assert_eq!(layout(root.path()), (1, 2));
            let pin = store.pin_installed(&key).unwrap();
            let replay = |after, limit, bytes| {
                store.replay_rows_bounded(CHAT, &view, after, 3, limit, bytes)
            };

            let budget = {
                let db = Connection::open(ledger_path(root.path(), CHAT)).unwrap();
                let (budget, mut frame): (i64, Vec<u8>) = db
                    .query_row(
                        "SELECT max_row_bytes, payload_zstd FROM transcript_blocks WHERE end_ordinal = 2",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                let budget = usize::try_from(budget).unwrap();
                for cap in [budget - 1, budget] {
                    let resumed = replay(1, 3, cap).unwrap();
                    assert_eq!(resumed.len(), 1);
                    assert_eq!(resumed[0].ordinal, 2);
                }
                *frame.last_mut().unwrap() ^= 1;
                assert_eq!(
                    db.execute(
                        "UPDATE transcript_blocks SET payload_zstd = ? WHERE end_ordinal = 2",
                        [frame],
                    )
                    .unwrap(),
                    1
                );
                budget
            };
            let first = replay(0, 3, budget).unwrap();
            assert_eq!(first.len(), 1);
            let last = first[0].ordinal;
            assert_eq!(last, 1);
            assert_eq!(replay(0, 1, usize::MAX).unwrap(), first);
            let error = replay(last, 3, budget).unwrap_err();
            assert!(
                matches!(
                    error.downcast_ref(),
                    Some(LedgerError::Fenced { chat_id, cause })
                        if chat_id == CHAT && transcript_failure_metadata(cause.as_ref()).code
                            == Some(UNDECODABLE_LEDGER_ROW)
                ),
                "{error:?}"
            );
            assert!(matches!(
                replay(2, 3, budget).unwrap_err().downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            drop(pin);
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_cold_open_refuses_a_tail_row_inside_the_sealed_range() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            {
                let store = managed(root.path());
                let key = store.register_chat_key(CHAT).unwrap();
                seed_chat(&store, CHAT, &rows(95, 132)).await;
                assert!(store.maintain_if_idle(&key).await.unwrap());
                store.close_for_test().await.unwrap();
            }
            assert_eq!(layout(root.path()), (4, 2));
            Connection::open(ledger_path(root.path(), CHAT))
                .unwrap()
                .execute(
                    "INSERT INTO transcript_rows(id, kind, at, client_message_id, payload_bytes, payload_json)
                     SELECT id - 97, kind, at, client_message_id, payload_bytes, payload_json
                     FROM transcript_rows WHERE id & 4294967295 = 129",
                    [],
                )
                .unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            assert!(store.probe_existing_pinned(&key).await.is_err());
        })
        .await;
}

async fn sealed_then_corrupted(root: &Path, rows_count: usize, corruption: &str) {
    {
        let store = managed(root);
        let key = store.register_chat_key(CHAT).unwrap();
        seed_chat(&store, CHAT, &rows(97, rows_count)).await;
        assert!(store.maintain_if_idle(&key).await.unwrap());
        store.close_for_test().await.unwrap();
    }
    Connection::open(ledger_path(root, CHAT))
        .unwrap()
        .execute(corruption, [])
        .unwrap();
}

#[tokio::test]
async fn a_cold_open_refuses_a_final_block_whose_frame_holds_more_rows_than_its_extent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            sealed_then_corrupted(
                root.path(),
                64,
                "UPDATE transcript_blocks SET end_ordinal = 63",
            )
            .await;
            assert_eq!(layout(root.path()), (0, 1));
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            assert!(store.probe_existing_pinned(&key).await.is_err());
            assert!(store.ensure_open_pinned(&key).await.is_err());
        })
        .await;
}

#[tokio::test]
async fn a_cold_open_refuses_overlapping_blocks_before_any_page_or_lookup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            sealed_then_corrupted(
                root.path(),
                132,
                "INSERT INTO transcript_blocks(id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd)
                 SELECT id - 5, end_ordinal - 5, raw_bytes, max_row_bytes, payload_zstd
                 FROM transcript_blocks WHERE id & 4294967295 = 65",
            )
            .await;
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            assert!(store.probe_existing_pinned(&key).await.is_err());
            assert!(
                store
                    .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                    .await
                    .is_err()
            );
        })
        .await;
}

#[tokio::test]
async fn replacing_a_view_with_no_rows_while_a_pin_is_held_settles() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            seed_chat(&store, CHAT, &rows(99, 3)).await;
            let pin = store.pin_installed(&key).unwrap();
            let replaced = tokio::time::timeout(
                Duration::from_secs(10),
                store.replace_view_for_test(
                    CHAT,
                    StageViewInput {
                        view_id: transcript_view_id("view-2").unwrap(),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                ),
            )
            .await
            .expect("an empty replacement waited for the held pin")
            .unwrap();
            assert_eq!(replaced.view_id.as_str(), "view-2");
            drop(pin);
            store.close_for_test().await.unwrap();
        })
        .await;
}

fn insert_stray_row(path: &Path, seq: i64, ordinal: i64) {
    Connection::open(path)
        .unwrap()
        .execute(
            "INSERT INTO transcript_rows(id, kind, at, client_message_id, payload_bytes, payload_json)
             VALUES (?, 'notice', ?, NULL, 2, '{}')",
            rusqlite::params![(seq << 32) | ordinal, AT],
        )
        .unwrap();
}

#[tokio::test]
async fn a_replacement_refuses_a_view_sequence_that_already_holds_rows() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (stray_ordinal, given) in [(1, 0), (2, 1)] {
                let root = tempfile::tempdir().unwrap();
                {
                    let store = managed(root.path());
                    seed_chat(&store, CHAT, &rows(201, 3)).await;
                    store.close_for_test().await.unwrap();
                }
                let path = ledger_path(root.path(), CHAT);
                let next: i64 = Connection::open(&path)
                    .unwrap()
                    .query_row(
                        "SELECT seq + 1 FROM sqlite_sequence WHERE name = 'transcript_views'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                insert_stray_row(&path, next, stray_ordinal);
                let store = managed(root.path());
                store.register_chat_key(CHAT).unwrap();
                let drafts = rows(202, given);
                let replaced = tokio::time::timeout(
                    Duration::from_secs(10),
                    store.replace_view_for_test(
                        CHAT,
                        StageViewInput {
                            view_id: transcript_view_id("view-2").unwrap(),
                            content_start_ordinal: 1,
                            rows: &drafts,
                        },
                    ),
                )
                .await
                .expect("the replacement did not settle");
                assert!(replaced.is_err(), "{given} rows: {replaced:?}");
            }
        })
        .await;
}

#[tokio::test]
async fn a_seed_refuses_a_view_sequence_that_already_holds_rows() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let ledger_root =
                crate::directories::ensure_ledger_root_directory(root.path().to_str().unwrap())
                    .unwrap();
            crate::directories::ensure_ledger_chat_directory(&ledger_root, CHAT).unwrap();
            let path = ledger_path(root.path(), CHAT);
            {
                let db = Connection::open(&path).unwrap();
                crate::ledger_v4::schema::prepare_new_file(&db).unwrap();
                crate::ledger_v4::schema::create_schema(&db).unwrap();
            }
            insert_stray_row(&path, 1, 3);
            let store = managed(root.path());
            let key = store.register_chat_key(CHAT).unwrap();
            let seeded = tokio::time::timeout(
                Duration::from_secs(10),
                store.seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &rows(203, 2),
                    },
                ),
            )
            .await
            .expect("the seed did not settle");
            assert!(seeded.is_err(), "{seeded:?}");
        })
        .await;
}
