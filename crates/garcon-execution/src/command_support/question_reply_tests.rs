use std::cell::RefCell;

use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    async_user_questions::AsyncQuestionReplySource, chat_types::parse_chat_message,
    preambles::ChatPreambleSelection,
};
use garcon_ledger::{
    codec::submission_fingerprint,
    contracts::{LedgerUserInputDetail, TranscriptViewStatus, transcript_view_id},
};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::*;

const CHAT: &str = "1111111111111111";
const VIEW: &str = "view";
const EPOCH: &str = "epoch";
const QUESTION: &str = "Which environment?";

fn reply() -> AsyncQuestionReply {
    AsyncQuestionReply {
        question_id: "question".into(),
        question: QUESTION.into(),
        answer: "Staging".into(),
        source: Some(AsyncQuestionReplySource {
            chat_id: CHAT.into(),
            transcript_view_id: VIEW.into(),
            ordinal: 5,
        }),
    }
}

fn message(value: Value) -> ChatMessage {
    parse_chat_message(&value).unwrap().unwrap()
}

type ReplayCall = (String, String, u64, u64, u64);

struct Fixture {
    _root: tempfile::TempDir,
    chats: Rc<ChatRegistry>,
    view: TranscriptView,
    row: LedgerRow,
    replay: RefCell<Vec<ReplayCall>>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let chats = ChatRegistry::open(root.path()).await.unwrap();
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(CHAT).unwrap(),
            "codex".into(),
            "fixture".into(),
            "/fixture".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        entry.entry.agent_ownership_epoch = EPOCH.into();
        chats.add_chat(entry).unwrap();
        let view = TranscriptView {
            view_id: transcript_view_id(VIEW).unwrap(),
            status: TranscriptViewStatus::Current,
            created_at: "2026-11-05T12:00:00.000Z".into(),
            content_start_ordinal: 1,
        };
        let row = LedgerRow {
            view_id: view.view_id.clone(),
            ordinal: 5,
            at: view.created_at.clone(),
            provider_meta: None,
            data: LedgerRowData::ProviderRow {
                message: message(json!({
                    "type":"assistant-message","content":QUESTION,
                    "questions":{"id":"set","questions":[
                        {"id":"question","prompt":QUESTION,"options":[],"allowFreeText":true}
                    ]}
                })),
            },
        };
        Self {
            _root: root,
            chats,
            view,
            row,
            replay: RefCell::default(),
        }
    }

    fn check(
        &self,
        reply: &AsyncQuestionReply,
        agent: &str,
        epoch: &str,
        content: &str,
    ) -> ExecutionOperationResult<()> {
        assert_question_reply_with(
            &self.chats,
            QuestionReplyInput {
                chat_id: CHAT,
                transcript_view_id: VIEW,
                content,
                expected_agent_id: Some(agent),
                expected_epoch: Some(epoch),
                reply: Some(reply),
            },
            |chat| {
                assert_eq!(chat, CHAT);
                Ok(Some(self.view.clone()))
            },
            |chat| {
                assert_eq!(chat, CHAT);
                Ok(5)
            },
            |chat, view, after, through, limit| {
                self.replay.borrow_mut().push((
                    chat.into(),
                    view.as_str().into(),
                    after,
                    through,
                    limit,
                ));
                Ok(vec![self.row.clone()])
            },
        )
    }
}

#[tokio::test]
async fn checks_the_exact_source_with_a_one_row_bounded_read() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let reply = reply();
            fixture
                .check(&reply, "codex", EPOCH, &async_question_reply_text(&reply))
                .unwrap();
            assert_eq!(
                *fixture.replay.borrow(),
                [(CHAT.to_owned(), VIEW.to_owned(), 4, 5, 1)]
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_prior_ownership_replaced_views_copied_references_and_substituted_questions() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = Fixture::new().await;
            let reply = reply();
            let text = async_question_reply_text(&reply);
            assert!(fixture.check(&reply, "other", EPOCH, &text).is_err());
            assert!(fixture.check(&reply, "codex", "old", &text).is_err());
            let mut changed = reply.clone();
            changed.source.as_mut().unwrap().chat_id = "copied-chat".into();
            assert!(fixture.check(&changed, "codex", EPOCH, &text).is_err());
            let mut changed = reply.clone();
            changed.source.as_mut().unwrap().transcript_view_id = "old".into();
            assert!(fixture.check(&changed, "codex", EPOCH, &text).is_err());
            let mut changed = reply.clone();
            changed.question_id = "absent".into();
            assert!(fixture.check(&changed, "codex", EPOCH, &text).is_err());
            assert!(
                fixture
                    .check(&reply, "codex", EPOCH, "different content")
                    .is_err()
            );
            fixture.view.content_start_ordinal = 6;
            assert!(fixture.check(&reply, "codex", EPOCH, &text).is_err());
            fixture.view.content_start_ordinal = 1;
            fixture.row.data = LedgerRowData::ProviderRow {
                message: message(json!({"type":"user-message","content":"Not a question"})),
            };
            assert!(fixture.check(&reply, "codex", EPOCH, &text).is_err());
        })
        .await;
}

#[test]
fn includes_answer_identity_and_source_in_durable_input_fingerprints() {
    let reply = reply();
    let ChatMessage::User(message) = message(json!({
        "type":"user-message","content":async_question_reply_text(&reply),
        "metadata":{"questionReply":reply},
    })) else {
        panic!("expected user input");
    };
    let detail = LedgerUserInputDetail {
        client_message_id: None,
        message,
        attachments: vec![],
        steer: true,
        preamble_boundary: None,
        preamble_prefix_receipt: None,
    };
    let fingerprint = submission_fingerprint(&detail).unwrap();
    let mut changed = detail.clone();
    let saved_reply = changed
        .message
        .metadata
        .as_mut()
        .unwrap()
        .question_reply
        .as_mut()
        .unwrap();
    saved_reply.question_id = "different".into();
    assert_ne!(submission_fingerprint(&changed).unwrap(), fingerprint);
    let mut changed = detail;
    let source = changed
        .message
        .metadata
        .as_mut()
        .unwrap()
        .question_reply
        .as_mut()
        .unwrap()
        .source
        .as_mut()
        .unwrap();
    source.ordinal = 8;
    assert_ne!(submission_fingerprint(&changed).unwrap(), fingerprint);
}

#[tokio::test]
async fn rejects_an_ahead_of_view_question_source_before_calling_the_replay_reader() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new().await;
            let mut reply = reply();
            reply.source.as_mut().unwrap().ordinal = 6;
            let error = fixture
                .check(&reply, "codex", EPOCH, &async_question_reply_text(&reply))
                .unwrap_err();
            let error = error.downcast_ref::<CommandValidationError>().unwrap();
            assert_eq!(error.code, ErrorCode::VALIDATION_FAILED);
            assert_eq!(error.status, 400);
            assert!(fixture.replay.borrow().is_empty());
        })
        .await;
}
