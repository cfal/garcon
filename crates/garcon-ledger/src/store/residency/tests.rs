use std::path::Path;

use futures::{FutureExt, poll};
use tokio::task::LocalSet;

use super::checkout::CheckoutTicket;
use super::*;
use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    errors::LedgerError,
    store::{InitializeViewInput, TranscriptLedgerStoreOptions},
};

mod review;
mod review_adoption;

pub(super) async fn managed(test: impl AsyncFnOnce(&Path, Rc<TranscriptLedgerStore>)) {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    TranscriptLedgerStoreOptions {
                        connection_cache_size: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap(),
            );
            test(root.path(), store.clone()).await;
            drain(&store, DrainMode::Shutdown).await;
        })
        .await;
}

async fn take_and_close(store: &TranscriptLedgerStore, key: &LedgerKey, ticket: &CheckoutTicket) {
    store.wait_checkout(ticket).await.unwrap();
    let result = match store.take_entry(ticket).unwrap() {
        Some(entry) => Some(
            store
                .opener()
                .close_off_loop(key.clone(), entry)
                .outcome()
                .await,
        ),
        None => None,
    };
    store.finish_close(ticket, result).unwrap();
}

async fn drain(store: &TranscriptLedgerStore, mode: DrainMode) {
    let draining = store.begin_ledger_drain(mode).unwrap();
    store.wait_for_ledger_transfers(&draining).await.unwrap();
    for key in store.ledger_drain_keys(&draining).unwrap() {
        let ticket = store.begin_drain_checkout(&draining, &key).unwrap();
        take_and_close(store, &key, &ticket).await;
    }
    if mode == DrainMode::Shutdown {
        assert!(matches!(
            store.opener().drain().await,
            crate::blocking_store::DrainOutcome::Clean
        ));
    }
    store.finish_ledger_drain(draining, Ok(())).unwrap();
}

fn error<T, E: Into<Box<dyn std::error::Error>>>(
    result: Result<T, E>,
) -> Box<dyn std::error::Error> {
    result.err().expect("ledger should refuse").into()
}

#[tokio::test]
async fn sidecar_directory_requires_the_matching_installed_live_pin() {
    managed(async |root, store| {
        let key = store.register_chat_key("one").unwrap();
        let other = store.register_chat_key("two").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let other_pin = store.ensure_open_pinned(&other).await.unwrap();
        assert_eq!(
            store.directory_for_pin(&key, &pin).unwrap(),
            root.join("one")
        );
        assert!(matches!(
            store.directory_for_pin(&key, &other_pin),
            Err(StoreAccessError::Admission(Admission::Retired))
        ));
        let deleting = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        assert!(matches!(
            store.directory_for_pin(&key, &pin),
            Err(StoreAccessError::Admission(Admission::Retired))
        ));
        store.cancel_checkout(deleting).unwrap();
    })
    .await;
}

#[tokio::test]
async fn one_writer_survives_idle_pressure_and_preserves_the_full_mirror_after_rehydration() {
    managed(async |root, store| {
        let active = store.register_chat_key("active").unwrap();
        let staging = store.register_chat_key("staging").unwrap();
        let pin = store.ensure_open_pinned(&active).await.unwrap();
        let other_pin = store.ensure_open_pinned(&staging).await.unwrap();
        let initial = store
            .initialize_current_view(
                "active",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[LedgerRowDraft {
                        at: "2026-01-01T00:00:00.000Z".into(),
                        provider_meta: None,
                        data: LedgerRowData::Notice {
                            message: "synthetic".into(),
                            detail: crate::contracts::LedgerNoticeDetail::Other(
                                serde_json::json!({}).into(),
                            ),
                        },
                    }],
                },
            )
            .unwrap();
        let advanced = store
            .advance_content_start("active", &initial.view_id, 2)
            .unwrap();
        assert_eq!(
            store.existing_current_view("active").unwrap(),
            Some(advanced.clone())
        );
        let retained = transcript_view_id("staged-retention").unwrap();
        store.staging.retain("staging", &retained);
        drop(other_pin);

        let first_idle = store.register_chat_key("idle1").unwrap();
        drop(store.ensure_open_pinned(&first_idle).await.unwrap());
        let second_idle = store.register_chat_key("idle2").unwrap();
        drop(store.ensure_open_pinned(&second_idle).await.unwrap());
        assert!(store.try_begin_idle_checkout(&active).unwrap().is_none());
        assert!(store.try_begin_idle_checkout(&staging).unwrap().is_none());
        assert_eq!(store.idle_eviction_candidate(), Some(first_idle.clone()));
        let ticket = store.try_begin_idle_checkout(&first_idle).unwrap().unwrap();
        take_and_close(&store, &first_idle, &ticket).await;

        let failed = store.write("active", |entry| {
            entry.current = None;
            Err::<(), _>("synthetic write failure".into())
        });
        assert!(matches!(
            error(failed).downcast_ref(),
            Some(LedgerError::Fenced { .. })
        ));
        assert_eq!(
            store.current_view_for_pin(&active, &pin).unwrap(),
            Some(advanced.clone())
        );
        drop(store.pin_installed(&active).unwrap());
        let fresh = rusqlite::Connection::open_with_flags(
            root.join("active/ledger-v4.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let from_sql = fresh.query_row(
            "SELECT view_id, content_start_ordinal FROM transcript_views WHERE status = 'current'",
            [], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        ).unwrap();
        assert_eq!(from_sql, (advanced.view_id.to_string(), 2));
        drop(fresh);

        drop(pin);
        let ticket = store.try_begin_idle_checkout(&active).unwrap().unwrap();
        take_and_close(&store, &active, &ticket).await;
        assert_eq!(
            store.existing_current_view("active").unwrap(),
            Some(advanced.clone())
        );
        assert_eq!(
            error(store.current_view("active")).downcast_ref(),
            Some(&Admission::NotInstalled)
        );
        let again = store.probe_existing_pinned(&active).await.unwrap().unwrap();
        assert_eq!(
            store.current_view_for_pin(&active, &again).unwrap(),
            Some(advanced)
        );
        store
            .read("active", |entry| {
                assert_eq!(
                    entry
                        .db
                        .query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))?,
                    1
                );
                assert_eq!(
                    entry
                        .db
                        .query_row("PRAGMA busy_timeout", [], |row| row.get::<_, i64>(0))?,
                    0
                );
                assert_eq!(
                    entry
                        .db
                        .query_row("PRAGMA wal_autocheckpoint", [], |row| row.get::<_, i64>(0))?,
                    0
                );
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            error(store.write::<()>("active", |_| panic!("write fence must survive eviction")))
                .downcast_ref(),
            Some(LedgerError::Fenced { .. })
        ));
        store.staging.release("staging", &retained);
    })
    .await;
}

#[tokio::test]
async fn missing_registered_and_unprobed_are_distinct_through_prospective_reuse() {
    managed(async |root, store| {
        assert!(matches!(
            store.capture_chat_key("target"),
            Err(LedgerKeyError::Admission(Admission::UnknownChat))
        ));
        let prospective = store.reserve_prospective_chat("target").await.unwrap();
        assert!(matches!(
            store.capture_chat_key("target"),
            Err(LedgerKeyError::Admission(Admission::UnknownChat))
        ));
        assert!(
            store
                .probe_existing_pinned(prospective.key())
                .await
                .unwrap()
                .is_none()
        );
        assert!(!root.join("target").exists());
        let old = prospective.key().clone();
        drop(prospective);
        let next = store.reserve_prospective_chat("target").await.unwrap();
        assert_ne!(*next.key(), old);
        assert_eq!(
            error(store.ensure_open_pinned(&old).await).downcast_ref(),
            Some(&Admission::Retired)
        );
        let held = store.ensure_open_pinned(next.key()).await.unwrap();
        assert_eq!(store.current_view_for_pin(next.key(), &held).unwrap(), None);
        let view = store
            .initialize_current_view(
                "target",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let registered = store.register_chat_key("target").unwrap();
        assert_eq!(&registered, next.key());
        drop(next);
        assert_eq!(store.existing_current_view("target").unwrap(), Some(view));
        assert_eq!(store.capture_chat_key("target").unwrap(), registered);
        let cold = store.register_chat_key("cold").unwrap();
        assert_eq!(
            error(store.existing_current_view("cold")).downcast_ref(),
            Some(&Admission::Unprobed)
        );
        assert!(store.probe_existing_pinned(&cold).await.unwrap().is_none());
        assert_eq!(store.existing_current_view("cold").unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn checkout_drains_exact_pins_and_reset_invalidates_the_old_key() {
    managed(async |_, store| {
        let key = store.register_chat_key("one").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        assert!(
            store.ensure_open_pinned(&key).now_or_never().is_some(),
            "warm pin must be immediate"
        );
        let ticket = store
            .begin_checkout(&key, CheckoutReason::HandoffFull)
            .unwrap();
        let read = store.probe_existing_pinned(&key);
        let mut read = std::pin::pin!(read);
        assert!(poll!(read.as_mut()).is_pending());
        {
            let mut wait = std::pin::pin!(store.wait_checkout(&ticket));
            assert!(poll!(wait.as_mut()).is_pending());
            assert!(
                store.current_view("one").is_ok(),
                "admitted pin still serves while draining"
            );
            drop(pin);
            wait.await.unwrap();
        }
        let entry = store.take_entry(&ticket).unwrap().unwrap();
        assert_eq!(
            error(store.current_view("one")).downcast_ref(),
            Some(&Admission::NotInstalled)
        );
        assert!(poll!(read.as_mut()).is_pending());
        store.finish_return(ticket, entry, Ok(())).unwrap();
        drop(read.await.unwrap().unwrap());
        drain(&store, DrainMode::Reset).await;
        assert_eq!(
            error(store.ensure_open_pinned(&key).await).downcast_ref(),
            Some(&Admission::Retired)
        );
        let next = store.capture_chat_key("one").unwrap();
        assert_ne!(key, next);
        drop(store.probe_existing_pinned(&next).await.unwrap().unwrap());
    })
    .await;
}

#[tokio::test]
async fn delete_ticket_holds_absence_until_the_rename_and_never_retargets_waiters() {
    managed(async |root, store| {
        let key = store.register_chat_key("target").unwrap();
        drop(store.ensure_open_pinned(&key).await.unwrap());
        let ticket = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        take_and_close(&store, &key, &ticket).await;
        assert!(matches!(
            store.register_chat_key("target"),
            Err(LedgerKeyError::Admission(Admission::Retired))
        ));
        assert!(root.join("target/ledger-v4.sqlite").exists());
        std::fs::rename(root.join("target"), root.join("retired")).unwrap();
        store.finish_delete(ticket, Ok(())).unwrap();
        let next = store.register_chat_key("target").unwrap();
        assert_ne!(key, next);
        assert!(matches!(
            store.probe_existing_pinned(&key).await,
            Err(PinAcquireError::Admission(Admission::Retired))
        ));
        assert!(store.probe_existing_pinned(&next).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn transient_probe_failure_is_not_absence_or_a_persistent_open_fence() {
    managed(async |root, store| {
        let key = store.register_chat_key("blocked").unwrap();
        let non_directory = root.join("blocked");
        std::fs::write(&non_directory, b"synthetic").unwrap();
        assert!(matches!(
            store.probe_existing_pinned(&key).await,
            Err(PinAcquireError::ProbeFailed(failure))
                if failure.kind() == std::io::ErrorKind::NotADirectory
        ));
        assert_eq!(
            error(store.existing_current_view("blocked")).downcast_ref(),
            Some(&Admission::Unprobed)
        );
        std::fs::remove_file(non_directory).unwrap();
        assert!(store.probe_existing_pinned(&key).await.unwrap().is_none());
    })
    .await;
}

#[test]
fn a_sealed_admission_keeps_its_display_and_erased_identity() {
    let sealed = PinAcquireError::Admission(Admission::Sealed);
    assert_eq!(sealed.to_string(), "Transcript ledger store is closed");
    let sealed: Box<dyn std::error::Error> = sealed.into();
    assert_eq!(sealed.downcast_ref(), Some(&Admission::Sealed));
}

#[test]
fn an_invalid_chat_id_keeps_its_display_and_erased_identity() {
    let invalid = PinAcquireError::InvalidChatId;
    assert_eq!(
        invalid.to_string(),
        "Chat ID is not a safe ledger directory name"
    );
    let invalid: Box<dyn std::error::Error> = invalid.into();
    assert!(matches!(
        invalid.downcast_ref(),
        Some(LedgerOpenerError::InvalidChatId)
    ));
}

#[tokio::test]
async fn a_refused_reservation_keeps_its_display_and_erased_identity() {
    managed(async |_, store| {
        let Err(invalid) = store.reserve_prospective_chat("not/a/directory").await else {
            panic!("an unsafe directory name must not be reserved");
        };
        assert!(matches!(
            invalid,
            ProspectReservationError::InvalidDirectoryName(_)
        ));
        assert_eq!(
            invalid.to_string(),
            "Chat ID is not a safe ledger directory name"
        );
        let invalid: Box<dyn std::error::Error> = invalid.into();
        assert!(matches!(
            invalid.downcast_ref(),
            Some(LedgerCodecError::Type(_))
        ));

        let _registered = store.register_chat_key("registered").unwrap();
        let Err(registered) = store.reserve_prospective_chat("registered").await else {
            panic!("a registered chat must not be reserved");
        };
        assert!(matches!(
            registered,
            ProspectReservationError::Admission(Admission::AlreadyRegistered)
        ));
        assert_eq!(
            registered.to_string(),
            "Chat already has a registered transcript ledger incarnation"
        );
        let registered: Box<dyn std::error::Error> = registered.into();
        assert_eq!(
            registered.downcast_ref(),
            Some(&Admission::AlreadyRegistered)
        );

        let held = store.reserve_prospective_chat("held").await.unwrap();
        let Err(busy) = store.reserve_prospective_chat("held").await else {
            panic!("a held prospect must not be reserved twice");
        };
        assert!(matches!(
            busy,
            ProspectReservationError::Admission(Admission::CheckoutBusy)
        ));
        drop(held);
    })
    .await;
}

#[tokio::test]
async fn a_refused_view_read_keeps_its_display_and_erased_identity() {
    managed(async |_, store| {
        let Err(invalid) = store.existing_current_view("not/a/directory") else {
            panic!("an unsafe directory name must not be read");
        };
        assert!(matches!(invalid, CurrentViewError::InvalidDirectoryName(_)));
        assert_eq!(
            invalid.to_string(),
            "Chat ID is not a safe ledger directory name"
        );
        let invalid: Box<dyn std::error::Error> = invalid.into();
        assert!(matches!(
            invalid.downcast_ref(),
            Some(LedgerCodecError::Type(_))
        ));

        let Err(unknown) = store.existing_current_view("unknown") else {
            panic!("an unregistered chat must not be read");
        };
        assert!(matches!(
            unknown,
            CurrentViewError::Admission(Admission::UnknownChat)
        ));
        assert_eq!(
            unknown.to_string(),
            "Chat has no registered transcript ledger incarnation"
        );
        let unknown: Box<dyn std::error::Error> = unknown.into();
        assert_eq!(unknown.downcast_ref(), Some(&Admission::UnknownChat));

        let closed = store.register_chat_key("closed").unwrap();
        let closed_pin = store.ensure_open_pinned(&closed).await.unwrap();
        let read = store.register_chat_key("read").unwrap();
        let read_pin = store.ensure_open_pinned(&read).await.unwrap();
        let refused = store.read("read", |_| Err::<(), _>("synthetic read refusal".into()));
        assert!(error(refused).is::<LedgerError>());
        let close_failure = SharedLedgerFailure::new("synthetic close refusal".into());
        for key in [&closed, &read] {
            store
                .state
                .borrow_mut()
                .connections
                .residency
                .slot_mut(key)
                .unwrap()
                .close_failure = Some(close_failure.clone());
        }
        for (key, pin, recorded) in [
            (&closed, &closed_pin, "synthetic close refusal"),
            (&read, &read_pin, "synthetic read refusal"),
        ] {
            let chat = key.chat_id();
            for served in [
                store.existing_current_view(chat),
                store.current_view_for_pin(key, pin),
            ] {
                let Err(error) = served else {
                    panic!("a fenced chat must not serve its current view");
                };
                let CurrentViewError::Fenced { chat_id, cause } = &error else {
                    panic!("a fenced read must refuse with its fence: {error}");
                };
                assert_eq!(chat_id, chat);
                assert_eq!(cause.to_string(), recorded);
                assert_eq!(
                    error.to_string(),
                    format!("Transcript ledger is fenced for chat {chat}")
                );
                let erased: Box<dyn std::error::Error> = error.into();
                let Some(LedgerError::Fenced { chat_id, cause }) = erased.downcast_ref() else {
                    panic!("a view fence erased to the wrong type: {erased:?}");
                };
                assert_eq!(chat_id, chat);
                assert_eq!(cause.to_string(), recorded);
            }
        }
        {
            let mut state = store.state.borrow_mut();
            state.fences.delete("read");
            for key in [&closed, &read] {
                state
                    .connections
                    .residency
                    .slot_mut(key)
                    .unwrap()
                    .close_failure = None;
            }
        }

        store.seal();
        for served in [
            store.existing_current_view("closed"),
            store.current_view_for_pin(&closed, &closed_pin),
        ] {
            let Err(error) = served else {
                panic!("a closed store must not serve a current view");
            };
            assert!(matches!(error, CurrentViewError::StoreClosed));
            assert_eq!(error.to_string(), "Transcript ledger store is closed");
            let erased: Box<dyn std::error::Error> = error.into();
            assert!(!erased.is::<Admission>());
            assert_eq!(
                format!("{erased:?}"),
                format!("{:?}", "Transcript ledger store is closed")
            );
        }
        drop((closed_pin, read_pin));
    })
    .await;
}

#[tokio::test]
async fn a_refused_writable_probe_keeps_its_display_and_erased_identity() {
    managed(async |_, store| {
        let prospective = store.reserve_prospective_chat("retired").await.unwrap();
        let retired = prospective.key().clone();
        drop(prospective);
        let successor = store.reserve_prospective_chat("retired").await.unwrap();
        let Err(refused) = store.probe_existing_writable_pinned(&retired).await else {
            panic!("a retired key must not probe a writer");
        };
        assert!(matches!(
            refused,
            WritablePinError::Acquire(PinAcquireError::Admission(Admission::Retired))
        ));
        assert_eq!(
            refused.to_string(),
            "Transcript ledger incarnation was retired"
        );
        let erased: Box<dyn std::error::Error> = refused.into();
        assert_eq!(erased.downcast_ref(), Some(&Admission::Retired));
        drop(successor);

        let fenced = store.register_chat_key("fenced").unwrap();
        let pin = store.ensure_open_pinned(&fenced).await.unwrap();
        store
            .state
            .borrow_mut()
            .connections
            .residency
            .slot_mut(&fenced)
            .unwrap()
            .close_failure = Some(SharedLedgerFailure::new("synthetic close refusal".into()));
        let Err(refused) = store.probe_existing_writable_pinned(&fenced).await else {
            panic!("a fenced chat must not probe a writer");
        };
        let WritablePinError::Acquire(PinAcquireError::Fenced { chat_id, cause }) = &refused else {
            panic!("a fenced probe must refuse with its fence: {refused}");
        };
        assert_eq!(chat_id, "fenced");
        assert_eq!(cause.to_string(), "synthetic close refusal");
        assert_eq!(
            refused.to_string(),
            "Transcript ledger is fenced for chat fenced"
        );
        let erased: Box<dyn std::error::Error> = refused.into();
        let Some(LedgerError::Fenced { chat_id, cause }) = erased.downcast_ref() else {
            panic!("a probe fence erased to the wrong type: {erased:?}");
        };
        assert_eq!(chat_id, "fenced");
        assert_eq!(cause.to_string(), "synthetic close refusal");
        store
            .state
            .borrow_mut()
            .connections
            .residency
            .slot_mut(&fenced)
            .unwrap()
            .close_failure = None;

        let unready = WritablePinError::from(CurrentViewError::Admission(Admission::NotInstalled));
        assert_eq!(
            unready.to_string(),
            "Transcript ledger writer is not pinned and installed"
        );
        let erased: Box<dyn std::error::Error> = unready.into();
        assert_eq!(erased.downcast_ref(), Some(&Admission::NotInstalled));

        for (refusal, message, answer) in [
            (
                LegacyUpgradeRefusal::Permanent {
                    chat_id: "legacy".into(),
                },
                "Chat transcript is unavailable.",
                (422, false),
            ),
            (
                LegacyUpgradeRefusal::Temporary {
                    chat_id: "legacy".into(),
                },
                "Chat transcript is temporarily unavailable. Retry the request.",
                (503, true),
            ),
        ] {
            assert_eq!(refusal.to_string(), message);
            let legacy = WritablePinError::LegacyUpgrade(refusal);
            assert_eq!(legacy.to_string(), message);
            let erased: Box<dyn std::error::Error> = legacy.into();
            let Some(domain) = garcon_interface::domain_error::as_domain_error(erased.as_ref())
            else {
                panic!("a legacy upgrade refusal erased to the wrong type: {erased:?}");
            };
            assert_eq!(
                domain.code,
                garcon_contract::error_codes::ErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert_eq!(domain.message, message);
            assert_eq!((domain.status, domain.retryable), answer);
            assert!(matches!(
                erased.source().and_then(|cause| cause.downcast_ref()),
                Some(LedgerError::LegacyLedgerReadOnly { chat_id }) if chat_id == "legacy"
            ));
        }

        assert_eq!(
            store.ledger_format_for_pin(&fenced, &pin).unwrap(),
            LedgerFormat::V4
        );
        store.seal();
        let Err(closed) = store.ledger_format_for_pin(&fenced, &pin) else {
            panic!("a closed store must not report a pinned ledger format");
        };
        assert!(matches!(closed, CurrentViewError::StoreClosed));
        let refused = WritablePinError::from(closed);
        assert_eq!(refused.to_string(), "Transcript ledger store is closed");
        let erased: Box<dyn std::error::Error> = refused.into();
        assert!(!erased.is::<Admission>());
        assert_eq!(
            format!("{erased:?}"),
            format!("{:?}", "Transcript ledger store is closed")
        );
        drop(pin);
    })
    .await;
}

#[tokio::test]
async fn a_writable_probe_finds_the_chat_gone_only_for_an_unknown_or_retired_admission() {
    managed(async |root, store| {
        let key = store.register_chat_key("blocked").unwrap();
        std::fs::write(root.join("blocked"), b"synthetic").unwrap();
        let Err(PinAcquireError::ProbeFailed(failure)) = store.probe_existing_pinned(&key).await
        else {
            panic!("a file at the chat directory must fail the probe");
        };
        let acquire_admission =
            |admission| WritablePinError::Acquire(PinAcquireError::Admission(admission));
        let view_admission =
            |admission| WritablePinError::View(CurrentViewError::Admission(admission));
        let gone = [
            acquire_admission(Admission::UnknownChat),
            acquire_admission(Admission::Retired),
            view_admission(Admission::UnknownChat),
            view_admission(Admission::Retired),
        ];
        let not_gone = [
            acquire_admission(Admission::AlreadyRegistered),
            acquire_admission(Admission::Sealed),
            acquire_admission(Admission::Unprobed),
            acquire_admission(Admission::NotInstalled),
            acquire_admission(Admission::CheckoutBusy),
            WritablePinError::Acquire(PinAcquireError::Fenced {
                chat_id: "fenced".into(),
                cause: Admission::Retired.into(),
            }),
            WritablePinError::Acquire(PinAcquireError::ProbeFailed(failure)),
            WritablePinError::Acquire(PinAcquireError::InvalidChatId),
            view_admission(Admission::AlreadyRegistered),
            view_admission(Admission::Sealed),
            view_admission(Admission::Unprobed),
            view_admission(Admission::NotInstalled),
            view_admission(Admission::CheckoutBusy),
            WritablePinError::View(CurrentViewError::InvalidDirectoryName(
                LedgerCodecError::Type("synthetic".into()),
            )),
            WritablePinError::View(CurrentViewError::StoreClosed),
            WritablePinError::View(CurrentViewError::Fenced {
                chat_id: "fenced".into(),
                cause: Admission::Retired.into(),
            }),
            WritablePinError::LegacyUpgrade(LegacyUpgradeRefusal::Permanent {
                chat_id: "legacy".into(),
            }),
            WritablePinError::LegacyUpgrade(LegacyUpgradeRefusal::Temporary {
                chat_id: "legacy".into(),
            }),
        ];
        let misclassified: Vec<String> = gone
            .iter()
            .filter(|refusal| !refusal.chat_is_gone())
            .chain(not_gone.iter().filter(|refusal| refusal.chat_is_gone()))
            .map(|refusal| format!("{refusal:?}"))
            .collect();
        assert_eq!(misclassified, Vec::<String>::new());
    })
    .await;
}

#[test]
fn a_key_capture_finds_the_chat_gone_only_for_an_unknown_or_retired_admission() {
    let gone = [
        LedgerKeyError::Admission(Admission::UnknownChat),
        LedgerKeyError::Admission(Admission::Retired),
    ];
    let not_gone = [
        LedgerKeyError::Admission(Admission::AlreadyRegistered),
        LedgerKeyError::Admission(Admission::Sealed),
        LedgerKeyError::Admission(Admission::Unprobed),
        LedgerKeyError::Admission(Admission::NotInstalled),
        LedgerKeyError::Admission(Admission::CheckoutBusy),
        LedgerKeyError::InvalidDirectoryName(LedgerCodecError::Type("synthetic".into())),
    ];
    let misclassified: Vec<String> = gone
        .iter()
        .filter(|refusal| !refusal.chat_is_gone())
        .chain(not_gone.iter().filter(|refusal| refusal.chat_is_gone()))
        .map(|refusal| format!("{refusal:?}"))
        .collect();
    assert_eq!(misclassified, Vec::<String>::new());
}

#[tokio::test]
async fn a_read_fence_outranks_an_open_fence_when_probing() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        error(store.read("target", |_| -> LedgerResult<()> {
            Err("synthetic read failure".into())
        }));
        store.state.borrow_mut().connections.open_failures.insert(
            "target".into(),
            SharedLedgerFailure::new("synthetic open failure".into()),
        );
        let Err(PinAcquireError::Fenced { cause, .. }) = store.probe_existing_pinned(&key).await
        else {
            panic!("a fenced ledger must not be pinned");
        };
        assert_eq!(cause.to_string(), "synthetic read failure");
        store
            .state
            .borrow_mut()
            .connections
            .open_failures
            .shift_remove("target");
        drop(pin);
    })
    .await;
}

#[tokio::test]
async fn an_open_fence_refuses_pinned_reads_and_writes_with_its_shared_cause() {
    managed(async |_, store| {
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        store.state.borrow_mut().connections.open_failures.insert(
            "target".into(),
            SharedLedgerFailure::new("synthetic open failure".into()),
        );
        assert!(matches!(
            store.directory_for_pin(&key, &pin),
            Err(StoreAccessError::Fenced { chat_id, cause })
                if chat_id == "target" && cause.to_string() == "synthetic open failure"
        ));
        let refusals = [
            error(store.read("target", |_| Ok(()))),
            error(store.write("target", |_| Ok(()))),
        ];
        for refusal in refusals {
            let Some(LedgerError::Fenced { chat_id, cause }) =
                refusal.downcast_ref::<LedgerError>()
            else {
                panic!("an open fence must refuse with its shared cause: {refusal:?}");
            };
            assert_eq!(chat_id, "target");
            assert_eq!(cause.to_string(), "synthetic open failure");
        }
        store
            .state
            .borrow_mut()
            .connections
            .open_failures
            .shift_remove("target");
        drop(pin);
    })
    .await;
}

#[tokio::test]
async fn failed_physical_close_retains_the_writer_through_delete_retry() {
    managed(async |root, store| {
        let key = store.register_chat_key("held").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let statement = crate::store::close_tests::hold_statement(&store, "held");
        drop(pin);
        let ticket = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        store.wait_checkout(&ticket).await.unwrap();
        let entry = store.take_entry(&ticket).unwrap().unwrap();
        let outcome = store
            .opener()
            .close_off_loop(key.clone(), entry)
            .outcome()
            .await;
        let failure = error(store.finish_close(&ticket, Some(outcome)));
        assert!(failure.is::<crate::sqlite_operations::SqliteError>());
        assert_eq!(
            error(store.finish_delete(ticket, Ok(()))).downcast_ref(),
            Some(&Admission::Retired)
        );
        assert_eq!(
            error(store.ensure_open_pinned(&key).await).downcast_ref(),
            Some(&Admission::Retired)
        );
        assert!(root.join("held/ledger-v4.sqlite").exists());
        drop(statement);
        let retry = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        store.wait_checkout(&retry).await.unwrap();
        let entry = store
            .take_entry(&retry)
            .unwrap()
            .expect("must retry the same detached writer");
        let outcome = store
            .opener()
            .close_off_loop(key.clone(), entry)
            .outcome()
            .await;
        store.finish_close(&retry, Some(outcome)).unwrap();
        std::fs::rename(root.join("held"), root.join("retired-held")).unwrap();
        store.finish_delete(retry, Ok(())).unwrap();
        assert_ne!(store.register_chat_key("held").unwrap(), key);
    })
    .await;
}

#[tokio::test]
async fn lost_checkout_return_settles_without_proving_a_close_or_admitting_reuse() {
    let root = tempfile::tempdir().unwrap();
    LocalSet::new()
        .run_until(async {
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let key = store.register_chat_key("lost").unwrap();
            drop(store.ensure_open_pinned(&key).await.unwrap());
            let ticket = store
                .begin_checkout(&key, CheckoutReason::HandoffFull)
                .unwrap();
            store.wait_checkout(&ticket).await.unwrap();
            let entry = store.take_entry(&ticket).unwrap().unwrap();
            let lost = tokio::task::spawn_blocking(move || {
                drop(entry);
                panic!("synthetic loss after taking the writer")
            })
            .await
            .unwrap_err();
            let failure: Box<dyn std::error::Error> = store
                .finish_return_lost::<()>(ticket, lost)
                .unwrap_err()
                .into();
            assert!(failure.is::<LedgerError>());
            let mut causes = failure.source();
            assert!(
                std::iter::from_fn(|| {
                    let current = causes?;
                    causes = current.source();
                    Some(current)
                })
                .any(|cause| cause.is::<tokio::task::JoinError>())
            );
            assert!(error(store.existing_current_view("lost")).is::<LedgerError>());
            assert!(error(store.ensure_open_pinned(&key).await).is::<LedgerError>());
            let drain = store.begin_ledger_drain(DrainMode::Shutdown).unwrap();
            store.wait_for_ledger_transfers(&drain).await.unwrap();
            assert_eq!(
                store.ledger_drain_keys(&drain).unwrap(),
                std::slice::from_ref(&key)
            );
            let close = store.begin_drain_checkout(&drain, &key).unwrap();
            store.wait_checkout(&close).await.unwrap();
            assert!(error(store.take_entry(&close)).is::<LedgerError>());
            store.cancel_checkout(close).unwrap();
            assert!(store.finish_ledger_drain(drain, Ok(())).is_err());
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn held_open_transfers_to_retirement_and_never_serves_cancelled_or_late_waiters() {
    managed(async |root, store| {
        let recorder = crate::storage_gate::Recorder::install(root);
        let key = store.register_chat_key("target").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        store
            .initialize_current_view(
                "target",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        drop(pin);
        let ticket = store.begin_checkout(&key, CheckoutReason::Close).unwrap();
        take_and_close(&store, &key, &ticket).await;
        let _controller_loop = recorder.mark_controller_loop();
        let mut specimen = rusqlite::Connection::open_in_memory().unwrap();
        crate::storage_gate::track_handle(&mut specimen);
        drop(specimen);
        let before = recorder.loop_io();
        assert_eq!(
            before.handle_drops_on_loop, 1,
            "close trace must see implicit destruction"
        );
        let mut hold = store.hold_next_cold_open_for_test("target").unwrap();
        let mut probe = Box::pin(store.probe_existing_pinned(&key));
        assert!(poll!(probe.as_mut()).is_pending());
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .unwrap()
            .unwrap();
        let ticket_of = || {
            let state = store.state.borrow();
            state
                .connections
                .residency
                .slot(&key)
                .unwrap()
                .opening
                .as_ref()
                .unwrap()
                .flight
                .ticket()
        };
        let original = ticket_of();
        let mut create = Box::pin(store.ensure_open_pinned(&key));
        assert!(poll!(create.as_mut()).is_pending());
        assert_eq!(ticket_of(), original);
        let ticket = store.begin_checkout(&key, CheckoutReason::Delete).unwrap();
        drop(probe);
        assert!(store.wait_checkout(&ticket).now_or_never().is_none());
        hold.release();
        take_and_close(&store, &key, &ticket).await;
        assert_eq!(
            error(create.await).downcast_ref(),
            Some(&Admission::Retired)
        );
        std::fs::rename(root.join("target"), root.join("held-retired")).unwrap();
        store.finish_delete(ticket, Ok(())).unwrap();
        let counts = recorder.loop_io();
        assert_eq!(counts.opens_on_loop, 0);
        assert_eq!(counts.closes_on_loop, 0);
        assert_eq!(counts.handle_drops_on_loop, before.handle_drops_on_loop);
    })
    .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn releasing_the_last_pin_on_the_loop_leaves_idle_eviction_off_the_loop() {
    managed(async |root, store| {
        let recorder = crate::storage_gate::Recorder::install(root);
        let _controller_loop = recorder.mark_controller_loop();
        let before = recorder.loop_io();
        let trim = tokio::task::spawn_local({
            let store = store.clone();
            async move { store.trim_idle_writers().await }
        });
        let idle = store.register_chat_key("idle").unwrap();
        let other = store.register_chat_key("other").unwrap();
        let serving = store.register_chat_key("serving").unwrap();
        let idle_pin = store.ensure_open_pinned(&idle).await.unwrap();
        drop(store.ensure_open_pinned(&other).await.unwrap());
        let serving_pin = store.ensure_open_pinned(&serving).await.unwrap();
        let mut hold = store.hold_next_physical_close_for_test("idle").unwrap();

        drop(idle_pin);
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.entered())
            .await
            .expect("releasing the pin must evict the idle writer")
            .unwrap();
        let view = store
            .initialize_current_view(
                "serving",
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        assert_eq!(
            store.current_view_for_pin(&serving, &serving_pin).unwrap(),
            Some(view)
        );
        hold.release();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::task::yield_now().await;
            while !store.lifecycle_tasks().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the idle writer's close did not settle");

        let receipts = recorder.take_io();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].kind, crate::storage_gate::IoKind::PhysicalClose);
        assert!(receipts[0].success);
        assert!(!receipts[0].entered_on_loop);
        assert_eq!(store.installed_writers_for_test(), ["other", "serving"]);
        let counts = recorder.loop_io();
        assert_eq!(counts.closes_on_loop, before.closes_on_loop);
        assert_eq!(
            counts.lifecycle_sqlite_on_loop,
            before.lifecycle_sqlite_on_loop
        );
        assert_eq!(counts.handle_drops_on_loop, before.handle_drops_on_loop);
        trim.abort();
        drop(serving_pin);
    })
    .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn dropping_the_last_pins_and_the_shut_down_store_on_the_loop_touches_no_sqlite() {
    let root = tempfile::tempdir().unwrap();
    let recorder = crate::storage_gate::Recorder::install(root.path());
    LocalSet::new()
        .run_until(async {
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    TranscriptLedgerStoreOptions {
                        connection_cache_size: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap(),
            );
            let _controller_loop = recorder.mark_controller_loop();
            let before = recorder.loop_io();
            let (start, started) = tokio::sync::oneshot::channel::<()>();
            let retirement = tokio::task::spawn_local({
                let store = store.clone();
                async move {
                    tokio::select! {
                        biased;
                        _ = started => {}
                        () = store.trim_idle_writers() => {}
                    }
                    store.close_managed_for_shutdown().await
                }
            });
            let mut pins = Vec::new();
            for chat in ["first", "second", "third"] {
                let key = store.register_chat_key(chat).unwrap();
                pins.push(store.ensure_open_pinned(&key).await.unwrap());
                let view = store
                    .initialize_current_view(
                        chat,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
                assert_eq!(
                    store.last_run_outcome(chat, &view.view_id).await.unwrap(),
                    None
                );
            }

            drop(pins);
            tokio::task::yield_now().await;
            start.send(()).unwrap();
            retirement.await.unwrap().unwrap();
            drop(Rc::into_inner(store).expect("shutdown leaves no other store handle"));

            let after = recorder.loop_io();
            assert_eq!(after.opens_on_loop, before.opens_on_loop);
            assert_eq!(after.closes_on_loop, before.closes_on_loop);
            assert_eq!(
                after.lifecycle_sqlite_on_loop,
                before.lifecycle_sqlite_on_loop
            );
            assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
        })
        .await;
}
