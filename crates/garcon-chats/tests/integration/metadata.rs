use std::{
    cell::{Cell, RefCell},
    error::Error,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

use async_trait::async_trait;
use futures::stream;
use garcon_base::{json_file_store::JsonFileStore, panic_containment::test_fault};
use garcon_chats::{
    chat_activity_outcomes::ChatActivityOutcomes,
    chat_list_projector::{ChatListProjector, ChatListProjectorDeps, ChatListSettings},
    chat_title::resolve_chat_title,
    metadata_store::{
        AgentPreviewMetadata, ExistingTranscriptPreview, MetadataIndex, MetadataIndexOptions,
        MetadataOutcomeReader, MetadataSnapshot, MetadataTranscriptSource, MetadataWriter,
        ledger_transcript_source::LedgerMetadataSource,
    },
    registry_contracts::ChatRegistryEntry,
    registry_entry_codec::normalize_chat_registry_entry,
    store::{ChatRegistry, ChatRegistryPatch, ChatRemovalReason, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_activity::{ChatActivityStatus, ChatRunOutcome},
    chat_id::{ChatId, parse_chat_id},
    chat_list::ChatOrderGroup,
    chat_types::{
        AssistantMessage, AssistantProgressMessage, ChatMessage, ChatProcessingPhase, UserMessage,
    },
};
use garcon_js::{OptionalNullable, clock::ManualClock, date_parse::date_parse, json::Opaque};
use garcon_ledger::{
    contracts::{
        LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, TranscriptViewId, transcript_view_id,
    },
    store::{InitializeViewInput, StageViewInput, TranscriptLedgerStore},
};
use garcon_test_doubles::{LogLevel, RecordingLogger};
use serde_json::json;
use tokio::{sync::oneshot, task::LocalSet};

mod repair_cases;

const LOCAL: &str = "1783725900000200";
const REMOTE: &str = "1783725900000201";
const MISSING: &str = "1783725900000202";
const EXECUTOR: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";
const EARLY: &str = "2026-07-10T08:00:00.000Z";
const LATE: &str = "2026-07-10T09:00:00.000Z";
const FIRST: &str = "  First title  \nLong first message";
const LAST: &str = "Last line\nSecond line";

type BoxError = Box<dyn Error>;

fn workspace() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("chat-metadata-")
        .tempdir()
        .unwrap()
}

fn id(chat_id: &str) -> ChatId {
    parse_chat_id(&json!(chat_id)).unwrap()
}

fn view(chat_id: &str) -> String {
    format!("view-{chat_id}")
}

fn user(content: &str, timestamp: &str) -> ChatMessage {
    ChatMessage::User(UserMessage {
        timestamp: timestamp.into(),
        content: content.into(),
        images: None,
        metadata: None,
        presentation: None,
    })
}

fn assistant(content: &str, timestamp: &str) -> ChatMessage {
    ChatMessage::Assistant(AssistantMessage {
        timestamp: timestamp.into(),
        content: content.into(),
        questions: None,
    })
}

fn progress(content: &str, timestamp: &str) -> ChatMessage {
    ChatMessage::AssistantProgress(AssistantProgressMessage {
        timestamp: timestamp.into(),
        content: content.into(),
    })
}

async fn registry(workspace: &Path) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open(workspace).await.unwrap();
    for chat in [LOCAL, REMOTE] {
        let mut value = json!({
            "agentId": "codex", "agentOwnershipEpoch": "fixture-epoch", "model": "fixture-model",
            "projectPath": "/workspace/project", "agentSettingsById": {}, "tags": ["review", "review", "work"],
            "agentSessionId": null, "carryOverSegments": [], "nativeSeedReceipt": null,
            "carryOverMigrationQuarantine": null,
            "parentChatId": null, "lineage": null,
        });
        if chat == REMOTE {
            value["executorId"] = json!(EXECUTOR);
            value["parentChatId"] = json!(LOCAL);
        }
        let entry = normalize_chat_registry_entry(value.as_object().unwrap(), chat).unwrap();
        registry
            .add_chat(NewChatRegistryEntry {
                id: id(chat),
                entry,
            })
            .unwrap();
    }
    registry
        .update_chat_flushed(
            LOCAL,
            ChatRegistryPatch {
                last_read_at: Some(OptionalNullable::some(EARLY.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    registry
}

#[derive(Default)]
struct Transcript {
    unavailable: Cell<bool>,
    replaced: Cell<bool>,
    view_reads: Cell<usize>,
    previews: RefCell<Vec<ChatId>>,
}

impl MetadataTranscriptSource for Transcript {
    fn existing_view_id(&self, chat_id: &ChatId) -> Result<Option<String>, BoxError> {
        self.view_reads.set(self.view_reads.get() + 1);
        if self.unavailable.get() {
            return Err(io::Error::other("unavailable view").into());
        }
        Ok(Some(if self.replaced.get() && chat_id.as_str() == LOCAL {
            "replacement".into()
        } else {
            view(chat_id)
        }))
    }

    fn existing_preview(
        &self,
        _session: &ChatRegistryEntry,
        chat_id: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, BoxError> {
        self.previews.borrow_mut().push(chat_id.clone());
        Ok(
            (chat_id.as_str() == REMOTE).then(|| ExistingTranscriptPreview {
                preview: Some(AgentPreviewMetadata {
                    created_at: Some(EARLY.into()),
                    last_activity: Some(LATE.into()),
                    first_message: "From ledger".into(),
                    last_message: Some("Ledger tail".into()),
                }),
            }),
        )
    }
}

struct Settings;

impl ChatListSettings for Settings {
    fn pinned_chat_ids(&self) -> Vec<String> {
        vec![LOCAL.into()]
    }
    fn normal_chat_ids(&self) -> Vec<String> {
        vec![LOCAL.into(), REMOTE.into()]
    }
    fn archived_chat_ids(&self) -> Vec<String> {
        vec![LOCAL.into()]
    }
    fn chat_name(&self, chat_id: &ChatId) -> Option<String> {
        (chat_id.as_str() == LOCAL).then(|| "  \nIgnored title".into())
    }
}

#[test]
fn terminal_without_a_tracked_start_still_rejects_late_failure() {
    let chat = id(LOCAL);
    let outcomes = ChatActivityOutcomes::new(|_| Some("view".into()));
    let terminal = outcomes.capture_terminal(&chat, "view", "run").unwrap();
    assert!(outcomes.commit(Some(&terminal), ChatRunOutcome::Finished));
    assert!(outcomes.capture_failure(&chat, Some("run")).is_none());
}

#[tokio::test]
async fn initial_list_and_summary_include_script_approvals_after_processing_stops() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = registry(directory.path()).await;
            let index = MetadataIndex::open(
                registry.clone(),
                Rc::new(Transcript::default()),
                Default::default(),
            )
            .await;
            let projector = ChatListProjector::new(ChatListProjectorDeps {
                registry: registry.clone(),
                metadata: index.clone(),
                settings: Rc::new(Settings),
                processing_phase: Rc::new(|_| None),
                has_pending_user_action: Rc::new(|_| false),
                can_reload_from_native_history: Rc::new(|_, _| false),
            });
            let pending = Rc::new(Cell::new(true));
            index.bind_pending_script_approval({
                let pending = pending.clone();
                move |chat| chat.as_str() == REMOTE && pending.get()
            });
            let sessions = registry.snapshot();
            let list = projector.build_many(sessions.iter()).unwrap();
            assert_eq!(
                list[REMOTE].activity_status,
                Some(ChatActivityStatus::PendingUserAction)
            );
            assert_ne!(
                list[LOCAL].activity_status,
                Some(ChatActivityStatus::PendingUserAction)
            );
            let summary = projector.build_summary(&id(REMOTE)).unwrap().unwrap();
            assert_eq!(summary.processing_phase, None);
            assert_eq!(summary.chat.activity_status, list[REMOTE].activity_status);
            pending.set(false);
            assert_ne!(
                projector
                    .build_one(&id(REMOTE))
                    .unwrap()
                    .unwrap()
                    .activity_status,
                Some(ChatActivityStatus::PendingUserAction)
            );
        })
        .await;
}

#[tokio::test]
async fn active_order_tracks_turns_and_input_independently_of_streaming_activity() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = registry(directory.path()).await;
            let clock = Rc::new(ManualClock::new(date_parse(EARLY).unwrap()));
            let index = MetadataIndex::open(
                registry.clone(),
                Rc::new(Transcript::default()),
                MetadataIndexOptions {
                    clock: clock.clone(),
                    ..Default::default()
                },
            )
            .await;
            let chat = id(LOCAL);
            let running = Some(ChatProcessingPhase::Running);
            index.begin_run_attempt(&chat, "first");
            index
                .update_from_appended_messages(&chat, &view(LOCAL), &[assistant(LAST, LATE)], None)
                .unwrap();
            let projector = ChatListProjector::new(ChatListProjectorDeps {
                registry: registry.clone(),
                metadata: index.clone(),
                settings: Rc::new(Settings),
                processing_phase: Rc::new(move |_| running),
                has_pending_user_action: Rc::new(|_| false),
                can_reload_from_native_history: Rc::new(|_, _| false),
            });
            let entry = projector.build_one(&chat).unwrap().unwrap();
            assert_eq!(entry.activity.active_order_at.as_deref(), Some(EARLY));
            assert_eq!(entry.activity.last_activity_at.as_deref(), Some(LATE));
            let wire = serde_json::to_value(&entry).unwrap();
            assert_eq!(
                garcon_contract::chat_list::ChatListEntry::decode(&wire).unwrap(),
                entry.0
            );
            assert_eq!(
                projector.build_many(registry.snapshot().iter()).unwrap()[LOCAL],
                entry
            );

            clock.advance(1000);
            index.record_active_input(&chat);
            let advanced = "2026-07-10T08:00:01.000Z";
            for phase in [
                ChatProcessingPhase::Reconnecting,
                ChatProcessingPhase::Stopping,
            ] {
                assert_eq!(
                    index.active_order_at(&chat, Some(phase)).as_deref(),
                    Some(advanced)
                );
            }
            let terminal = index
                .capture_committed_outcome(&chat, &view(LOCAL), "first")
                .unwrap();
            assert_eq!(
                index.active_order_at(&chat, running).as_deref(),
                Some(advanced)
            );
            assert_eq!(index.active_order_at(&chat, None), None);
            index.begin_run_attempt(&chat, "second");
            index.record_committed_outcome(Some(&terminal), ChatRunOutcome::Finished);
            assert_eq!(index.active_order_at(&chat, running).as_deref(), Some(LATE));
            index.delete_chat_activity(&chat);
            assert_eq!(index.active_order_at(&chat, running), None);
        })
        .await;
}

#[tokio::test]
async fn metadata_and_list_projection_match_bun_bytes_in_both_directions() {
    LocalSet::new()
        .run_until(async {
            let rust_dir = workspace();
            let bun_dir = workspace();
            let original: Opaque = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/metadata-disk-write.json"
            )))
            .unwrap();
            tokio::fs::write(
                bun_dir.path().join("chats.json"),
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/metadata-registry-v6.json"
                )),
            )
            .await
            .unwrap();
            tokio::fs::write(
                bun_dir.path().join("chat-metadata.json"),
                original["file"].as_str().unwrap(),
            )
            .await
            .unwrap();
            let file = |directory: &Path| directory.join("chat-metadata.json");
            let source = Rc::new(Transcript::default());
            let bun_registry = ChatRegistry::open(bun_dir.path()).await.unwrap();
            let read = MetadataIndex::open(
                bun_registry,
                source.clone(),
                MetadataIndexOptions {
                    path: Some(file(bun_dir.path())),
                    ..Default::default()
                },
            )
            .await;
            assert!(read.validated_metadata().iter().next().is_none());
            assert!(read.validated_metadata().get(LOCAL).is_none());
            read.repair().await;
            assert!(
                source.previews.borrow().is_empty(),
                "matching cold previews need no reread"
            );
            assert_eq!(
                serde_json::to_string(
                    &read
                        .validated_metadata()
                        .iter()
                        .collect::<indexmap::IndexMap<_, _>>()
                )
                .unwrap(),
                original["all"].as_str().unwrap()
            );

            let registry = registry(rust_dir.path()).await;
            let native = MetadataIndex::open(
                registry.clone(),
                source.clone(),
                MetadataIndexOptions {
                    path: Some(file(rust_dir.path())),
                    ..Default::default()
                },
            )
            .await;
            native
                .update_from_appended_messages(
                    &id(LOCAL),
                    &view(LOCAL),
                    &[user(FIRST, EARLY), assistant(LAST, LATE)],
                    None,
                )
                .unwrap();
            native.repair().await;
            native.flush().await.unwrap();
            let rust_bytes = tokio::fs::read_to_string(file(rust_dir.path()))
                .await
                .unwrap();
            assert_eq!(rust_bytes, original["file"].as_str().unwrap());
            assert_eq!(
                serde_json::to_string(
                    &native
                        .validated_metadata()
                        .iter()
                        .collect::<indexmap::IndexMap<_, _>>()
                )
                .unwrap(),
                original["all"].as_str().unwrap()
            );
            assert_eq!(*source.previews.borrow(), [id(REMOTE)]);

            let projector = ChatListProjector::new(ChatListProjectorDeps {
                registry: registry.clone(),
                metadata: native,
                settings: Rc::new(Settings),
                processing_phase: Rc::new(|id| {
                    (id.as_str() == LOCAL).then_some(ChatProcessingPhase::Reconnecting)
                }),
                has_pending_user_action: Rc::new(|id| id.as_str() == LOCAL),
                can_reload_from_native_history: Rc::new(|id, _| id.as_str() == REMOTE),
            });
            let summary = projector.build_summary(&id(LOCAL)).unwrap().unwrap();
            assert_eq!(
                serde_json::to_string(&summary).unwrap(),
                original["summary"].as_str().unwrap()
            );
            let sessions = registry.snapshot();
            let list = projector.build_many(sessions.iter()).unwrap();
            for (chat_id, _) in sessions.iter() {
                let (key, entry) = list.get_key_value(chat_id.as_str()).unwrap();
                assert!(std::ptr::eq(*key, chat_id.as_str()));
                assert_eq!(&entry.id, chat_id);
            }
            assert_eq!(
                serde_json::to_string(&list).unwrap(),
                original["list"].as_str().unwrap()
            );
            let single = projector.build_one(&id(LOCAL)).unwrap().unwrap();
            assert_eq!(&single, &list[LOCAL]);
            assert_eq!(single.title, "New Session");
            assert_eq!(single.order_group, ChatOrderGroup::Pinned);
            assert!(single.is_unread);
            assert_eq!(
                single.activity_status,
                Some(ChatActivityStatus::PendingUserAction)
            );
            assert_eq!(list[REMOTE].parent_chat_id.as_ref(), Some(&id(LOCAL)));
            assert!(projector.build_summary(&id(MISSING)).unwrap().is_none());
        })
        .await;
}

#[tokio::test]
async fn paced_replacement_discards_failed_or_obsolete_pages_and_preserves_utf16_cutoffs() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = registry(directory.path()).await;
            let source = Rc::new(Transcript::default());
            let index = MetadataIndex::open(
                registry,
                source.clone(),
                MetadataIndexOptions {
                    clock: Rc::new(ManualClock::new(date_parse(EARLY).unwrap())),
                    ..Default::default()
                },
            )
            .await;
            let chat = id(LOCAL);
            index.add_new_chat_metadata(&chat, "old").unwrap();
            source.replaced.set(true);
            index.invalidate_transcript_view(&chat);
            assert!(index.get_chat_metadata(&chat).is_none());
            let error = index
                .replace_from_transcript_view(
                    &chat,
                    "replacement",
                    stream::iter([
                        Ok(vec![user("would leak partial", EARLY)]),
                        Err(io::Error::other("paged read failed").into()),
                    ]),
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "paged read failed");
            assert!(index.get_chat_metadata(&chat).is_none());
            index
                .replace_from_transcript_view(
                    &chat,
                    &view(LOCAL),
                    stream::iter([Ok(vec![user("obsolete", LATE)])]),
                )
                .await
                .unwrap();
            assert!(index.get_chat_metadata(&chat).is_none());
            let content = format!("{}\u{1f603}tail", "a".repeat(4095));
            let last = format!("{}\u{1f603}tail", "z".repeat(511));
            index
                .replace_from_transcript_view(
                    &chat,
                    "replacement",
                    stream::iter([
                        Ok(vec![assistant("before first user", LATE)]),
                        Ok(vec![user(&content, EARLY), assistant(&last, EARLY)]),
                    ]),
                )
                .await
                .unwrap();
            let preview = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(preview.created_at.as_deref(), Some(EARLY));
            assert_eq!(preview.last_activity.as_deref(), Some(LATE));
            assert_eq!(
                preview.first_message,
                format!("{}\u{2026}", "a".repeat(4095))
            );
            assert_eq!(preview.last_message, format!("{}\u{2026}", "z".repeat(511)));
            index
                .replace_from_transcript_view(&chat, "replacement", stream::empty())
                .await
                .unwrap();
            assert_eq!(index.get_chat_metadata(&chat).unwrap().first_message, "");
        })
        .await;
}

struct ClearPreviewFixture {
    registry: Rc<ChatRegistry>,
    ledger: Rc<TranscriptLedgerStore>,
    source: Rc<LedgerMetadataSource>,
    path: PathBuf,
    previous: TranscriptViewId,
}

impl ClearPreviewFixture {
    async fn new(root: &Path) -> Self {
        let registry = registry(root).await;
        let ledger = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.join("ledger").to_str().unwrap(),
                Default::default(),
            )
            .unwrap(),
        );
        ledger.register_chat_key(REMOTE).unwrap();
        let previous = transcript_view_id(&view(LOCAL)).unwrap();
        ledger
            .seed_view_for_test(
                LOCAL,
                InitializeViewInput {
                    view_id: Some(previous.clone()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
        let source = Rc::new(LedgerMetadataSource::new(ledger.clone()));
        Self {
            registry,
            ledger,
            source,
            path: root.join("chat-metadata.json"),
            previous,
        }
    }

    async fn open_index(&self) -> Rc<MetadataIndex> {
        MetadataIndex::open(
            self.registry.clone(),
            self.source.clone(),
            MetadataIndexOptions {
                path: Some(self.path.clone()),
                clock: Rc::new(ManualClock::new(date_parse(EARLY).unwrap())),
                ..Default::default()
            },
        )
        .await
    }

    async fn replace_with_empty_view(&self) -> TranscriptViewId {
        let target = transcript_view_id("cleared-preview").unwrap();
        let view = self
            .ledger
            .replace_view_for_test(
                LOCAL,
                StageViewInput {
                    view_id: target.clone(),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
        assert_ne!(view.view_id, self.previous);
        view.view_id
    }

    async fn append_to_ledger(&self, view: &TranscriptViewId, message: ChatMessage) {
        let draft = LedgerRowDraft {
            at: LATE.into(),
            provider_meta: None,
            data: LedgerRowData::ProviderRow { message },
        };
        self.ledger
            .with_pin_for_test(LOCAL, |pinned| pinned.append(LOCAL, view, &[draft]))
            .await
            .unwrap();
    }

    async fn append(
        &self,
        index: &Rc<MetadataIndex>,
        view: &TranscriptViewId,
        message: ChatMessage,
    ) {
        self.append_to_ledger(view, message.clone()).await;
        index
            .update_from_appended_messages(&id(LOCAL), view.as_str(), &[message], None)
            .unwrap();
    }
}

#[tokio::test]
async fn derives_post_clear_previews_from_the_first_new_input_across_restart() {
    LocalSet::new()
        .run_until(async {
            for content in ["Synthetic first new prompt", "New Session"] {
                let root = workspace();
                let f = ClearPreviewFixture::new(root.path()).await;
                let chat = id(LOCAL);
                let before = f.open_index().await;
                before
                    .add_new_chat_metadata(&chat, "Synthetic previous prompt")
                    .unwrap();
                let replacement = f.replace_with_empty_view().await;
                before.invalidate_transcript_view(&chat);
                {
                    let _pin = f.ledger.pin_chat_for_test(LOCAL).await.unwrap();
                    f.source
                        .replace_metadata(&before, &chat, replacement.as_str())
                        .await
                        .unwrap();
                }
                let cleared = before.get_chat_metadata(&chat).unwrap();
                assert_eq!(
                    resolve_chat_title(None, Some(&cleared.first_message)),
                    "New Session"
                );
                before.flush().await.unwrap();
                before.close().await;

                let after = f.open_index().await;
                after.repair().await;
                assert_eq!(after.get_chat_metadata(&chat).unwrap().first_message, "");
                f.append(
                    &after,
                    &replacement,
                    assistant("Synthetic continuation", LATE),
                )
                .await;
                f.append(&after, &replacement, user(content, LATE)).await;
                f.append(&after, &replacement, user("Synthetic later input", LATE))
                    .await;
                let updated = after.get_chat_metadata(&chat).unwrap();
                assert_eq!(updated.first_message, content);
                assert_eq!(
                    resolve_chat_title(None, Some(&updated.first_message)),
                    content
                );
                after.flush().await.unwrap();
                after.close().await;

                let restarted = f.open_index().await;
                restarted.repair().await;
                let persisted = restarted.get_chat_metadata(&chat).unwrap();
                assert_eq!(
                    persisted.transcript_view_id.as_deref(),
                    Some(replacement.as_str())
                );
                assert_eq!(persisted.first_message, content);
                assert_eq!(persisted.last_message, "Synthetic later input");
                restarted.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn reconstructs_the_first_post_clear_input_with_a_live_append_before_or_after_repair() {
    LocalSet::new()
        .run_until(async {
            for repair_first in [false, true] {
                let root = workspace();
                let f = ClearPreviewFixture::new(root.path()).await;
                let chat = id(LOCAL);
                let before = f.open_index().await;
                let replacement = f.replace_with_empty_view().await;
                {
                    let _pin = f.ledger.pin_chat_for_test(LOCAL).await.unwrap();
                    f.source
                        .replace_metadata(&before, &chat, replacement.as_str())
                        .await
                        .unwrap();
                }
                before.flush().await.unwrap();
                before.close().await;

                let content = "Synthetic first input";
                f.append_to_ledger(&replacement, user(content, LATE)).await;
                let restarted = f.open_index().await;
                if repair_first {
                    restarted.repair().await;
                }
                f.append(
                    &restarted,
                    &replacement,
                    assistant("Synthetic continuation", LATE),
                )
                .await;
                f.append(
                    &restarted,
                    &replacement,
                    user("Synthetic later input", LATE),
                )
                .await;
                restarted.repair().await;
                let live = restarted.get_chat_metadata(&chat).unwrap();
                assert_eq!(live.first_message, content);
                assert_eq!(live.last_message, "Synthetic later input");
                assert_eq!(resolve_chat_title(None, Some(&live.first_message)), content);
                restarted.flush().await.unwrap();
                restarted.close().await;
                let reopened = f.open_index().await;
                reopened.repair().await;
                let repaired = reopened.get_chat_metadata(&chat).unwrap();
                assert_eq!(repaired.first_message, live.first_message);
                assert_eq!(repaired.last_message, live.last_message);
                reopened.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_persisted_previews_from_a_cleared_view_before_startup_repair_or_later_appends() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let f = ClearPreviewFixture::new(root.path()).await;
            let chat = id(LOCAL);
            let before = f.open_index().await;
            before
                .add_new_chat_metadata(&chat, "Synthetic cleared preview")
                .unwrap();
            before.flush().await.unwrap();
            before.close().await;
            let persisted = std::fs::read(&f.path).unwrap();
            let replacement = f.replace_with_empty_view().await;
            assert_eq!(std::fs::read(&f.path).unwrap(), persisted);

            let restarted = f.open_index().await;
            assert!(restarted.get_chat_metadata(&chat).is_none());
            restarted.repair().await;
            let cleared = restarted.get_chat_metadata(&chat).unwrap();
            assert_eq!(cleared.first_message, "");
            assert_eq!(cleared.last_message, "");
            assert_eq!(
                cleared.transcript_view_id.as_deref(),
                Some(replacement.as_str())
            );
            restarted
                .update_from_appended_messages(
                    &chat,
                    f.previous.as_str(),
                    &[user("Synthetic retired append", LATE)],
                    None,
                )
                .unwrap();
            assert_eq!(restarted.get_chat_metadata(&chat).unwrap(), cleared);
            f.append(&restarted, &replacement, user("Synthetic new prompt", LATE))
                .await;
            let live = restarted.get_chat_metadata(&chat).unwrap();
            assert_eq!(live.first_message, "Synthetic new prompt");
            assert_eq!(live.last_message, "Synthetic new prompt");
            restarted.flush().await.unwrap();
            restarted.close().await;
            let reopened = f.open_index().await;
            reopened.repair().await;
            assert_eq!(reopened.get_chat_metadata(&chat).unwrap(), live);
            reopened.close().await;
        })
        .await;
}

struct OutcomeGate {
    channels: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

#[async_trait(?Send)]
impl MetadataOutcomeReader for OutcomeGate {
    async fn read_run_outcome(
        &self,
        _chat_id: &ChatId,
        _transcript_view_id: &str,
    ) -> Result<Option<ChatRunOutcome>, BoxError> {
        let channels = self.channels.borrow_mut().take();
        if let Some((entered, proceed)) = channels {
            entered.send(()).unwrap();
            proceed.await.unwrap();
        }
        Ok(Some(ChatRunOutcome::Finished))
    }
}

fn commit_run_outcome(index: &MetadataIndex, chat: &ChatId, run: &str, outcome: ChatRunOutcome) {
    index.begin_run_attempt(chat, run);
    let attempt = index.capture_committed_outcome(chat, &view(chat.as_str()), run);
    assert!(index.record_committed_outcome(attempt.as_ref(), outcome));
}

#[tokio::test]
async fn serves_run_outcomes_from_memory_through_transcript_unavailability() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let registry = registry(root.path()).await;
            let source = Rc::new(Transcript::default());
            let index = MetadataIndex::open(registry, source.clone(), Default::default()).await;
            let chat = id(LOCAL);
            let before = source.view_reads.get();
            assert_eq!(index.get_run_outcome(&chat), None);
            assert_eq!(source.view_reads.get(), before);

            commit_run_outcome(&index, &chat, "committed", ChatRunOutcome::Finished);
            let reads = source.view_reads.get();
            source.unavailable.set(true);
            assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Finished));
            index.invalidate_transcript_view(&chat);
            assert_eq!(index.get_run_outcome(&chat), None);
            assert_eq!(source.view_reads.get(), reads);
            index.close().await;
        })
        .await;
}

#[tokio::test]
async fn retains_a_completed_result_through_output_until_new_input_is_accepted() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let registry = registry(root.path()).await;
            let index =
                MetadataIndex::open(registry, Rc::new(Transcript::default()), Default::default())
                    .await;
            let chat = id(LOCAL);
            commit_run_outcome(&index, &chat, "committed", ChatRunOutcome::Finished);
            index
                .update_from_appended_messages(
                    &chat,
                    &view(LOCAL),
                    &[assistant("Synthetic late output", LATE)],
                    None,
                )
                .unwrap();
            assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Finished));

            index.clear_run_outcome(&chat, None);
            assert_eq!(index.get_run_outcome(&chat), None);
            let stale = index.capture_committed_outcome(&chat, "old-view", "committed");
            assert!(!index.record_committed_outcome(stale.as_ref(), ChatRunOutcome::Failed));
            assert_eq!(index.get_run_outcome(&chat), None);
            index.close().await;
        })
        .await;
}

#[tokio::test]
async fn retains_a_pre_run_failure_before_startup_repair_validates_a_cold_preview() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let registry = registry(root.path()).await;
            let path = root.path().join("chat-metadata.json");
            let source = Rc::new(Transcript::default());
            let open_options = || MetadataIndexOptions {
                path: Some(path.clone()),
                outcome_reader: Some(Rc::new(OutcomeGate {
                    channels: RefCell::default(),
                })),
                ..Default::default()
            };
            let chat = id(REMOTE);
            let before =
                MetadataIndex::open(registry.clone(), source.clone(), open_options()).await;
            before
                .add_new_chat_metadata(&chat, "Synthetic cold input")
                .unwrap();
            before.flush().await.unwrap();
            before.close().await;

            let index = MetadataIndex::open(registry, source, open_options()).await;
            assert!(index.get_chat_metadata(&chat).is_none());
            assert!(
                index.record_failed_attempt(
                    index
                        .capture_failure_attempt(&chat, Some("pre-run"))
                        .as_ref()
                )
            );
            assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Failed));
            index.repair().await;
            assert!(index.get_chat_metadata(&chat).is_some());
            assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Failed));

            index.clear_run_outcome(&chat, None);
            index.repair().await;
            assert_eq!(index.get_run_outcome(&chat), None);
            index.close().await;
            index.flush().await.unwrap();
        })
        .await;
}

struct LedgerOutcomeReader(Rc<TranscriptLedgerStore>);

#[async_trait(?Send)]
impl MetadataOutcomeReader for LedgerOutcomeReader {
    async fn read_run_outcome(
        &self,
        chat: &ChatId,
        view: &str,
    ) -> Result<Option<ChatRunOutcome>, BoxError> {
        let key = self.0.capture_chat_key(chat)?;
        let Some(_pin) = self.0.probe_existing_pinned(&key).await? else {
            return Ok(None);
        };
        self.0
            .last_run_outcome(chat, &transcript_view_id(view)?)
            .await
    }
}

#[tokio::test]
async fn reconstructs_run_outcomes_from_the_ledger_not_the_persisted_preview() {
    LocalSet::new()
        .run_until(async {
            for later_attempt in [false, true] {
                let root = workspace();
                let fixture = ClearPreviewFixture::new(root.path()).await;
                let chat = id(LOCAL);
                let index = fixture.open_index().await;
                fixture
                    .append(
                        &index,
                        &fixture.previous,
                        user("Synthetic accepted input", EARLY),
                    )
                    .await;
                let terminal = LedgerRowDraft {
                    at: LATE.into(),
                    provider_meta: None,
                    data: LedgerRowData::RunEnded {
                        outcome: RunOutcome::Finished,
                        origin: RunOrigin::Provider,
                        error: None,
                    },
                };
                fixture
                    .ledger
                    .with_pin_for_test(&chat, |pinned| {
                        pinned.append(&chat, &fixture.previous, &[terminal])
                    })
                    .await
                    .unwrap();
                commit_run_outcome(&index, &chat, "committed-run", ChatRunOutcome::Finished);
                assert!(
                    !index.record_failed_attempt(
                        index
                            .capture_failure_attempt(&chat, Some("committed-run"))
                            .as_ref()
                    )
                );
                assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Finished));
                if later_attempt {
                    index.begin_run_attempt(&chat, "later-attempt");
                    assert!(
                        index.record_failed_attempt(
                            index
                                .capture_failure_attempt(&chat, Some("later-attempt"))
                                .as_ref()
                        )
                    );
                    assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Failed));
                }

                index.flush().await.unwrap();
                index.close().await;
                let bytes = tokio::fs::read(&fixture.path).await.unwrap();
                let snapshot: serde_json::Value = garcon_js::json::from_slice(&bytes).unwrap();
                let cached = snapshot["chats"][LOCAL].as_object().unwrap();
                assert!(cached.contains_key("firstMessage"));
                assert!(!cached.contains_key("lastRunOutcome"));

                let reopened = MetadataIndex::open(
                    fixture.registry.clone(),
                    fixture.source.clone(),
                    MetadataIndexOptions {
                        path: Some(fixture.path.clone()),
                        outcome_reader: Some(Rc::new(LedgerOutcomeReader(fixture.ledger.clone()))),
                        ..Default::default()
                    },
                )
                .await;
                assert_eq!(reopened.get_run_outcome(&chat), None);
                reopened.repair().await;
                assert_eq!(
                    reopened.get_run_outcome(&chat),
                    Some(ChatRunOutcome::Finished)
                );
                reopened.close().await;
                reopened.flush().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn slow_outcome_repair_neither_delays_other_previews_nor_overwrites_a_live_failure() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = registry(directory.path()).await;
            let source = Rc::new(Transcript::default());
            let (entered, at_read) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            let index = MetadataIndex::open(
                registry.clone(),
                source.clone(),
                MetadataIndexOptions {
                    outcome_reader: Some(Rc::new(OutcomeGate {
                        channels: RefCell::new(Some((entered, proceed))),
                    })),
                    ..Default::default()
                },
            )
            .await;
            let task_index = index.clone();
            let repair = tokio::task::spawn_local(async move { task_index.repair().await });
            at_read.await.unwrap();
            let chat = id(LOCAL);
            assert!(index.get_chat_metadata(&chat).is_none());
            assert!(index.get_chat_metadata(&id(REMOTE)).is_some());
            index.begin_run_attempt(&chat, "live");
            assert!(index.record_failed_attempt(
                index.capture_failure_attempt(&chat, Some("live")).as_ref()
            ));
            release.send(()).unwrap();
            repair.await.unwrap();
            assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Failed));
            assert_eq!(
                index.get_run_outcome(&id(REMOTE)),
                Some(ChatRunOutcome::Finished)
            );
            source.unavailable.set(true);
            assert!(index.capture_failure_attempt(&chat, Some("live")).is_none());
            assert_eq!(index.get_run_outcome(&chat), Some(ChatRunOutcome::Failed));
            registry
                .remove_chat(REMOTE, ChatRemovalReason::UserDeletion)
                .unwrap();
            assert!(index.get_chat_metadata(&id(REMOTE)).is_none());
            assert!(index.get_run_outcome(&id(REMOTE)).is_none());
            index.close().await;
        })
        .await;
}

const REPAIR_FAULT: &str = "metadata.test.outcome_reader";

struct PanickingOutcome {
    gate: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

#[async_trait(?Send)]
impl MetadataOutcomeReader for PanickingOutcome {
    async fn read_run_outcome(
        &self,
        _chat_id: &ChatId,
        _transcript_view_id: &str,
    ) -> Result<Option<ChatRunOutcome>, BoxError> {
        let gate = self.gate.borrow_mut().take();
        if let Some((entered, proceed)) = gate {
            entered.send(()).unwrap();
            proceed.await.unwrap();
            test_fault::maybe_panic(REPAIR_FAULT);
        }
        Ok(Some(ChatRunOutcome::Finished))
    }
}

async fn panicking_repair_index(
    root: &Path,
) -> (
    Rc<MetadataIndex>,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
    Rc<RecordingLogger>,
) {
    let (entered, at_read) = oneshot::channel();
    let (release, proceed) = oneshot::channel();
    let reports = Rc::new(RecordingLogger::default());
    let index = MetadataIndex::open(
        registry(root).await,
        Rc::new(Transcript::default()),
        MetadataIndexOptions {
            outcome_reader: Some(Rc::new(PanickingOutcome {
                gate: RefCell::new(Some((entered, proceed))),
            })),
            repair_logger: reports.clone(),
            ..Default::default()
        },
    )
    .await;
    (index, at_read, release, reports)
}

#[tokio::test]
async fn a_panicked_repair_releases_coalesced_waiters_and_close() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let (index, at_read, release, reports) = panicking_repair_index(root.path()).await;
            let _fault = test_fault::arm_once(REPAIR_FAULT);
            let first = tokio::task::spawn_local({
                let index = index.clone();
                async move { index.repair().await }
            });
            at_read.await.unwrap();
            let second = index.repair();
            let closing = index.close();
            futures::pin_mut!(second, closing);
            assert!(futures::poll!(&mut second).is_pending());
            assert!(futures::poll!(&mut closing).is_pending());
            release.send(()).unwrap();
            let wait = std::time::Duration::from_secs(5);
            let (first, (), ()) =
                tokio::time::timeout(wait, async { tokio::join!(first, second, closing) })
                    .await
                    .unwrap();
            first.unwrap();
            tokio::time::timeout(wait, index.close()).await.unwrap();
            let reports = reports.messages(LogLevel::Error);
            assert_eq!(reports.len(), 1);
            let (message, fields) = reports[0].split_once(" {").unwrap();
            assert_eq!(message, "metadata: repair stopped");
            let fields: serde_json::Value =
                garcon_js::json::from_str(&format!("{{{fields}")).unwrap();
            assert_eq!(
                fields["error"],
                "metadata.repair panicked: test fault at metadata.test.outcome_reader"
            );
        })
        .await;
}

#[tokio::test]
async fn a_dropped_repair_task_releases_close() {
    let root = workspace();
    let tasks = LocalSet::new();
    let (index, _release) = tasks
        .run_until(async {
            let (index, at_read, release, _) = panicking_repair_index(root.path()).await;
            tokio::task::spawn_local({
                let index = index.clone();
                async move { index.repair().await }
            });
            at_read.await.unwrap();
            (index, release)
        })
        .await;
    let closing = index.close();
    futures::pin_mut!(closing);
    assert!(futures::poll!(&mut closing).is_pending());
    drop(tasks);
    tokio::time::timeout(std::time::Duration::from_secs(5), closing)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_repair_after_a_panicked_repair_restores_outcomes() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let (index, at_read, release, _) = panicking_repair_index(root.path()).await;
            let _fault = test_fault::arm_once(REPAIR_FAULT);
            let first = tokio::task::spawn_local({
                let index = index.clone();
                async move { index.repair().await }
            });
            at_read.await.unwrap();
            release.send(()).unwrap();
            first.await.unwrap();
            assert_eq!(index.get_run_outcome(&id(LOCAL)), None);
            assert_eq!(index.get_run_outcome(&id(REMOTE)), None);

            index.repair().await;
            assert_eq!(
                index.get_run_outcome(&id(LOCAL)),
                Some(ChatRunOutcome::Finished)
            );
            assert_eq!(
                index.get_run_outcome(&id(REMOTE)),
                Some(ChatRunOutcome::Finished)
            );
            index.close().await;
        })
        .await;
}

#[derive(Clone, Copy)]
enum Fault {
    Rename,
    DirectorySync,
}

#[derive(Default)]
struct FileFault(Cell<Option<Fault>>);

#[async_trait(?Send)]
impl MetadataWriter for FileFault {
    async fn write(&self, path: &Path, snapshot: &MetadataSnapshot) -> Result<(), BoxError> {
        let fault = self.0.take();
        if matches!(fault, Some(Fault::Rename)) {
            return Err(io::Error::other("refused rename").into());
        }
        JsonFileStore::default().write(path, snapshot).await?;
        if matches!(fault, Some(Fault::DirectorySync)) {
            return Err(io::Error::other("directory sync unconfirmed").into());
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_live_assistant_progress_update_becomes_the_preview_like_assistant_text() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = registry(directory.path()).await;
            let index = MetadataIndex::open(
                registry,
                Rc::new(Transcript::default()),
                MetadataIndexOptions::default(),
            )
            .await;
            let chat = id(LOCAL);
            index
                .update_from_appended_messages(&chat, &view(LOCAL), &[user("initial", EARLY)], None)
                .unwrap();
            index
                .update_from_appended_messages(
                    &chat,
                    &view(LOCAL),
                    &[progress("Synthetic progress note", LATE)],
                    None,
                )
                .unwrap();
            let metadata = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(metadata.first_message, "initial");
            assert_eq!(metadata.last_message, "Synthetic progress note");
            assert_eq!(metadata.last_activity.as_deref(), Some(LATE));
        })
        .await;
}

#[tokio::test]
async fn metadata_save_failures_do_not_certify_a_write_or_discard_the_live_preview() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = registry(directory.path()).await;
            let writer = Rc::new(FileFault::default());
            let path = directory.path().join("chat-metadata.json");
            let index = MetadataIndex::open(
                registry,
                Rc::new(Transcript::default()),
                MetadataIndexOptions {
                    path: Some(path.clone()),
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await;
            let chat = id(LOCAL);
            index
                .update_from_appended_messages(&chat, &view(LOCAL), &[user("initial", EARLY)], None)
                .unwrap();
            index.flush().await.unwrap();
            let initial = tokio::fs::read(&path).await.unwrap();
            index
                .update_from_appended_messages(&chat, &view(LOCAL), &[assistant("new", LATE)], None)
                .unwrap();
            writer.0.set(Some(Fault::Rename));
            assert_eq!(
                index.flush().await.unwrap_err().to_string(),
                "refused rename"
            );
            assert_eq!(tokio::fs::read(&path).await.unwrap(), initial);
            assert_eq!(index.get_chat_metadata(&chat).unwrap().last_message, "new");
            writer.0.set(Some(Fault::DirectorySync));
            assert_eq!(
                index.flush().await.unwrap_err().to_string(),
                "directory sync unconfirmed"
            );
            let installed = tokio::fs::read(&path).await.unwrap();
            assert_ne!(installed, initial);
            index.flush().await.unwrap();
            assert_eq!(tokio::fs::read(&path).await.unwrap(), installed);
        })
        .await;
}

#[test]
fn terminal_authority_survives_clear_and_fences_late_failure_and_ledger_repair() {
    let chat = id(LOCAL);
    for outcome in [
        ChatRunOutcome::Finished,
        ChatRunOutcome::Failed,
        ChatRunOutcome::Interrupted,
    ] {
        for publish_before_clear in [false, true] {
            let outcomes = ChatActivityOutcomes::new(|_| Some("view".into()));
            let repair = outcomes.capture_repair(&chat).unwrap();
            outcomes.begin(&chat, "run");
            let failure = outcomes.capture_failure(&chat, Some("run")).unwrap();
            let terminal = outcomes.capture_terminal(&chat, "view", "run").unwrap();
            assert!(!outcomes.restore(&repair, Some(ChatRunOutcome::Failed)));
            assert!(!outcomes.fail(Some(&failure)));
            if publish_before_clear {
                assert!(outcomes.commit(Some(&terminal), outcome));
            }
            outcomes.clear(&chat, Some("run"));
            assert!(!outcomes.commit(Some(&terminal), outcome));
            assert!(outcomes.capture_failure(&chat, Some("run")).is_none());
            assert_eq!(outcomes.get(&chat), None);
        }
    }
}

#[test]
fn replacement_retires_runs_and_late_publication_cannot_replace_the_successor() {
    let chat = id(LOCAL);
    let view = Rc::new(RefCell::new(None));
    let source = view.clone();
    let outcomes = ChatActivityOutcomes::new(move |_| source.borrow().clone());
    outcomes.begin(&chat, "not-adopted");
    outcomes.invalidate_view(&chat);
    view.replace(Some("view-1".into()));
    assert!(
        outcomes
            .capture_failure(&chat, Some("not-adopted"))
            .is_none()
    );
    outcomes.begin(&chat, "first");
    outcomes.clear(&chat, None);
    assert!(outcomes.fail(outcomes.capture_failure(&chat, Some("first")).as_ref()));
    let original = outcomes.capture_terminal(&chat, "view-1", "first").unwrap();
    view.replace(Some("view-2".into()));
    outcomes.invalidate_view(&chat);
    outcomes.begin(&chat, "first");
    assert!(
        outcomes
            .capture_terminal(&chat, "view-2", "first")
            .is_none()
    );
    outcomes.begin(&chat, "second");
    let successor = outcomes
        .capture_terminal(&chat, "view-2", "second")
        .unwrap();
    assert!(outcomes.commit(Some(&successor), ChatRunOutcome::Finished));
    assert!(!outcomes.commit(Some(&original), ChatRunOutcome::Failed));
    assert!(outcomes.capture_failure(&chat, Some("first")).is_none());
    assert_eq!(outcomes.get(&chat), Some(ChatRunOutcome::Finished));
    outcomes.delete(&chat);
    assert!(!outcomes.commit(Some(&successor), ChatRunOutcome::Finished));
    assert!(outcomes.fail(outcomes.capture_failure(&chat, Some("new")).as_ref()));
}

struct ReentrantNames(Rc<dyn Fn()>);

impl ChatListSettings for ReentrantNames {
    fn pinned_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn normal_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn archived_chat_ids(&self) -> Vec<String> {
        vec![]
    }
    fn chat_name(&self, _: &ChatId) -> Option<String> {
        (self.0)();
        None
    }
}

#[tokio::test]
async fn projection_keeps_one_capture_through_reentrant_writes_from_each_callback() {
    LocalSet::new()
        .run_until(async {
            for hook in ["name", "phase", "pending", "capability"] {
                let dir = workspace();
                let registry = registry(dir.path()).await;
                let metadata = MetadataIndex::open(
                    registry.clone(),
                    Rc::new(Transcript::default()),
                    MetadataIndexOptions::default(),
                )
                .await;
                let remote = id(REMOTE);
                metadata.add_new_chat_metadata(&remote, "original").unwrap();
                let fired = Rc::new(Cell::new(false));
                let callback = |name| {
                    let fired = fired.clone();
                    let registry = registry.clone();
                    let metadata = metadata.clone();
                    let remote = remote.clone();
                    Rc::new(move || {
                        if name != hook || fired.replace(true) {
                            return;
                        }
                        registry
                            .update_chat(
                                REMOTE,
                                ChatRegistryPatch {
                                    tags: Some(vec!["changed".into()]),
                                    ..Default::default()
                                },
                            )
                            .unwrap()
                            .unwrap();
                        metadata.invalidate_transcript_view(&remote);
                        assert!(metadata.get_chat_metadata(&remote).is_none());
                        assert!(metadata.validated_metadata().get(REMOTE).is_none());
                        let current = registry.snapshot();
                        let nested = ChatListProjector::new(ChatListProjectorDeps {
                            registry: registry.clone(),
                            metadata: metadata.clone(),
                            settings: Rc::new(Settings),
                            processing_phase: Rc::new(|_| None),
                            has_pending_user_action: Rc::new(|_| false),
                            can_reload_from_native_history: Rc::new(|_, _| false),
                        })
                        .build_many(current.iter())
                        .unwrap();
                        assert_eq!(nested[REMOTE].tags, ["changed"]);
                        assert_ne!(
                            nested[REMOTE].preview.first_message.as_deref(),
                            Some("original")
                        );
                    })
                };
                let phase = callback("phase");
                let pending = callback("pending");
                let capability = callback("capability");
                let projector = ChatListProjector::new(ChatListProjectorDeps {
                    registry: registry.clone(),
                    metadata: metadata.clone(),
                    settings: Rc::new(ReentrantNames(callback("name"))),
                    processing_phase: Rc::new(move |_| {
                        phase();
                        None
                    }),
                    has_pending_user_action: Rc::new(move |_| {
                        pending();
                        false
                    }),
                    can_reload_from_native_history: Rc::new(move |_, _| {
                        capability();
                        false
                    }),
                });
                let initial = registry.snapshot();
                let outer = projector.build_many(initial.iter()).unwrap();
                assert!(fired.get(), "{hook}");
                assert_eq!(outer[REMOTE].tags, ["review", "work"]);
                assert_eq!(
                    outer[REMOTE].preview.first_message.as_deref(),
                    Some("original")
                );
                let next = projector.build_one(&remote).unwrap().unwrap();
                assert_eq!(next.tags, ["changed"]);
                assert_ne!(next.preview.first_message.as_deref(), Some("original"));
            }
        })
        .await;
}
