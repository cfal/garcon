//! Commit fanout on a managed ledger: when it pins the writer and when it
//! reads resend candidates.

use std::{cell::Cell, path::Path, rc::Rc};

use garcon_chats::chat_message_reader::ResendCandidates;
use garcon_contract::{
    chat_types::{ChatMessage, parse_chat_message},
    chat_view::ResendCandidate,
    ws_events::ChatMessagesMessage,
};
use garcon_execution::{
    command_ledger::CommandLedger, turn_identity::TurnCommandType,
    turn_terminal_settlement::TurnEventMetadata,
};
use garcon_interface::producer::AgentProducerEvent;
use garcon_ledger::{
    contracts::{LedgerRow, LedgerRowData, RunOutcome, TranscriptViewId},
    errors::LedgerError,
    input_submission::input_detail,
    service::AppendInput,
    store::{LedgerAdmissionError, LedgerKey, TranscriptWatermark},
};

use crate::server_event_wiring::QueuedResendCandidates;

use super::*;

const AT: &str = "2026-01-01T00:00:00.000Z";
const NOTICE: &str = "Synthetic transcript row";
const INPUT: &str = "Synthetic user input";

struct Fanout {
    events: Rc<RefCell<Vec<ServerWsMessage>>>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    wiring: Rc<ServerEventWiring>,
    agents: Rc<AgentRegistry>,
    metadata: Rc<MetadataIndex>,
    processing: Rc<Processing>,
    key: LedgerKey,
    view: TranscriptViewId,
    _subscriptions: [Subscription; 2],
}

impl Fanout {
    /// `needs_resend_candidates` answers for CHAT as the controller would:
    /// false for a chat whose resend lookup reads no storage.
    async fn open(workspace: &Path, needs_resend_candidates: Rc<dyn Fn(&ChatId) -> bool>) -> Self {
        Self::open_with(workspace, needs_resend_candidates, None).await
    }

    async fn open_with(
        workspace: &Path,
        needs_resend_candidates: Rc<dyn Fn(&ChatId) -> bool>,
        resend_candidates: Option<Rc<ResendCandidates>>,
    ) -> Self {
        std::fs::write(
            workspace.join("chats.json"),
            json!({
                "version":6,"sessions":{CHAT:{
                    "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
                    "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
                    "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null
                }}
            })
            .to_string(),
        )
        .unwrap();
        let registry = ChatRegistry::open(workspace).await.unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                &workspace.join("ledgers").to_string_lossy(),
                Default::default(),
            )
            .unwrap(),
        );
        let clock = Rc::new(ManualClock::new(1_000_000_000_000));
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                clock: Some(clock.clone()),
                ..Default::default()
            },
        ));
        let key = store.register_chat_key(CHAT).unwrap();
        let agents = agents(ledger.clone());
        let processing = Rc::new(Processing::default());
        let events = Rc::new(RefCell::new(Vec::new()));
        let metadata = MetadataIndex::open(
            registry.clone(),
            Rc::new(PreviewSource(store.clone())),
            garcon_chats::metadata_store::MetadataIndexOptions::default(),
        )
        .await;
        let (plain, queued) = store_resend_candidates(&store);
        let wiring = ServerEventWiring::new(ServerEventWiringDeps {
            registry,
            ledger: ledger.clone(),
            metadata: metadata.clone(),
            processing: Rc::new(ChatProcessingActivity {
                running: processing.clone(),
                reservations: processing.clone(),
                is_chat_executor_reconnecting: Rc::new(|_| false),
            }),
            feeds: Rc::new(ChatTransientFeedStore::new("fixture-instance".into()).unwrap()),
            activities: Rc::default(),
            replace_metadata: Rc::new(|_, _| async { Ok(()) }.boxed_local()),
            resend_candidates: resend_candidates.unwrap_or(plain),
            needs_resend_candidates,
            queued_resend_candidates: queued,
            publish: {
                let events = events.clone();
                Rc::new(move |event| {
                    events.borrow_mut().push(event);
                    Ok(())
                })
            },
            publish_execution_control: Rc::new(|_| Ok(())),
        });
        let view = {
            let _pin = store.ensure_open_pinned(&key).await.unwrap();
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
        };
        let commands = Rc::new(CommandLedger::new(Default::default(), clock).unwrap());
        let _subscriptions = [
            wiring.wire_transcript(&agents),
            agents.bind_transcript_commits(&ledger, commands),
        ];
        Self {
            events,
            store,
            ledger,
            wiring,
            agents,
            metadata,
            processing,
            key,
            view,
            _subscriptions,
        }
    }

    /// Holds CHAT's publication queue, so a commit reaches the wiring before
    /// its fanout runs.
    fn hold_fanout(&self) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        drop(
            self.wiring
                .queue
                .schedule(CHAT, "test barrier", async move {
                    held.await?;
                    Ok(())
                }),
        );
        release
    }

    /// Runs a commit and returns once the wiring has taken it.
    async fn dispatched<T>(&self, commit: impl FnOnce() -> ExecutorResult<T>) -> T {
        let (delivery, delivered) = oneshot::channel();
        let delivery = RefCell::new(Some(delivery));
        let unsubscribe = self.ledger.subscribe(Rc::new(move |_| {
            if let Some(delivery) = delivery.borrow_mut().take() {
                delivery.send(()).unwrap();
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        let committed = commit().unwrap();
        tokio::time::timeout(Duration::from_secs(5), delivered)
            .await
            .unwrap()
            .unwrap();
        drop(unsubscribe);
        committed
    }

    /// Commits a CLI row notice through the ledger service, as the rows route does.
    async fn commit_notice(&self, id: &str) -> LedgerRow {
        let pin = self.store.ensure_open_pinned(&self.key).await.unwrap();
        let row = self
            .dispatched(|| {
                self.ledger.append_chat_row(
                    CHAT,
                    AppendChatRowInput {
                        view_id: &self.view,
                        client_message_id: id,
                        presentation: &CliPresentation::Info,
                        format: CliRowFormat::Plain,
                        disclosure: CliBodyDisclosure::Expanded,
                        title: None,
                        content: NOTICE,
                    },
                )
            })
            .await
            .row;
        drop(pin);
        row
    }

    /// Commits a user input; a queued one is the dequeue's commit.
    async fn commit_input(&self, id: &str, content: &str, queued: bool) -> LedgerRow {
        let pin = self.store.ensure_open_pinned(&self.key).await.unwrap();
        let Ok(Some(ChatMessage::User(message))) = parse_chat_message(&json!({
            "type": "user-message", "timestamp": AT, "content": content,
        })) else {
            panic!("expected a user message");
        };
        let detail = input_detail(message, vec![], Some(id.into()), false);
        let input = AppendInput {
            view_id: &self.view,
            detail: &detail,
            excluded_ordinals: None,
            preamble_boundary: None,
            preambles: &[],
        };
        let row = self
            .dispatched(|| {
                let composition = if queued {
                    self.ledger.append_queued_input_and_compose(CHAT, input)
                } else {
                    self.ledger.append_input_and_compose(CHAT, input)
                }?;
                Ok(composition.input.clone())
            })
            .await;
        drop(pin);
        row
    }

    /// Commits a run's terminal through the producer and returns its ordinal.
    async fn commit_run_ended(&self, outcome: RunOutcome) -> u64 {
        let pin = self.store.ensure_open_pinned(&self.key).await.unwrap();
        self.agents
            .events()
            .track_turn(
                CHAT,
                &TurnEventMetadata {
                    turn_id: Some(TURN.into()),
                    client_request_id: Some(REQUEST.into()),
                    command_type: Some(TurnCommandType::AgentRun),
                    ..Default::default()
                },
            )
            .unwrap();
        let producer = self.ledger.open_producer(CHAT, "shell").unwrap();
        self.ledger.begin_run(CHAT, Some(TURN)).unwrap();
        let outcome = match outcome {
            RunOutcome::Finished => AgentRunOutcome::Finished {
                final_response: None,
            },
            RunOutcome::Failed => AgentRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "INTERNAL_ERROR".into(),
                    message: Some("Synthetic run failure".into()),
                }),
            },
            RunOutcome::Interrupted => AgentRunOutcome::Interrupted,
        };
        self.dispatched(|| {
            producer.sink().publish(AgentProducerEvent::RunEnded {
                run_id: TURN.into(),
                outcome,
                working_directory: None,
            })
        })
        .await;
        drop(producer);
        let ordinal = self.store.high_watermark(CHAT).unwrap().ordinal;
        drop(pin);
        ordinal
    }

    /// Retires CHAT's idle writer, as idle eviction does.
    async fn evict_idle_writer(&self) {
        self.store.evict_if_idle(&self.key).await.unwrap();
        Self::assert_evicted(&self.store, &self.key);
    }

    /// The chat's writer is closed and no connection to its ledger is held.
    fn assert_evicted(store: &TranscriptLedgerStore, key: &LedgerKey) {
        assert!(
            matches!(
                store.pin_installed(key),
                Err(ref error) if error.downcast_ref::<LedgerAdmissionError>()
                    == Some(&LedgerAdmissionError::NotInstalled)
            ),
            "the evicted ledger was reopened"
        );
    }

    fn chat_messages(&self) -> Vec<ChatMessagesMessage> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                ServerWsMessage::ChatMessages(frame) => Some(frame.clone()),
                _ => None,
            })
            .collect()
    }
}

fn store_resend_candidates(
    store: &Rc<TranscriptLedgerStore>,
) -> (Rc<ResendCandidates>, Rc<QueuedResendCandidates>) {
    let plain = {
        let store = store.clone();
        Rc::new(move |chat: &str| candidates(store.resend_candidates(chat)?))
    };
    let queued = {
        let store = store.clone();
        Rc::new(move |chat: &str, through: &TranscriptWatermark| {
            candidates(store.resend_candidates_through(chat, through)?)
        })
    };
    (plain, queued)
}

fn candidates(rows: Vec<LedgerRow>) -> ExecutorResult<Vec<ResendCandidate>> {
    rows.into_iter()
        .map(|row| match row.data {
            LedgerRowData::UserInput { detail } => Ok(ResendCandidate {
                ordinal: Number(row.ordinal as f64),
                content: detail.message.content,
                attachment_names: vec![],
            }),
            _ => Err("Resend candidate is not a user-input row".into()),
        })
        .collect()
}

fn carried(frame: &ChatMessagesMessage) -> Vec<(Number, String)> {
    frame
        .resend_candidates
        .iter()
        .map(|candidate| (candidate.ordinal, candidate.content.clone()))
        .collect()
}

fn input_candidate(row: &LedgerRow, content: &str) -> Vec<(Number, String)> {
    vec![(Number(row.ordinal as f64), content.into())]
}

#[cfg(target_os = "linux")]
fn holds_ledger_files(workspace: &Path) -> bool {
    let ledger = workspace.join("ledgers").join(CHAT).canonicalize().unwrap();
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .any(|target| target.starts_with(&ledger))
}

#[tokio::test]
async fn an_idle_notice_for_a_chat_with_no_resend_read_leaves_its_evicted_ledger_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let reads = Rc::new(Cell::new(0));
            let lookup: Rc<ResendCandidates> = {
                let reads = reads.clone();
                Rc::new(move |_: &str| {
                    reads.set(reads.get() + 1);
                    Ok(vec![])
                })
            };
            let fanout =
                Fanout::open_with(workspace.path(), Rc::new(|_| false), Some(lookup)).await;
            let release = fanout.hold_fanout();
            let notice = fanout.commit_notice("notice-1").await;
            fanout.evict_idle_writer().await;
            release.send(()).unwrap();
            fanout.wiring.wait_for_idle().await.unwrap();

            let frames = fanout.chat_messages();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].chat_id, CHAT);
            assert_eq!(
                (frames[0].first_ordinal, frames[0].last_ordinal),
                (notice.ordinal, notice.ordinal)
            );
            assert!(frames[0].resend_candidates.is_empty());
            // Neither a pin nor a resend lookup reopened the evicted ledger.
            assert_eq!(reads.get(), 0);
            Fanout::assert_evicted(&fanout.store, &fanout.key);
            #[cfg(target_os = "linux")]
            assert!(!holds_ledger_files(workspace.path()));
        })
        .await;
}

#[tokio::test]
async fn a_dequeued_input_for_a_chat_with_no_resend_read_publishes_no_candidates() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fanout = Fanout::open(workspace.path(), Rc::new(|_| false)).await;
            let queued = fanout.commit_input("queued-1", INPUT, true).await;
            fanout.wiring.wait_for_idle().await.unwrap();

            // The dequeued user input is conversational, so its fanout still
            // pins the ledger for the metadata update; only the lookup is skipped.
            let frames = fanout.chat_messages();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].last_ordinal, queued.ordinal);
            assert!(frames[0].resend_candidates.is_empty());
            assert!(fanout.store.pin_installed(&fanout.key).is_ok());
        })
        .await;
}

#[tokio::test]
async fn a_conversational_row_for_that_chat_still_pins_the_ledger_for_its_metadata() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fanout = Fanout::open(workspace.path(), Rc::new(|_| false)).await;
            let release = fanout.hold_fanout();
            let input = fanout.commit_input("input-1", INPUT, false).await;
            fanout.evict_idle_writer().await;
            release.send(()).unwrap();
            fanout.wiring.wait_for_idle().await.unwrap();

            let frames = fanout.chat_messages();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].last_ordinal, input.ordinal);
            assert!(frames[0].resend_candidates.is_empty());
            // The metadata update pinned the ledger, which reopened the evicted writer.
            assert_eq!(
                fanout.metadata.list_all_chat_metadata()[CHAT].last_message,
                INPUT
            );
            assert!(fanout.store.pin_installed(&fanout.key).is_ok());
        })
        .await;
}

#[tokio::test]
async fn an_idle_notice_after_an_interrupted_turn_still_carries_the_unanswered_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fanout = Fanout::open(workspace.path(), Rc::new(|_| true)).await;
            let input = fanout.commit_input("input-1", INPUT, false).await;
            let terminal = fanout.commit_run_ended(RunOutcome::Interrupted).await;
            let notice = fanout.commit_notice("notice-1").await;
            fanout.wiring.wait_for_idle().await.unwrap();

            let frames = fanout.chat_messages();
            assert_eq!(frames.len(), 3);
            let expected = input_candidate(&input, INPUT);
            assert_eq!(frames[0].last_ordinal, input.ordinal);
            assert_eq!(carried(&frames[0]), expected);
            assert_eq!(frames[1].last_ordinal, terminal);
            assert_eq!(carried(&frames[1]), expected);
            // The idle notice overwrites the browser's candidates, so it must carry them.
            assert_eq!(frames[2].last_ordinal, notice.ordinal);
            assert_eq!(carried(&frames[2]), expected);
        })
        .await;
}

#[tokio::test]
async fn a_dequeued_input_keeps_its_watermark_candidates_when_a_later_terminal_overtakes_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fanout = Fanout::open(workspace.path(), Rc::new(|_| true)).await;
            let release = fanout.hold_fanout();
            let queued = fanout.commit_input("queued-1", INPUT, true).await;
            fanout.processing.1.borrow_mut().push(CHAT.into());
            let terminal = fanout.commit_run_ended(RunOutcome::Finished).await;
            // The run is over and the chat is idle again before either fanout runs.
            fanout.processing.1.borrow_mut().clear();
            release.send(()).unwrap();
            fanout.wiring.wait_for_idle().await.unwrap();

            let frames = fanout.chat_messages();
            assert_eq!(frames.len(), 2);
            // The dequeue's candidates stop at its own ordinal.
            assert_eq!(frames[0].last_ordinal, queued.ordinal);
            assert_eq!(carried(&frames[0]), input_candidate(&queued, INPUT));
            assert_eq!(frames[1].last_ordinal, terminal);
            assert!(frames[1].resend_candidates.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_fenced_resend_read_fails_the_fanout_closed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let reads = Rc::new(Cell::new(0));
            let fenced: Rc<ResendCandidates> = {
                let reads = reads.clone();
                Rc::new(move |_: &str| {
                    reads.set(reads.get() + 1);
                    Err(LedgerError::Fenced {
                        chat_id: CHAT.into(),
                        cause: "Synthetic read fence".into(),
                    }
                    .into())
                })
            };
            let fanout = Fanout::open_with(workspace.path(), Rc::new(|_| true), Some(fenced)).await;
            fanout.commit_notice("notice-1").await;

            // The failed fanout is reported once to whoever waits for idle,
            // and nothing reached the browser.
            let idle = fanout.wiring.wait_for_idle().await;
            assert!(
                matches!(
                    idle.as_ref()
                        .map_err(|error| error.downcast_ref::<LedgerError>()),
                    Err(Some(LedgerError::Fenced { .. }))
                ),
                "{idle:?}"
            );
            assert_eq!(reads.get(), 1);
            assert!(fanout.chat_messages().is_empty());
        })
        .await;
}
