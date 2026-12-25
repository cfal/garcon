use std::{
    cell::{Cell, RefCell},
    error::Error,
    path::Path,
};

use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::UserMessage,
    transcript_seed::{NativeSeedPlacement, NativeSeedReceiptInput, create_native_seed_receipt},
};
use garcon_interface::{
    native_history::{AgentNativeSessionAccess, AgentNativeSessionReleaseRequest},
    native_message_source::{
        NativeMessageSourceInput, NativeSourced, attach_native_message_source,
    },
    transcript::{AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use tokio::io::AsyncWriteExt;

use super::super::fork_jsonl::{ForkEntryRewrite, ForkTranscriptTransformResult};
use super::*;
use crate::native_session::evidence_source::AgentNativeEvidenceSnapshot;

const SOURCE: &str = concat!(
    "{\"type\":\"session\",\"sessionId\":\"source-id\"}\n",
    "{\"type\":\"message\",\"content\":\"first\"}\n",
    "{\"type\":\"message\",\"content\":\"second\"}\n",
);

struct Evidence {
    codec: Rc<PathNativeSessionCodec>,
    source: String,
    resolutions: RefCell<Vec<Option<AgentNativeSessionRef>>>,
    resolve_stored: Cell<bool>,
    verification_failure: RefCell<Option<Box<dyn Error>>>,
    cancel_verification: Cell<bool>,
    load_failure: RefCell<Option<Box<dyn Error>>>,
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for Evidence {
    async fn resolve_native_session(
        &self,
        request: AgentNativeEvidenceRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        self.resolutions
            .borrow_mut()
            .push(request.chat.native_session.clone());
        if self.resolve_stored.get() {
            return Ok(request.chat.native_session);
        }
        Ok(self.codec.encode(PathNativeSessionValue {
            path: Some(self.source.clone()),
            agent_session_id: request.chat.agent_session_id,
            model_endpoint_id: None,
        }))
    }

    async fn describe_source(
        &self,
        request: AgentNativeEvidenceRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        Ok(self
            .codec
            .decode(request.chat.native_session.as_ref())?
            .path
            .map(|value| AgentTranscriptSourceLocation::FilesystemPath { value }))
    }

    async fn release(&self, _: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentNativeEvidenceSource for Evidence {
    async fn load(
        &self,
        request: AgentNativeEvidenceRequest,
    ) -> ExecutorResult<AgentNativeEvidenceSnapshot> {
        let path = self
            .codec
            .decode(request.chat.native_session.as_ref())?
            .path
            .ok_or("no path")?;
        if path != self.source
            && let Some(failure) = self.verification_failure.borrow_mut().take()
        {
            return Err(failure);
        }
        if path != self.source && self.cancel_verification.get() {
            request.signal.cancel();
        }
        check_signal(Some(&request.signal))?;
        if let Some(failure) = self.load_failure.borrow_mut().take() {
            return Err(failure);
        }
        Ok(AgentNativeEvidenceSnapshot {
            messages: load_messages(&path).await?,
        })
    }
}

async fn load_messages(path: &str) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    let content = fs::read_to_string(path).await?;
    let mut messages = Vec::new();
    let mut offset = 0;
    for (index, line) in content.lines().enumerate() {
        let entry = if line.is_empty() {
            Value::Null
        } else {
            garcon_js::json::parse(line)?
        };
        if entry["type"] == "message"
            && let Some(content) = entry["content"].as_str()
        {
            let mut row = NativeSourced::new(ChatMessage::User(UserMessage {
                timestamp: "2026-07-20T00:00:00.000Z".into(),
                content: content.into(),
                images: None,
                metadata: None,
                presentation: None,
            }));
            attach_native_message_source(
                &mut row,
                Some(NativeMessageSourceInput {
                    line_number: Some((index + 1) as f64),
                    byte_offset: Some(offset as f64),
                    within_source_ordinal: Some(0.0),
                    ..Default::default()
                }),
            );
            messages.push(row);
        }
        offset += line.len() + 1;
    }
    Ok(messages)
}

async fn visible_messages(path: &str) -> Vec<ChatMessage> {
    load_messages(path)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.value)
        .collect()
}

async fn fixture(
    root: &Path,
) -> (
    Rc<Evidence>,
    JsonlNativeForkingOptions,
    AgentNativeForkRequest,
) {
    let source = root.join("source.jsonl");
    fs::write(&source, SOURCE).await.unwrap();
    let codec = Rc::new(PathNativeSessionCodec::new("test"));
    let evidence = Rc::new(Evidence {
        codec: codec.clone(),
        source: source.to_string_lossy().into_owned(),
        resolutions: RefCell::default(),
        resolve_stored: Cell::new(false),
        verification_failure: RefCell::default(),
        cancel_verification: Cell::new(false),
        load_failure: RefCell::default(),
    });
    let target = root
        .join("fixed-target.jsonl")
        .to_string_lossy()
        .into_owned();
    let options = JsonlNativeForkingOptions {
        native_evidence: evidence.clone(),
        native_sessions: codec.clone(),
        rewrite_entry: Some(Rc::new(|entry, context| {
            if entry["type"] == "session" {
                let mut entry = entry.as_value().clone();
                entry["sessionId"] = json!(context.target_agent_session_id);
                return Ok(ForkEntryRewrite::Replace(entry.into()));
            }
            Ok(ForkEntryRewrite::Unchanged)
        })),
        create_rewrite_entry: None,
        fork_whole_session: None,
        transform_entries: None,
        create_target_path: Some(Rc::new(move |_| Ok(target.clone()))),
        allow_unmaterialized_whole_session: false,
        semantic_digest: None,
    };
    let settings = AgentSettingsEnvelope {
        owner_id: "test".into(),
        schema_version: 1,
        values: json!({}).into(),
    };
    let project_path = root.to_string_lossy().into_owned();
    let request = AgentNativeForkRequest {
        expected_project_path: None,
        chat_id: "target".into(),
        project_path: project_path.clone(),
        model: "synthetic-model".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        settings: settings.clone(),
        endpoint: None,
        signal: CancellationToken::new(),
        source: AgentChatReference {
            chat_id: "source".into(),
            agent_id: "test".into(),
            agent_session_id: Some("source-id".into()),
            project_path,
            model: "synthetic-model".into(),
            native_session: codec.encode(PathNativeSessionValue {
                path: Some(root.join("stale.jsonl").to_string_lossy().into_owned()),
                agent_session_id: Some("source-id".into()),
                model_endpoint_id: None,
            }),
            carry_over_revision: "revision".into(),
            native_seed_receipt: None,
            settings,
        },
        at_user_input: false,
        prompted: false,
        prompted_tip_meta: None,
        provider_meta: Some(json!({"lineNumber":2,"withinSourceOrdinal":0}).into()),
    };
    (evidence, options, request)
}

#[tokio::test]
async fn uses_one_resolved_source_for_point_lookup_and_copying_despite_a_stored_stale_path() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, options, mut request) = fixture(root.path()).await;
    request.provider_meta = Some(json!({"lineNumber":3,"withinSourceOrdinal":0}).into());
    let recorded = request.source.native_session.clone();
    let codec = options.native_sessions.clone();
    let fork = create_jsonl_native_forking(options);
    let AgentNativeForkOutcome::Materialized { session } = fork.fork(request, None).await.unwrap()
    else {
        panic!("expected materialized fork");
    };
    let target = root.path().join("fixed-target.jsonl");
    let native = codec.decode(session.native_session.as_ref()).unwrap();
    assert_eq!(Path::new(native.path.as_deref().unwrap()), target);
    assert_eq!(
        visible_messages(native.path.as_deref().unwrap()).await,
        visible_messages(&evidence.source).await
    );
    assert_eq!(*evidence.resolutions.borrow(), [recorded]);
    fork.discard(session, CancellationToken::new(), None)
        .await
        .unwrap();
    assert!(!target.exists());
}

#[tokio::test]
async fn forks_through_the_ledger_row_selected_by_provider_metadata() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    let source = concat!(
        "{\"type\":\"session\",\"sessionId\":\"source-id\"}\n",
        "{\"type\":\"fallback\",\"content\":\"suppressed duplicate\"}\n",
        "{\"type\":\"message\",\"content\":\"first\"}\n",
        "{\"type\":\"message\",\"content\":\"second\"}\n",
    );
    fs::write(&evidence.source, source).await.unwrap();
    let source_rows = load_messages(&evidence.source).await.unwrap();
    request.provider_meta = Some(
        serde_json::to_value(get_native_message_revision_source(&source_rows[1]).unwrap())
            .unwrap()
            .into(),
    );
    let rewrite = options.rewrite_entry.take().unwrap();
    options.rewrite_entry = Some(Rc::new(move |entry, context| {
        if entry["type"] == "fallback" && context.retained_message_count == Some(0) {
            Ok(ForkEntryRewrite::Replace(
                json!({"type": "filtered"}).into(),
            ))
        } else {
            rewrite(entry, context)
        }
    }));
    let AgentNativeForkOutcome::Materialized { session } = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap()
    else {
        panic!("expected materialized fork");
    };
    let native = evidence
        .codec
        .decode(session.native_session.as_ref())
        .unwrap();
    let rows = load_messages(native.path.as_deref().unwrap())
        .await
        .unwrap();
    let messages: Vec<_> = rows
        .iter()
        .map(|row| match &row.value {
            ChatMessage::User(user) => user.content.as_str(),
            other => panic!("unexpected fixture message {other:?}"),
        })
        .collect();
    assert_eq!(messages, ["first", "second"]);
}

#[tokio::test]
async fn persists_the_provider_supplied_target_path_immediately() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, request) = fixture(root.path()).await;
    options.create_target_path = Some(Rc::new({
        let parent = root.path().to_owned();
        move |input| {
            Ok(parent
                .join(format!("provider-{}.jsonl", input.target_agent_session_id))
                .to_str()
                .unwrap()
                .into())
        }
    }));
    let AgentNativeForkOutcome::Materialized { session } = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap()
    else {
        panic!("expected materialized fork");
    };
    let native = evidence
        .codec
        .decode(session.native_session.as_ref())
        .unwrap();
    let path = native.path.unwrap();
    assert_eq!(
        Path::new(&path),
        root.path()
            .join(format!("provider-{}.jsonl", session.agent_session_id))
    );
    assert!(
        fs::read_to_string(path)
            .await
            .unwrap()
            .contains("\"content\":\"first\"")
    );
}

#[tokio::test]
async fn allows_appends_after_the_selected_provider_native_prefix() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, options, mut request) = fixture(root.path()).await;
    request.provider_meta = Some(json!({"lineNumber":3,"withinSourceOrdinal":0}).into());
    let before = visible_messages(&evidence.source).await;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&evidence.source)
        .await
        .unwrap();
    file.write_all(b"{\"type\":\"message\",\"content\":\"appended while running\"}\n")
        .await
        .unwrap();
    file.flush().await.unwrap();
    drop(file);
    let AgentNativeForkOutcome::Materialized { session } = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap()
    else {
        panic!("expected materialized fork");
    };
    let native = evidence
        .codec
        .decode(session.native_session.as_ref())
        .unwrap();
    assert_eq!(
        visible_messages(native.path.as_deref().unwrap()).await,
        before
    );
    assert_eq!(load_messages(&evidence.source).await.unwrap().len(), 3);
}

#[tokio::test]
async fn resolves_the_source_before_the_native_whole_session_callback() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    request.provider_meta = None;
    request.source.native_session = None;
    options.fork_whole_session = Some(Rc::new(move |request| {
        let evidence = evidence.clone();
        Box::pin(async move {
            assert_eq!(
                evidence
                    .codec
                    .decode(request.source.native_session.as_ref())?
                    .path
                    .as_deref(),
                Some(evidence.source.as_str())
            );
            Ok(Some(AgentEstablishedSession {
                agent_session_id: "forked-session".into(),
                native_session: None,
                native_seed_receipt: None,
            }))
        })
    }));
    let AgentNativeForkOutcome::Materialized { session } = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap()
    else {
        panic!("expected materialized fork");
    };
    assert_eq!(session.agent_session_id, "forked-session");
    assert!(!root.path().join("fixed-target.jsonl").exists());
}

fn seed_receipt() -> garcon_contract::transcript_seed::NativeSeedReceipt {
    create_native_seed_receipt(NativeSeedReceiptInput {
        agent_session_id: "source-id",
        placement: NativeSeedPlacement::UserPrefix,
        prefix: "first",
        format: None,
    })
    .unwrap()
}

#[tokio::test]
async fn retargets_a_receipt_only_when_the_fork_preserves_its_recorded_prefix() {
    for preserve in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (_, mut options, mut request) = fixture(root.path()).await;
        let receipt = seed_receipt();
        request.source.native_seed_receipt = Some(receipt.clone());
        if !preserve {
            request.provider_meta = None;
            options.rewrite_entry = Some(Rc::new(|entry, _| {
                if entry["content"] == "first" {
                    let mut entry = entry.as_value().clone();
                    entry["content"] = json!("rewritten");
                    Ok(ForkEntryRewrite::Replace(entry.into()))
                } else {
                    Ok(ForkEntryRewrite::Unchanged)
                }
            }));
        }
        let AgentNativeForkOutcome::Materialized { session } = create_jsonl_native_forking(options)
            .fork(request, None)
            .await
            .unwrap()
        else {
            panic!("expected materialized fork");
        };
        assert_eq!(
            session.native_seed_receipt,
            preserve.then_some(garcon_contract::transcript_seed::NativeSeedReceipt {
                agent_session_id: session.agent_session_id,
                ..receipt
            })
        );
    }
}

#[tokio::test]
async fn removes_an_untransformed_whole_session_fork_cancelled_during_receipt_verification() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    evidence.cancel_verification.set(true);
    options.rewrite_entry = None;
    request.provider_meta = None;
    request.source.native_seed_receipt = Some(seed_receipt());
    let signal = request.signal.clone();
    let error = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap_err();
    assert!(signal.is_cancelled());
    let abort = check_signal(Some(&signal)).unwrap_err();
    assert_eq!(error.to_string(), abort.to_string());
    assert!(!root.path().join("fixed-target.jsonl").exists());
}

#[tokio::test]
async fn refuses_a_point_in_a_source_the_provider_has_not_written_yet_as_source_missing() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, options, request) = fixture(root.path()).await;
    fs::remove_file(&evidence.source).await.unwrap();
    let failure = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap_err();
    assert_missing_source(failure.as_ref());
    assert!(!root.path().join("fixed-target.jsonl").exists());
}

fn assert_missing_source(failure: &(dyn Error + 'static)) {
    let failure = failure.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        failure.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert!(failure.retryable);
    assert_eq!(
        failure.message,
        "The source native transcript is unavailable"
    );
    assert_eq!(
        failure.details.as_ref().unwrap()["nativeForkReason"],
        "source-missing"
    );
}

#[tokio::test]
async fn preserves_the_typed_source_missing_and_invalid_metadata_distinction_during_point_lookup() {
    for reason in ["source-missing", "invalid-metadata"] {
        let root = tempfile::tempdir().unwrap();
        let (evidence, options, request) = fixture(root.path()).await;
        let original = Box::new(AgentIntegrationError::new(
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE,
            "Native history unavailable",
            false,
            json!({"reason": reason}).as_object().cloned(),
        ));
        let identity = std::ptr::from_ref(original.as_ref());
        evidence.load_failure.replace(Some(original));
        let error = create_jsonl_native_forking(options)
            .fork(request, None)
            .await
            .unwrap_err();
        if reason == "invalid-metadata" {
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert!(std::ptr::eq(error, identity));
            assert_eq!(
                error.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert!(!error.retryable);
            assert_eq!(error.to_string(), "Native history unavailable");
            assert_eq!(
                error.details.as_ref().unwrap()["reason"],
                "invalid-metadata"
            );
        } else {
            assert_missing_source(error.as_ref());
        }
        assert!(!root.path().join("fixed-target.jsonl").exists());
    }
}

#[tokio::test]
async fn rejects_a_retained_prefix_mutation_observed_while_copying() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    let source = SOURCE.replacen(
        "{\"type\":\"message\"",
        "{\"type\":\"fallback\",\"content\":\"suppressed duplicate\"}\n{\"type\":\"message\"",
        1,
    );
    fs::write(&evidence.source, &source).await.unwrap();
    request.provider_meta = Some(json!({"lineNumber":4,"withinSourceOrdinal":0}).into());
    options.rewrite_entry = Some(Rc::new(move |entry, _| {
        if entry["type"] == "fallback" {
            std::fs::write(
                &evidence.source,
                source.replace("suppressed duplicate", "changed native context"),
            )?;
        }
        Ok(ForkEntryRewrite::Unchanged)
    }));
    let error = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::SOURCE_REVISION_CHANGED
    );
    assert_eq!(
        error.message,
        "Source transcript changed while the fork was being created"
    );
    assert!(error.retryable);
    assert!(!root.path().join("fixed-target.jsonl").exists());
}

#[tokio::test]
async fn verifies_the_semantic_digest_of_the_materialized_prefix() {
    for expected in ["first", "second"] {
        let root = tempfile::tempdir().unwrap();
        let (_, mut options, request) = fixture(root.path()).await;
        options.transform_entries = Some(Rc::new(move |input| {
            Box::pin(async move {
                Ok(ForkTranscriptTransformResult {
                    entries: input.selected_entries,
                    expected_semantic_digest: Some(expected.to_owned()),
                })
            })
        }));
        options.semantic_digest = Some(Rc::new(|rows| {
            Box::pin(async move {
                let [ChatMessage::User(user)] = rows else {
                    panic!("expected exactly the selected user row");
                };
                Ok(user.content.clone())
            })
        }));
        let result = create_jsonl_native_forking(options)
            .fork(request, None)
            .await;
        let target = root.path().join("fixed-target.jsonl");
        if expected == "first" {
            assert!(matches!(
                result.unwrap(),
                AgentNativeForkOutcome::Materialized { .. }
            ));
            assert!(target.exists());
        } else {
            let error = result.unwrap_err();
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(
                error.code,
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert_eq!(
                error.message,
                "The provider-native fork did not preserve its selected prefix"
            );
            assert!(!error.retryable);
            assert!(!target.exists());
        }
    }
}

#[tokio::test]
async fn rejects_an_uncorrelated_prompt_before_resolving_native_history() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, options, mut request) = fixture(root.path()).await;
    evidence.resolve_stored.set(true);
    request.source.native_session = None;
    request.at_user_input = true;
    request.provider_meta = Some(json!({}).into());
    let fork = create_jsonl_native_forking(options);
    let error = fork.fork(request, None).await.unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(error.details, missing_native_point().details);
    assert!(error.retryable);
    assert!(evidence.resolutions.borrow().is_empty());
}

#[tokio::test]
async fn rejects_a_selected_row_that_cannot_be_found_in_native_history() {
    let root = tempfile::tempdir().unwrap();
    let (_, mut options, mut request) = fixture(root.path()).await;
    options.create_target_path = Some(Rc::new(|_| {
        panic!("missing point must not create a target")
    }));
    let fork = create_jsonl_native_forking(options);
    for missing in [json!({"entryId": "missing"}), json!({"lineNumber": 99})] {
        request.provider_meta = Some(missing.into());
        let error = fork.fork(request.clone(), None).await.unwrap_err();
        let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
        assert_eq!(
            error.code,
            AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
        );
        assert!(error.retryable);
        assert_eq!(
            error.details.as_ref().unwrap()["nativeForkReason"],
            "not-settled"
        );
    }
    assert_source_only(root.path()).await;
}

async fn assert_source_only(root: &Path) {
    let mut files = fs::read_dir(root).await.unwrap();
    assert_eq!(
        files.next_entry().await.unwrap().unwrap().file_name(),
        "source.jsonl"
    );
    assert!(files.next_entry().await.unwrap().is_none());
}

#[tokio::test]
async fn propagates_verification_read_failures_and_removes_the_fork_target() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, options, mut request) = fixture(root.path()).await;
    let original = Box::new(AgentIntegrationError::new(
        AgentIntegrationErrorCode::PROVIDER_FAILURE,
        "Provider transcript read failed",
        true,
        None,
    ));
    let identity = std::ptr::from_ref(original.as_ref());
    evidence.verification_failure.replace(Some(original));
    request.source.native_seed_receipt = Some(seed_receipt());
    let failure = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap_err();
    let failure = failure.downcast_ref::<AgentIntegrationError>().unwrap();
    assert!(std::ptr::eq(failure, identity));
    assert_eq!(failure.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
    assert!(failure.retryable);
    assert_source_only(root.path()).await;
}

#[tokio::test]
async fn leaves_a_whole_session_fork_without_a_source_session_unmaterialized() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    evidence.resolve_stored.set(true);
    options.allow_unmaterialized_whole_session = true;
    request.provider_meta = None;
    request.source.agent_session_id = None;
    request.source.native_session = None;
    assert_eq!(
        create_jsonl_native_forking(options)
            .fork(request, None)
            .await
            .unwrap(),
        AgentNativeForkOutcome::Unmaterialized
    );
    assert_source_only(root.path()).await;
}

#[tokio::test]
async fn rejects_a_whole_session_fork_whose_recorded_session_has_no_transcript_path() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    evidence.resolve_stored.set(true);
    options.allow_unmaterialized_whole_session = true;
    request.provider_meta = None;
    request.source.native_session = evidence.codec.encode(PathNativeSessionValue {
        path: None,
        agent_session_id: request.source.agent_session_id.clone(),
        model_endpoint_id: None,
    });
    let failure = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap_err();
    let failure = failure.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        failure.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert_source_only(root.path()).await;
}

#[tokio::test]
async fn refuses_a_whole_session_fork_whose_source_file_is_missing_as_not_found() {
    let root = tempfile::tempdir().unwrap();
    let (evidence, mut options, mut request) = fixture(root.path()).await;
    evidence.resolve_stored.set(true);
    options.allow_unmaterialized_whole_session = true;
    request.provider_meta = None;
    request.source.native_session = evidence.codec.encode(PathNativeSessionValue {
        path: Some(
            root.path()
                .join("absent.jsonl")
                .to_string_lossy()
                .into_owned(),
        ),
        agent_session_id: request.source.agent_session_id.clone(),
        model_endpoint_id: None,
    });
    let failure = create_jsonl_native_forking(options)
        .fork(request, None)
        .await
        .unwrap_err();
    let failure = failure.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        failure.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert!(failure.retryable);
    assert_eq!(
        failure.details.as_ref().unwrap()["nativeForkReason"],
        "source-not-found"
    );
    assert_source_only(root.path()).await;
}
