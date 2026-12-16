use std::cell::RefCell;

use garcon_ledger::{
    contracts::transcript_view_id,
    store::{
        InitializeViewInput, LedgerKeyError, LedgerPin, TranscriptLedgerStore, WritablePinError,
    },
};

use super::*;

struct Delivery {
    store: Rc<TranscriptLedgerStore>,
    offers: RefCell<Vec<ServerControlInput>>,
    notices: RefCell<Vec<AgentCommandNotice>>,
}

impl AgentCommandNotices for Delivery {
    fn capture_chat_key(&self, chat: &str) -> Result<Option<LedgerKey>, LedgerKeyError> {
        self.store.capture_chat_key(chat).map(Some)
    }

    fn probe_existing_pinned<'a>(
        &'a self,
        key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(async move { Ok(self.store.probe_existing_pinned(key).await?) })
    }

    fn existing_current_view(&self, chat: &str) -> LedgerResult<Option<TranscriptViewId>> {
        Ok(self
            .store
            .existing_current_view(chat)?
            .map(|view| view.view_id))
    }

    fn append_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()> {
        self.notices.borrow_mut().push(notice);
        Ok(())
    }
}

#[async_trait(?Send)]
impl InterAgentMessageAdoption for Delivery {
    async fn ensure(
        &self,
        chat: &str,
        _: Option<&LedgerKey>,
        _: &CancellationToken,
    ) -> LedgerResult<TranscriptViewId> {
        self.existing_current_view(chat)?
            .ok_or_else(|| "Missing test view".into())
    }
}

#[async_trait(?Send)]
impl InterAgentMessageExecution for Delivery {
    async fn offer_checked_message(
        &self,
        chat: &str,
        input: ServerControlInput,
        _: &CancellationToken,
        _: f64,
        guards: CheckedMessageGuards,
    ) -> LedgerResult<ServerControlDisposition> {
        assert!((guards.admission)());
        if let Some(check) = guards.workflow {
            assert!(check.allows(chat, &input.transcript_view_id));
        }
        self.offers.borrow_mut().push(input);
        Ok(ServerControlDisposition::Delivered)
    }
}

#[tokio::test]
async fn checked_delivery_preserves_sender_privacy_and_requires_workflow_authority() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let target = ChatId::parse_str("1700000000000001").unwrap();
            let source = ChatId::parse_str("1700000000000002").unwrap();
            let view = transcript_view_id("00000000-0000-4000-8000-000000000001").unwrap();
            let delivery = Rc::new(Delivery {
                store: Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                ),
                offers: RefCell::default(),
                notices: RefCell::default(),
            });
            let controller = InterAgentMessageController::new(InterAgentMessageControllerOptions {
                adoption: delivery.clone(),
                notices: delivery.clone(),
                execution: delivery.clone(),
                chat_mutation_lock: Rc::new(KeyedLock::new()),
            });
            let run_id = "run-00000000000000000000000000000001";
            let signal = CancellationToken::new();
            let send = |origin| {
                controller.send_checked(
                    CheckedMessage {
                        origin,
                        recipients: std::slice::from_ref(&target),
                        body: "Synthetic",
                        at: "2026-01-01T00:00:00Z",
                    },
                    &signal,
                    Rc::new(|| true),
                )
            };
            let visible_sender = CheckedMessageOrigin::Chat {
                chat_id: &source,
                hide_sender: false,
            };
            assert_eq!(
                send(visible_sender).await.unwrap(),
                [DeliveryResult::Failed {
                    chat_id: target.clone(),
                    reason: Failure::TargetNotFound
                }]
            );
            delivery
                .store
                .seed_view_for_test(
                    &target,
                    InitializeViewInput {
                        view_id: Some(view.clone()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            let missing = BTreeMap::new();
            assert_eq!(
                send(CheckedMessageOrigin::Workflow {
                    run_id,
                    guards: &missing
                })
                .await
                .unwrap(),
                [DeliveryResult::Failed {
                    chat_id: target.clone(),
                    reason: Failure::TargetUnavailable
                }]
            );
            let guards = BTreeMap::from([(
                target.clone(),
                WorkflowMessageCheck::new(target.clone(), view, || true),
            )]);
            for (origin, envelope, sender) in [
                (
                    visible_sender,
                    format!("<garcon-message from=\"{source}\">\nSynthetic\n</garcon-message>"),
                    Some(source.clone()),
                ),
                (
                    CheckedMessageOrigin::Chat {
                        chat_id: &source,
                        hide_sender: true,
                    },
                    "<garcon-message>\nSynthetic\n</garcon-message>".into(),
                    None,
                ),
                (
                    CheckedMessageOrigin::Workflow {
                        run_id,
                        guards: &guards,
                    },
                    format!(
                        "<garcon-message>\nWorkflow run {run_id}:\n\nSynthetic\n</garcon-message>"
                    ),
                    None,
                ),
            ] {
                assert_eq!(
                    send(origin).await.unwrap(),
                    [DeliveryResult::Delivered {
                        chat_id: target.clone()
                    }]
                );
                let input = delivery.offers.borrow_mut().pop().unwrap();
                assert_eq!(input.content, envelope);
                let notice = delivery.notices.borrow_mut().pop().unwrap();
                assert_eq!(notice.content, "Synthetic");
                assert_eq!(
                    notice.detail,
                    TranscriptNoticeDetail::InterAgentMessageReceived {
                        from_chat_id: sender
                    }
                );
                assert_eq!(*input.receipt.unwrap().detail, notice.detail);
            }
            assert!(delivery.offers.borrow().is_empty());
            assert!(delivery.notices.borrow().is_empty());
            delivery.store.close_for_test().await.unwrap();
        })
        .await;
}
