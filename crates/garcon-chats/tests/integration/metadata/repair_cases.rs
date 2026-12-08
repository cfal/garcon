use std::time::Duration;

use garcon_cases::child_test::run_child_test;
use garcon_chats::{
    carryover::segments::carry_over_revision,
    metadata_store::{ChatMetadataIdentity, MetadataSource},
};
use garcon_contract::chat_types::ToolUseChatMessage;
use serde_json::Value;
use tokio::time::timeout;

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const COLD_FIRST: &str = "Synthetic first input";
const COLD_LAST: &str = "Synthetic later content";
const OWNER: &str = "fixture-epoch";

#[derive(Clone, Copy, Default)]
enum Read {
    #[default]
    Ready,
    Unavailable,
    Failed,
}

#[derive(Default)]
struct Repairs {
    view_reads: RefCell<Vec<String>>,
    previews: RefCell<Vec<String>>,
    read: Cell<Read>,
    absent_view: Cell<bool>,
    next_view: Cell<bool>,
    failed_chat: Cell<bool>,
    first_read: Cell<Option<oneshot::Sender<()>>>,
    first_view: Cell<Option<oneshot::Sender<()>>>,
}

impl MetadataTranscriptSource for Repairs {
    fn existing_view_id(&self, id: &ChatId) -> Result<Option<String>, BoxError> {
        self.view_reads.borrow_mut().push(id.to_string());
        if let Some(entered) = self.first_view.take() {
            entered.send(()).unwrap();
        }
        Ok((!self.absent_view.get()).then(|| {
            if self.next_view.get() {
                "replacement".into()
            } else {
                view(id)
            }
        }))
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        id: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, BoxError> {
        self.previews.borrow_mut().push(id.to_string());
        if let Some(entered) = self.first_read.take() {
            entered.send(()).unwrap();
        }
        match self.read.get() {
            Read::Unavailable => Ok(None),
            Read::Failed => Err("Synthetic ledger failure".into()),
            Read::Ready if self.failed_chat.get() && id.as_str() == LOCAL => {
                Err("Synthetic isolated ledger failure".into())
            }
            Read::Ready => Ok(Some(ExistingTranscriptPreview {
                preview: Some(AgentPreviewMetadata {
                    created_at: Some(EARLY.into()),
                    last_activity: Some(LATE.into()),
                    first_message: COLD_FIRST.into(),
                    last_message: Some(COLD_LAST.into()),
                }),
            })),
        }
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    source: Rc<Repairs>,
    path: PathBuf,
}

impl Fixture {
    async fn open() -> Self {
        let root = workspace();
        let registry = registry(root.path()).await;
        let path = root.path().join("chat-metadata.json");
        Self {
            _root: root,
            registry,
            source: Rc::default(),
            path,
        }
    }

    async fn seed(&self, chats: Value) {
        tokio::fs::write(
            &self.path,
            serde_json::to_vec(&json!({"version": 1, "chats": chats})).unwrap(),
        )
        .await
        .unwrap();
    }

    async fn index(&self) -> Rc<MetadataIndex> {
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

    async fn saved(&self) -> Value {
        garcon_js::json::from_slice(&tokio::fs::read(&self.path).await.unwrap()).unwrap()
    }

    fn on_first_read(&self) -> oneshot::Receiver<()> {
        let (read, entered) = oneshot::channel();
        self.source.first_read.set(Some(read));
        entered
    }
}

fn identity(owner: &str) -> ChatMetadataIdentity {
    ChatMetadataIdentity {
        agent_ownership_epoch: owner.into(),
        carry_over_revision: carry_over_revision(&[], None),
    }
}

fn persisted(chat: &str, first: &str, last: &str, owner: &str) -> Value {
    json!({
        "transcriptViewId": view(chat), "firstMessage": first, "lastMessage": last,
        "createdAt": EARLY, "lastActivity": LATE, "source": "live", "identity": identity(owner),
    })
}

async fn close(index: &Rc<MetadataIndex>) {
    index.close().await;
    index.flush().await.unwrap();
}

#[tokio::test]
async fn retains_cold_first_message_repair_through_live_appends() {
    LocalSet::new()
        .run_until(async {
            for initial in [Read::Unavailable, Read::Failed] {
                let f = Fixture::open().await;
                f.seed(json!({LOCAL: persisted(LOCAL, "", "", OWNER)}))
                    .await;
                f.source.read.set(initial);
                let index = f.index().await;
                let chat = id(LOCAL);
                for message in [assistant(COLD_LAST, LATE), user(COLD_LAST, LATE)] {
                    index
                        .update_from_appended_messages(&chat, &view(LOCAL), &[message], None)
                        .unwrap();
                }
                assert!(index.get_chat_metadata(&chat).is_none());
                index.flush().await.unwrap();
                assert_eq!(f.saved().await["chats"][LOCAL]["firstMessage"], "");
                f.source.read.set(Read::Ready);
                index.repair().await;
                let repaired = index.get_chat_metadata(&chat).unwrap();
                assert_eq!(
                    (
                        repaired.first_message.as_str(),
                        repaired.last_message.as_str()
                    ),
                    (COLD_FIRST, COLD_LAST)
                );
                close(&index).await;
            }
        })
        .await;
}

#[tokio::test]
async fn validates_cold_entries_without_a_preview_read_and_serves_only_memory_afterward() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let entries =
                [LOCAL, REMOTE].map(|chat| (chat, persisted(chat, COLD_FIRST, COLD_LAST, OWNER)));
            f.seed(Value::Object(
                entries
                    .into_iter()
                    .map(|(chat, value)| (chat.into(), value))
                    .collect(),
            ))
            .await;
            f.source.read.set(Read::Failed);
            let index = f.index().await;
            assert!(index.list_all_chat_metadata().is_empty());
            assert!(f.source.view_reads.borrow().is_empty());
            assert!(index.get_chat_metadata(&id(LOCAL)).is_none());
            index.repair().await;
            assert_eq!(*f.source.view_reads.borrow(), [LOCAL, REMOTE]);
            assert!(f.source.previews.borrow().is_empty());
            for _ in 0..3 {
                assert_eq!(index.list_all_chat_metadata().len(), 2);
                assert_eq!(
                    index.get_chat_metadata(&id(LOCAL)).unwrap().last_message,
                    COLD_LAST
                );
            }
            index.invalidate_transcript_view(&id(LOCAL));
            assert!(index.get_chat_metadata(&id(LOCAL)).is_none());
            assert_eq!(index.list_all_chat_metadata().len(), 1);
            assert_eq!(*f.source.view_reads.borrow(), [LOCAL, REMOTE]);
            close(&index).await;
        })
        .await;
}

#[tokio::test]
async fn defers_unavailable_previews_without_certifying_or_rewriting_the_old_entry() {
    LocalSet::new().run_until(async {
        for unadopted in [false, true] {
            let f = Fixture::open().await;
            f.seed(json!({LOCAL: persisted(LOCAL, "Synthetic saved preview", COLD_LAST, "old-owner")})).await;
            f.source.read.set(Read::Unavailable);
            f.source.next_view.set(true);
            f.source.absent_view.set(unadopted);
            let index = f.index().await;
            index.repair().await;
            assert!(index.get_chat_metadata(&id(LOCAL)).is_none());
            assert!(index.get_chat_metadata(&id(REMOTE)).is_none());
            index.flush().await.unwrap();
            let saved = f.saved().await;
            assert_eq!(saved["chats"][LOCAL]["transcriptViewId"], view(LOCAL));
            assert_eq!(saved["chats"][LOCAL]["firstMessage"], "Synthetic saved preview");
            assert_eq!(saved["chats"][LOCAL]["lastMessage"], COLD_LAST);
            index.repair().await;
            assert_eq!(*f.source.previews.borrow(), [LOCAL, REMOTE, LOCAL, REMOTE]);
            close(&index).await;
        }
    }).await;
}

#[tokio::test]
async fn repairs_a_stale_owner_and_isolates_a_failed_preview() {
    LocalSet::new().run_until(async {
        let f = Fixture::open().await;
        f.seed(json!({
            LOCAL: persisted(LOCAL, "Synthetic retired first", "Synthetic retired reply", "old-owner"),
            REMOTE: persisted(REMOTE, "Synthetic retired first", "Synthetic retired reply", "old-owner"),
        })).await;
        f.source.failed_chat.set(true);
        let index = f.index().await;
        assert!(f.source.previews.borrow().is_empty());
        index.repair().await;
        assert_eq!(*f.source.previews.borrow(), [LOCAL, REMOTE]);
        assert!(index.get_chat_metadata(&id(LOCAL)).is_none());
        let repaired = index.get_chat_metadata(&id(REMOTE)).unwrap();
        assert_eq!((repaired.first_message.as_str(), repaired.last_message.as_str()), (COLD_FIRST, COLD_LAST));
        assert_eq!(repaired.source, MetadataSource::AgentPreview);
        assert_eq!(repaired.identity, Some(identity(OWNER)));
        close(&index).await;
    }).await;
}

#[tokio::test]
async fn rechecks_append_replacement_deletion_and_ownership_between_background_reads() {
    LocalSet::new()
        .run_until(async {
            for change in ["append", "replace", "delete", "ownership"] {
                let f = Fixture::open().await;
                let index = f.index().await;
                let first_read = f.on_first_read();
                let repair = tokio::task::spawn_local({
                    let index = index.clone();
                    async move { index.repair().await }
                });
                timeout(WAIT, first_read).await.unwrap().unwrap();
                assert_eq!(*f.source.previews.borrow(), [LOCAL]);
                let remote = id(REMOTE);
                match change {
                    "append" => index
                        .update_from_appended_messages(
                            &remote,
                            &view(REMOTE),
                            &[user("Synthetic live input", LATE)],
                            None,
                        )
                        .unwrap(),
                    "replace" => index
                        .replace_from_transcript_view(
                            &remote,
                            &view(REMOTE),
                            stream::iter([Ok(vec![user("Synthetic replacement", LATE)])]),
                        )
                        .await
                        .unwrap(),
                    "delete" => assert!(
                        f.registry
                            .remove_chat(REMOTE, ChatRemovalReason::UserDeletion)
                            .unwrap()
                    ),
                    "ownership" => {
                        assert!(
                            f.registry
                                .update_chat(
                                    REMOTE,
                                    ChatRegistryPatch {
                                        agent_ownership_epoch: Some("new-owner".into()),
                                        ..Default::default()
                                    }
                                )
                                .unwrap()
                                .is_some()
                        );
                    }
                    _ => unreachable!(),
                }
                timeout(WAIT, repair).await.unwrap().unwrap();
                let metadata = index.get_chat_metadata(&remote);
                if change == "ownership" {
                    assert_eq!(metadata.unwrap().identity, Some(identity("new-owner")));
                    assert_eq!(*f.source.previews.borrow(), [LOCAL, REMOTE]);
                } else {
                    assert_eq!(
                        metadata.map(|entry| entry.first_message),
                        match change {
                            "append" => Some("Synthetic live input".into()),
                            "replace" => Some("Synthetic replacement".into()),
                            _ => None,
                        }
                    );
                    assert_eq!(*f.source.previews.borrow(), [LOCAL]);
                }
                close(&index).await;
                f.registry.flush().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn stops_background_reads_on_close_without_losing_completed_repairs() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let index = f.index().await;
            let read = f.on_first_read();
            let repair = tokio::task::spawn_local({
                let index = index.clone();
                async move { index.repair().await }
            });
            timeout(WAIT, read).await.unwrap().unwrap();
            close(&index).await;
            timeout(WAIT, repair).await.unwrap().unwrap();
            index.repair().await;
            assert_eq!(*f.source.previews.borrow(), [LOCAL]);
            let saved = f.saved().await;
            assert_eq!(saved["chats"][LOCAL]["firstMessage"], COLD_FIRST);
            assert!(saved["chats"].get(REMOTE).is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn paces_and_coalesces_the_complete_missing_or_persisted_repair_suffix() {
    LocalSet::new()
        .run_until(async {
            for persisted_entries in [false, true] {
                let f = Fixture::open().await;
                let mut ids = vec![LOCAL.to_owned(), REMOTE.to_owned()];
                for number in 2..48 {
                    let chat = format!("178372590000{:04}", number + 200);
                    let mut entry = NewChatRegistryEntry::new(
                        id(&chat),
                        "codex".into(),
                        "fixture-model".into(),
                        "/workspace/project".into(),
                        garcon_contract::preambles::ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    );
                    entry.entry.agent_ownership_epoch = OWNER.into();
                    f.registry.add_chat(entry).unwrap();
                    ids.push(chat);
                }
                f.registry.flush().await.unwrap();
                if persisted_entries {
                    let entries = ids
                        .iter()
                        .map(|id| (id.clone(), persisted(id, COLD_FIRST, COLD_LAST, OWNER)))
                        .collect();
                    f.seed(Value::Object(entries)).await;
                }
                let index = f.index().await;
                assert!(index.list_all_chat_metadata().is_empty());
                let mut first = std::pin::pin!(index.repair());
                let mut second = std::pin::pin!(index.repair());
                assert!(futures::poll!(&mut first).is_pending());
                assert!(futures::poll!(&mut second).is_pending());
                let (observed, first_view) = oneshot::channel();
                f.source.first_view.set(Some(observed));
                timeout(WAIT, first_view).await.unwrap().unwrap();
                assert_eq!(*f.source.view_reads.borrow(), [ids[0].clone()]);
                tokio::time::advance(Duration::from_secs(600)).await;
                timeout(WAIT, async {
                    tokio::join!(first, second);
                })
                .await
                .unwrap();
                assert_eq!(index.list_all_chat_metadata().len(), ids.len());
                assert_eq!(*f.source.view_reads.borrow(), ids);
                assert_eq!(
                    f.source.previews.borrow().len(),
                    if persisted_entries { 0 } else { ids.len() }
                );
                assert_eq!(
                    index
                        .get_chat_metadata(&id(ids.last().unwrap()))
                        .unwrap()
                        .source,
                    if persisted_entries {
                        MetadataSource::Live
                    } else {
                        MetadataSource::AgentPreview
                    },
                );
                close(&index).await;
                let saved = f.saved().await;
                assert_eq!(saved["chats"].as_object().unwrap().len(), ids.len());
                assert_eq!(
                    saved["chats"][ids.last().unwrap()]["firstMessage"],
                    COLD_FIRST
                );
            }
        })
        .await;
}

#[tokio::test]
async fn logs_invalid_metadata_by_name_without_echoing_contents_and_defers_absent_previews_quietly()
{
    const CAPTURE: &str = "GARCON_TEST_CAPTURE_METADATA_LOG";
    if std::env::var_os(CAPTURE).is_some() {
        LocalSet::new()
            .run_until(async {
                let f = Fixture::open().await;
                tokio::fs::write(&f.path, br#"{"chats": SYNTHETIC_SENTINEL}"#)
                    .await
                    .unwrap();
                f.source.read.set(Read::Unavailable);
                f.source.absent_view.set(true);
                let index = f.index().await;
                index.repair().await;
                assert!(index.list_all_chat_metadata().is_empty());
                assert_eq!(*f.source.previews.borrow(), [LOCAL, REMOTE]);
                close(&index).await;
            })
            .await;
        return;
    }
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "metadata::repair_cases::logs_invalid_metadata_by_name_without_echoing_contents_and_defers_absent_previews_quietly", "--nocapture"])
        .env(CAPTURE, "1")
        .env("GARCON_LOG_LEVEL", "warn");
    let result = run_child_test(child).await;
    let output = String::from_utf8_lossy(&result.stdout);
    let warnings = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{output}\n{warnings}");
    assert!(output.contains("1 passed"), "{output}");
    assert!(!output.contains("SYNTHETIC_SENTINEL"));
    assert!(!warnings.contains("SYNTHETIC_SENTINEL"));
    let metadata_warnings: Vec<_> = warnings
        .lines()
        .filter(|line| line.contains("[chats:metadata-store]"))
        .collect();
    assert_eq!(metadata_warnings.len(), 1, "{warnings}");
    assert!(
        metadata_warnings[0].contains("chat-metadata.json is not valid JSON"),
        "{warnings}"
    );
}

#[tokio::test]
async fn uses_the_whole_ledger_preview_even_when_legacy_carryover_is_unavailable() {
    LocalSet::new()
        .run_until(async {
            let root = workspace();
            let fixture = ClearPreviewFixture::new(root.path()).await;
            let chat = id(LOCAL);
            let refs = vec![garcon_chats::registry_contracts::CarryOverSegmentRef {
                id: "11111111-1111-4111-8111-111111111111".into(),
                agent_id: "codex".into(),
                model: "fixture-model".into(),
                captured_at: EARLY.into(),
                stored_message_count: 1,
                visible_message_count: 1,
                trailing_handoff: None,
            }];
            fixture
                .registry
                .update_chat_flushed(
                    LOCAL,
                    ChatRegistryPatch {
                        carry_over_segments: Some(refs.clone()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            fixture
                .ledger
                .with_pin_for_test(LOCAL, |pinned| {
                    pinned.append(
                        LOCAL,
                        &fixture.previous,
                        &[
                            LedgerRowDraft {
                                at: EARLY.into(),
                                provider_meta: None,
                                data: LedgerRowData::ProviderRow {
                                    message: user("Synthetic carried first input", EARLY),
                                },
                            },
                            LedgerRowDraft {
                                at: LATE.into(),
                                provider_meta: None,
                                data: LedgerRowData::ProviderRow {
                                    message: assistant("Synthetic current reply", LATE),
                                },
                            },
                        ],
                    )
                })
                .await
                .unwrap();
            let index = fixture.open_index().await;
            index.repair().await;
            let repaired = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(repaired.first_message, "Synthetic carried first input");
            assert_eq!(repaired.last_message, "Synthetic current reply");
            assert_eq!(repaired.created_at.as_deref(), Some(EARLY));
            assert_eq!(
                repaired.identity.unwrap().carry_over_revision,
                carry_over_revision(&refs, None)
            );
            close(&index).await;
        })
        .await;
}

#[tokio::test]
async fn replacement_uses_first_and_latest_timestamps_and_keeps_commit_identity_on_success_only() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let index = f.index().await;
            let chat = id(LOCAL);
            let tool = || {
                ChatMessage::ToolUse(ToolUseChatMessage::Bash {
                    timestamp: EARLY.into(),
                    tool_id: "synthetic-tool".into(),
                    command: "pwd".into(),
                    description: None,
                })
            };
            let long_pages = std::iter::once(Ok(vec![tool()]))
                .chain((0..1_000).map(|_| Ok(vec![assistant("Synthetic earlier preview", LATE)])))
                .chain([
                    Ok(vec![user("Synthetic late first user", EARLY)]),
                    Ok(vec![assistant("Synthetic last preview", EARLY)]),
                ]);
            index
                .replace_from_transcript_view(&chat, &view(LOCAL), stream::iter(long_pages))
                .await
                .unwrap();
            let preview = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(preview.first_message, "Synthetic late first user");
            assert_eq!(preview.last_message, "Synthetic last preview");
            assert_eq!(preview.created_at.as_deref(), Some(EARLY));
            assert_eq!(preview.last_activity.as_deref(), Some(LATE));

            index
                .update_from_appended_messages(
                    &chat,
                    &view(LOCAL),
                    &[assistant("Synthetic pre-reset tail", LATE)],
                    Some(identity(OWNER)),
                )
                .unwrap();
            index
                .replace_from_transcript_view(
                    &chat,
                    &view(LOCAL),
                    stream::iter([
                        Ok(vec![
                            user("Synthetic surviving prompt", EARLY),
                            assistant("Synthetic surviving reply", EARLY),
                        ]),
                        Ok(vec![ChatMessage::ToolUse(ToolUseChatMessage::Bash {
                            timestamp: LATE.into(),
                            tool_id: "synthetic-later-tool".into(),
                            command: "pwd".into(),
                            description: None,
                        })]),
                    ]),
                )
                .await
                .unwrap();
            let rebuilt = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(rebuilt.last_message, "Synthetic surviving reply");
            assert_eq!(rebuilt.last_activity.as_deref(), Some(LATE));
            assert_eq!(rebuilt.identity, Some(identity(OWNER)));

            index
                .replace_from_transcript_view(&chat, &view(LOCAL), stream::empty())
                .await
                .unwrap();
            let empty = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(
                (empty.first_message.as_str(), empty.last_message.as_str()),
                ("", "")
            );
            assert_eq!(empty.created_at, rebuilt.created_at);
            assert_eq!(empty.last_activity, rebuilt.created_at);
            let error = index
                .replace_from_transcript_view(
                    &chat,
                    &view(LOCAL),
                    stream::iter([
                        Ok(vec![user("Synthetic unpublished preview", LATE)]),
                        Err("Synthetic failed fold".into()),
                    ]),
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Synthetic failed fold");
            assert_eq!(index.get_chat_metadata(&chat).unwrap(), empty);
            close(&index).await;
        })
        .await;
}

#[tokio::test]
async fn repairs_permissions_shrinks_historical_previews_and_prunes_removed_chats() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let first = format!("Synthetic title\n{}", "x".repeat(5000));
            let last = format!("Synthetic reply\n{}", "y".repeat(600));
            f.seed(json!({
                LOCAL: persisted(LOCAL, &first, &last, OWNER),
                MISSING: persisted(MISSING, "Synthetic removed", "Synthetic removed", OWNER),
            }))
            .await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&f.path, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            let index = f.index().await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&f.path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
            assert!(index.get_chat_metadata(&id(MISSING)).is_none());
            close(&index).await;
            let saved = f.saved().await;
            let entry = &saved["chats"][LOCAL];
            assert_eq!(
                entry["firstMessage"]
                    .as_str()
                    .unwrap()
                    .encode_utf16()
                    .count(),
                4097
            );
            assert_eq!(
                entry["lastMessage"]
                    .as_str()
                    .unwrap()
                    .encode_utf16()
                    .count(),
                513
            );
            assert!(saved["chats"].get(MISSING).is_none());
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn loads_already_read_metadata_when_permission_repair_fails() {
    use tokio::io::AsyncWriteExt;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&f.path)
                    .status()
                    .unwrap()
                    .success()
            );
            let index = f.index();
            let write = async {
                let mut writer = tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(&f.path)
                    .await
                    .unwrap();
                // Both handles are open. Removing the name makes chmod fail after the read reaches EOF.
                tokio::fs::remove_file(&f.path).await.unwrap();
                let payload = serde_json::to_vec(&json!({"version": 1, "chats": {
                    LOCAL: persisted(LOCAL, COLD_FIRST, "Synthetic cached tail", OWNER)
                }}))
                .unwrap();
                writer.write_all(&payload).await.unwrap();
                writer.flush().await.unwrap();
            };
            let (index, ()) = timeout(WAIT, async { tokio::join!(index, write) })
                .await
                .unwrap();
            assert!(!f.path.exists());
            index.repair().await;
            assert_eq!(
                index.get_chat_metadata(&id(LOCAL)).unwrap().last_message,
                "Synthetic cached tail"
            );
            assert_eq!(*f.source.previews.borrow(), [REMOTE]);
            close(&index).await;
        })
        .await;
}

#[tokio::test]
async fn live_previews_preserve_text_and_stamp_commit_identity_before_startup_repair() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let index = f.index().await;
            let chat = id(LOCAL);
            for (message, expected) in [
                (
                    user("Synthetic question\nmore details", EARLY),
                    "Synthetic question\nmore details",
                ),
                (
                    assistant("line one\nline two\nline three", EARLY),
                    "line one\nline two\nline three",
                ),
                (
                    assistant("Synthetic single line", EARLY),
                    "Synthetic single line",
                ),
                (
                    assistant("  Synthetic padded line  \nmore", EARLY),
                    "  Synthetic padded line  \nmore",
                ),
            ] {
                index
                    .update_from_appended_messages(
                        &chat,
                        &view(LOCAL),
                        &[message],
                        Some(identity(OWNER)),
                    )
                    .unwrap();
                let metadata = index.get_chat_metadata(&chat).unwrap();
                assert_eq!(metadata.last_message, expected);
                assert_eq!(metadata.first_message, "Synthetic question\nmore details");
                assert_eq!(metadata.source, MetadataSource::Live);
                assert_eq!(metadata.identity, Some(identity(OWNER)));
            }
            let tool = ChatMessage::ToolUse(ToolUseChatMessage::Bash {
                timestamp: LATE.into(),
                tool_id: "synthetic-tool".into(),
                command: "pwd".into(),
                description: None,
            });
            index
                .update_from_appended_messages(&chat, &view(LOCAL), &[tool], None)
                .unwrap();
            let metadata = index.get_chat_metadata(&chat).unwrap();
            assert_eq!(metadata.last_message, "  Synthetic padded line  \nmore");
            assert_eq!(metadata.last_activity.as_deref(), Some(LATE));
            close(&index).await;
            let saved = f.saved().await;
            assert_eq!(saved["chats"][LOCAL]["lastMessage"], metadata.last_message);
            assert_eq!(saved["chats"][LOCAL]["source"], "live");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&f.path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        })
        .await;
}

#[tokio::test]
async fn caps_live_new_and_replacement_previews_without_splitting_utf16_pairs() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let index = f.index().await;
            let first = format!("Synthetic first line\n{}", "x".repeat(5000));
            let last = format!("Synthetic last line\n{}", "y".repeat(600));
            let assert_caps = |first: &str, last: &str, last_line: &str| {
                assert_eq!(first.lines().next(), Some("Synthetic first line"));
                assert_eq!(last.lines().next(), Some(last_line));
                assert_eq!(first.encode_utf16().count(), 4097);
                assert_eq!(last.encode_utf16().count(), 513);
                assert!(first.ends_with('\u{2026}'));
            };
            index.add_new_chat_metadata(&id(LOCAL), &first).unwrap();
            let new = index.get_chat_metadata(&id(LOCAL)).unwrap();
            assert_caps(
                &new.first_message,
                &new.last_message,
                "Synthetic first line",
            );
            index
                .replace_from_transcript_view(
                    &id(REMOTE),
                    &view(REMOTE),
                    stream::iter([Ok(vec![user(&first, EARLY), assistant(&last, LATE)])]),
                )
                .await
                .unwrap();
            let replaced = index.get_chat_metadata(&id(REMOTE)).unwrap();
            assert_caps(
                &replaced.first_message,
                &replaced.last_message,
                "Synthetic last line",
            );
            index
                .update_from_appended_messages(
                    &id(LOCAL),
                    &view(LOCAL),
                    &[assistant(&last, LATE)],
                    None,
                )
                .unwrap();
            assert_eq!(
                index.get_chat_metadata(&id(LOCAL)).unwrap().last_message,
                replaced.last_message
            );
            let boundary = format!("{}\u{1f600}tail", "x".repeat(511));
            index
                .update_from_appended_messages(
                    &id(LOCAL),
                    &view(LOCAL),
                    &[assistant(&boundary, LATE)],
                    None,
                )
                .unwrap();
            assert_eq!(
                index.get_chat_metadata(&id(LOCAL)).unwrap().last_message,
                format!("{}\u{2026}", "x".repeat(511))
            );
            close(&index).await;
        })
        .await;
}
