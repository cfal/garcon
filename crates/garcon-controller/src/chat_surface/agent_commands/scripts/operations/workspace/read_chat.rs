use garcon_chats::{
    chat_message_reader::TranscriptPageReader,
    store::{ChatOwnership, ChatRegistry},
};
use garcon_contract::{
    chat_view::{TranscriptPage, TranscriptReadPurpose},
    error_codes::ErrorCode,
    workspace_reads::ReadChatRequest,
};
use garcon_interface::domain_error::DomainError;
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerPin, TranscriptLedgerStore},
};
use tokio_util::sync::CancellationToken;

use super::{
    Authorized, ChatId, ChatListAccess, ExecutorResult, Instant, LedgerKey, LockAborted,
    Operations, OwnChange, Rc, ReplacedOwners, Scope, ScriptCallResult, ScriptDisclosureGuard,
    ScriptHostOutcome, ScriptHostRequest, ScriptPermissionKey, ScriptResultError, digest,
    read_error, workspace_reads,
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

pub(super) struct TranscriptTarget {
    chat: ChatId,
    key: LedgerKey,
    pub(super) view: TranscriptViewId,
    owner: ReadOwner,
}

impl TranscriptTarget {
    pub(super) async fn for_request(
        scope: &Scope,
        request: &ScriptHostRequest<'_>,
        chat: &ChatId,
    ) -> Option<Self> {
        let deadline = request.budget.deadline();
        let allowed = || {
            !request.signal.is_cancelled()
                && Instant::now() < deadline
                && (request.prior_disclosure)()
                && scope.is_current(&request.invocation.origin)
                && !scope.ownership.has_pending(chat)
        };
        tokio::select! {
            biased;
            () = request.signal.cancelled() => None,
            result = tokio::time::timeout_at(deadline, Self::capture(
                &scope.chats, &scope.store, chat, allowed,
            )) => result.ok().flatten(),
        }
    }

    pub(super) fn into_guard(
        self,
        scope: Rc<Scope>,
        replaced: Rc<ReplacedOwners>,
    ) -> ScriptDisclosureGuard {
        Rc::new(move || {
            self.is_current_after(&scope.chats, &scope.store, &replaced, || {
                !scope.ownership.has_pending(&self.chat)
            })
        })
    }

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

    pub(super) fn is_current(
        &self,
        registry: &ChatRegistry,
        store: &TranscriptLedgerStore,
    ) -> bool {
        self.is_current_after(registry, store, &ReplacedOwners::default(), || true)
    }

    fn is_current_after(
        &self,
        registry: &ChatRegistry,
        store: &TranscriptLedgerStore,
        replaced: &ReplacedOwners,
        settled: impl Fn() -> bool,
    ) -> bool {
        let owner = ReadOwner::capture(registry, &self.chat);
        let expected = match replaced.change(&self.chat, &self.owner.epoch) {
            OwnChange::None => owner.as_ref() == Some(&self.owner),
            OwnChange::HandedOff(successor) => owner.is_some_and(|owner| {
                owner.executor_id == self.owner.executor_id
                    && owner.epoch == successor.epoch
                    && owner.revision == successor.policy_revision
            }),
            OwnChange::Deleted => return !registry.has_chat(&self.chat),
        };
        expected
            && settled()
            && store
                .capture_chat_key(&self.chat)
                .is_ok_and(|key| key == self.key)
            && store
                .existing_current_view(&self.chat)
                .is_ok_and(|view| view.is_some_and(|view| view.view_id == self.view))
    }

    pub(super) async fn pin_authorized(
        &self,
        registry: &ChatRegistry,
        store: &Rc<TranscriptLedgerStore>,
        authority: &Authorized,
        target_current: impl Fn() -> bool,
        signal: &CancellationToken,
    ) -> Option<LedgerPin> {
        let allowed = || target_current() && authority.check().is_ok();
        let pin = tokio::select! {
            biased;
            () = signal.cancelled() => None,
            result = tokio::time::timeout_at(authority.deadline, self.pin(registry, store, &allowed)) => result.ok().flatten(),
        }?;
        authority.admit().ok()?;
        Some(pin)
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

    pub(super) fn binding(&self, options: &impl serde::Serialize) -> ExecutorResult<[u8; 32]> {
        digest(&(
            &self.chat,
            self.key.epoch,
            self.key.incarnation_id(),
            self.view.as_str(),
            &self.owner.executor_id,
            &self.owner.epoch,
            self.owner.revision,
            options,
        ))
    }

    pub(super) fn executor_id(&self) -> &str {
        &self.owner.executor_id
    }

    pub(super) fn approval_digest(
        &self,
        registry: &ChatRegistry,
        request: &impl serde::Serialize,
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
    target: &'a TranscriptTarget,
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
    ) -> garcon_ledger::view_reader::HistoryReadResult<TranscriptPage> {
        if signal.is_cancelled() || !(self.allowed)() || chat_id != self.target.key.chat_id() {
            return Err(
                garcon_ledger::view_reader::TranscriptHistoryReadError::Cancelled(
                    LockAborted.into(),
                ),
            );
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
        let target_id = &input.chat_id;
        let rules = vec![ScriptPermissionKey::ReadChats];
        self.preflight(request, &rules)?;
        let captured = TranscriptTarget::for_request(scope, request, target_id)
            .await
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
            .authorize_workspace_rules(
                request,
                rules,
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

impl TranscriptTarget {
    async fn read(
        self,
        (registry, store): (&Rc<ChatRegistry>, &Rc<TranscriptLedgerStore>),
        input: &ReadChatRequest,
        authority: &Authorized,
        target_scope: ScriptDisclosureGuard,
        signal: &CancellationToken,
        index: u32,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let pin = self
            .pin_authorized(registry, store, authority, || target_scope(), signal)
            .await
            .ok_or_else(|| read_error(index))?;
        let target = Rc::new(self);
        let target_current = {
            let registry = registry.clone();
            let store = store.clone();
            let target = target.clone();
            let replaced = authority.replaced.clone();
            Rc::new(move || {
                target.is_current_after(&registry, &store, &replaced, || target_scope())
            })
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
                    garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 8 * 1024,
                    signal,
                ).await?;
                Ok(ScriptCallResult::ReadChat(window))
            }) => {
                let mut outcome = result?;
                if let Err(error) = &mut outcome.answer && error.code == "RESULT_TOO_LARGE" {
                    error.message = "The anchored message exceeds the 56 KiB read_chat window. Use text_limit for a preview or export_chat for the full text when available.".into();
                }
                Ok(outcome)
            },
        }
    }
}
