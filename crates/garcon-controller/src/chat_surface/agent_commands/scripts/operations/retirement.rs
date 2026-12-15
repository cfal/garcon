use super::*;
use garcon_chats::{agent_delegation::is_direct_delegated_child, store::RegistryDurability};
use garcon_contract::{
    error_codes::ErrorCode,
    script::{ScriptChatReceipt, ScriptChildTarget},
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_stores::settings::ChatOrderStateMutationResult;

fn stale() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "Child retirement is no longer authorized.",
        409,
        false,
    )
}

fn idle_authority(
    guard: AssertAuthority,
    owns_execution: impl Fn() -> bool + 'static,
) -> AssertAuthority {
    Rc::new(move || {
        guard()?;
        if owns_execution() {
            return Err(stale());
        }
        Ok(())
    })
}

impl Operations {
    pub(super) async fn retire_child(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptChildTarget,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let refuse = || {
            error(
                request.index,
                function,
                "CHILD_COMMAND_REFUSED",
                "Retirement requires a current idle direct child.",
            )
        };
        let rules = vec![ScriptPermissionKey::RetireChild];
        let source = self.preflight(request, &rules)?;
        let chat = &input.chat_id;
        let entry = self.scope.chats.get_chat(chat).ok_or_else(refuse)?;
        if !is_direct_delegated_child(&source.chat_id, chat, entry.parent_chat_id.as_deref())
            || self.coordinator.owns_execution(chat)
        {
            return Err(refuse());
        }
        let parent_revision = self.scope.chats.parent_revision(chat).ok_or_else(refuse)?;
        let target = capture_target(&self.scope, chat).ok_or_else(refuse)?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(
                &request.call,
                &target,
                parent_revision,
                &entry.script_launch,
            ))
            .map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                summary: "Archive a direct child and revoke its reply permission".into(),
                details: vec![format!(
                    "{chat} on {} ({})",
                    target.executor_id, target.project
                )],
            },
        };
        let permit = self.ask(request, &source, &operation).await?;
        self.check_request(request)?;
        let permit = self
            .approvals
            .recheck(permit, &operation)
            .map_err(|cause| policy_error(request.index, function, cause))?;
        let approvals = self.approvals.clone();
        let disclosure: ScriptDisclosureGuard =
            Rc::new(move || approvals.recheck_disclosure(&permit).is_ok());
        let scope = self.scope.clone();
        let prior = request.prior_disclosure.clone();
        let deadline = request.budget.deadline();
        let origin = request.invocation.origin.clone();
        let signal = request.signal.clone();
        let current = disclosure.clone();
        let guard: AssertAuthority = Rc::new(move || {
            if signal.is_cancelled()
                || Instant::now() >= deadline
                || !prior()
                || !current()
                || !scope.is_current(&origin)
                || scope.chats.parent_revision(&target.chat_id) != Some(parent_revision)
                || capture_target(&scope, &target.chat_id).as_ref() != Some(&target)
                || !scope.chats.get_chat(&target.chat_id).is_some_and(|child| {
                    child.parent_chat_id.as_ref() == Some(&source.chat_id)
                        && (child.script_launch.is_none()
                            || child.script_launch == entry.script_launch)
                })
            {
                return Err(stale());
            }
            Ok(())
        });
        let (answer, status) = match self.archive_settled(chat, guard).await {
            Ok(()) => (
                Ok(ScriptCallResult::RetireChild(ScriptChatReceipt {
                    chat_id: chat.clone(),
                })),
                ScriptEffectStatus::Accepted,
            ),
            Err(cause) if cause.is::<garcon_base::keyed_lock::LockAborted>() => {
                (Err(refuse()), ScriptEffectStatus::Rejected)
            }
            Err(_) => (
                Err(error(
                    request.index,
                    function,
                    "CHILD_OUTCOME_UNKNOWN",
                    "The child may have been retired in part or in full.",
                )),
                ScriptEffectStatus::Unknown,
            ),
        };
        Ok(ScriptHostOutcome {
            answer,
            disclosure: Some(disclosure),
            after_result: None,
            effect: Some(ScriptEffect::Workspace {
                call_index: request.index,
                operation: request.call.function(),
                status,
            }),
        })
    }

    pub(super) async fn archive_settled(
        &self,
        chat: &ChatId,
        guard: AssertAuthority,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let coordinator = self.coordinator.clone();
        let id = chat.clone();
        let check = idle_authority(guard, move || coordinator.owns_execution(&id));
        self.chat_lock
            .run_exclusive_many(&[&format!("chat:{chat}")], || async {
                check().map_err(|_| garcon_base::keyed_lock::LockAborted)?;
                let registry = self.scope.chats.clone();
                let revoked = registry
                    .revoke_script_launch(chat, check.clone())
                    .await?
                    .ok_or_else(stale)?;
                if revoked.durability != RegistryDurability::Durable {
                    return Err(stale().into());
                }
                let result = self
                    .scope
                    .settings
                    .set_archived_with_authority(
                        chat.to_string(),
                        true,
                        move |id| registry.has_chat(id),
                        Some(check),
                    )
                    .await?;
                if !matches!(result, ChatOrderStateMutationResult::Saved(_)) {
                    return Err(stale().into());
                }
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn each_retirement_write_rechecks_execution_and_authority() {
        let current = Rc::new(Cell::new(true));
        let busy = Rc::new(Cell::new(false));
        let check = idle_authority(
            Rc::new({
                let current = current.clone();
                move || current.get().then_some(()).ok_or_else(stale)
            }),
            {
                let busy = busy.clone();
                move || busy.get()
            },
        );
        assert!(check().is_ok());
        busy.set(true);
        assert!(check().is_err());
        busy.set(false);
        current.set(false);
        assert!(check().is_err());
    }
}
