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
        let (chat, disclosure) = self.authorize_metadata(request, target, &change).await?;
        let admitted = Rc::new(Cell::new(false));
        let guard = mutation_guard(
            disclosure.clone(),
            request.prior_disclosure.clone(),
            request.budget.deadline(),
            admitted.clone(),
        );
        let guard: AssertAuthority = match change {
            Change::Pinned(true) => Rc::new({
                let admitted = admitted.clone();
                let settings = self.scope.settings.clone();
                let chat = chat.clone();
                move || {
                    if settings.is_archived(chat.as_str()) {
                        admitted.set(false);
                        return Err(archived());
                    }
                    guard()
                }
            }),
            _ => guard,
        };
        let result = self.apply_metadata(&chat, change, guard).await;
        let (answer, status) = match result {
            Ok(true) => (
                Ok(receipt(ScriptMetadataResult {
                    chat_id: chat.clone(),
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
            effect: Some(workspace_effect(
                index,
                function,
                status,
                Some(chat.to_string()),
            )),
        })
    }

    async fn authorize_metadata(
        &self,
        request: &ScriptHostRequest<'_>,
        target: Option<&ChatId>,
        change: &Change<'_>,
    ) -> Result<(ChatId, ScriptDisclosureGuard), ScriptResultError> {
        let function = request.call.function();
        let refused = || metadata_refused(request);
        let origin = &request.invocation.origin;
        let rule = function.permission().ok_or_else(refused)?;
        self.preflight(request, &[rule])?;
        let chat = match target {
            Some(id) => id.clone(),
            None => ChatId::parse_str(origin.ledger_key.chat_id()).map_err(|_| refused())?,
        };
        if matches!(change, Change::Pinned(true)) && self.scope.settings.is_archived(chat.as_str())
        {
            return Err(refused());
        }
        let captured = read_chat::TranscriptTarget::for_request(&self.scope, request, &chat)
            .await
            .ok_or_else(refused)?;
        let exact = captured.binding(&()).map_err(|_| refused())?;
        let details = vec![
            format!("Chat {chat} on {}", captured.executor_id()),
            approval_preview(serde_json::to_string(&request.call).map_err(|_| refused())?),
        ];
        let current = captured.into_guard(self.scope.clone(), request.replaced.clone());
        let authority = self
            .authorize_workspace(request, rule, function.qualified_name(), details, exact)
            .await?;
        if !current() {
            return Err(refused());
        }
        authority.admit().map_err(|_| refused())?;
        let disclosure = authority.take_disclosure(current).ok_or_else(refused)?;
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

fn archived() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "An archived chat cannot be pinned by a script.",
        409,
        false,
    )
}

fn metadata_refused(request: &ScriptHostRequest<'_>) -> ScriptResultError {
    error(
        request.index,
        function_name(&request.call),
        "CHAT_METADATA_REFUSED",
        "The chat metadata change was refused.",
    )
}

pub(super) fn mutation_guard(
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
                "The chat authorization is no longer current.",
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
