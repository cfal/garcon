use std::cell::Cell;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use async_trait::async_trait;
use futures::TryStreamExt;
use garcon_contract::agent_integration::AgentSettingsEnvelope;
use garcon_contract::chat_types::ChatMessage;
use garcon_contract::file_mention_context::FILE_CONTEXT_SEPARATOR;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_interface::host::AgentLegacyDirectoryClaim;
use garcon_interface::native_history::{
    AgentHistoryImport, AgentHistoryImportRequest, AgentNativeSessionAccess,
    AgentNativeSessionReleaseReason, AgentNativeSessionReleaseRequest,
};
use garcon_interface::transcript::{AgentChatReference, AgentTranscriptSourceLocation};
use tokio::task::LocalSet;

use super::*;
use crate::direct::native_session::DirectNativeSessions;

const NOW: &str = "2026-01-02T03:04:05.678Z";
const ID: &str = "12345678-1234-4234-8234-123456789abc";
const OTHER_ID: &str = "67891234-1234-4234-8234-123456789abc";
const OWNER: &str = "synthetic-provider";

struct Storage {
    root: String,
    opens: Cell<usize>,
    fail_once: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentScopedStorage for Storage {
    fn root_directory(&self) -> &str {
        &self.root
    }
    async fn directory(&self, namespace: &str) -> ExecutorResult<String> {
        self.opens.set(self.opens.get() + 1);
        assert_eq!(namespace, DIRECT_SESSION_NAMESPACE);
        if self.fail_once.replace(false) {
            return Err("temporary storage failure".into());
        }
        let path = native::join(&[&self.root, namespace]);
        fs::create_dir_all(&path).await?;
        Ok(path)
    }
    async fn claim_legacy_workspace_directory(
        &self,
        _: &str,
    ) -> ExecutorResult<AgentLegacyDirectoryClaim> {
        Err("unexpected legacy claim".into())
    }
}

pub(in crate::direct) struct Fixture {
    _root: tempfile::TempDir,
    pub store: DirectSessionStore,
    file: String,
    reads: Rc<Cell<usize>>,
    syncs: Rc<Cell<usize>>,
    storage: Rc<Storage>,
}

impl Fixture {
    pub(in crate::direct) fn new() -> Self {
        Self::observing_directory_sync(|_| Box::pin(async { Ok(()) }))
    }

    fn observing_directory_sync(
        observe: impl Fn(String) -> LocalBoxFuture<'static, ExecutorResult<()>> + 'static,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let storage = Rc::new(Storage {
            root: root.path().to_str().unwrap().into(),
            opens: Cell::new(0),
            fail_once: Cell::new(false),
        });
        let file = session_file_path(
            &native::join(&[&storage.root, DIRECT_SESSION_NAMESPACE]),
            ID,
        );
        let reads = Rc::new(Cell::new(0));
        let syncs = Rc::new(Cell::new(0));
        let store = DirectSessionStore::new(DirectSessionStoreOptions {
            agent_id: OWNER.into(),
            storage: storage.clone(),
            now: Some(Rc::new(|| Ok(NOW.into()))),
            read_file: Some(Rc::new({
                let reads = reads.clone();
                move |file| {
                    reads.set(reads.get() + 1);
                    Box::pin(async move {
                        let mut contents = Vec::new();
                        file.read_to_end(&mut contents).await?;
                        Ok(contents)
                    })
                }
            })),
            sync_directory: Some(Rc::new({
                let syncs = syncs.clone();
                move |path| {
                    syncs.set(syncs.get() + 1);
                    let observed = observe(path.to_owned());
                    Box::pin(async move {
                        sync_directory(path).await?;
                        observed.await
                    })
                }
            })),
        });
        Self {
            _root: root,
            store,
            file,
            reads,
            syncs,
            storage,
        }
    }

    async fn create(&self) -> DirectSessionSnapshot {
        self.store.create(user("run-1", "first")).await.unwrap()
    }

    pub(in crate::direct) fn path_for(&self, session: &str) -> std::path::PathBuf {
        Path::new(&self.file).with_file_name(format!("{session}.jsonl"))
    }
}

#[tokio::test]
async fn creates_a_mode_0600_session_durably_before_publishing_its_path() {
    LocalSet::new().run_until(async {
        let seen = Rc::new(std::cell::RefCell::new(None));
        let fixture = Fixture::observing_directory_sync({
            let seen = seen.clone();
            move |directory| {
                let seen = seen.clone();
                Box::pin(async move {
                    let path = session_file_path(&directory, ID);
                    seen.replace(Some((path.clone(), fs::read(&path).await?)));
                    Ok(())
                })
            }
        });
        let input = DirectUserInput {
            attachments: vec![AgentAttachment {
                kind: AgentAttachmentKind::Image,
                data: "data:image/png;base64,YWJj".into(),
                name: Some("screen.png".into()),
                mime_type: "image/png".into(),
            }],
            ..user("run-1", "first request")
        };
        let snapshot = fixture.store.create(input).await.unwrap();
        #[cfg(unix)]
        assert_eq!(fs::metadata(&fixture.file).await.unwrap().permissions().mode() & 0o777, 0o600);
        let (path, bytes) = seen.take().expect("directory was synced before creation returned");
        assert_eq!(fixture.path_for(ID), Path::new(&path));
        assert_eq!(snapshot.path, path);
        assert_eq!(fs::read(path).await.unwrap(), bytes);
        assert_eq!(serde_json::to_value(&snapshot.header).unwrap(), serde_json::json!({
            "type":"session","schemaVersion":1,"ownerId":OWNER,"sessionId":ID,"createdAt":NOW,
        }));
        assert_eq!(serde_json::to_value(&snapshot.records).unwrap(), serde_json::json!([{
            "type":"user","at":NOW,"runId":"run-1","content":"first request",
            "attachments":[{"kind":"image","data":"data:image/png;base64,YWJj","name":"screen.png","mimeType":"image/png"}],
        }]));
    }).await;
}

#[tokio::test]
async fn round_trips_append_only_turns_and_an_atomic_responses_checkpoint() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let first = fixture.create().await.records.remove(0);
            let first_answer = fixture
                .store
                .append_assistant(DirectAssistantInput {
                    checkpoint: Some(checkpoint()),
                    ..answer("run-1")
                })
                .await
                .unwrap();
            let second = fixture
                .store
                .append_user(DirectUserInput {
                    attachments: vec![AgentAttachment {
                        kind: AgentAttachmentKind::Image,
                        data: "data:application/pdf;base64,YWJj".into(),
                        name: None,
                        mime_type: "application/pdf".into(),
                    }],
                    ..user("run-2", "")
                })
                .await
                .unwrap();
            let second_answer = fixture
                .store
                .append_assistant(answer("run-2"))
                .await
                .unwrap();
            let loaded = fixture.store.load(ID).await.unwrap();
            assert_eq!(first_answer.checkpoint, Some(checkpoint()));
            assert_eq!(second_answer.checkpoint, None);
            assert_eq!(
                loaded.records,
                [
                    first,
                    DirectSessionRecordV1::Assistant(first_answer),
                    DirectSessionRecordV1::User(second),
                    DirectSessionRecordV1::Assistant(second_answer)
                ]
            );
            let raw = fs::read_to_string(&fixture.file).await.unwrap();
            assert_eq!(raw.lines().count(), 5);
            assert!(raw.lines().nth(2).unwrap().contains("\"checkpoint\""));
        })
        .await;
}

#[tokio::test]
async fn reuses_validated_append_state_until_an_explicit_full_load() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            fixture
                .store
                .append_assistant(answer("run-1"))
                .await
                .unwrap();
            fixture
                .store
                .append_user(user("run-2", "second request"))
                .await
                .unwrap();
            fixture
                .store
                .append_assistant(answer("run-2"))
                .await
                .unwrap();
            assert_eq!(fixture.reads.get(), 0);
            assert_eq!(fixture.store.load(ID).await.unwrap().records.len(), 4);
            assert_eq!(fixture.reads.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn reparses_after_an_external_file_mutation_before_appending() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let first = fixture.create().await.records.remove(0);
            let first_answer = fixture
                .store
                .append_assistant(answer("run-1"))
                .await
                .unwrap();
            let external = DirectUserRecordV1 {
                at: NOW.into(),
                run_id: "external-run".into(),
                content: "external request".into(),
                attachments: vec![],
            };
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(&fixture.file)
                .await
                .unwrap();
            file.write_all(format!("{}\n", serde_json::to_string(&external).unwrap()).as_bytes())
                .await
                .unwrap();
            drop(file);
            let external_answer = fixture
                .store
                .append_assistant(answer("external-run"))
                .await
                .unwrap();
            assert_eq!(fixture.reads.get(), 1);
            assert_eq!(
                fixture.store.load(ID).await.unwrap().records,
                [
                    first,
                    DirectSessionRecordV1::Assistant(first_answer),
                    DirectSessionRecordV1::User(external),
                    DirectSessionRecordV1::Assistant(external_answer),
                ]
            );
            assert_eq!(fixture.reads.get(), 2);
        })
        .await;
}

#[tokio::test]
async fn inspects_a_bounded_header_without_parsing_session_history() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let raw = fs::read_to_string(&fixture.file).await.unwrap();
            let header = raw.lines().next().unwrap();
            fs::write(&fixture.file, format!("{header}\n{{malformed}}\n"))
                .await
                .unwrap();
            assert_eq!(fixture.store.inspect(ID).await.unwrap(), fixture.file);
            assert_eq!(fixture.reads.get(), 0);
            assert_eq!(
                fixture.store.load(ID).await.unwrap_err().to_string(),
                "Direct session record 2 is malformed"
            );
            assert_eq!(fixture.reads.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn retains_a_valid_unterminated_record_and_separates_the_next_append() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let created = fixture.create().await;
            let original = fs::read_to_string(&fixture.file).await.unwrap();
            let no_separator = original.strip_suffix('\n').unwrap();
            fs::write(&fixture.file, no_separator).await.unwrap();
            assert_eq!(
                fixture.store.load(ID).await.unwrap().records,
                created.records
            );
            fixture
                .store
                .append_assistant(answer("run-1"))
                .await
                .unwrap();
            let raw = fs::read_to_string(&fixture.file).await.unwrap();
            assert!(raw.starts_with(&original));
            assert!(raw.ends_with('\n'));
            assert_eq!(raw.lines().count(), 3);
        })
        .await;
}

#[tokio::test]
async fn ignores_an_invalid_incomplete_tail_until_an_append_truncates_and_fsyncs_it() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let created = fixture.create().await;
            let raw = fs::read_to_string(&fixture.file).await.unwrap();
            let damaged = format!("{raw}{{\"type\":\"assistant\",\"runId\":\"run-1\"");
            fs::write(&fixture.file, &damaged).await.unwrap();
            assert_eq!(
                fixture.store.load(ID).await.unwrap().records,
                created.records
            );
            assert_eq!(fs::read_to_string(&fixture.file).await.unwrap(), damaged);
            let record = fixture
                .store
                .append_assistant(DirectAssistantInput {
                    content: "recovered response".into(),
                    ..answer("run-1")
                })
                .await
                .unwrap();
            let repaired = fs::read_to_string(&fixture.file).await.unwrap();
            assert_eq!(
                repaired,
                format!("{raw}{}\n", serde_json::to_string(&record).unwrap())
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_record_schemas_sequencing_unicode_timestamps_and_attachments() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.create().await;
        let raw = fs::read_to_string(&fixture.file).await.unwrap();
        let header = serde_json::to_value(fixture.store.load(ID).await.unwrap().header).unwrap();
        let mut extra_header = header.clone();
        extra_header["extra"] = true.into();
        let (header_line, user_line) = raw.split_once('\n').unwrap();
        let mut empty_attachment: Value = garcon_js::json::from_str(user_line).unwrap();
        empty_attachment["attachments"] = serde_json::json!([{"kind":"image","data":"","name":null,"mimeType":"image/png"}]);
        let orphan = serde_json::json!({"type":"assistant","at":NOW,"runId":"run-1","content":"orphan","checkpoint":null});
        for bytes in [
            format!("{extra_header}\n{user_line}"),
            format!("{header_line}\n{}", user_line.replace(NOW, "yesterday")),
            format!("{header_line}\n{}", user_line.replace("first", "\\ud800")),
            format!("{header_line}\n{empty_attachment}\n"),
            format!("{header_line}\n{orphan}\n"),
            format!("{raw}{header_line}\n"),
        ] {
            fs::write(&fixture.file, &bytes).await.unwrap();
            let error = fixture.store.load(ID).await.unwrap_err();
            assert_eq!(garcon_base::errors::error_metadata(error.as_ref()).name, "TypeError", "{bytes}");
        }
    }).await;
}

#[test]
fn rejects_native_owner_schema_shape_and_selected_session_mismatches() {
    let fixture = Fixture::new();
    let reference = fixture.store.native_reference(ID).unwrap();
    assert_eq!(
        serde_json::to_value(&reference).unwrap(),
        serde_json::json!({
            "ownerId": OWNER, "schemaVersion":1, "value":{"sessionId":ID},
        })
    );
    for mismatched in [
        AgentNativeSessionRef {
            owner_id: "other".into(),
            ..reference.clone()
        },
        AgentNativeSessionRef {
            schema_version: 2,
            ..reference.clone()
        },
        AgentNativeSessionRef {
            value: serde_json::json!({"sessionId":ID,"extra":true}).into(),
            ..reference.clone()
        },
    ] {
        assert_eq!(
            fixture
                .store
                .session_id_from_reference(Some(&mismatched), None)
                .unwrap_err()
                .to_string(),
            "Direct native session reference is invalid"
        );
    }
    assert_eq!(
        fixture
            .store
            .session_id_from_reference(Some(&reference), Some(OTHER_ID))
            .unwrap_err()
            .to_string(),
        "Direct native session reference does not match the selected session"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_missing_symlinked_and_non_regular_session_files() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let error = fixture.store.load(ID).await.unwrap_err();
            assert_eq!(
                garcon_base::errors::error_metadata(error.as_ref()).code,
                Some("ENOENT")
            );
            let target = fixture._root.path().join("outside.jsonl");
            fs::write(&target, "outside").await.unwrap();
            fs::symlink(&target, &fixture.file).await.unwrap();
            let error = fixture.store.load(ID).await.unwrap_err();
            assert_eq!(
                garcon_base::errors::error_metadata(error.as_ref()).code,
                Some("ELOOP")
            );
            fs::remove_file(&fixture.file).await.unwrap();
            fs::create_dir(&fixture.file).await.unwrap();
            assert_eq!(
                fixture.store.load(ID).await.unwrap_err().to_string(),
                "Direct session source is not a regular file"
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_an_oversized_or_mismatched_inspected_header() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let created = fixture.create().await;
            fs::write(&fixture.file, format!("{}\n", " ".repeat(4 * 1024 + 1)))
                .await
                .unwrap();
            assert_eq!(
                fixture.store.inspect(ID).await.unwrap_err().to_string(),
                "Direct session header exceeds the maximum size"
            );
            let alien = DirectSessionHeaderV1 {
                owner_id: "other".into(),
                ..created.header
            };
            fs::write(
                &fixture.file,
                format!("{}\n", serde_json::to_string(&alien).unwrap()),
            )
            .await
            .unwrap();
            assert_eq!(
                fixture.store.inspect(ID).await.unwrap_err().to_string(),
                "Direct session header does not match the selected session"
            );
        })
        .await;
}

#[tokio::test]
async fn deletes_idempotently_and_syncs_the_containing_directory_only_after_removal() {
    LocalSet::new()
        .run_until(async {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let fixture = Fixture::observing_directory_sync({
                let seen = seen.clone();
                move |directory| {
                    let seen = seen.clone();
                    Box::pin(async move {
                        let exists = fs::try_exists(session_file_path(&directory, ID)).await?;
                        seen.borrow_mut().push((directory, exists));
                        Ok(())
                    })
                }
            });
            fixture.create().await;
            seen.borrow_mut().clear();
            fixture.store.delete(ID).await.unwrap();
            let directory = Path::new(&fixture.file)
                .parent()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            assert_eq!(*seen.borrow(), [(directory.clone(), false)]);
            assert!(!fs::try_exists(&fixture.file).await.unwrap());
            fixture.store.delete(ID).await.unwrap();
            assert_eq!(*seen.borrow(), [(directory, false)]);
        })
        .await;
}

#[tokio::test]
async fn retries_storage_directory_resolution_after_a_transient_failure() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.storage.fail_once.set(true);
            let error = fixture
                .store
                .create(user("run-1", "first"))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "temporary storage failure");
            let created = fixture.create().await;
            assert_eq!(created.header.session_id, ID);
            assert_eq!(fixture.storage.opens.get(), 2);
        })
        .await;
}

fn user(run: &str, content: &str) -> DirectUserInput {
    DirectUserInput {
        session_id: ID.into(),
        run_id: run.into(),
        content: content.into(),
        attachments: Vec::new(),
    }
}

fn answer(run: &str) -> DirectAssistantInput {
    DirectAssistantInput {
        session_id: ID.into(),
        run_id: run.into(),
        content: "answer".into(),
        checkpoint: None,
    }
}

fn checkpoint() -> DirectResponsesCheckpointV1 {
    DirectResponsesCheckpointV1 {
        response_id: "response".into(),
        endpoint_id: "endpoint".into(),
        endpoint_fingerprint: "a".repeat(64),
        model: "model".into(),
    }
}

#[tokio::test]
async fn rejects_a_loaded_session_whose_runs_are_duplicated_or_unanswered_in_order() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.create().await;
        let original = fs::read_to_string(&fixture.file).await.unwrap();
        let user_line = original.lines().nth(1).unwrap();
        let assistant = |run: &str| serde_json::json!({
            "type":"assistant", "at":NOW, "runId":run, "content":"answer", "checkpoint":null,
        });
        let first = assistant("run-1");
        let orphan = assistant("run-2");
        for (extra, message) in [
            (format!("{user_line}\n"), "Direct session contains a duplicate user run"),
            (format!("{first}\n{first}\n"), "Direct session contains a duplicate assistant run"),
            (format!("{orphan}\n"), "Direct assistant record has no preceding user record"),
        ] {
            let bytes = format!("{original}{extra}");
            fs::write(&fixture.file, &bytes).await.unwrap();
            assert_eq!(fixture.store.load(ID).await.unwrap_err().to_string(), message);
            assert_eq!(fs::read_to_string(&fixture.file).await.unwrap(), bytes);
        }
    }).await;
}

#[tokio::test]
async fn rejects_appends_that_break_the_run_sequence_after_create_and_after_load() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            for after_load in [false, true] {
                if after_load {
                    fixture.store.load(ID).await.unwrap();
                }
                let before = fs::read(&fixture.file).await.unwrap();
                let duplicate_user = fixture
                    .store
                    .append_user(user("run-1", "duplicate"))
                    .await
                    .unwrap_err();
                assert_eq!(
                    duplicate_user.to_string(),
                    "Direct session contains a duplicate user run"
                );
                let orphan = fixture
                    .store
                    .append_assistant(answer("run-2"))
                    .await
                    .unwrap_err();
                assert_eq!(
                    orphan.to_string(),
                    "Direct assistant record has no preceding user record"
                );
                assert_eq!(fs::read(&fixture.file).await.unwrap(), before);
                if !after_load {
                    fixture
                        .store
                        .append_assistant(answer("run-1"))
                        .await
                        .unwrap();
                }
                let answered = fs::read(&fixture.file).await.unwrap();
                let duplicate_answer = fixture
                    .store
                    .append_assistant(answer("run-1"))
                    .await
                    .unwrap_err();
                assert_eq!(
                    duplicate_answer.to_string(),
                    "Direct session contains a duplicate assistant run"
                );
                assert_eq!(fs::read(&fixture.file).await.unwrap(), answered);
            }
        })
        .await;
}

#[tokio::test]
async fn ignores_an_unterminated_tail_that_breaks_the_run_sequence_until_an_append_truncates_it() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let created = fixture.create().await;
        let intact = fs::read_to_string(&fixture.file).await.unwrap();
        let orphan = serde_json::json!({
            "type":"assistant", "at":NOW, "runId":"run-2", "content":"orphan", "checkpoint":null,
        });
        let damaged = format!("{intact}{orphan}");
        fs::write(&fixture.file, &damaged).await.unwrap();
        assert_eq!(fixture.store.load(ID).await.unwrap().records, created.records);
        assert_eq!(fs::read_to_string(&fixture.file).await.unwrap(), damaged);
        let next = fixture.store.append_user(user("run-2", "second request")).await.unwrap();
        let answer = fixture.store.append_assistant(answer("run-2")).await.unwrap();
        assert_eq!(fixture.store.load(ID).await.unwrap().records, [
            created.records[0].clone(), DirectSessionRecordV1::User(next), DirectSessionRecordV1::Assistant(answer),
        ]);
        let repaired = fs::read_to_string(&fixture.file).await.unwrap();
        assert!(repaired.starts_with(&intact));
        assert!(!repaired.contains("orphan"));
    }).await;
}

#[tokio::test]
async fn fails_closed_on_malformed_complete_or_middle_records_without_mutating_the_file() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let original = fs::read_to_string(&fixture.file).await.unwrap();
            let (header, first) = original.split_once('\n').unwrap();
            for (bytes, line) in [
                (format!("{original}{{malformed}}\n"), 3),
                (format!("{header}\n{{malformed}}\n{first}"), 2),
            ] {
                fs::write(&fixture.file, &bytes).await.unwrap();
                let message = format!("Direct session record {line} is malformed");
                assert_eq!(
                    fixture.store.load(ID).await.unwrap_err().to_string(),
                    message
                );
                assert_eq!(
                    fixture
                        .store
                        .append_user(user("run-2", "next"))
                        .await
                        .unwrap_err()
                        .to_string(),
                    message
                );
                assert_eq!(fs::read_to_string(&fixture.file).await.unwrap(), bytes);
            }
        })
        .await;
}

#[tokio::test]
async fn creates_private_jsonl_and_round_trips_turns_and_responses_checkpoint() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let initial = fixture.create().await;
        assert_eq!(fixture.syncs.get(), 1);
        assert_eq!(initial.path, fixture.file);
        assert_eq!(initial.header.created_at, NOW);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&fixture.file).await.unwrap().permissions().mode() & 0o777, 0o600);
        }
        let data = fs::read_to_string(&fixture.file).await.unwrap();
        assert_eq!(data, format!("{{\"type\":\"session\",\"schemaVersion\":1,\"ownerId\":\"{OWNER}\",\"sessionId\":\"{ID}\",\"createdAt\":\"{NOW}\"}}\n{{\"type\":\"user\",\"at\":\"{NOW}\",\"runId\":\"run-1\",\"content\":\"first\",\"attachments\":[]}}\n"));
        let assistant = fixture.store.append_assistant(DirectAssistantInput { checkpoint: Some(checkpoint()), ..answer("run-1") }).await.unwrap();
        let next = fixture.store.append_user(user("run-2", "second")).await.unwrap();
        assert_eq!(fixture.reads.get(), 0);
        assert_eq!(fixture.syncs.get(), 1);
        let snapshot = fixture.store.load(ID).await.unwrap();
        assert_eq!(fixture.reads.get(), 1);
        assert_eq!(snapshot.records, [initial.records[0].clone(), DirectSessionRecordV1::Assistant(assistant), DirectSessionRecordV1::User(next)]);
        assert!(fixture.store.create(user("other", "should never replace")).await.is_err());
        assert_eq!(fixture.store.load(ID).await.unwrap(), snapshot);
    }).await;
}

#[tokio::test]
async fn revalidates_append_state_after_the_file_is_replaced() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let before = fs::read_to_string(&fixture.file).await.unwrap();
            fs::rename(&fixture.file, format!("{}.old", fixture.file))
                .await
                .unwrap();
            fs::write(&fixture.file, before.replace("run-1", "run-z"))
                .await
                .unwrap();
            let error = fixture
                .store
                .append_assistant(answer("run-1"))
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Direct assistant record has no preceding user record"
            );
            fixture
                .store
                .append_assistant(answer("run-z"))
                .await
                .unwrap();
            assert_eq!(fixture.reads.get(), 1);
            assert_eq!(fixture.store.load(ID).await.unwrap().records.len(), 2);
        })
        .await;
}

#[tokio::test]
async fn separates_a_valid_unterminated_record_and_truncates_an_invalid_tail_only_on_append() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.create().await;
        let original = fs::read_to_string(&fixture.file).await.unwrap();
        let valid_tail = format!("{original}{{\"type\":\"assistant\",\"at\":\"{NOW}\",\"runId\":\"run-1\",\"content\":\"answer\",\"checkpoint\":null}}");
        fs::write(&fixture.file, &valid_tail).await.unwrap();
        assert_eq!(fixture.store.load(ID).await.unwrap().records.len(), 2);
        fixture.store.append_user(user("run-2", "second")).await.unwrap();
        assert!(fs::read_to_string(&fixture.file).await.unwrap().starts_with(&format!("{valid_tail}\n")));
        for tail in ["{partial", valid_tail.strip_prefix(&original).unwrap()] {
            let bytes = format!("{original}{}{tail}", if tail == "{partial" { String::new() } else { format!("{tail}\n") });
            let expected_count = if tail == "{partial" { 1 } else { 2 };
            fs::write(&fixture.file, &bytes).await.unwrap();
            assert_eq!(fixture.store.load(ID).await.unwrap().records.len(), expected_count);
            assert_eq!(fs::read_to_string(&fixture.file).await.unwrap(), bytes);
            fixture.store.append_user(user("rewrite", "third")).await.unwrap();
            assert_eq!(fixture.store.load(ID).await.unwrap().records.len(), expected_count + 1);
            assert!(!fs::read_to_string(&fixture.file).await.unwrap().contains("{partial"));
        }
    }).await;
}

#[tokio::test]
async fn fails_closed_on_invalid_complete_records_and_keeps_genuine_replacement_characters() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        fixture.create().await;
        let original = fs::read_to_string(&fixture.file).await.unwrap();
        let (header, user_line) = original.split_once('\n').unwrap();
        let extras = user_line.replacen("\"attachments\":[]", "\"attachments\":[{\"kind\":\"image\",\"data\":\"data\",\"name\":\"\\udc00\",\"mimeType\":\"image/png\"}]", 1);
        for (bytes, message) in [
            (format!("{original}{{malformed}}\n"), "Direct session record 3 is malformed"),
            (format!("{header}\n{}", user_line.replace("first", "\\ud800")), "Direct session content is invalid"),
            (format!("{header}\n{extras}"), "Direct user attachment name contains malformed Unicode"),
            (format!("{header}\n{}", user_line.replace(NOW, "yesterday")), "Direct session at is invalid"),
            (format!("{original}{user_line}"), "Direct session contains a duplicate user run"),
        ] {
            fs::write(&fixture.file, &bytes).await.unwrap();
            assert_eq!(fixture.store.load(ID).await.unwrap_err().to_string(), message);
            assert_eq!(fixture.store.append_user(user("next", "next")).await.unwrap_err().to_string(), message);
            assert_eq!(fs::read_to_string(&fixture.file).await.unwrap(), bytes);
        }
        fs::write(&fixture.file, original.replace("first", "\u{fffd}")).await.unwrap();
        assert_eq!(fixture.store.load(ID).await.unwrap().records.len(), 1);
    }).await;
}

#[tokio::test]
async fn bounds_inspection_and_repairs_neither_ownership_nor_a_complete_bad_record() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let original = fs::read_to_string(&fixture.file).await.unwrap();
            let header = original.lines().next().unwrap();
            fs::write(&fixture.file, format!("{header}\ncorrupt\n"))
                .await
                .unwrap();
            assert_eq!(fixture.store.inspect(ID).await.unwrap(), fixture.file);
            assert_eq!(fixture.reads.get(), 0);
            assert_eq!(
                fixture.store.load(ID).await.unwrap_err().to_string(),
                "Direct session record 2 is malformed"
            );
            fs::write(
                &fixture.file,
                format!("{}\n", header.replace(OWNER, "other")),
            )
            .await
            .unwrap();
            assert_eq!(
                fixture.store.inspect(ID).await.unwrap_err().to_string(),
                "Direct session header does not match the selected session"
            );
            fs::write(
                &fixture.file,
                format!("{}\n", "x".repeat(DIRECT_SESSION_HEADER_MAX_BYTES + 1)),
            )
            .await
            .unwrap();
            assert_eq!(
                fixture.store.inspect(ID).await.unwrap_err().to_string(),
                "Direct session header exceeds the maximum size"
            );
        })
        .await;
}

#[tokio::test]
async fn binds_native_reference_to_the_exact_session_and_retries_directory_resolution() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let reference = fixture.store.native_reference(ID).unwrap();
            assert_eq!(
                fixture
                    .store
                    .session_id_from_reference(Some(&reference), Some(ID))
                    .unwrap(),
                ID
            );
            let invalid = AgentNativeSessionRef {
                value: serde_json::json!({"sessionId": ID, "extra":true}).into(),
                ..reference.clone()
            };
            assert_eq!(
                fixture
                    .store
                    .session_id_from_reference(Some(&invalid), Some(ID))
                    .unwrap_err()
                    .to_string(),
                "Direct native session reference is invalid"
            );
            assert_eq!(
                fixture
                    .store
                    .session_id_from_reference(Some(&reference), Some(OTHER_ID))
                    .unwrap_err()
                    .to_string(),
                "Direct native session reference does not match the selected session"
            );
            assert!(fixture.store.native_reference("../escape").is_err());
            fixture.storage.fail_once.set(true);
            assert_eq!(
                fixture
                    .store
                    .create(user("run-1", "first"))
                    .await
                    .unwrap_err()
                    .to_string(),
                "temporary storage failure"
            );
            fixture.create().await;
            fixture.store.delete(ID).await.unwrap();
            fixture.store.delete(ID).await.unwrap();
            assert!(!Path::new(&fixture.file).exists());
            assert_eq!(fixture.syncs.get(), 2);
            assert_eq!(fixture.storage.opens.get(), 2);
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn does_not_load_or_write_through_a_link_or_accept_a_directory() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let target = format!("{}.target", fixture.file);
            fs::rename(&fixture.file, &target).await.unwrap();
            fs::symlink(&target, &fixture.file).await.unwrap();
            let before = fs::read(&target).await.unwrap();
            assert!(fixture.store.load(ID).await.is_err());
            assert!(
                fixture
                    .store
                    .append_assistant(answer("run-1"))
                    .await
                    .is_err()
            );
            assert_eq!(fs::read(&target).await.unwrap(), before);
            fs::remove_file(&fixture.file).await.unwrap();
            fs::create_dir(&fixture.file).await.unwrap();
            assert_eq!(
                fixture.store.load(ID).await.unwrap_err().to_string(),
                "Direct session source is not a regular file"
            );
        })
        .await;
}

async fn bun_snapshot(root: &str, command: &str, id: &str) -> Value {
    let output = tokio::process::Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/direct-session-file.ts"
        ))
        .args([root, command, id])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn bun_and_rust_share_exact_session_rows_and_file_bytes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let original = bun_snapshot(&fixture.storage.root, "write", ID).await;
            let ours = fixture.store.load(ID).await.unwrap();
            let header = serde_json::to_value(&ours.header).unwrap();
            assert_eq!(header, original["header"]);
            assert_eq!(
                serde_json::to_value(&ours.records).unwrap(),
                original["records"]
            );
            fixture
                .store
                .append_assistant(DirectAssistantInput {
                    checkpoint: Some(checkpoint()),
                    ..answer("run-1")
                })
                .await
                .unwrap();
            let records = fixture.store.load(ID).await.unwrap().records;
            let reopened = bun_snapshot(&fixture.storage.root, "read", ID).await;
            assert_eq!(serde_json::to_value(&records).unwrap(), reopened["records"]);
            let expected_bytes = format!(
                "{}\n{}\n{}\n",
                serde_json::to_string(&header).unwrap(),
                serde_json::to_string(&records[0]).unwrap(),
                serde_json::to_string(&records[1]).unwrap()
            );
            assert_eq!(reopened["bytes"].as_str(), Some(expected_bytes.as_str()));
            assert!(
                reopened["bytes"]
                    .as_str()
                    .unwrap()
                    .starts_with(original["bytes"].as_str().unwrap())
            );
        })
        .await;
}

#[tokio::test]
async fn steps_the_parse_of_a_long_session_before_all_rows_are_ready() {
    let header = DirectSessionHeaderV1 {
        schema_version: 1,
        owner_id: OWNER.into(),
        session_id: ID.into(),
        created_at: NOW.into(),
    };
    let mut raw = serde_json::to_vec(&header).unwrap();
    raw.push(b'\n');
    for index in 0..32_000 {
        serde_json::to_writer(
            &mut raw,
            &DirectUserRecordV1 {
                at: NOW.into(),
                run_id: format!("run-{index}"),
                content: "synthetic".into(),
                attachments: Vec::new(),
            },
        )
        .unwrap();
        raw.push(b'\n');
    }
    let mut parse = std::pin::pin!(parse_session_file(&raw, OWNER, ID));
    assert!(
        futures::poll!(parse.as_mut()).is_pending(),
        "the long parse did not yield to the event loop"
    );
    assert_eq!(parse.await.unwrap().records.len(), 32_000);
}

#[tokio::test]
async fn load_every_record_without_holding_the_event_loop_for_the_whole_file() {
    use std::{
        future::poll_fn,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use garcon_base::event_loop_stalls::{ActivityTracker, EventLoopStallOptions};

    const RUNS: usize = 40_000;
    const LABEL: &str = "direct-session-parse";
    const SAMPLE_MS: f64 = 1.0;
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let mut raw = Vec::new();
            for index in 0..RUNS {
                let run_id = format!("run-{}", index + 1);
                if index > 0 {
                    serde_json::to_writer(
                        &mut raw,
                        &DirectUserRecordV1 {
                            at: NOW.into(),
                            run_id: run_id.clone(),
                            content: format!("request {index}"),
                            attachments: vec![],
                        },
                    )
                    .unwrap();
                    raw.push(b'\n');
                }
                serde_json::to_writer(
                    &mut raw,
                    &DirectAssistantRecordV1 {
                        at: NOW.into(),
                        run_id,
                        content: format!("answer {index}"),
                        checkpoint: None,
                    },
                )
                .unwrap();
                raw.push(b'\n');
            }
            let mut file = OpenOptions::new()
                .append(true)
                .open(&fixture.file)
                .await
                .unwrap();
            file.write_all(&raw).await.unwrap();
            file.flush().await.unwrap();
            drop(file);
            drop(raw);

            let tracker = Rc::new(ActivityTracker::default());
            let longest_gap = Rc::new(Cell::new(0.0_f64));
            let (sampled, mut samples) = tokio::sync::watch::channel(());
            let stop = tracker.monitor_event_loop_stalls(
                {
                    let longest_gap = longest_gap.clone();
                    move |sample| {
                        if sample.activities.iter().any(|label| label == LABEL) {
                            longest_gap.set(longest_gap.get().max(sample.stall_ms + SAMPLE_MS));
                        }
                        sampled.send_replace(());
                    }
                },
                EventLoopStallOptions {
                    interval_ms: Some(SAMPLE_MS),
                    threshold_ms: Some(0.0),
                },
            );
            samples.changed().await.unwrap();
            let (finish_control, control_finished) = mpsc::channel::<()>();
            let (ready, control_ready) = tokio::sync::oneshot::channel();
            let machine = thread::spawn(move || {
                let interval = Duration::from_secs_f64(SAMPLE_MS / 1_000.0);
                let mut worst = Duration::ZERO;
                ready.send(()).unwrap();
                loop {
                    let start = Instant::now();
                    if control_finished.recv_timeout(interval) != Err(mpsc::RecvTimeoutError::Timeout) {
                        return worst;
                    }
                    worst = worst.max(start.elapsed().saturating_sub(interval));
                }
            });
            control_ready.await.unwrap();
            let mut longest_poll = Duration::ZERO;
            let loaded = tracker
                .with_activity(LABEL, async {
                    let mut load = std::pin::pin!(fixture.store.load(ID));
                    let loaded = poll_fn(|context| {
                        let start = Instant::now();
                        let result = load.as_mut().poll(context);
                        longest_poll = longest_poll.max(start.elapsed());
                        result
                    })
                    .await
                    .unwrap();
                    samples.borrow_and_update();
                    samples.changed().await.unwrap();
                    loaded
                })
                .await;
            stop();
            drop(finish_control);
            let machine_late_ms = machine.join().unwrap().as_secs_f64() * 1_000.0;
            assert_eq!(loaded.records.len(), RUNS * 2);
            let Some(DirectSessionRecordV1::Assistant(last)) = loaded.records.last() else {
                panic!("expected the final assistant record");
            };
            assert_eq!(last.run_id, format!("run-{RUNS}"));
            assert_eq!(last.content, format!("answer {}", RUNS - 1));
            let gap = longest_gap.get();
            // Only lateness beyond the idle control thread's budget counts against the load.
            let charged_gap_ms = (gap - 2.0 * machine_late_ms).max(0.0);
            eprintln!("{LABEL}: longest core poll {longest_poll:?}; maximum timer gap {gap} ms; machine lateness {machine_late_ms:.1} ms; charged gap {charged_gap_ms:.1} ms");
            assert!(
                longest_poll < Duration::from_millis(50),
                "{LABEL}: longest core poll {longest_poll:?} crossed the 50 ms bound"
            );
            assert!(gap > 0.0, "{LABEL}: sampled no timer gap during the load");
            // As in the fork check, a loaded machine can delay timers independently of the work.
            let cores = thread::available_parallelism().map_or(1, usize::from) as f64;
            let load = std::fs::read_to_string("/proc/loadavg")
                .ok()
                .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
                .unwrap_or(0.0);
            if load > cores {
                eprintln!(
                    "{LABEL}: timer-gap bound not evaluated: machine load {load} exceeds its {cores} cores (gap {gap} ms)"
                );
                return;
            }
            assert!(charged_gap_ms < 50.0, "{LABEL}: charged gap {charged_gap_ms:.1} ms crossed the 50 ms bound");
        })
        .await;
}

fn import_request(store: &DirectSessionStore, id: &str) -> AgentHistoryImportRequest {
    AgentHistoryImportRequest {
        chat: AgentChatReference {
            chat_id: "synthetic-chat".into(),
            agent_id: OWNER.into(),
            agent_session_id: Some(id.into()),
            project_path: "/synthetic".into(),
            model: "model".into(),
            native_session: Some(store.native_reference(id).unwrap()),
            carry_over_revision: "seed".into(),
            native_seed_receipt: None,
            settings: AgentSettingsEnvelope {
                owner_id: OWNER.into(),
                schema_version: 1,
                values: serde_json::json!({}).into(),
            },
        },
        signal: Default::default(),
    }
}

#[tokio::test]
async fn resolves_and_describes_only_the_exact_durable_native_session() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let facets = DirectNativeSessions(fixture.store.clone());
            let request = import_request(&fixture.store, ID);
            assert_eq!(
                facets
                    .resolve_native_session(request.clone())
                    .await
                    .unwrap(),
                request.chat.native_session
            );
            assert_eq!(
                facets.describe_source(request.clone()).await.unwrap(),
                Some(AgentTranscriptSourceLocation::FilesystemPath {
                    value: fixture.file.clone()
                })
            );
            let mut absent = request.clone();
            absent.chat.agent_session_id = None;
            absent.chat.native_session = None;
            assert_eq!(facets.resolve_native_session(absent).await.unwrap(), None);
            let mut alien = request;
            alien.chat.native_session.as_mut().unwrap().owner_id = "other".into();
            let error = facets.resolve_native_session(alien).await.unwrap_err();
            unavailable_error(error.as_ref());
        })
        .await;
}

fn unavailable_error<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> &'a AgentIntegrationError {
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert!(!error.retryable);
    error
}

#[tokio::test]
async fn imports_normalized_history_with_exact_timestamps_and_attachment_data() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture
                .store
                .create(DirectUserInput {
                    content: format!("first{FILE_CONTEXT_SEPARATOR}synthetic-file-context"),
                    attachments: vec![AgentAttachment {
                        kind: AgentAttachmentKind::Image,
                        data: "data:image/png;base64,Zml4dHVyZQ==".into(),
                        name: None,
                        mime_type: "image/png".into(),
                    }],
                    ..user("run-1", "first")
                })
                .await
                .unwrap();
            fixture
                .store
                .append_assistant(answer("run-1"))
                .await
                .unwrap();
            let facets = DirectNativeSessions(fixture.store.clone());
            let request = import_request(&fixture.store, ID);
            let batches: Vec<_> = facets.load(request, None).try_collect().await.unwrap();
            assert_eq!(batches.len(), 1);
            assert_eq!(batches[0].len(), 2);
            let ChatMessage::User(row) = &batches[0][0].message else {
                panic!("expected first user row")
            };
            assert_eq!(row.timestamp, NOW);
            assert_eq!(row.content, "first");
            let image = &row.images.as_ref().unwrap()[0];
            assert_eq!(image.name, "");
            assert_eq!(image.mime_type.as_deref(), Some("image/png"));
            assert_eq!(image.data, "data:image/png;base64,Zml4dHVyZQ==");
            let ChatMessage::Assistant(row) = &batches[0][1].message else {
                panic!("expected assistant row")
            };
            assert_eq!(row.timestamp, NOW);
            assert_eq!(row.content, "answer");
        })
        .await;
}

#[tokio::test]
async fn discovers_a_corrupt_selected_history_but_fails_visibly_when_importing_it() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            let original = fs::read_to_string(&fixture.file).await.unwrap();
            fs::write(&fixture.file, format!("{original}{{SYNTHETIC_SENTINEL}}\n"))
                .await
                .unwrap();
            let request = import_request(&fixture.store, ID);
            let facets = DirectNativeSessions(fixture.store.clone());
            assert!(
                facets
                    .describe_source(request.clone())
                    .await
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                facets
                    .resolve_native_session(request.clone())
                    .await
                    .unwrap(),
                request.chat.native_session
            );
            let error = facets
                .load(request.clone(), None)
                .try_collect::<Vec<_>>()
                .await
                .unwrap_err();
            let error = unavailable_error(error.as_ref());
            assert_eq!(
                error.message,
                "This conversation cannot be loaded because its Direct history is unavailable."
            );
            assert_eq!(error.details.as_ref().unwrap()["causeName"], "TypeError");
            assert_eq!(
                error.details.as_ref().unwrap()["causeCode"],
                "INVALID_HISTORY"
            );
            assert!(!format!("{error:?}").contains("SYNTHETIC_SENTINEL"));
            let missing = facets
                .resolve_native_session(import_request(&fixture.store, OTHER_ID))
                .await
                .unwrap_err();
            unavailable_error(missing.as_ref());
        })
        .await;
}

#[tokio::test]
async fn releases_only_the_selected_file_and_treats_repeated_deletion_as_success() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.create().await;
            fixture
                .store
                .create(DirectUserInput {
                    session_id: OTHER_ID.into(),
                    ..user("run-2", "other")
                })
                .await
                .unwrap();
            let request = import_request(&fixture.store, ID);
            let facets = DirectNativeSessions(fixture.store.clone());
            let mut mismatch = request.clone();
            mismatch.chat.agent_session_id = Some(OTHER_ID.into());
            assert!(
                facets
                    .release(AgentNativeSessionReleaseRequest {
                        request: mismatch,
                        reason: AgentNativeSessionReleaseReason::Deleted
                    })
                    .await
                    .is_err()
            );
            let release = AgentNativeSessionReleaseRequest {
                request,
                reason: AgentNativeSessionReleaseReason::Deleted,
            };
            facets.release(release.clone()).await.unwrap();
            facets.release(release.clone()).await.unwrap();
            assert!(!Path::new(&fixture.file).exists());
            assert!(fixture.store.inspect(OTHER_ID).await.is_ok());
            let error = facets
                .resolve_native_session(release.request)
                .await
                .unwrap_err();
            unavailable_error(error.as_ref());
        })
        .await;
}
