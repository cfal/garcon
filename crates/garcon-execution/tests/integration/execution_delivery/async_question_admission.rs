use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    async_user_questions::{
        AsyncQuestionReply, AsyncQuestionReplySource, async_question_reply_text,
    },
    chat_message_coercion::ChatMessageMetadata,
    chat_types::UserMessage,
    error_codes::ErrorCode,
    run_or_steer::{RunOrSteerRoute, next_run_or_steer_route},
};
use garcon_execution::{
    accepted_input_handler::AcceptedSteerDelivery,
    execution_ownership::ExecutionOwnership,
    session_types::AgentSteerOptions,
    steer_input_delivery::{SteerInputDelivery, SteerInputDeliveryHost, SteerInputDeliveryOptions},
    steering_errors::{SteerDeliveryError, SteerDeliveryFailureOutcome},
    types::{ExecutionOperationResult, UserInputAdmissionOptions},
};
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerUserInputDetail, TranscriptViewId},
    service::{AppendInput, TranscriptLedgerService},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{SteerFake, TURN, attempt, new_ids};

const CHAT: &str = "1000000000000001";
const MESSAGE: &str = "synthetic-message";

struct LedgerAdmission {
    ledger: TranscriptLedgerService,
    view: TranscriptViewId,
}

#[async_trait(?Send)]
impl SteerInputDeliveryHost for LedgerAdmission {
    fn is_shutting_down(&self) -> bool {
        false
    }

    async fn admit_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        let mut metadata = ChatMessageMetadata::default();
        metadata.question_reply = options.question_reply.clone();
        let detail = LedgerUserInputDetail {
            client_message_id: options.client_message_id.clone(),
            message: UserMessage {
                content: content.into(),
                timestamp: "2026-01-01T00:00:00.000Z".into(),
                images: None,
                presentation: None,
                metadata: Some(metadata),
            },
            attachments: vec![],
            steer: true,
            preamble_boundary: None,
            preamble_prefix_receipt: None,
        };
        Ok(self
            .ledger
            .append_input_and_compose(
                chat,
                AppendInput {
                    view_id: &self.view,
                    detail: &detail,
                    excluded_ordinals: None,
                    preamble_boundary: None,
                    preambles: &[],
                },
            )?
            .inserted)
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        self.ledger.discard_prepared_input(chat, client_message_id);
        Ok(())
    }
}

#[tokio::test]
async fn a_turn_ending_after_durable_answer_admission_cannot_authorize_a_second_run() {
    tokio::task::LocalSet::new().run_until(check()).await;
}

async fn check() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let store = Rc::new(TranscriptLedgerStore::new_managed(path, Default::default()).unwrap());
    let _pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let view = store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let host = Rc::new(LedgerAdmission {
        ledger: TranscriptLedgerService::new(store, Default::default()),
        view: view.view_id.clone(),
    });
    let reply = AsyncQuestionReply {
        question_id: "question".into(),
        question: "Which environment?".into(),
        answer: "Staging".into(),
        source: Some(AsyncQuestionReplySource {
            chat_id: CHAT.into(),
            transcript_view_id: view.view_id.as_str().into(),
            ordinal: 1,
        }),
    };
    let content = async_question_reply_text(&reply);
    let ownership = Rc::new(ExecutionOwnership::new(new_ids()));
    let attempt = attempt(TURN);
    ownership.install_attempt(CHAT, attempt.clone()).unwrap();
    let runner = Rc::new(SteerFake {
        spec: Value::Null,
        attempt: attempt.clone(),
        effects: RefCell::default(),
    });
    let delivery = SteerInputDelivery::new(
        SteerInputDeliveryOptions {
            turn_runner: runner.clone(),
            ownership,
            host: host.clone(),
        },
        new_ids(),
    );
    let target = delivery.capture_target(CHAT, None).await.unwrap().unwrap();
    let (admitted, confirm_admitted) = oneshot::channel();
    let (finish, settled) = oneshot::channel();
    let pending = delivery.deliver(AcceptedSteerDelivery {
        chat_id: CHAT,
        content: &content,
        provider_content: &content,
        options: AgentSteerOptions {
            client_request_id: "synthetic-request".into(),
            client_message_id: MESSAGE.into(),
            transcript_view_id: view.view_id.as_str().into(),
            question_reply: Some(reply.clone()),
        },
        target: &target,
        after_pending_registered: Box::new(|_| {
            Box::pin(async {
                admitted.send(()).unwrap();
                settled.await.unwrap();
                Ok(())
            })
        }),
        user_message_presentation: None,
        script_profile: Default::default(),
    });
    let read_during_admission = async {
        confirm_admitted.await.unwrap();
        let reader = Rc::new(TranscriptLedgerStore::new_managed(path, Default::default()).unwrap());
        let rows = reader
            .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
            .await
            .unwrap();
        let [row] = rows.as_slice() else {
            panic!("expected one committed answer: {rows:?}")
        };
        let LedgerRowData::UserInput { detail } = &row.data else {
            panic!("expected user input: {row:?}")
        };
        assert_eq!(detail.client_message_id.as_deref(), Some(MESSAGE));
        assert_eq!(detail.message.content, content);
        assert_eq!(
            detail
                .message
                .metadata
                .as_ref()
                .unwrap()
                .question_reply
                .as_ref(),
            Some(&reply)
        );
        assert!(detail.steer);
        attempt.mark_settled();
        finish.send(()).unwrap();
        (reader, rows)
    };
    let (result, (reader, rows)) = tokio::join!(pending, read_during_admission);
    let error = result
        .unwrap_err()
        .downcast::<SteerDeliveryError>()
        .unwrap();
    assert_eq!(error.domain.code, ErrorCode::STEER_NOT_DELIVERED);
    assert_eq!(error.outcome, SteerDeliveryFailureOutcome::NotSent);
    assert_eq!(
        next_run_or_steer_route(
            RunOrSteerRoute::Steer,
            f64::from(error.domain.status),
            Some(error.domain.code.as_str())
        ),
        None
    );
    assert_eq!(*runner.effects.borrow(), [json!(["capture", CHAT, null])]);
    let reread = reader
        .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
        .await
        .unwrap();
    assert_eq!(reread, rows);
    assert!(
        host.ledger
            .take_prepared_input(CHAT, Some(MESSAGE))
            .is_none()
    );
}
