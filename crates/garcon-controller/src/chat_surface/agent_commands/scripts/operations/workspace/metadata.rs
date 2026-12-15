use std::cell::Cell;

use super::*;
use garcon_contract::{
    chat_tags_contracts::SetChatTagsRequest,
    script::{
        ScriptArchiveChat, ScriptMetadataResult, ScriptPinChat, ScriptRenameChat,
        ScriptSetChatTags, ScriptUnarchiveChat, ScriptUnpinChat,
    },
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_stores::settings::ChatOrderStateMutationResult;

enum Change<'a> {
    Title(&'a str),
    Archived(bool),
    Pinned(bool),
    Tags(&'a [String]),
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn rename_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptRenameChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_metadata(
            request,
            input.chat_id.as_ref(),
            Change::Title(&input.title),
            ScriptCallResult::RenameChat,
        )
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn archive_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptArchiveChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_metadata(
            request,
            input.chat_id.as_ref(),
            Change::Archived(true),
            ScriptCallResult::ArchiveChat,
        )
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn unarchive_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptUnarchiveChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_metadata(
            request,
            input.chat_id.as_ref(),
            Change::Archived(false),
            ScriptCallResult::UnarchiveChat,
        )
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn pin_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptPinChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_metadata(
            request,
            input.chat_id.as_ref(),
            Change::Pinned(true),
            ScriptCallResult::PinChat,
        )
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn unpin_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptUnpinChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_metadata(
            request,
            input.chat_id.as_ref(),
            Change::Pinned(false),
            ScriptCallResult::UnpinChat,
        )
        .await
    }

    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn set_chat_tags(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptSetChatTags,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.change_metadata(
            request,
            input.chat_id.as_ref(),
            Change::Tags(&input.tags),
            ScriptCallResult::SetChatTags,
        )
        .await
    }

    async fn change_metadata(
        &self,
        request: &ScriptHostRequest<'_>,
        target: Option<&ChatId>,
        change: Change<'_>,
        receipt: fn(ScriptMetadataResult) -> ScriptCallResult,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let index = request.index;
        let function = request.call.function();
        let (chat, disclosure) = self.authorize_metadata(request, target).await?;
        let admitted = Rc::new(Cell::new(false));
        let guard = mutation_guard(
            disclosure.clone(),
            request.prior_disclosure.clone(),
            request.budget.deadline(),
            admitted.clone(),
        );
        let result = self.apply_metadata(&chat, change, guard).await;
        let (answer, status) = match result {
            Ok(true) => (
                Ok(receipt(ScriptMetadataResult {
                    chat_id: chat,
                    success: true,
                })),
                ScriptEffectStatus::Accepted,
            ),
            Err(_) if admitted.get() => (
                Err(error(
                    index,
                    function.qualified_name(),
                    "CHAT_METADATA_UNKNOWN",
                    "The chat metadata change could not be confirmed.",
                )),
                ScriptEffectStatus::Unknown,
            ),
            _ => (Err(metadata_refused(request)), ScriptEffectStatus::Rejected),
        };
        Ok(ScriptHostOutcome {
            answer,
            disclosure: Some(disclosure),
            after_result: None,
            effect: Some(workspace_effect(index, function, status)),
        })
    }

    async fn authorize_metadata(
        &self,
        request: &ScriptHostRequest<'_>,
        target: Option<&ChatId>,
    ) -> Result<(ChatId, ScriptDisclosureGuard), ScriptResultError> {
        let function = request.call.function();
        let refused = || metadata_refused(request);
        let origin = &request.invocation.origin;
        let rule = ScriptPermissionKey::ManageChats;
        self.preflight(request, &[rule])?;
        if origin.profile != ScriptTurnProfile::Interactive {
            return Err(refused());
        }
        let chat = match target {
            Some(id) => id.clone(),
            None => ChatId::parse_str(origin.ledger_key.chat_id()).map_err(|_| refused())?,
        };
        let scope = self.scope.clone();
        if scope.ownership.has_pending(&chat) {
            return Err(refused());
        }
        let owner = ReturnedChat::capture(&scope.chats, &chat, None).map_err(|_| refused())?;
        let revision = scope
            .chats
            .script_policy(&chat)
            .ok_or_else(refused)?
            .revision;
        let key = scope.store.capture_chat_key(&chat).map_err(|_| refused())?;
        let pin = tokio::select! {
            biased;
            () = request.signal.cancelled() => return Err(refused()),
            result = tokio::time::timeout_at(
                request.budget.deadline(),
                scope.store.probe_existing_pinned(&key),
            ) => result.ok().and_then(Result::ok).flatten(),
        }
        .ok_or_else(refused)?;
        let view = scope
            .store
            .current_view_for_pin(&key, &pin)
            .ok()
            .flatten()
            .ok_or_else(refused)?
            .view_id;
        drop(pin);
        let exact = digest(&(
            &chat,
            key.epoch,
            key.incarnation_id(),
            view.as_str(),
            &owner.executor_id,
            &owner.epoch,
            revision,
            scope.chats.ownership_revision(),
        ))
        .map_err(|_| refused())?;
        let details = vec![
            format!("Chat {chat} on {}", owner.executor_id),
            approval_preview(serde_json::to_string(&request.call).map_err(|_| refused())?),
        ];
        let current: ScriptDisclosureGuard = Rc::new(move || {
            let id = &owner.id;
            !scope.ownership.has_pending(id)
                && owner.is_current(&scope.chats)
                && scope
                    .chats
                    .script_policy(id)
                    .is_some_and(|policy| policy.revision == revision)
                && scope.store.capture_chat_key(id).is_ok_and(|now| now == key)
                && scope
                    .store
                    .existing_current_view(id)
                    .is_ok_and(|now| now.is_some_and(|now| now.view_id == view))
        });
        if !current() {
            return Err(refused());
        }
        let authority = self
            .authorize_workspace(request, rule, function.qualified_name(), details, exact)
            .await?;
        if !current() {
            return Err(refused());
        }
        authority.admit().map_err(|_| refused())?;
        let proof = authority.proof.take().ok_or_else(refused)?;
        let source = authority.check.clone();
        let disclosure: ScriptDisclosureGuard = Rc::new(move || source() && current() && proof());
        Ok((chat, disclosure))
    }

    async fn apply_metadata(
        &self,
        chat: &ChatId,
        change: Change<'_>,
        guard: AssertAuthority,
    ) -> ExecutorResult<bool> {
        let settings = &self.scope.settings;
        let registry = self.scope.chats.clone();
        let known = move |id: &str| registry.has_chat(id);
        let result = match change {
            Change::Title(title) => {
                settings
                    .set_session_name_with_authority(chat, title, Some(guard))
                    .await?;
                return Ok(true);
            }
            Change::Tags(tags) => {
                let response = self
                    .chat_tags
                    .set_with_authority(
                        SetChatTagsRequest {
                            chat_id: chat.to_string(),
                            tags: tags.to_vec(),
                        },
                        Some(guard),
                    )
                    .await?;
                return Ok(response.is_confirmation());
            }
            Change::Pinned(value) => {
                settings
                    .set_pinned_with_authority(chat.to_string(), value, known, Some(guard))
                    .await?
            }
            Change::Archived(value) => {
                settings
                    .set_archived_with_authority(chat.to_string(), value, known, Some(guard))
                    .await?
            }
        };
        Ok(matches!(result, ChatOrderStateMutationResult::Saved(_)))
    }
}

fn metadata_refused(request: &ScriptHostRequest<'_>) -> ScriptResultError {
    error(
        request.index,
        function_name(&request.call),
        "CHAT_METADATA_REFUSED",
        "The chat metadata change was refused.",
    )
}

fn mutation_guard(
    disclosure: ScriptDisclosureGuard,
    prior: ScriptDisclosureGuard,
    deadline: Instant,
    admitted: Rc<Cell<bool>>,
) -> AssertAuthority {
    Rc::new(move || {
        if Instant::now() >= deadline || !prior() || !disclosure() {
            admitted.set(false);
            return Err(DomainError::new(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The chat metadata authorization is no longer current.",
                409,
                false,
            ));
        }
        admitted.set(true);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_write_is_refused_even_with_valid_disclosure() {
        let admitted = Rc::new(Cell::new(false));
        let check = mutation_guard(
            Rc::new(|| true),
            Rc::new(|| true),
            Instant::now(),
            admitted.clone(),
        );
        assert!(check().is_err());
        assert!(!admitted.get());
    }

    #[test]
    fn delayed_writes_recheck_prior_and_target_before_admission() {
        let prior = Rc::new(Cell::new(true));
        let target = Rc::new(Cell::new(true));
        let admitted = Rc::new(Cell::new(false));
        let check = mutation_guard(
            Rc::new({
                let target = target.clone();
                move || target.get()
            }),
            Rc::new({
                let prior = prior.clone();
                move || prior.get()
            }),
            Instant::now() + std::time::Duration::from_secs(30),
            admitted.clone(),
        );
        prior.set(false);
        assert!(check().is_err());
        prior.set(true);
        target.set(false);
        assert!(check().is_err());
        assert!(!admitted.get());
        target.set(true);
        assert!(check().is_ok());
        assert!(admitted.get());
        target.set(false);
        assert!(check().is_err());
    }
}
