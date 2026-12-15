use garcon_contract::{
    chat_row_contracts::{AddChatRowRequest, AddChatRowStatus},
    script::{ScriptAddRow, ScriptAddRowResult, ScriptFunction},
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};

use super::*;

fn select_target(source: &str, target: Option<&ChatId>) -> Option<(ChatId, ScriptPermissionKey)> {
    let chat = ChatId::parse_str(target.map_or(source, ChatId::as_str)).ok()?;
    let permission = if chat.as_str() == source {
        ScriptPermissionKey::AddRow
    } else {
        ScriptPermissionKey::AddRowOther
    };
    Some((chat, permission))
}

fn message_id(source: &str, target: &ChatId, reference: Option<&str>) -> String {
    match reference {
        Some(value) => format!("script-row:{source}:{target}:ref:{value}"),
        None => uuid::Uuid::new_v4().to_string(),
    }
}

const ROW_SUMMARY: &str = "Append a display-only transcript row";

fn row_details(row: &AddChatRowRequest, executor: &str, reference: Option<&str>) -> Vec<String> {
    let options = serde_json::json!({
        "presentation": row.presentation,
        "format": row.format,
        "disclosure": row.disclosure,
        "title": row.title,
        "ref": reference,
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
        let index = request.index;
        let refused = || row_error(index);
        let origin = &request.invocation.origin;
        let source = origin.ledger_key.chat_id();
        let (chat, permission) =
            select_target(source, input.chat_id.as_ref()).ok_or_else(refused)?;
        self.preflight(request, &[permission])?;
        if !input.is_valid() || self.scope.ownership.has_pending(&chat) {
            return Err(refused());
        }
        let scope = self.scope.clone();
        let owner = ReturnedChat::capture(&scope.chats, &chat, None).map_err(|_| refused())?;
        let revision = scope
            .chats
            .script_policy(&chat)
            .ok_or_else(refused)?
            .revision;
        let key = scope.store.capture_chat_key(&chat).map_err(|_| refused())?;
        let deadline = request.budget.deadline();
        let view = {
            let pin = tokio::select! {
                biased;
                () = request.signal.cancelled() => None,
                result = tokio::time::timeout_at(deadline, scope.store.probe_existing_pinned(&key)) => {
                    result.ok().and_then(Result::ok).flatten()
                }
            }.ok_or_else(refused)?;
            scope
                .store
                .current_view_for_pin(&key, &pin)
                .ok()
                .flatten()
                .ok_or_else(refused)?
                .view_id
        };
        self.check_request(request)?;
        let exact = digest(&(
            &chat,
            key.epoch,
            key.incarnation_id(),
            view.as_str(),
            &owner.executor_id,
            &owner.epoch,
            revision,
            input,
        ))
        .map_err(|_| refused())?;
        let id = message_id(source, &chat, input.r#ref.as_deref());
        let row = input
            .row_request(&chat, view.as_str(), &uuid::Uuid::new_v4().to_string(), &id)
            .ok_or_else(refused)?;
        let details = row_details(&row, &owner.executor_id, input.r#ref.as_deref());
        let current = move || {
            !scope.ownership.has_pending(&chat)
                && owner.is_current(&scope.chats)
                && scope
                    .chats
                    .script_policy(&chat)
                    .is_some_and(|policy| policy.revision == revision)
                && scope
                    .store
                    .capture_chat_key(&chat)
                    .is_ok_and(|now| now == key)
                && scope
                    .store
                    .existing_current_view(&chat)
                    .is_ok_and(|now| now.is_some_and(|entry| entry.view_id == view))
        };
        if !current() {
            return Err(refused());
        }
        let authority = self
            .authorize_workspace(request, permission, ROW_SUMMARY, details, exact)
            .await?;
        if !current() {
            return Err(refused());
        }
        authority.admit().map_err(|_| refused())?;
        let proof = authority.proof.take().ok_or_else(refused)?;
        let disclosure: ScriptDisclosureGuard =
            Rc::new(move || (authority.check)() && proof() && current());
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
        let answer = result
            .map(|row| {
                ScriptCallResult::AddRow(ScriptAddRowResult {
                    chat_id: row.chat_id,
                    transcript_view_id: row.transcript_view_id,
                    ordinal: row.ordinal,
                    duplicate: row.status == AddChatRowStatus::Duplicate,
                })
            })
            .map_err(|error| {
                if as_domain_error(error.as_ref())
                    .is_some_and(|error| error.code == ErrorCode::IDEMPOTENCY_CONFLICT)
                {
                    workspace_error(
                        index,
                        "IDEMPOTENCY_CONFLICT",
                        "This row reference was used with different content.",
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
            effect: Some(workspace_effect(index, ScriptFunction::AddRow, status)),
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
            "ref": "step-1",
        }))
        .unwrap();
        let row = input
            .row_request(&chat, "view", "request", "message")
            .unwrap();
        let details = row_details(&row, "local", input.r#ref.as_deref());
        assert!(ROW_SUMMARY.len() + details.iter().map(String::len).sum::<usize>() <= 12 * 1024);
        assert_eq!(details[0], format!("Chat {chat} on local"));
        for value in ["Progress", "#abcdef", "markdown", "collapsed", "step-1"] {
            assert!(details[1].contains(value));
        }
        assert!(details[2].contains("xxxx"));
        assert_eq!(row.content, input.body);
    }

    #[test]
    fn permission_follows_effective_chat() {
        let source = "1785337200123456";
        let own = ChatId::parse_str(source).unwrap();
        let other = ChatId::parse_str("1785337200123457").unwrap();
        for target in [None, Some(&own)] {
            assert_eq!(
                select_target(source, target),
                Some((own.clone(), ScriptPermissionKey::AddRow))
            );
        }
        assert_eq!(
            select_target(source, Some(&other)),
            Some((other, ScriptPermissionKey::AddRowOther))
        );
    }

    #[test]
    fn references_are_stable_and_scoped() {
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
