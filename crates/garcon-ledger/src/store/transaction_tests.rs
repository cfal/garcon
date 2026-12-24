use std::{
    cell::{Cell, RefCell},
    ffi::{c_char, c_int, c_void},
    ptr,
    rc::Rc,
};

use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_interface::producer::{AgentProducedRow, AgentProducerEvent};
use rusqlite::{
    Connection, ffi,
    hooks::{AuthAction, AuthContext, Authorization},
};
use tokio::task::LocalSet;

use super::{
    InitializeViewInput, LedgerPin, ManagedStagedView, StageViewInput, TranscriptLedgerStore,
    TranscriptLedgerStoreOptions,
};
use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptViewId, transcript_view_id},
    errors::LedgerError,
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
};

const AT: &str = "2026-01-01T00:00:00.000Z";

#[tokio::test]
async fn full_database_rolls_back_the_batch_without_publishing_or_hiding_committed_history() {
    LocalSet::new()
        .run_until(check_full_database_rollback())
        .await;
}

async fn check_full_database_rollback() {
    let root = tempfile::tempdir().unwrap();
    let open = || {
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
                .unwrap(),
        );
        Rc::new(TranscriptLedgerService::new(store, Default::default()))
    };
    let rows = |contents: &[&str]| AgentProducerEvent::Rows {
        rows: contents
            .iter()
            .map(|text| AgentProducedRow {
                message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: AT.into(),
                    content: (*text).into(),
                    questions: None,
                }),
                provider_meta: None,
            })
            .collect(),
    };
    let ledger = open();
    let store = ledger.store();
    let mut pins = Vec::new();
    for chat in ["limited", "other"] {
        pins.push(store.pin_chat_for_test(chat).await.unwrap());
        store
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
    }
    let sink = ledger.open_producer("limited", "test").unwrap().sink();
    sink.publish(rows(&["committed"])).unwrap();
    ledger.drain_commit_notifications().await;
    let old = store.current_rows("limited").unwrap();
    assert!(matches!(&old[..], [row] if row.ordinal == 1));
    let events = Rc::new(RefCell::new(Vec::new()));
    let _listener = ledger.subscribe(Rc::new({
        let events = events.clone();
        move |event| {
            events.borrow_mut().push(event);
            TranscriptCommitWork::Complete(Ok(()))
        }
    }));
    let (before, page_size, previous_limit) = store
        .read("limited", |entry| {
            let pragma = |name| {
                entry
                    .db
                    .pragma_query_value(None, name, |row| row.get::<_, u32>(0))
            };
            let pages = pragma("page_count")?;
            let old_limit = pragma("max_page_count")?;
            entry.db.pragma_update(None, "max_page_count", pages)?;
            assert_eq!(pragma("max_page_count")?, pages);
            Ok((entry.db.total_changes(), pragma("page_size")?, old_limit))
        })
        .unwrap();
    let oversized = "x".repeat(page_size as usize * 4);
    let failure = sink.publish(rows(&["fits", &oversized])).unwrap_err();
    assert_eq!(
        crate::errors::safe_fence_diagnostic(failure.as_ref()).cause_code,
        "SQLITE_FULL"
    );
    store
        .read("limited", |entry| {
            assert_eq!(entry.db.total_changes() - before, 1);
            assert!(entry.db.is_autocommit());
            entry
                .db
                .pragma_update(None, "max_page_count", previous_limit)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(store.high_watermark("limited").unwrap().ordinal, 1);
    assert_eq!(store.current_rows("limited").unwrap(), old);
    let retry = sink.publish(rows(&["small retry"])).unwrap_err();
    assert!(
        matches!(retry.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { chat_id, .. }) if chat_id == "limited")
    );
    let healthy = ledger.open_producer("other", "test").unwrap().sink();
    healthy.publish(rows(&["independent"])).unwrap();
    ledger.drain_commit_notifications().await;
    assert!(
        matches!(&events.borrow()[..], [event] if matches!(event.as_ref(),
            TranscriptCommitEvent::Rows { chat_id, rows, .. } if chat_id == "other" && *rows == store.current_rows("other").unwrap()))
    );
    drop(pins);
    ledger.drain_managed_for_shutdown().await.unwrap();

    let reopened = open();
    let pin = reopened.store().pin_chat_for_test("limited").await.unwrap();
    assert_eq!(reopened.store().current_rows("limited").unwrap(), old);
    reopened
        .open_producer("limited", "test")
        .unwrap()
        .sink()
        .publish(rows(&["after reopen"]))
        .unwrap();
    let durable = reopened.store().current_rows("limited").unwrap();
    assert!(
        matches!(&durable[..], [first, next] if first == &old[0] && next.ordinal == 2 && matches!(&next.data,
            LedgerRowData::ProviderRow { message: ChatMessage::Assistant(message) } if message.content == "after reopen"))
    );
    reopened.drain_commit_notifications().await;
    drop(pin);
    reopened.drain_managed_for_shutdown().await.unwrap();
}

async fn staged_replacement(
    root: &std::path::Path,
) -> (
    Rc<TranscriptLedgerService>,
    TranscriptViewId,
    ManagedStagedView,
    LedgerPin,
) {
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    );
    let old = transcript_view_id("current").unwrap();
    let replacement = transcript_view_id("replacement").unwrap();
    let pin = store.pin_chat_for_test("chat").await.unwrap();
    store
        .initialize_current_view(
            "chat",
            InitializeViewInput {
                view_id: Some(old.clone()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    drop(pin);
    let staged = store
        .stage_view_for_test(
            "chat",
            StageViewInput {
                view_id: replacement,
                content_start_ordinal: 1,
                rows: &[LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::ProviderRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: AT.into(),
                            content: "Synthetic staged result".into(),
                            questions: None,
                        }),
                    },
                }],
            },
        )
        .await
        .unwrap();
    let pin = store.pin_chat_for_test("chat").await.unwrap();
    (
        Rc::new(TranscriptLedgerService::new(store, Default::default())),
        old,
        staged,
        pin,
    )
}

#[tokio::test]
async fn reconciles_an_ambiguously_committed_cutover_without_reopening_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let commits = Cell::new(0usize);
            let (ledger, old, mut staged, pin) = staged_replacement(root.path()).await;
            let replacement = transcript_view_id("replacement").unwrap();
            let previous_lease = ledger.open_producer("chat", "test").unwrap();
            let events = Rc::new(RefCell::new(Vec::new()));
            let _subscription = ledger.subscribe(Rc::new({
                let events = events.clone();
                move |event| {
                    events.borrow_mut().push(event);
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            ledger
                .store()
                .read("chat", |entry| {
                    // SAFETY: the callback is registered on this thread and the connection closes before the Cell drops.
                    unsafe {
                        ffi::sqlite3_wal_hook(
                            entry.db.handle(),
                            Some(fail_after_wal_commit),
                            ptr::from_ref(&commits).cast_mut().cast(),
                        )
                    };
                    Ok(())
                })
                .unwrap();
            let current = ledger
                .replace_managed_current_view(&mut staged, &pin)
                .unwrap();
            assert_eq!(commits.get(), 1);
            assert_eq!(current.view_id, replacement);
            assert_eq!(
                ledger.store().current_view("chat").unwrap().unwrap(),
                current
            );
            assert!(previous_lease.closed());
            let replacement_lease = ledger.open_producer("chat", "test").unwrap();
            assert!(!replacement_lease.closed());
            let failure = replacement_lease
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: AT.into(),
                            content: "Synthetic fenced result".into(),
                            questions: None,
                        }),
                        provider_meta: None,
                    }],
                })
                .unwrap_err();
            assert!(matches!(
                failure.downcast_ref::<LedgerError>(),
                Some(LedgerError::Fenced { .. })
            ));
            ledger.drain_commit_notifications().await;
            assert!(
                matches!(events.borrow().as_slice(), [event] if matches!(&**event,
            TranscriptCommitEvent::ViewReplaced { chat_id, previous_view_id, view }
            if chat_id == "chat" && previous_view_id == &old && view == &current))
            );
            drop((replacement_lease, pin));
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_staging_ordinal_query_failure_keeps_the_durable_view_and_publishes_no_cutover() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (ledger, old, mut staged, pin) = staged_replacement(root.path()).await;
            let effects = Rc::new(Cell::new(0));
            let _subscription = ledger.subscribe(Rc::new({
                let effects = effects.clone();
                move |event| {
                    if matches!(&*event, TranscriptCommitEvent::ViewReplaced { .. }) {
                        effects.set(effects.get() + 1);
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            ledger
                .store()
                .read("chat", |entry| {
                    entry.db.authorizer(Some(|context: AuthContext<'_>| {
                        if matches!(
                            context.action,
                            AuthAction::Read {
                                table_name: "transcript_rows",
                                ..
                            }
                        ) {
                            Authorization::Deny
                        } else {
                            Authorization::Allow
                        }
                    }))?;
                    Ok(())
                })
                .unwrap();
            let failure = ledger
                .replace_managed_current_view(&mut staged, &pin)
                .unwrap_err();
            assert!(matches!(
                failure.downcast_ref::<LedgerError>(),
                Some(LedgerError::Fenced { .. })
            ));
            let read = ledger.store().current_view("chat").unwrap_err();
            assert!(matches!(
                read.downcast_ref::<LedgerError>(),
                Some(LedgerError::Fenced { .. })
            ));
            ledger.drain_commit_notifications().await;
            assert_eq!(effects.get(), 0);
            let disk = Connection::open(root.path().join("chat/ledger-v4.sqlite")).unwrap();
            let current: String = disk
                .query_row(
                    "SELECT view_id FROM transcript_views WHERE status = 'current'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(current, old.as_str());
            drop(pin);
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

unsafe extern "C" fn fail_after_wal_commit(
    context: *mut c_void,
    _: *mut ffi::sqlite3,
    _: *const c_char,
    _: c_int,
) -> c_int {
    // SAFETY: the test registers a live Cell on a connection confined to this thread.
    let calls = unsafe { &*context.cast::<Cell<usize>>() };
    let invocation = calls.get();
    calls.set(invocation + 1);
    if invocation == 0 {
        ffi::SQLITE_IOERR
    } else {
        ffi::SQLITE_OK
    }
}

#[tokio::test]
async fn fences_writes_after_an_ambiguous_commit_without_hiding_durable_rows_or_broadcasting() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let calls = Cell::new(0usize);
        let store = Rc::new(TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), TranscriptLedgerStoreOptions::default()).unwrap());
        let mut pins = Vec::new();
        for (chat, view) in [("failed", "failed-view"), ("healthy", "healthy-view")] {
            pins.push(store.pin_chat_for_test(chat).await.unwrap());
            store.initialize_current_view(chat, InitializeViewInput {
                view_id: Some(transcript_view_id(view).unwrap()), content_start_ordinal: 1, rows: &[],
            }).unwrap();
        }
        let service = Rc::new(TranscriptLedgerService::new(store.clone(), Default::default()));
        let failed = service.open_producer("failed", "test").unwrap().sink();
        let healthy = service.open_producer("healthy", "test").unwrap().sink();
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let received = notifications.clone();
        let _listener = service.subscribe(Rc::new(move |event| {
            received.borrow_mut().push(event);
            TranscriptCommitWork::Complete(Ok(()))
        }));
        store.read("failed", |entry| {
            // SAFETY: the connection is live on the core thread. It closes before `calls` is dropped.
            unsafe { ffi::sqlite3_wal_hook(entry.db.handle(), Some(fail_after_wal_commit), ptr::from_ref(&calls).cast_mut().cast()) };
            Ok(())
        }).unwrap();

        let rows = |content: &str| AgentProducerEvent::Rows {
            rows: vec![AgentProducedRow {
                message: ChatMessage::Assistant(AssistantMessage { timestamp: AT.into(), content: content.into(), questions: None }),
                provider_meta: None,
            }],
        };
        let failure = failed.publish(rows("ambiguous answer")).unwrap_err();
        assert!(matches!(failure.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { chat_id, .. }) if chat_id == "failed"));
        assert_eq!(calls.get(), 1);
        assert_eq!(store.high_watermark("failed").unwrap().ordinal, 1);
        let durable = store.current_rows("failed").unwrap();
        assert!(matches!(durable.as_slice(), [row] if matches!(&row.data, LedgerRowData::ProviderRow { message: ChatMessage::Assistant(message) } if message.content == "ambiguous answer")));
        assert!(matches!(failed.publish(rows("must stay fenced")).unwrap_err().downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { .. })));
        assert_eq!(calls.get(), 1);
        assert_eq!(store.current_rows("failed").unwrap(), durable);

        healthy.publish(rows("healthy answer")).unwrap();
        service.drain_commit_notifications().await;
        {
            let events = notifications.borrow();
            assert_eq!(events.len(), 1);
            assert!(matches!(events[0].as_ref(), TranscriptCommitEvent::Rows { chat_id, rows, .. } if chat_id == "healthy" && *rows == store.current_rows("healthy").unwrap()));
        }
        drop(pins);
        service.drain_managed_for_shutdown().await.unwrap();
    }).await;
}
