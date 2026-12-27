use super::*;
use garcon_contract::script::ScriptValue;
use garcon_stores::preambles::{errors::preamble_refusal, store::data::DataChange};

fn display(value: Option<&ScriptValue>) -> Result<String, serde_json::Error> {
    value
        .map(serde_json::to_string)
        .unwrap_or_else(|| Ok("Absent".into()))
}

fn approval_mode(sender: &MessageSender) -> ScriptApprovalMode {
    if sender.comparison_mode == PermissionMode::BypassPermissions {
        ScriptApprovalMode::Policy
    } else {
        ScriptApprovalMode::Once
    }
}

impl Operations {
    pub(super) async fn change_preamble_data(
        &self,
        request: &ScriptHostRequest<'_>,
        id: &str,
        key: &str,
        value: Option<&ScriptValue>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let refuse = || {
            error(
                request.index,
                function,
                "PREAMBLE_DATA_REFUSED",
                "This preamble cannot change that key.",
            )
        };
        let snapshot = request.preamble.ok_or_else(refuse)?;
        let expected = snapshot.values.get(key);
        let rules = vec![ScriptPermissionKey::PreambleData];
        let source = self.preflight(request, &rules)?;
        let sender = MessageSender::capture(&self.scope, &source.chat_id).ok_or_else(refuse)?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(&request.call, expected, &sender)).map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                workflow: None,
                summary: format!("Change data for {} across all chats", snapshot.title),
                details: vec![
                    format!("Key: {key}"),
                    format!("Old value: {}", display(expected).map_err(|_| refuse())?),
                    format!("New value: {}", display(value).map_err(|_| refuse())?),
                ],
            },
        };
        let permit = self
            .ask_with_mode(request, &source, &operation, approval_mode(&sender))
            .await?;
        self.check_request(request)?;
        let disclosure = self.recheck_approval(request, permit, &operation)?;
        let change = DataChange::Write {
            key: key.into(),
            value: value.cloned(),
            expected: expected.cloned(),
            chat_id: Some(source.chat_id),
        };
        let guard = self.preamble_guard(request, sender, disclosure.clone(), id.to_owned());
        self.scope
            .preambles
            .guarded_data(id.into(), change, guard)
            .await
            .map_err(|cause| {
                let cause: Box<dyn std::error::Error> = cause.into();
                match preamble_refusal(cause.as_ref()) {
                    Some(reason) => error(request.index, function, reason.code, reason.message),
                    None => error(
                        request.index,
                        function,
                        "PREAMBLE_DATA_UNKNOWN",
                        "Check the preamble data before retrying the write.",
                    ),
                }
            })?;
        Ok(ScriptHostOutcome {
            answer: Ok(ScriptCallResult::PreambleData {}),
            effect: Some(ScriptEffect::Workspace {
                run_id: None,
                call_index: request.index,
                operation: request.call.function(),
                status: ScriptEffectStatus::Accepted,
            }),
            disclosure: Some(disclosure),
            after_result: None,
        })
    }

    fn preamble_guard(
        &self,
        request: &ScriptHostRequest<'_>,
        sender: MessageSender,
        disclosure: ScriptDisclosureGuard,
        id: String,
    ) -> ScriptDisclosureGuard {
        let scope = self.scope.clone();
        let signal = request.signal.clone();
        let deadline = request.budget.deadline();
        let prior = request.prior_disclosure.clone();
        let origin = request.invocation.origin.clone();
        let setting = matches!(request.call, ScriptCall::SetPreambleData { .. });
        Rc::new(move || {
            !signal.is_cancelled()
                && Instant::now() < deadline
                && prior()
                && disclosure()
                && scope.is_current(&origin)
                && MessageSender::capture(&scope, &sender.chat_id).as_ref() == Some(&sender)
                && origin.libraries.as_ref().is_some_and(|libraries| {
                    libraries
                        .iter()
                        .find(|library| library.id == id)
                        .and_then(|library| scope.preambles.data_access(library))
                        .is_some_and(|access| if setting { access.sets } else { access.deletes })
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_agents_running_their_own_tools_in_bypass_can_use_allow() {
        use PermissionMode::*;
        use garcon_contract::agents::DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID;
        for (agent, mode, expected) in [
            ("claude", Default, ScriptApprovalMode::Once),
            ("claude", Plan, ScriptApprovalMode::Once),
            ("claude", BypassPermissions, ScriptApprovalMode::Policy),
            (
                DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
                BypassPermissions,
                ScriptApprovalMode::Once,
            ),
        ] {
            let sender = MessageSender {
                chat_id: ChatId::parse_str("1700000000000001").unwrap(),
                ownership_epoch: "synthetic".into(),
                permission_mode: mode,
                comparison_mode: comparison_mode(agent, mode),
            };
            assert_eq!(approval_mode(&sender), expected);
        }
    }
}
