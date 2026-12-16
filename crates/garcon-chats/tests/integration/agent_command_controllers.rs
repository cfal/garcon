use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_chats::{
    agent_command_replies::{AgentCommandNotice, AgentCommandNotices},
    chat_id_discovery_controller::{
        ChatIdDiscoveryController, ChatIdDiscoveryControllerOptions, ChatIdDiscoveryExecution,
        ChatIdDiscoveryRequest,
    },
};
use garcon_contract::chat_id::ChatId;
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    sqlite_operations::LedgerResult,
    store::{LedgerKey, LedgerPin, WritablePinError},
};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const SOURCE: &str = "1000000000000001";
const VIEW: &str = "11111111-1111-4111-8111-111111111111";
const NEXT_VIEW: &str = "22222222-2222-4222-8222-222222222222";
const AT: &str = "1970-01-01T00:00:00.000Z";

#[derive(Default)]
struct Fixture {
    events: RefCell<Vec<Value>>,
    discovery_deliveries: Cell<usize>,
}

impl AgentCommandNotices for Fixture {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, _: &str) -> LedgerResult<Option<TranscriptViewId>> {
        Ok(Some(transcript_view_id(VIEW).unwrap()))
    }

    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> LedgerResult<()> {
        self.events.borrow_mut().push(json!({
            "chatId": chat,
            "viewId": view,
            "title": notice.title,
            "content": notice.content,
            "detail": notice.detail,
            "at": notice.at,
        }));
        Ok(())
    }
}

async fn until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("operation settled");
}

impl ChatIdDiscoveryExecution for Fixture {
    fn deliver_control_input(
        &self,
        request: ChatIdDiscoveryRequest<ChatId>,
        content: String,
        _: CancellationToken,
        on_control_run: Rc<dyn Fn(String)>,
    ) -> LedgerResult<LocalBoxFuture<'static, LedgerResult<()>>> {
        assert_eq!(request.chat_id.as_str(), SOURCE);
        assert_eq!(
            content,
            format!("<garcon-chat-id>{SOURCE}</garcon-chat-id>")
        );
        self.discovery_deliveries
            .set(self.discovery_deliveries.get() + 1);
        on_control_run("control-run".into());
        Ok(Box::pin(async { Ok(()) }))
    }
}

#[tokio::test]
async fn tlv5_chat_id_discovery_06_records_one_disabled_notice_without_delivery() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let tasks = TaskTracker::new();
            let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
                execution: fixture.clone(),
                notices: fixture.clone(),
                is_enabled: Rc::new(|| false),
                on_error: None,
                tasks: tasks.clone(),
            });
            controller.request(ChatIdDiscoveryRequest {
                chat_id: SOURCE.into(),
                view_id: transcript_view_id(VIEW).unwrap(),
                run_id: Some("initial-run".into()),
                at: AT.into(),
            });
            tasks.close();
            tasks.wait().await;
            assert_eq!(fixture.discovery_deliveries.get(), 0);
            assert_eq!(
                fixture.events.borrow().as_slice(),
                [json!({
                    "chatId": SOURCE,
                    "viewId": VIEW,
                    "title": "Chat ID auto-discovery",
                    "content": "Chat ID auto-discovery is disabled.",
                    "detail": { "type": "chat-id-discovery-failure", "reason": "disabled" },
                    "at": AT,
                })]
            );
        })
        .await;
}

#[tokio::test]
async fn discovery_checks_enablement_before_rejecting_an_invalid_chat_id() {
    for (enabled, reason) in [(false, "disabled"), (true, "delivery-failed")] {
        let fixture = Rc::new(Fixture::default());
        let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
            execution: fixture.clone(),
            notices: fixture.clone(),
            is_enabled: Rc::new(move || enabled),
            on_error: None,
            tasks: Default::default(),
        });
        controller.request(ChatIdDiscoveryRequest {
            chat_id: "invalid".into(),
            view_id: transcript_view_id(VIEW).unwrap(),
            run_id: None,
            at: AT.into(),
        });
        assert_eq!(fixture.discovery_deliveries.get(), 0);
        let events = fixture.events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["chatId"], "invalid");
        assert_eq!(events[0]["detail"]["reason"], reason);
    }
}

#[tokio::test]
async fn suppresses_uncorrelated_markers_after_its_control_turn() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let controller = ChatIdDiscoveryController::new(ChatIdDiscoveryControllerOptions {
                execution: fixture.clone(),
                notices: fixture.clone(),
                is_enabled: Rc::new(|| true),
                on_error: None,
                tasks: Default::default(),
            });
            let mut input = ChatIdDiscoveryRequest {
                chat_id: SOURCE.into(),
                view_id: transcript_view_id(VIEW).unwrap(),
                run_id: Some("initial-run".into()),
                at: AT.into(),
            };
            controller.request(input.clone());
            until(|| fixture.events.borrow().len() == 1).await;
            input.run_id = Some("control-run".into());
            controller.request(input.clone());
            controller.note_user_input(SOURCE, &transcript_view_id(NEXT_VIEW).unwrap());
            controller.request(input.clone());
            input.run_id = None;
            controller.request(input.clone());
            controller.note_user_input(SOURCE, &input.view_id);
            controller.request(input.clone());
            tokio::task::yield_now().await;
            assert_eq!(fixture.discovery_deliveries.get(), 1);
            assert_eq!(fixture.events.borrow().len(), 1);
            assert_eq!(
                fixture.events.borrow()[0]["detail"]["type"],
                "chat-id-disclosure"
            );
            input.run_id = Some("control-run".into());
            controller.request(input.clone());
            until(|| fixture.events.borrow().len() == 2).await;
            assert_eq!(fixture.discovery_deliveries.get(), 2);

            controller.discard(SOURCE);
            input.run_id = None;
            controller.request(input);
            until(|| fixture.events.borrow().len() == 3).await;
            assert_eq!(fixture.discovery_deliveries.get(), 3);
        })
        .await;
}
