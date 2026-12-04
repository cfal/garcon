use std::future::ready;

use async_trait::async_trait;
use futures::future::{FutureExt, LocalBoxFuture};
use garcon_base::{domain_error::as_domain_error, log::create_logger};
use garcon_contract::chat_row_contracts::parse_add_chat_row_request;
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::TranscriptView,
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::json;

use super::*;
use garcon_chats::agent_ownership_journal::{
    OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
};
use garcon_chats::chat_row_service::ChatRowService;
use garcon_chats::store::{ChatRemovalReason, NewChatRegistryEntry};
use garcon_contract::{
    chat_row_contracts::{AddChatRowStatus, CHAT_ROW_CONTENT_MAX_BYTES},
    preambles::ChatPreambleSelection,
};

const CHAT: &str = "1000000000000001";

struct ExistingFixtureView(TranscriptView);

impl TranscriptViewAdoption for ExistingFixtureView {
    fn ensure<'a>(
        &'a self,
        chat_id: &'a str,
        _signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        assert_eq!(chat_id, CHAT);
        ready(Ok(self.0.clone())).boxed_local()
    }
}

struct UnusedOwnershipPorts;

impl OwnershipAgentDirectory for UnusedOwnershipPorts {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        panic!("appending a row must not reach an executor");
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for UnusedOwnershipPorts {
    async fn delete_chat(&self, _: &str) -> ExecutorResult<()> {
        panic!("appending a row must not delete its ledger");
    }
}

struct OwnerFixture {
    supervisor: Rc<ChatSupervisor>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    clock: Rc<ManualClock>,
    _directory: tempfile::TempDir,
}

impl OwnerFixture {
    async fn open() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let session = json!({
            "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
            "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
            "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null,
        });
        std::fs::write(
            directory.path().join("chats.json"),
            json!({"version":6,"sessions":{(CHAT):session}}).to_string(),
        )
        .unwrap();
        let registry = ChatRegistry::open(directory.path()).await.unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new(
                &directory
                    .path()
                    .join("transcript-ledgers")
                    .to_string_lossy(),
                Default::default(),
            )
            .unwrap(),
        );
        let view = store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("fixture-view").unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let clock = Rc::new(ManualClock::new(1000));
        let journal = AgentOwnershipJournal::open(
            directory.path(),
            registry.clone(),
            Rc::new(UnusedOwnershipPorts),
            Rc::new(UnusedOwnershipPorts),
            Rc::new(|_| true),
            Default::default(),
        )
        .await
        .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                clock: Some(clock.clone()),
                ..Default::default()
            },
        ));
        let supervisor = Rc::new(ChatSupervisor::new(
            registry,
            Rc::new(ExistingFixtureView(view)),
            journal,
            Rc::default(),
            ledger.take_ledger_writer().unwrap(),
        ));
        Self {
            supervisor,
            store,
            ledger,
            clock,
            _directory: directory,
        }
    }

    fn add_chat(&self, id: &ChatId) {
        self.supervisor
            .state
            .registry
            .add_chat(NewChatRegistryEntry::new(
                id.clone(),
                "shell".into(),
                "fixture".into(),
                self._directory.path().to_string_lossy().into_owned(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            ))
            .unwrap();
    }

    fn stored(&self, chat: &ChatId, id: &str) -> Option<(u64, String)> {
        let db = rusqlite::Connection::open_with_flags(
            self._directory
                .path()
                .join("transcript-ledgers")
                .join(chat.as_str())
                .join("ledger.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        use rusqlite::OptionalExtension;
        db.query_row(
            "SELECT ordinal, at FROM transcript_rows WHERE client_message_id = ?",
            [id],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)),
        )
        .optional()
        .unwrap()
    }
}

fn input() -> AddChatRowRequest {
    parse_add_chat_row_request(&json!({
        "chatId":CHAT,"transcriptViewId":"fixture-view","clientRequestId":"first",
        "clientMessageId":"stable","presentation":{"style":"notice"},
        "format":"plain","disclosure":"expanded","content":"Synthetic row",
    }))
    .unwrap()
}

#[tokio::test]
async fn an_overlong_view_is_refused_before_admission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let mut request = input();
            let chat = request.chat_id.clone();
            let (release, holder) = hold_lock(&f, &chat).await;
            let signal = CancellationToken::new();
            request.transcript_view_id = "\u{e9}".repeat(CLI_ROW_VIEW_ID_MAX_BYTES / 2);
            let mut at_limit = f.supervisor.add_row(request.clone(), &signal);
            assert!(futures::poll!(&mut at_limit).is_pending());
            assert_eq!(f.supervisor.state.usage.get().items, 1);

            request.transcript_view_id.push('x');
            let result = std::time::Duration::from_secs(5);
            let error = tokio::time::timeout(result, f.supervisor.add_row(request, &signal))
                .await
                .expect("overlong view reached the owner's blocked mailbox")
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            ));
            assert_eq!(f.supervisor.state.usage.get().items, 1);
            release.send(()).unwrap();
            holder.await.unwrap();
            assert!(matches!(
                at_limit.await.unwrap_err().downcast_ref::<LedgerError>(),
                Some(LedgerError::StaleView { .. })
            ));
            assert!(f.stored(&chat, "stable").is_none());
        })
        .await;
}

#[tokio::test]
async fn duplicate_rows_reuse_the_durable_ordinal_and_stale_or_conflicting_writes_do_not_append() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = OwnerFixture::open().await;
            let supervisor = &fixture.supervisor;
            let service = ChatRowService {
                registry: supervisor.state.registry.clone(),
                adoption: supervisor.state.adoption.clone(),
                admission: supervisor.clone(),
                logger: Rc::new(create_logger("chat-row-test")),
            };
            let signal = CancellationToken::new();
            assert_eq!(
                service
                    .target(CHAT, &signal)
                    .await
                    .unwrap()
                    .transcript_view_id,
                "fixture-view"
            );
            let input = input();
            let first = service.add(input.clone(), &signal).await.unwrap();
            assert_eq!(first.status, AddChatRowStatus::Appended);
            assert_eq!(first.ordinal, 1);
            fixture.clock.advance(1000);
            let mut next = input.clone();
            next.client_request_id = "duplicate".into();
            let second = service.add(next.clone(), &signal).await.unwrap();
            assert_eq!(second.status, AddChatRowStatus::Duplicate);
            assert_eq!(second.client_request_id, "duplicate");
            assert_eq!(second.ordinal, first.ordinal);
            assert_eq!(second.timestamp, first.timestamp);
            next.content = "Different row".into();
            let conflict = service.add(next, &signal).await.unwrap_err();
            let conflict = as_domain_error(conflict.as_ref()).unwrap();
            assert_eq!(conflict.code, ErrorCode::IDEMPOTENCY_CONFLICT);
            assert_eq!(
                conflict.message,
                "The row identity was already used for different content."
            );
            let mut stale = input.clone();
            stale.transcript_view_id = "stale".into();
            let error = service.add(stale, &signal).await.unwrap_err();
            let stale = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(stale.code, ErrorCode::STALE_TRANSCRIPT_VIEW);
            assert_eq!(
                stale.message,
                "The transcript changed before the row was added."
            );
            signal.cancel();
            let mut cancelled = input;
            cancelled.client_message_id = "would-append".into();
            assert!(
                service
                    .add(cancelled, &signal)
                    .await
                    .unwrap_err()
                    .is::<LockAborted>()
            );
            assert_eq!(fixture.store.high_watermark(CHAT).unwrap().ordinal, 1);
        })
        .await;
}

#[tokio::test]
async fn an_empty_nonretirable_slot_survives_owner_exit() {
    let fixture = OwnerFixture::open().await;
    let supervisor = &fixture.supervisor;
    let state = &supervisor.state;
    let chat_id = ChatId::parse_str(CHAT).unwrap();
    let incarnation = state.capture_incarnation(&chat_id).unwrap();
    let slot = Rc::new(ChatSlot {
        id: SlotId(allocate_id(&state.next_slot_id)),
        data: RefCell::default(),
        usage: Rc::default(),
        phase: Cell::new(SlotPhase::Sealed),
    });
    state
        .slots
        .borrow_mut()
        .insert(chat_id.clone(), slot.clone());
    assert!(!slot.can_retire());
    ChatOwner {
        chat_id: chat_id.clone(),
        supervisor: state.clone(),
        slot: slot.clone(),
    }
    .run()
    .await;
    assert!(
        state
            .slots
            .borrow()
            .get(&chat_id)
            .is_some_and(|current| Rc::ptr_eq(current, &slot))
    );
    let signal = CancellationToken::new();
    let Err(refusal) = supervisor.offer(input(), incarnation, &signal) else {
        panic!("sealed slot admitted a row");
    };
    let error = refusal.error();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::SESSION_NOT_FOUND
    );
    supervisor.seal_and_drain().await;
    let Err(refusal) = supervisor.offer(input(), incarnation, &signal) else {
        panic!("sealed supervisor admitted a row");
    };
    let error = refusal.error();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::SERVER_SHUTTING_DOWN
    );
}

async fn hold_lock(
    f: &OwnerFixture,
    chat: &ChatId,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let lock = f.supervisor.state.mutation_lock.clone();
    let key = format!("chat:{chat}");
    let (entered, locked) = oneshot::channel();
    let (release, pending) = oneshot::channel();
    let holder = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &key,
            || async {
                entered.send(()).unwrap();
                let _ = pending.await;
            },
            None,
        )
        .await
        .unwrap();
    });
    locked.await.unwrap();
    (release, holder)
}

async fn wait_in_flight(f: &OwnerFixture, chat: &ChatId) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let slot = f.supervisor.state.slots.borrow()[chat].clone();
            if slot.usage.get().items > slot.data.borrow().len() {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owner did not poll the row while its workflow lock was held");
}

#[tokio::test]
async fn a_dropped_waiter_does_not_free_capacity_or_discard_an_admitted_row() {
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let mut first = input();
            let chat = first.chat_id.clone();
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let signal = CancellationToken::new();
            let (release, holder) = hold_lock(&f, &chat).await;
            let seen = Rc::new(Cell::new(0));
            let _observer = f.ledger.subscribe(Rc::new({
                let seen = seen.clone();
                move |event| {
                    if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref()
                        && rows.iter().any(|row| {
                            matches!(&row.data, LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::CliRow(detail), ..
                    } if detail.client_message_id == "stable")
                        })
                    {
                        seen.set(seen.get() + 1);
                        return TranscriptCommitWork::Complete(Err(std::io::Error::other(
                            "fixture observer error",
                        )
                        .into()));
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let pending = f
                .supervisor
                .offer(first.clone(), incarnation, &signal)
                .unwrap();
            wait_in_flight(&f, &chat).await;
            drop(pending);
            signal.cancel();
            assert!(f.stored(&chat, "stable").is_none());
            let signal = CancellationToken::new();
            let mut waiters = Vec::new();
            for i in 1..CHAT_LIMIT.items {
                let mut row = input();
                row.client_message_id = format!("message-{i}");
                waiters.push(f.supervisor.offer(row, incarnation, &signal).unwrap());
            }
            assert!(matches!(
                f.supervisor.offer(input(), incarnation, &signal),
                Err(RowRefusal::Full)
            ));
            release.send(()).unwrap();
            holder.await.unwrap();
            for waiter in waiters {
                waiter.await.unwrap().unwrap();
            }
            let (ordinal, timestamp) = f.stored(&chat, "stable").expect("detached row committed");
            first.client_request_id = "explicit-retry".into();
            let reply = f.supervisor.add_row(first, &signal).await.unwrap();
            assert_eq!(
                (reply.status, reply.ordinal, reply.timestamp),
                (AddChatRowStatus::Duplicate, ordinal, timestamp)
            );
            f.ledger
                .capture_after_commit_dispatch(chat.as_str(), || ())
                .await;
            assert_eq!(seen.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn owner_shutdown_refuses_a_lock_wait_before_sql_without_waiting_for_the_holder() {
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let row = input();
            let chat = row.chat_id.clone();
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let (release, holder) = hold_lock(&f, &chat).await;
            let signal = CancellationToken::new();
            let seen = Rc::new(Cell::new(0));
            let _listener = f.ledger.subscribe(Rc::new({
                let seen = seen.clone();
                move |event| {
                    if matches!(event.as_ref(), TranscriptCommitEvent::Rows { .. }) {
                        seen.set(seen.get() + 1);
                    }
                    TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let pending = f
                .supervisor
                .offer(row.clone(), incarnation, &signal)
                .unwrap();
            wait_in_flight(&f, &chat).await;
            assert_eq!(
                f.supervisor
                    .state
                    .mutation_lock
                    .contenders_for_test(&format!("chat:{chat}")),
                2
            );
            let mut queued = row.clone();
            queued.client_request_id = "queued-before-seal".into();
            queued.client_message_id = "queued-before-seal-row".into();
            let next = f
                .supervisor
                .offer(queued.clone(), incarnation, &signal)
                .unwrap();
            let slot = f.supervisor.state.slots.borrow()[&chat].clone();
            assert_eq!(slot.data.borrow().len(), 1);
            assert_eq!(slot.usage.get().items, 2);
            assert_eq!(slot.usage.get().bytes, 2 * row.content.len());

            f.supervisor.seal();
            let mut late = row.clone();
            late.client_request_id = "offered-after-seal".into();
            late.client_message_id = "offered-after-seal-row".into();
            assert!(matches!(
                f.supervisor.offer(late.clone(), incarnation, &signal),
                Err(RowRefusal::ShuttingDown)
            ));
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                f.supervisor.seal_and_drain(),
            )
            .await
            .unwrap();
            for (request, reply) in [(&row, pending), (&queued, next)] {
                let error = reply
                    .await
                    .expect("an admitted waiter lost its result")
                    .unwrap_err();
                let domain = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(
                    (domain.status, domain.code, domain.retryable),
                    (503, ErrorCode::SERVER_SHUTTING_DOWN, true),
                    "unexpected disposition for {}",
                    request.client_request_id
                );
            }
            for usage in [slot.usage.get(), f.supervisor.state.usage.get()] {
                assert_eq!((usage.items, usage.bytes), (0, 0));
            }
            f.ledger.drain_commit_notifications().await;
            assert_eq!(seen.get(), 0, "a rejected row registered publication");
            f.ledger.close_for_shutdown().unwrap();
            for request in [row, queued, late] {
                assert!(
                    f.stored(&chat, &request.client_message_id).is_none(),
                    "{}",
                    request.client_message_id
                );
            }
            assert!(!holder.is_finished());
            release.send(()).unwrap();
            holder.await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn an_admitted_old_command_cannot_write_or_erase_a_live_successor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let old = input();
            let chat = old.chat_id.clone();
            let registry = &f.supervisor.state.registry;
            let signal = CancellationToken::new();
            let (release, holder) = hold_lock(&f, &chat).await;
            let incarnation = f.supervisor.state.capture_incarnation(&chat).unwrap();
            let pending = f
                .supervisor
                .offer(old.clone(), incarnation, &signal)
                .unwrap();
            wait_in_flight(&f, &chat).await;
            let key = format!("chat:{chat}");
            let mut successor_guard = Box::pin(f.supervisor.state.mutation_lock.run_exclusive(
                &key,
                std::future::pending::<()>,
                None,
            ));
            assert!(futures::poll!(&mut successor_guard).is_pending());
            registry
                .remove_chat(&chat, ChatRemovalReason::UserDeletion)
                .unwrap();
            f.add_chat(&chat);
            let successor = f.supervisor.state.capture_incarnation(&chat).unwrap();
            assert_ne!(incarnation, successor);
            assert!(matches!(
                f.supervisor.offer(old.clone(), incarnation, &signal),
                Err(RowRefusal::NotFound)
            ));
            // Keep the identical view so only the incarnation check can reject the old row.
            let mut new = old;
            new.client_message_id = "successor".into();
            let fresh = f.supervisor.offer(new, successor, &signal).unwrap();
            let successor_slot = f.supervisor.state.slots.borrow()[&chat].id;
            release.send(()).unwrap();
            holder.await.unwrap();
            let error = pending.await.unwrap().unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::SESSION_NOT_FOUND
            );
            assert_eq!(
                f.supervisor
                    .state
                    .slots
                    .borrow()
                    .get(&chat)
                    .map(|slot| slot.id),
                Some(successor_slot),
                "retiring the old owner erased its live successor"
            );
            drop(successor_guard);
            assert_eq!(fresh.await.unwrap().unwrap().ordinal, 1);
            assert!(f.stored(&chat, "stable").is_none());
            assert_eq!(
                f.supervisor.state.capture_incarnation(&chat).unwrap(),
                successor
            );
        })
        .await;
}

#[tokio::test]
async fn an_unconfirmed_commit_fences_without_success_publication() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let f = OwnerFixture::open().await;
            let row = input();
            let published = Rc::new(Cell::new(0));
            let _observer = f.ledger.subscribe(Rc::new({
                let published = published.clone();
                move |_| {
                    published.set(published.get() + 1);
                    garcon_ledger::service::TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let fault =
                garcon_base::panic_containment::test_fault::arm_once("ledger.cli_row.after_commit");
            let signal = CancellationToken::new();
            let error = f
                .supervisor
                .add_row(row.clone(), &signal)
                .await
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref::<garcon_ledger::errors::LedgerError>(),
                Some(garcon_ledger::errors::LedgerError::Fenced { .. })
            ));
            drop(fault);
            assert_eq!(f.stored(&row.chat_id, &row.client_message_id).unwrap().0, 1);
            assert!(f.supervisor.add_row(row, &signal).await.is_err());
            f.ledger.drain_commit_notifications().await;
            assert_eq!(published.get(), 0);
        })
        .await;
}

async fn check_budget(workspace: bool, bytes: bool) {
    use garcon_ledger::service::{TranscriptCommitEvent, TranscriptCommitWork};

    let f = OwnerFixture::open().await;
    let signal = CancellationToken::new();
    let mut chats = vec![input().chat_id];
    if workspace {
        for i in 2..=17 {
            let chat = ChatId::parse_str(&format!("10000000000000{i:02}")).unwrap();
            f.add_chat(&chat);
            f.store
                .initialize_current_view(
                    chat.as_str(),
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("fixture-view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            chats.push(chat);
        }
    }
    let limit = if workspace {
        WORKSPACE_LIMIT
    } else {
        CHAT_LIMIT
    };
    let mut holds = Vec::new();
    for chat in &chats {
        holds.push(hold_lock(&f, chat).await);
    }
    let make_row = |chat: &ChatId, i: usize| {
        let mut row = input();
        row.chat_id = chat.clone();
        row.client_message_id = format!("message-{i}");
        row.client_request_id = format!("request-{i}");
        if bytes {
            row.content = "x".repeat(CHAT_ROW_CONTENT_MAX_BYTES);
        }
        row
    };
    let admit = |row: AddChatRowRequest| {
        let incarnation = f
            .supervisor
            .state
            .capture_incarnation(&row.chat_id)
            .unwrap();
        f.supervisor.offer(row, incarnation, &signal)
    };
    let mut waiting = Vec::new();
    for i in 0..limit.items - usize::from(bytes) {
        let chat = &chats[i / CHAT_LIMIT.items];
        let row = make_row(chat, i);
        waiting.push((row.clone(), admit(row).unwrap()));
        if i % CHAT_LIMIT.items == 0 {
            wait_in_flight(&f, chat).await;
        }
    }
    let target = chats.last().unwrap();
    let mut excess = make_row(target, limit.items);
    let publications = Rc::new(Cell::new(0));
    let _observer = f.ledger.subscribe(Rc::new({
        let id = excess.client_message_id.clone();
        let publications = publications.clone();
        move |event| {
            if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref() {
                for row in rows {
                    if matches!(&row.data, LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::CliRow(detail), ..
                    } if detail.client_message_id == id)
                    {
                        publications.set(publications.get() + 1);
                    }
                }
            }
            TranscriptCommitWork::Complete(Ok(()))
        }
    }));
    if bytes {
        excess.title = Some("X".into());
        assert!(
            matches!(admit(excess.clone()), Err(RowRefusal::Full)),
            "bytes alone reject a legal row"
        );
        let row = make_row(target, limit.items - 1);
        waiting.push((row.clone(), admit(row).unwrap()));
        if workspace {
            wait_in_flight(&f, target).await;
        }
    }
    let Err(refusal) = admit(excess.clone()) else {
        panic!("admitted one row over capacity");
    };
    let error = refusal.error();
    let domain = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(
        (domain.status, domain.code, domain.retryable),
        (503, ErrorCode::TRANSCRIPT_WORK_BUSY, true)
    );
    let usage = f.supervisor.state.usage.get();
    assert_eq!(usage.items, limit.items);
    if bytes {
        assert_eq!(usage.bytes, limit.bytes);
    }
    assert!(f.stored(target, &excess.client_message_id).is_none());
    f.ledger.drain_commit_notifications().await;
    assert_eq!(publications.get(), 0, "refused work registered publication");
    for (release, holder) in holds {
        release.send(()).unwrap();
        holder.await.unwrap();
    }
    for (row, reply) in waiting {
        let reply = reply.await.unwrap().unwrap();
        assert_eq!(reply.client_request_id, row.client_request_id);
        assert_eq!(reply.client_message_id, row.client_message_id);
        assert_eq!(
            f.stored(&row.chat_id, &row.client_message_id),
            Some((reply.ordinal, reply.timestamp))
        );
    }
    assert!(f.stored(target, &excess.client_message_id).is_none());
    excess.client_request_id = "explicit-retry".into();
    assert_eq!(
        admit(excess.clone())
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .status,
        AddChatRowStatus::Appended
    );
    assert!(f.stored(target, &excess.client_message_id).is_some());
    assert_eq!(
        admit(excess).unwrap().await.unwrap().unwrap().status,
        AddChatRowStatus::Duplicate
    );
    f.ledger.drain_commit_notifications().await;
    assert_eq!(publications.get(), 1, "retry did not register exactly once");
    assert_eq!(f.supervisor.state.usage.get().items, 0);
}

#[tokio::test]
async fn native_row_admission_enforces_exact_count_and_content_title_limits_at_both_scopes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for workspace in [false, true] {
                for bytes in [false, true] {
                    check_budget(workspace, bytes).await;
                }
            }
        })
        .await;
}
