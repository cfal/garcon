use garcon_base::domain_error::DomainError;
use garcon_chats::{
    chat_message_reader::TranscriptPageReader,
    store::{ChatOwnership, ChatRegistry},
};
use garcon_contract::{
    chat_view::{TranscriptPage, TranscriptReadPurpose},
    error_codes::ErrorCode,
    script_permissions::{ScriptPermissionValue, ScriptTurnProfile, required_script_permission},
    workspace_reads::ReadChatRequest,
};
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerPin, TranscriptLedgerStore},
};
use tokio_util::sync::CancellationToken;

use super::{
    Authorized, ChatId, ChatListAccess, ExecutorResult, Instant, LedgerKey, LockAborted,
    Operations, Rc, ScriptCallResult, ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest,
    ScriptPermissionKey, ScriptPolicyError, ScriptResultError, digest, function_name, policy_error,
    read_error, to_policy_origin, workspace_reads,
};

#[cfg(test)]
mod tests;

#[derive(PartialEq, Eq)]
struct ReadOwner {
    executor_id: String,
    ownership: ChatOwnership,
    epoch: String,
    revision: u64,
}

impl ReadOwner {
    fn capture(registry: &ChatRegistry, chat: &ChatId) -> Option<Self> {
        let state = registry.script_policy(chat)?;
        Some(Self {
            ownership: registry.chat_ownership(chat, &state.executor_id)?,
            executor_id: state.executor_id,
            epoch: state.agent_ownership_epoch,
            revision: state.revision,
        })
    }
}

struct TranscriptReadCustody {
    chat: ChatId,
    key: LedgerKey,
    view: TranscriptViewId,
    owner: ReadOwner,
}

impl TranscriptReadCustody {
    async fn capture(
        registry: &ChatRegistry,
        store: &Rc<TranscriptLedgerStore>,
        chat: &ChatId,
        allowed: impl Fn() -> bool,
    ) -> Option<Self> {
        if !allowed() {
            return None;
        }
        let owner = ReadOwner::capture(registry, chat)?;
        let key = store.capture_chat_key(chat).ok()?;
        let pin = store.probe_existing_pinned(&key).await.ok()??;
        let view = store.current_view_for_pin(&key, &pin).ok()??.view_id;
        let target = Self {
            chat: chat.clone(),
            key,
            view,
            owner,
        };
        (allowed() && target.is_current(registry, store)).then_some(target)
    }

    fn is_current(&self, registry: &ChatRegistry, store: &TranscriptLedgerStore) -> bool {
        ReadOwner::capture(registry, &self.chat).as_ref() == Some(&self.owner)
            && store
                .capture_chat_key(&self.chat)
                .is_ok_and(|key| key == self.key)
            && store
                .existing_current_view(&self.chat)
                .is_ok_and(|view| view.is_some_and(|view| view.view_id == self.view))
    }

    async fn pin(
        &self,
        registry: &ChatRegistry,
        store: &Rc<TranscriptLedgerStore>,
        allowed: &dyn Fn() -> bool,
    ) -> Option<LedgerPin> {
        if !allowed() || !self.is_current(registry, store) {
            return None;
        }
        let pin = store.probe_existing_pinned(&self.key).await.ok()??;
        (allowed()
            && self.is_current(registry, store)
            && store
                .current_view_for_pin(&self.key, &pin)
                .is_ok_and(|view| view.is_some_and(|view| view.view_id == self.view)))
        .then_some(pin)
    }

    fn approval_digest(
        &self,
        registry: &ChatRegistry,
        request: &ReadChatRequest,
    ) -> ExecutorResult<[u8; 32]> {
        digest(&(
            request,
            self.key.epoch,
            self.key.incarnation_id(),
            self.view.as_str(),
            &self.owner.executor_id,
            &self.owner.epoch,
            self.owner.revision,
            registry.ownership_revision(),
        ))
    }
}

struct PinnedScriptPages<'a> {
    target: &'a TranscriptReadCustody,
    store: &'a TranscriptLedgerStore,
    pin: &'a LedgerPin,
    allowed: &'a dyn Fn() -> bool,
}

#[async_trait::async_trait(?Send)]
impl TranscriptPageReader for PinnedScriptPages<'_> {
    async fn page(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_view_id: Option<&str>,
        signal: &CancellationToken,
        _: Option<TranscriptReadPurpose>,
    ) -> ExecutorResult<TranscriptPage> {
        if signal.is_cancelled() || !(self.allowed)() || chat_id != self.target.key.chat_id() {
            return Err(LockAborted.into());
        }
        if expected_view_id.is_some_and(|view| view != self.target.view.as_str()) {
            return Err(DomainError::new(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The transcript view has changed.",
                409,
                false,
            )
            .into());
        }
        self.store.read_pinned_transcript_page(
            &self.target.key,
            self.pin,
            &self.target.view,
            limit,
            before_ordinal,
        )
    }
}

impl Operations {
    pub(in crate::chat_surface::agent_commands::scripts::operations) async fn read_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ReadChatRequest,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let scope = &self.scope;
        let origin = &request.invocation.origin;
        let target_id = &input.chat_id;
        let key = ScriptPermissionKey::ReadChat;
        let policy_error_at_call =
            |error| policy_error(request.index, function_name(&request.call), error);
        let source =
            to_policy_origin(origin).map_err(|_| policy_error_at_call(ScriptPolicyError::Stale))?;
        let policy = self
            .approvals
            .snapshot(&source)
            .map_err(policy_error_at_call)?;
        match required_script_permission(&policy.effective, &[key]) {
            ScriptPermissionValue::Allow if source.profile != ScriptTurnProfile::EmitOnly => {}
            ScriptPermissionValue::Ask if source.profile == ScriptTurnProfile::Interactive => {}
            _ => return Err(policy_error_at_call(ScriptPolicyError::PermissionDenied)),
        }
        let deadline = request.budget.deadline();
        let allowed = || {
            !request.signal.is_cancelled()
                && Instant::now() < deadline
                && scope.is_current(origin)
                && !scope.ownership.has_pending(target_id)
        };
        let captured = tokio::select! {
            biased;
            () = request.signal.cancelled() => None,
            result = tokio::time::timeout_at(deadline, TranscriptReadCustody::capture(
                &scope.chats, &scope.store, target_id, allowed,
            )) => result.ok().flatten(),
        }
        .ok_or_else(|| read_error(request.index))?;
        let mut input = input.clone();
        input
            .transcript_view_id
            .get_or_insert_with(|| captured.view.to_string());
        let details = serde_json::to_string(&input).map_err(|_| read_error(request.index))?;
        let digest = captured
            .approval_digest(&scope.chats, &input)
            .map_err(|_| read_error(request.index))?;
        let authority = self
            .authorize_workspace(
                request,
                key,
                "Read a window in the selected chat",
                vec![
                    details,
                    format!("Transcript owner: {}", captured.owner.executor_id),
                ],
                digest,
            )
            .await?;
        let source_scope = self.scope.clone();
        let target_scope: ScriptDisclosureGuard = Rc::new({
            let chat = captured.chat.clone();
            move || !source_scope.ownership.has_pending(&chat)
        });
        captured
            .read(
                (&scope.chats, &scope.store),
                &input,
                &authority,
                target_scope,
                request.signal,
                request.index,
            )
            .await
    }
}

impl TranscriptReadCustody {
    async fn read(
        self,
        (registry, store): (&Rc<ChatRegistry>, &Rc<TranscriptLedgerStore>),
        input: &ReadChatRequest,
        authority: &Authorized,
        target_scope: ScriptDisclosureGuard,
        signal: &CancellationToken,
        index: u32,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let allowed = || target_scope() && authority.check().is_ok();
        let pin = tokio::select! {
            biased;
            () = signal.cancelled() => None,
            result = tokio::time::timeout_at(authority.deadline, self.pin(registry, store, &allowed)) => result.ok().flatten(),
        }.ok_or_else(|| read_error(index))?;
        authority.admit().map_err(|_| read_error(index))?;
        let target = Rc::new(self);
        let target_current = {
            let registry = registry.clone();
            let store = store.clone();
            let target = target.clone();
            Rc::new(move || target_scope() && target.is_current(&registry, &store))
        };
        tokio::select! {
            biased;
            () = signal.cancelled() => Err(read_error(index)),
            result = authority.run_read(index, target_current, |disclosure| async move {
                let pages = PinnedScriptPages {
                    target: &target,
                    store,
                    pin: &pin,
                    allowed: disclosure.as_ref(),
                };
                let window = workspace_reads::read_chat(
                    registry,
                    &pages,
                    input,
                    ChatListAccess {
                        executor_id: Some(&target.owner.executor_id),
                        transcript_previews: true,
                    },
                    garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 1024,
                    signal,
                ).await?;
                Ok(ScriptCallResult::ReadChat(window))
            }) => result,
        }
    }
}
