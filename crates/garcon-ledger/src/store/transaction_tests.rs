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
    InitializeViewInput, StageViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions,
};
use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptViewId, transcript_view_id},
    errors::LedgerError,
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
};

const AT: &str = "2026-01-01T00:00:00.000Z";

async fn staged_replacement(
    root: &std::path::Path,
) -> (
    Rc<TranscriptLedgerService>,
    TranscriptViewId,
    TranscriptViewId,
) {
    let store = Rc::new(
        TranscriptLedgerStore::new(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    );
    let old = transcript_view_id("current").unwrap();
    let replacement = transcript_view_id("replacement").unwrap();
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
    store
        .stage_view(
            "chat",
            StageViewInput {
                view_id: replacement.clone(),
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
    (
        Rc::new(TranscriptLedgerService::new(store, Default::default())),
        old,
        replacement,
    )
}

#[tokio::test]
async fn reconciles_an_ambiguously_committed_cutover_without_reopening_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let commits = Cell::new(0usize);
            let (ledger, old, replacement) = staged_replacement(root.path()).await;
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
                .replace_current_view("chat", &old, &replacement)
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
            let events = events.borrow();
            assert!(matches!(events.as_slice(), [event] if matches!(&**event,
            TranscriptCommitEvent::ViewReplaced { chat_id, previous_view_id, view }
            if chat_id == "chat" && previous_view_id == &old && view == &current)));
            ledger.close().unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_staging_ordinal_query_failure_keeps_the_durable_view_and_publishes_no_cutover() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let (ledger, old, replacement) = staged_replacement(root.path()).await;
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
        ledger.store().read("chat", |entry| {
            entry.db.authorizer(Some(|context: AuthContext<'_>| {
                if matches!(context.action, AuthAction::Function { function_name } if function_name == "max") {
                    Authorization::Deny
                } else {
                    Authorization::Allow
                }
            }))?;
            Ok(())
        }).unwrap();
        let failure = ledger.replace_current_view("chat", &old, &replacement).unwrap_err();
        assert!(matches!(failure.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { .. })));
        let read = ledger.store().current_view("chat").unwrap_err();
        assert!(matches!(read.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { .. })));
        ledger.drain_commit_notifications().await;
        assert_eq!(effects.get(), 0);
        let disk = Connection::open(root.path().join("chat/ledger.sqlite")).unwrap();
        let current: String = disk.query_row(
            "SELECT view_id FROM transcript_views WHERE status = 'current'", [], |row| row.get(0)
        ).unwrap();
        assert_eq!(current, old.as_str());
        ledger.close().unwrap();
    }).await;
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
        let store = Rc::new(TranscriptLedgerStore::new(root.path().to_str().unwrap(), TranscriptLedgerStoreOptions::default()).unwrap());
        for (chat, view) in [("failed", "failed-view"), ("healthy", "healthy-view")] {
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
        let events = notifications.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].as_ref(), TranscriptCommitEvent::Rows { chat_id, rows, .. } if chat_id == "healthy" && *rows == store.current_rows("healthy").unwrap()));
        service.close().unwrap();
    }).await;
}
