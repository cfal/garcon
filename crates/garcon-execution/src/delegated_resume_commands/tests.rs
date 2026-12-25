use std::{cell::Cell, path::Path, rc::Rc, time::Duration};

use futures::future::LocalBoxFuture;
use garcon_base::keyed_lock::KeyedLock;
use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
use garcon_interface::domain_error::DomainError;
use garcon_ledger::{
    contracts::{TranscriptView, TranscriptViewId, TranscriptViewStatus, transcript_view_id},
    store::InitializeViewInput,
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionErrorCode;
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet, time::timeout};

use super::*;
use crate::control_state::empty_stored_chat_execution_control;

const PARENT: &str = "1000000000000001";
const CHILD: &str = "1000000000000002";
const PARENT_VIEW: &str = "01010101-0101-4101-8101-010101010101";
const CHILD_VIEW: &str = "02020202-0202-4202-8202-020202020202";

#[derive(Clone, Copy)]
enum Adoption {
    Current,
    Unavailable,
    WaitForAbort,
}

struct Adopter {
    behavior: Adoption,
    entered: Notify,
    calls: Cell<usize>,
}

impl TranscriptViewAdoption for Adopter {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutionOperationResult<TranscriptView>> {
        let chat = key.chat_id();
        Box::pin(async move {
            assert!(matches!(chat, CHILD | PARENT), "{chat}");
            self.calls.set(self.calls.get() + 1);
            let signal = signal.expect("pre-admission adoption receives the source signal");
            self.entered.notify_one();
            match self.behavior {
                Adoption::Unavailable => {
                    return Err(DomainError::new(
                        ErrorCode::TRANSCRIPT_UNAVAILABLE,
                        "fixture history unavailable",
                        422,
                        false,
                    )
                    .into());
                }
                Adoption::WaitForAbort => signal.token().cancelled().await,
                Adoption::Current => {}
            }
            signal.check()?;
            Ok(TranscriptView {
                view_id: transcript_view_id(if chat == PARENT {
                    PARENT_VIEW
                } else {
                    CHILD_VIEW
                })
                .unwrap(),
                status: TranscriptViewStatus::Current,
                content_start_ordinal: 1,
                created_at: "2030-01-01T00:00:00.000Z".into(),
            })
        })
    }
}

async fn fixture(
    path: &Path,
    delegated: bool,
    behavior: Adoption,
) -> (
    CommandSupport,
    Rc<TranscriptLedgerStore>,
    Rc<Adopter>,
    TranscriptViewId,
    garcon_ledger::store::LedgerPin,
) {
    let chats = ChatRegistry::open(path).await.unwrap();
    for id in [PARENT, CHILD] {
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(id).unwrap(),
            "codex".into(),
            "fixture-model".into(),
            "/fixture".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: Vec::new(),
            },
        );
        if id == CHILD && delegated {
            entry.entry.parent_chat_id = Some(ChatId::parse_str(PARENT).unwrap());
        }
        chats.add_chat(entry).unwrap();
    }
    let transcripts = Rc::new(
        TranscriptLedgerStore::new_managed(path.to_str().unwrap(), Default::default()).unwrap(),
    );
    transcripts.register_chat_key(CHILD).unwrap();
    let pin = transcripts.pin_chat_for_test(PARENT).await.unwrap();
    let parent = transcripts
        .initialize_current_view(
            PARENT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(PARENT_VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let adoption = Rc::new(Adopter {
        behavior,
        entered: Notify::new(),
        calls: Cell::new(0),
    });
    let support = CommandSupport {
        chats,
        adoption: adoption.clone(),
        transcripts: transcripts.clone(),
        chat_mutation_lock: Rc::new(KeyedLock::new()),
        now: Rc::new(|| 0.0),
        tasks: Default::default(),
    };
    (support, transcripts, adoption, parent.view_id, pin)
}

fn request(view: &TranscriptViewId) -> AgentResumeRequest<'_> {
    AgentResumeRequest {
        source_chat_id: PARENT,
        source_view_id: view,
        chat_id: CHILD,
        command: "Fixture follow-up.",
        user_message_presentation: None,
        inter_agent_message: None,
        client_request_id: "fixture-request".into(),
        client_message_id: "fixture-message".into(),
    }
}

#[tokio::test]
async fn a_script_reply_carries_its_presentation_into_the_parent_input() {
    use garcon_chats::registry_contracts::ScriptLaunch;
    use garcon_contract::{
        cli_presentation::CliPresentation, user_message_presentation::UserMessagePresentation,
    };
    const LAUNCHED: &str = "1000000000000003";
    const LAUNCHED_VIEW: &str = "03030303-0303-4303-8303-030303030303";
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (support, transcripts, _, _, _pin) =
                fixture(root.path(), true, Adoption::Current).await;
            let parent = ChatId::parse_str(PARENT).unwrap();
            let mut launched = NewChatRegistryEntry::new(
                ChatId::parse_str(LAUNCHED).unwrap(),
                "codex".into(),
                "fixture-model".into(),
                "/fixture".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: Vec::new(),
                },
            );
            launched.entry.parent_chat_id = Some(parent.clone());
            launched.entry.script_launch = Some(ScriptLaunch {
                parent_chat_id: parent,
                reference: None,
                turn_id: "synthetic-turn".into(),
            });
            support.chats.add_chat(launched).unwrap();
            let _launched_pin = transcripts.pin_chat_for_test(LAUNCHED).await.unwrap();
            let source = transcripts
                .initialize_current_view(
                    LAUNCHED,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id(LAUNCHED_VIEW).unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            for presentation in [
                Some(UserMessagePresentation::Styled {
                    presentation: CliPresentation::Info,
                    title: Some("Synthetic report".into()),
                    collapsed: true,
                }),
                Some(UserMessagePresentation::Collapsed),
                None,
            ] {
                let prepared = prepare_message(
                    &support,
                    &transcripts,
                    AgentResumeRequest {
                        source_chat_id: LAUNCHED,
                        source_view_id: &source.view_id,
                        chat_id: PARENT,
                        command: "Fixture report.",
                        user_message_presentation: presentation.clone(),
                        inter_agent_message: None,
                        client_request_id: "fixture-request".into(),
                        client_message_id: "fixture-message".into(),
                    },
                    &CancellationToken::new(),
                    Recipient::Parent,
                    |_| Ok(()),
                )
                .await
                .unwrap();
                assert_eq!(prepared.chat_id.as_str(), PARENT);
                assert_eq!(prepared.user_message_presentation, presentation);
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_unauthorized_or_stale_resume_before_adoption() {
    LocalSet::new().run_until(async {
        for (delegated, expected) in [(false, ErrorCode::AGENT_RESUME_NOT_DELEGATED), (true, ErrorCode::STALE_TRANSCRIPT_VIEW)] {
            let root = tempfile::tempdir().unwrap();
            let (support, transcripts, adoption, _, _pin) = fixture(root.path(), delegated, Adoption::Current).await;
            let stale = transcript_view_id(CHILD_VIEW).unwrap();
            let result = prepare_resume(&support, &transcripts, request(&stale), &CancellationToken::new(), |_| panic!("unauthorized preflight")).await;
            let failure = resume_failure(result.unwrap_err());
            assert!(matches!(failure.kind, AgentResumeFailureKind::DomainOrValidation(code) if code == expected));
            assert_eq!(adoption.calls.get(), 0);
            assert!(transcripts.probe_current_view_for_test(CHILD).await.unwrap().is_none());
        }
    }).await;
}

#[tokio::test]
async fn unknown_child_is_refused_before_view_validation_or_adoption() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (support, transcripts, adoption, _, _pin) =
                fixture(root.path(), true, Adoption::Current).await;
            let stale = transcript_view_id(CHILD_VIEW).unwrap();
            let mut input = request(&stale);
            input.chat_id = "invalid";
            let error = prepare_resume(
                &support,
                &transcripts,
                input,
                &CancellationToken::new(),
                |_| panic!("unexpected preflight"),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                resume_failure(error).kind,
                AgentResumeFailureKind::DomainOrValidation(ErrorCode::AGENT_RESUME_NOT_DELEGATED)
            ));
            assert_eq!(adoption.calls.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn resumes_with_only_the_childs_adopted_view_and_exact_direct_input() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let (support, transcripts, adoption, view, _pin) = fixture(root.path(), true, Adoption::Current).await;
        let prepared = prepare_resume(&support, &transcripts, request(&view), &CancellationToken::new(), |_| Ok(())).await.unwrap();
        assert_eq!(serde_json::to_value(prepared).unwrap(), json!({
            "chatId": CHILD, "transcriptViewId": CHILD_VIEW, "command": "Fixture follow-up.", "images": [],
            "clientRequestId": "fixture-request", "clientMessageId": "fixture-message",
        }));
        assert_eq!(adoption.calls.get(), 1);
    }).await;
}

#[tokio::test]
async fn a_resume_preflight_refusal_does_not_adopt_the_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (support, transcripts, adoption, view, _pin) =
                fixture(root.path(), true, Adoption::Current).await;
            let error = prepare_resume(
                &support,
                &transcripts,
                request(&view),
                &CancellationToken::new(),
                |child| {
                    assert_eq!(child.model, "fixture-model");
                    Err(DomainError::new(
                        ErrorCode::VALIDATION_FAILED,
                        "fixture incompatible effort",
                        422,
                        false,
                    )
                    .into())
                },
            )
            .await
            .unwrap_err();
            assert!(matches!(
                resume_failure(error).kind,
                AgentResumeFailureKind::DomainOrValidation(ErrorCode::VALIDATION_FAILED)
            ));
            assert_eq!(adoption.calls.get(), 0);
            assert!(
                transcripts
                    .probe_current_view_for_test(CHILD)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
}

#[test]
fn a_refused_model_selection_is_a_definitive_resume_refusal() {
    let refusal: Box<dyn Error> = Box::new(ModelSelectionError::new(
        "Model is not exposed by endpoint fixture_endpoint: unexposed-model",
        ModelSelectionErrorCode::ModelNotFound,
    ));
    let failure = resume_failure(refusal);
    assert!(matches!(
        failure.kind,
        AgentResumeFailureKind::DomainOrValidation(ErrorCode::MODEL_SELECTION_ERROR)
    ));
    assert!(failure.cause.is::<ModelSelectionError>());
}

#[tokio::test]
async fn distinguishes_failed_and_cancelled_adoption_from_shared_admission_errors() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let (support, transcripts, _, view, _pin) = fixture(root.path(), true, Adoption::Unavailable).await;
        let error = prepare_resume(&support, &transcripts, request(&view), &CancellationToken::new(), |_| Ok(())).await.unwrap_err();
        let failure = resume_failure(error);
        assert!(matches!(failure.kind, AgentResumeFailureKind::Preparation));
        assert_eq!(failure.cause.to_string(), "Delegated child transcript could not be prepared before admission");
        assert_eq!(failure.cause.source().unwrap().to_string(), "fixture history unavailable");

        let root = tempfile::tempdir().unwrap();
        let (support, transcripts, adoption, view, _pin) = fixture(root.path(), true, Adoption::WaitForAbort).await;
        let parent_key = format!("chat:{PARENT}");
        let child_key = format!("chat:{CHILD}");
        let keys = [parent_key.as_str(), child_key.as_str()];
        let signal = CancellationToken::new();
        timeout(Duration::from_secs(5), async {
            let work = support.chat_mutation_lock.run_exclusive_many(&keys, || prepare_resume(&support, &transcripts, request(&view), &signal, |_| Ok(())));
            let stop = async { adoption.entered.notified().await; signal.cancel(); };
            let (result, ()) = tokio::join!(work, stop);
            assert!(result.unwrap_err().is::<LockAborted>());
            assert!(transcripts.probe_current_view_for_test(CHILD).await.unwrap().is_none());
            support.chat_mutation_lock.run_exclusive_many(&keys, || async {}).await;
        }).await.unwrap();

        let busy = CommandExecutionControlError { validation: validation(ErrorCode::SESSION_BUSY, "fixture busy", 409), control: Box::new(empty_stored_chat_execution_control("fixture-instance")) };
        assert!(matches!(resume_failure(Box::new(busy)).kind, AgentResumeFailureKind::DomainOrValidation(ErrorCode::SESSION_BUSY)));
        for (code, expected) in [(ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED, AgentPreambleRejectionReason::SlashCommandBlocked), (ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID, AgentPreambleRejectionReason::CompositionInvalid)] {
            let error: Box<dyn Error> = DomainError::new(code, "fixture preamble", 422, false).into();
            assert!(matches!(resume_failure(error).kind, AgentResumeFailureKind::Preamble(reason) if reason == expected));
        }
    }).await;
}

#[tokio::test]
async fn direct_parentage_alone_does_not_authorize_a_script_reply() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (support, transcripts, adoption, view, _pin) =
                fixture(root.path(), true, Adoption::Current).await;
            let mut input = request(&view);
            input.source_chat_id = CHILD;
            input.chat_id = PARENT;
            let failure = prepare_message(
                &support,
                &transcripts,
                input,
                &CancellationToken::new(),
                Recipient::Parent,
                |_| panic!("unauthorized preflight"),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                resume_failure(failure).kind,
                AgentResumeFailureKind::DomainOrValidation(ErrorCode::AGENT_RESUME_NOT_DELEGATED)
            ));
            assert_eq!(adoption.calls.get(), 0);
        })
        .await;
}
