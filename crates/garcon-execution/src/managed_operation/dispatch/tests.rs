use garcon_js::clock::SystemClock;
use serde_json::json;
use tokio::task::LocalSet;

use crate::command_ledger::{
    CommandLedgerChange, CommandLedgerDetail, CommandLedgerOptions, CommandTerminalStatus,
    LedgerAcceptInput,
};

use super::*;

const CHAT: &str = "1795810498303000";

fn failure() -> Box<dyn Error> {
    "synthetic dispatch failure".into()
}

async fn accepted(ledger: &CommandLedger, request: &str) -> CommandLedgerRecord {
    ledger
        .accept(&LedgerAcceptInput {
            command_type: "chat-start".into(),
            chat_id: CHAT.into(),
            client_request_id: request.into(),
            payload: json!({}).into(),
            turn_id: Some(format!("{request}-turn")),
            entry_id: None,
        })
        .await
        .unwrap();
    ledger
        .get_record(&command_ledger_key("chat-start", CHAT, request))
        .await
        .unwrap()
}

async fn failed(ledger: &CommandLedger, request: &str, code: &str) -> CommandLedgerRecord {
    let record = accepted(ledger, request).await;
    ledger
        .settle_terminal(
            &record.key,
            CommandTerminalStatus::Failed,
            [CommandLedgerChange::Detail(CommandLedgerDetail::ErrorCode(
                Some(code.into()),
            ))],
        )
        .await
        .unwrap();
    ledger.get_record(&record.key).await.unwrap()
}

#[tokio::test]
async fn only_unscheduled_or_compensated_session_refusals_are_definite() {
    LocalSet::new()
        .run_until(async {
            let ledger =
                CommandLedger::new(CommandLedgerOptions::default(), Rc::new(SystemClock)).unwrap();
            let refused = |record: Option<&CommandLedgerRecord>| {
                matches!(
                    classify_dispatch_failure(record, failure()),
                    ManagedDispatchError::Refused(_)
                )
            };
            let limit = || -> Box<dyn Error> {
                DomainError::new(ErrorCode::SESSION_LIMIT, "Session limit reached", 429, true)
                    .into()
            };
            let other = failed(&ledger, "other", "PROVIDER_FAILURE").await;
            assert!(matches!(
                classify_dispatch_failure(Some(&other), limit()),
                ManagedDispatchError::Uncertain(_)
            ));
            let mut record = failed(&ledger, "capacity", "SESSION_LIMIT").await;
            assert!(matches!(
                classify_dispatch_failure(Some(&record), limit()),
                ManagedDispatchError::Refused(_)
            ));
            assert!(!refused(Some(&record)));
            for command in ["agent-run", "fork-run"] {
                record.command_type = command.into();
                assert!(matches!(
                    classify_dispatch_failure(Some(&record), limit()),
                    ManagedDispatchError::Uncertain(_)
                ));
            }
            assert!(refused(None));
            assert!(refused(Some(
                &failed(&ledger, "pre-schedule", PRE_SCHEDULE_FAILURE_ERROR_CODE).await
            )));
            assert!(!refused(Some(&accepted(&ledger, "in-flight").await)));
            assert!(!refused(Some(
                &failed(&ledger, "provider", "PROVIDER_FAILURE").await
            )));
        })
        .await;
}
