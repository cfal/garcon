use garcon_contract::{
    chat_row_contracts::{AddChatRowRequest, AddChatRowResponse, AddChatRowStatus},
    script::{ScriptAddChatRow, ScriptAddRow, ScriptAddRowResult},
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};

use super::*;

fn message_id(source: &str, target: &ChatId, idempotency_key: Option<&str>) -> String {
    match idempotency_key {
        Some(value) => format!("script-row:{source}:{target}:ref:{value}"),
        None => uuid::Uuid::new_v4().to_string(),
    }
}

const ROW_SUMMARY: &str = "Append a display-only transcript row";

fn row_details(
    row: &AddChatRowRequest,
    executor: &str,
    idempotency_key: Option<&str>,
) -> Vec<String> {
    let options = serde_json::json!({
        "presentation": row.presentation,
        "format": row.format,
        "disclosure": row.disclosure,
        "title": row.title,
        "idempotency_key": idempotency_key,
    });
    vec![
        approval_preview(format!("Chat {} on {executor}", row.chat_id)),
        options.to_string(),
        approval_preview(serde_json::json!({"body": row.content}).to_string()),
    ]
}

fn row_error(index: u32) -> ScriptResultError {
    workspace_error(
        index,
        "ADD_ROW_FAILED",
        "The display row could not be added.",
    )
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn add_row(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptAddRow,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let chat = ChatId::parse_str(request.invocation.origin.ledger_key.chat_id())
            .map_err(|_| row_error(request.index))?;
        self.append_row(request, chat, input).await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn add_chat_row(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptAddChatRow,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        if input.chat_id.as_str() == request.invocation.origin.ledger_key.chat_id() {
            return Err(error(
                request.index,
                function_name(&request.call),
                "INVALID_ARGUMENT",
                "add_chat_row needs a chat other than this chat.",
            ));
        }
        self.append_row(request, input.chat_id.clone(), &input.row())
            .await
    }

    async fn append_row(
        &self,
        request: &ScriptHostRequest<'_>,
        chat: ChatId,
        input: &ScriptAddRow,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let index = request.index;
        let refused = || row_error(index);
        let origin = &request.invocation.origin;
        let source = origin.ledger_key.chat_id();
        let permission = request.call.function().permission();
        self.preflight(request, permission.as_slice())?;
        if !input.is_valid() {
            return Err(refused());
        }
        let target = read_chat::TranscriptTarget::for_request(&self.scope, request, &chat)
            .await
            .ok_or_else(refused)?;
        self.check_request(request)?;
        let exact = target.binding(input).map_err(|_| refused())?;
        let id = message_id(source, &chat, input.idempotency_key.as_deref());
        let row = input
            .row_request(
                &chat,
                target.view.as_str(),
                &uuid::Uuid::new_v4().to_string(),
                &id,
            )
            .ok_or_else(refused)?;
        let details = row_details(&row, target.executor_id(), input.idempotency_key.as_deref());
        let current = target.into_guard(self.scope.clone(), request.replaced.clone());
        let authority = self
            .authorize_workspace(request, permission, ROW_SUMMARY, details, exact)
            .await?;
        if !current() {
            return Err(refused());
        }
        authority.admit().map_err(|_| refused())?;
        let deadline = authority.deadline;
        let disclosure = authority.take_disclosure(current).ok_or_else(refused)?;
        let guard: AssertAuthority = Rc::new({
            let disclosure = disclosure.clone();
            let prior = request.prior_disclosure.clone();
            move || {
                if Instant::now() < deadline && prior() && disclosure() {
                    Ok(())
                } else {
                    Err(DomainError::new(
                        ErrorCode::STALE_TRANSCRIPT_VIEW,
                        "Row authority expired.",
                        409,
                        false,
                    ))
                }
            }
        });
        let result = tokio::select! {
            biased;
            () = request.signal.cancelled() => return Err(refused()),
            result = tokio::time::timeout_at(
                deadline,
                self.chat_rows.add_with_authority(row, request.signal, Some(guard)),
            ) => result.map_err(|_| refused())?,
        };
        let added = |row: AddChatRowResponse| ScriptAddRowResult {
            chat_id: row.chat_id,
            transcript_view_id: row.transcript_view_id,
            ordinal: row.ordinal,
            duplicate: row.status == AddChatRowStatus::Duplicate,
        };
        let other = matches!(request.call, ScriptCall::AddChatRow(_));
        let receipt = |result| {
            if other {
                ScriptCallResult::AddChatRow(result)
            } else {
                ScriptCallResult::AddRow(result)
            }
        };
        let answer = result.map(|row| receipt(added(row))).map_err(|error| {
            if as_domain_error(error.as_ref())
                .is_some_and(|error| error.code == ErrorCode::IDEMPOTENCY_CONFLICT)
            {
                workspace_error(
                    index,
                    "IDEMPOTENCY_CONFLICT",
                    "This row idempotency key was used with different content.",
                )
            } else {
                refused()
            }
        });
        let status = if answer.is_ok() {
            ScriptEffectStatus::Accepted
        } else {
            ScriptEffectStatus::Rejected
        };
        Ok(ScriptHostOutcome {
            answer,
            effect: Some(workspace_effect(
                index,
                request.call.function(),
                status,
                other.then(|| chat.to_string()),
            )),
            disclosure: Some(disclosure),
            after_result: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_body_keeps_row_options_visible_within_approval_budget() {
        let chat = ChatId::parse_str("1785337200123456").unwrap();
        let input: ScriptAddRow = serde_json::from_value(serde_json::json!({
            "body": "x".repeat(13_000),
            "title": "Progress",
            "color": "abcdef",
            "markdown": true,
            "collapsible": true,
            "idempotency_key": "step-1",
        }))
        .unwrap();
        let row = input
            .row_request(&chat, "view", "request", "message")
            .unwrap();
        let details = row_details(&row, "local", input.idempotency_key.as_deref());
        assert!(ROW_SUMMARY.len() + details.iter().map(String::len).sum::<usize>() <= 12 * 1024);
        assert_eq!(details[0], format!("Chat {chat} on local"));
        for value in ["Progress", "#abcdef", "markdown", "collapsed", "step-1"] {
            assert!(details[1].contains(value));
        }
        assert!(!details[1].contains("ref"));
        assert!(details[2].contains("xxxx"));
        assert_eq!(row.content, input.body);
    }

    #[test]
    fn idempotency_keys_are_stable_and_scoped() {
        let source = "1785337200123456";
        let own = ChatId::parse_str(source).unwrap();
        let other = ChatId::parse_str("1785337200123457").unwrap();
        let id = message_id(source, &own, Some("step"));
        assert_eq!(id, message_id(source, &own, Some("step")));
        assert_ne!(id, message_id(source, &other, Some("step")));
        assert_ne!(id, message_id(&other, &own, Some("step")));
        assert_ne!(
            message_id(source, &own, None),
            message_id(source, &own, None)
        );
    }
}
