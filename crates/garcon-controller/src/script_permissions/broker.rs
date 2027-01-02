use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Duration};

use garcon_base::listener_set::ListenerSet;
use garcon_contract::{
    chat_id::ChatId,
    script_permissions::{
        DecideScriptApprovalRequest, DenialCause, EffectiveScriptPolicy, PendingScriptApproval,
        RevokeScriptGrantRequest, ScriptActivityPhase, ScriptApprovalDecision,
        ScriptApprovalPresentation, ScriptPermissionKey, ScriptPermissionValue, ScriptSessionGrant,
        ScriptTurnProfile, script_policy_permission,
    },
};
use garcon_js::{Clock, clock::to_iso_string};
use tokio::{sync::oneshot, time::Instant};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

const MAX_GRANTS: usize = 512;
const MAX_GRANTS_PER_CHAT: usize = 16;
const MAX_DETAIL_BYTES: usize = 72 * 1024;
const MAX_DETAIL_LINES: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScriptOrigin {
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub agent_ownership_epoch: String,
    pub executor_id: String,
    pub turn_id: String,
    pub profile: ScriptTurnProfile,
    pub legacy: bool,
}

impl ScriptOrigin {
    fn same_chat_scope(&self, other: &Self) -> bool {
        self.chat_id == other.chat_id
            && self.transcript_view_id == other.transcript_view_id
            && self.agent_ownership_epoch == other.agent_ownership_epoch
            && self.executor_id == other.executor_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScriptPolicyStamp {
    pub workspace_generation: String,
    pub executor_generation: String,
    pub chat_generation: u64,
}

#[derive(Clone)]
pub(crate) struct ScriptPolicySnapshot {
    origin: ScriptOrigin,
    stamp: ScriptPolicyStamp,
    pub effective: EffectiveScriptPolicy,
    pub(crate) tool_id: Option<String>,
}

pub(crate) struct CurrentScriptPolicy {
    pub stamp: ScriptPolicyStamp,
    pub effective: EffectiveScriptPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScriptOperation {
    pub request_ordinal: u64,
    pub call_index: u32,
    pub rules: Vec<ScriptPermissionKey>,
    pub exact_digest: [u8; 32],
    pub session_scope_digest: Option<[u8; 32]>,
    pub presentation: ScriptApprovalPresentation,
}

pub(crate) const APPROVAL_PREVIEW_BYTES: usize = 3_000;

pub(crate) fn approval_preview(mut text: String) -> String {
    if text.len() > APPROVAL_PREVIEW_BYTES {
        let marker = format!("… [preview truncated, {} bytes total]", text.len());
        text.truncate(text.floor_char_boundary(APPROVAL_PREVIEW_BYTES - marker.len()));
        text.push_str(&marker);
    }
    text
}

impl ScriptOperation {
    fn session_scope(&self) -> Option<[u8; 32]> {
        (!self.rules.contains(&ScriptPermissionKey::DeleteChildChat))
            .then_some(self.session_scope_digest)
            .flatten()
    }

    pub(crate) fn bounded(&self) -> bool {
        let max_bytes = if self.rules == [ScriptPermissionKey::PreambleData] {
            6 * 64 * 1024 + 8 * 1024
        } else {
            MAX_DETAIL_BYTES
        };
        self.request_ordinal > 0
            && self.rules.len() <= ScriptPermissionKey::ALL.len()
            && self.presentation.snippet.as_ref().is_none_or(|snippet| {
                self.session_scope_digest.is_none()
                    && [
                        Some(&snippet.source),
                        snippet.previous_source.as_ref(),
                        snippet.default_arguments.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .all(|text| text.len() <= garcon_contract::script::SCRIPT_MAX_SOURCE_BYTES)
                    && garcon_contract::script::script_fits_encoded(snippet, 256 * 1024)
            })
            && self.presentation.workflow.as_ref().is_none_or(|plan| {
                self.session_scope_digest.is_none()
                    && plan
                        .source
                        .as_ref()
                        .is_none_or(|s| s.len() <= garcon_contract::script::SCRIPT_MAX_SOURCE_BYTES)
                    && garcon_contract::script::script_fits_encoded(plan, 256 * 1024)
            })
            && self.presentation.details.len() <= MAX_DETAIL_LINES
            && self
                .presentation
                .details
                .iter()
                .fold(self.presentation.summary.len(), |size, item| {
                    size.saturating_add(item.len())
                })
                <= max_bytes
            && !self.presentation.summary.trim().is_empty()
            && self
                .presentation
                .details
                .iter()
                .all(|item| !item.trim().is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ScriptPolicyError {
    #[error("The script operation is not permitted")]
    PermissionDenied(Option<DenialCause>),
    #[error("The user denied the script operation")]
    UserDenied,
    #[error("The script or its approval is no longer current")]
    Stale,
    #[error("The approval capacity is full")]
    Busy,
}

impl ScriptPolicyError {
    pub(crate) fn denial_cause(self) -> Option<DenialCause> {
        match self {
            Self::PermissionDenied(cause) => cause,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptApprovalMode {
    Policy,
    Ask,
    ExactTarget,
}

pub(crate) struct ScriptAuthorization {
    operation: ScriptOperation,
    disclosure: ScriptDisclosure,
    grant_session: Option<ScriptApprovalMode>,
    approval_wait: Duration,
}

impl ScriptAuthorization {
    pub(crate) fn approval_wait(&self) -> Duration {
        self.approval_wait
    }
}

pub(crate) struct ScriptDisclosure {
    policy: ScriptPolicySnapshot,
    cancellation: CancellationToken,
    session_grant: Option<String>,
}

struct Pending {
    policy: ScriptPolicySnapshot,
    view: PendingScriptApproval,
    cancellation: CancellationToken,
    reply: oneshot::Sender<Result<ScriptApprovalDecision, ScriptPolicyError>>,
}

impl Pending {
    fn actionable(&self) -> bool {
        !self.cancellation.is_cancelled()
    }
}

struct SessionGrant {
    view: ScriptSessionGrant,
    origin: ScriptOrigin,
    stamp: ScriptPolicyStamp,
    rules: Vec<ScriptPermissionKey>,
    scope: [u8; 32],
}

#[derive(Default)]
struct State {
    pending: BTreeMap<ChatId, Pending>,
    grants: BTreeMap<ChatId, Vec<SessionGrant>>,
    sealed: bool,
}

type ReadPolicy = dyn Fn(&ScriptOrigin) -> Option<CurrentScriptPolicy>;
type ApprovalListener = dyn Fn(&ChatId, &str, &str);
type Invalidate = dyn Fn(&ChatId);

pub(crate) struct ScriptApprovalBroker {
    current: Rc<ReadPolicy>,
    invalidate: Rc<Invalidate>,
    clock: Rc<dyn Clock>,
    activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
    state: RefCell<State>,
    pub(crate) opened: ListenerSet<ApprovalListener>,
}

impl ScriptApprovalBroker {
    pub(crate) fn with_activities(
        current: Rc<ReadPolicy>,
        invalidate: Rc<Invalidate>,
        clock: Rc<dyn Clock>,
        activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
    ) -> Self {
        Self {
            current,
            invalidate,
            clock,
            activities,
            state: RefCell::default(),
            opened: ListenerSet::default(),
        }
    }

    pub(crate) fn snapshot(
        &self,
        origin: &ScriptOrigin,
    ) -> Result<ScriptPolicySnapshot, ScriptPolicyError> {
        if self.state.borrow().sealed {
            return Err(ScriptPolicyError::Stale);
        }
        let current = (self.current)(origin).ok_or(ScriptPolicyError::Stale)?;
        Ok(ScriptPolicySnapshot {
            origin: origin.clone(),
            stamp: current.stamp,
            effective: current.effective,
            tool_id: None,
        })
    }

    pub(crate) fn check(
        &self,
        saved: &ScriptPolicySnapshot,
        cancellation: &CancellationToken,
    ) -> Result<(), ScriptPolicyError> {
        if cancellation.is_cancelled() {
            return Err(ScriptPolicyError::Stale);
        }
        let now = self.snapshot(&saved.origin)?;
        if now.stamp != saved.stamp || now.effective != saved.effective {
            return Err(ScriptPolicyError::Stale);
        }
        Ok(())
    }

    pub(crate) async fn authorize_with_mode(
        &self,
        policy: &ScriptPolicySnapshot,
        operation: ScriptOperation,
        mode: ScriptApprovalMode,
        cancellation: &CancellationToken,
    ) -> Result<ScriptAuthorization, ScriptPolicyError> {
        self.check(policy, cancellation)?;
        if !operation.bounded() {
            return Err(ScriptPolicyError::PermissionDenied(None));
        }
        if policy.origin.profile == ScriptTurnProfile::EmitOnly {
            return Err(ScriptPolicyError::PermissionDenied(Some(
                DenialCause::TurnProfile,
            )));
        }
        let permission = script_policy_permission(&policy.effective, &operation.rules)
            .map_err(|cause| ScriptPolicyError::PermissionDenied(Some(cause)))?;
        let mut approval_wait = Duration::ZERO;
        let (session_grant, grant_session) = match mode {
            ScriptApprovalMode::Policy if permission == ScriptPermissionValue::Allow => {
                (None, false)
            }
            ScriptApprovalMode::ExactTarget
                if policy.origin.legacy
                    || !operation.rules.iter().any(|key| {
                        matches!(
                            key,
                            ScriptPermissionKey::RunChildChats | ScriptPermissionKey::RunChats
                        )
                    }) =>
            {
                return Err(ScriptPolicyError::PermissionDenied(None));
            }
            _ => {
                let grant = match mode {
                    ScriptApprovalMode::Policy | ScriptApprovalMode::Ask => {
                        self.matching_grant(policy, &operation)
                    }
                    ScriptApprovalMode::ExactTarget => None,
                };
                if let Some(grant) = grant {
                    (Some(grant), false)
                } else {
                    let started = Instant::now();
                    let grant = self.ask(policy, &operation, mode, cancellation).await?;
                    approval_wait = started.elapsed();
                    (None, grant)
                }
            }
        };
        Ok(ScriptAuthorization {
            operation,
            grant_session: grant_session.then_some(mode),
            approval_wait,
            disclosure: ScriptDisclosure {
                policy: policy.clone(),
                cancellation: cancellation.clone(),
                session_grant,
            },
        })
    }

    pub(crate) fn recheck(
        &self,
        mut permit: ScriptAuthorization,
        operation: &ScriptOperation,
    ) -> Result<ScriptDisclosure, ScriptPolicyError> {
        if permit.operation != *operation {
            return Err(ScriptPolicyError::Stale);
        }
        self.recheck_disclosure(&permit.disclosure)?;
        if let Some(mode) = permit.grant_session {
            if mode == ScriptApprovalMode::Ask
                && let Some(message) = permit.operation.presentation.details.last_mut()
            {
                *message = approval_preview(std::mem::take(message));
            }
            permit.disclosure.session_grant =
                Some(self.grant(&permit.disclosure.policy, &permit.operation)?);
        }
        Ok(permit.disclosure)
    }

    pub(crate) fn recheck_disclosure(
        &self,
        permit: &ScriptDisclosure,
    ) -> Result<(), ScriptPolicyError> {
        self.check(&permit.policy, &permit.cancellation)?;
        if let Some(id) = &permit.session_grant {
            let state = self.state.borrow();
            if !state
                .grants
                .get(&permit.policy.origin.chat_id)
                .is_some_and(|grants| grants.iter().any(|grant| grant.view.grant_id == *id))
            {
                return Err(ScriptPolicyError::Stale);
            }
        }
        Ok(())
    }

    async fn ask(
        &self,
        policy: &ScriptPolicySnapshot,
        operation: &ScriptOperation,
        mode: ScriptApprovalMode,
        cancellation: &CancellationToken,
    ) -> Result<bool, ScriptPolicyError> {
        let requested_at =
            to_iso_string(self.clock.now_ms()).map_err(|_| ScriptPolicyError::Busy)?;
        let chat_id = &policy.origin.chat_id;
        let id = uuid::Uuid::new_v4().to_string();
        let (reply, received) = oneshot::channel();
        {
            let mut state = self.state.borrow_mut();
            if state.pending.contains_key(chat_id) {
                return Err(ScriptPolicyError::Busy);
            }
            let allows_session = !matches!(mode, ScriptApprovalMode::ExactTarget)
                && operation.session_scope().is_some()
                && has_grant_capacity(&state, chat_id);
            state.pending.insert(
                chat_id.clone(),
                Pending {
                    policy: policy.clone(),
                    cancellation: cancellation.clone(),
                    view: PendingScriptApproval {
                        approval_id: id.clone(),
                        requested_at,
                        allows_session,
                        automatic_turn: policy.origin.profile == ScriptTurnProfile::Unattended,
                        operation: operation.presentation.clone(),
                        tool_id: policy.tool_id.clone(),
                    },
                    reply,
                },
            );
        }
        let _pending = PendingGuard {
            broker: self,
            chat_id,
            id: &id,
        };
        if let Some(tool_id) = policy.tool_id.as_deref() {
            self.activities
                .set_phase(chat_id.as_str(), tool_id, ScriptActivityPhase::Waiting);
        }
        (self.invalidate)(chat_id);
        for listener in self.opened.iter_live() {
            listener(chat_id, &id, &operation.presentation.summary);
        }
        let decision = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(ScriptPolicyError::Stale),
            result = received => result.unwrap_or(Err(ScriptPolicyError::Stale)),
        }?;
        self.check(policy, cancellation)?;
        match decision {
            ScriptApprovalDecision::Deny => Err(ScriptPolicyError::UserDenied),
            ScriptApprovalDecision::AllowOnce => Ok(false),
            ScriptApprovalDecision::AllowSession => Ok(true),
        }
    }

    fn grant(
        &self,
        policy: &ScriptPolicySnapshot,
        operation: &ScriptOperation,
    ) -> Result<String, ScriptPolicyError> {
        let scope = operation
            .session_scope()
            .ok_or(ScriptPolicyError::PermissionDenied(None))?;
        let chat_id = &policy.origin.chat_id;
        let id = uuid::Uuid::new_v4().to_string();
        {
            let mut state = self.state.borrow_mut();
            if !has_grant_capacity(&state, chat_id) {
                return Err(ScriptPolicyError::Busy);
            }
            state
                .grants
                .entry(chat_id.clone())
                .or_default()
                .push(SessionGrant {
                    view: ScriptSessionGrant {
                        grant_id: id.clone(),
                        operation: operation.presentation.clone(),
                    },
                    origin: policy.origin.clone(),
                    stamp: policy.stamp.clone(),
                    rules: operation.rules.clone(),
                    scope,
                });
        }
        (self.invalidate)(chat_id);
        Ok(id)
    }

    fn matching_grant(
        &self,
        policy: &ScriptPolicySnapshot,
        operation: &ScriptOperation,
    ) -> Option<String> {
        let scope = operation.session_scope()?;
        self.state
            .borrow()
            .grants
            .get(&policy.origin.chat_id)?
            .iter()
            .find(|grant| {
                grant.scope == scope
                    && grant.rules == operation.rules
                    && grant.stamp == policy.stamp
                    && grant.origin.same_chat_scope(&policy.origin)
            })
            .map(|grant| grant.view.grant_id.clone())
    }

    pub(crate) fn has_pending_approval(&self, chat_id: &str, id: Option<&str>) -> bool {
        self.state
            .borrow()
            .pending
            .get(chat_id)
            .is_some_and(|pending| {
                pending.actionable() && id.is_none_or(|id| pending.view.approval_id == id)
            })
    }

    pub(crate) fn pending_summary(&self, chat_id: &str) -> Option<String> {
        self.state
            .borrow()
            .pending
            .get(chat_id)
            .filter(|pending| pending.actionable())
            .map(|pending| pending.view.operation.summary.clone())
    }

    pub(crate) fn views(
        &self,
        origin: &ScriptOrigin,
        stamp: &ScriptPolicyStamp,
    ) -> (Option<PendingScriptApproval>, Vec<ScriptSessionGrant>) {
        let state = self.state.borrow();
        let approval = state
            .pending
            .get(&origin.chat_id)
            .filter(|pending| {
                pending.actionable()
                    && pending.policy.stamp == *stamp
                    && pending.policy.origin.same_chat_scope(origin)
            })
            .map(|pending| pending.view.clone());
        let grants = state
            .grants
            .get(&origin.chat_id)
            .into_iter()
            .flatten()
            .filter(|grant| grant.stamp == *stamp && grant.origin.same_chat_scope(origin))
            .map(|grant| grant.view.clone())
            .collect();
        (approval, grants)
    }

    pub(crate) fn decide(
        &self,
        request: DecideScriptApprovalRequest,
    ) -> Result<(), ScriptPolicyError> {
        let pending = self
            .take_pending(&request.chat_id, &request.approval_id, |pending| {
                request.decision != ScriptApprovalDecision::AllowSession
                    || pending.view.allows_session
            })
            .ok_or(ScriptPolicyError::Stale)?;
        let result = self
            .check(&pending.policy, &pending.cancellation)
            .map(|()| request.decision);
        let _ = pending.reply.send(result);
        (self.invalidate)(&request.chat_id);
        result.map(|_| ())
    }

    pub(crate) fn revoke(
        &self,
        request: RevokeScriptGrantRequest,
    ) -> Result<(), ScriptPolicyError> {
        {
            let mut state = self.state.borrow_mut();
            let grants = state
                .grants
                .get_mut(&request.chat_id)
                .ok_or(ScriptPolicyError::Stale)?;
            let position = grants
                .iter()
                .position(|grant| grant.view.grant_id == request.grant_id)
                .ok_or(ScriptPolicyError::Stale)?;
            grants.remove(position);
            if grants.is_empty() {
                state.grants.remove(&request.chat_id);
            }
        }
        (self.invalidate)(&request.chat_id);
        Ok(())
    }

    fn take_pending(
        &self,
        chat_id: &ChatId,
        id: &str,
        can_take: impl FnOnce(&Pending) -> bool,
    ) -> Option<Pending> {
        let pending = {
            let mut state = self.state.borrow_mut();
            let pending = state.pending.get(chat_id)?;
            (pending.view.approval_id == id && can_take(pending))
                .then(|| state.pending.remove(chat_id))
                .flatten()
        };
        if let Some(pending) = &pending
            && let Some(tool_id) = pending.view.tool_id.as_deref()
        {
            self.activities.resolve_waiting(chat_id.as_str(), tool_id);
        }
        pending
    }

    pub(super) fn withdraw_pending(&self, chat_id: &ChatId, id: &str) {
        if self.take_pending(chat_id, id, |_| true).is_some() {
            (self.invalidate)(chat_id);
        }
    }

    pub(crate) fn cancel_pending(&self, chat_id: &ChatId) {
        let pending = self.state.borrow_mut().pending.remove(chat_id);
        if let Some(pending) = pending {
            pending.cancellation.cancel();
            (self.invalidate)(chat_id);
        }
    }

    pub(crate) fn invalidate_chat(&self, chat_id: &ChatId) {
        let pending = {
            let mut state = self.state.borrow_mut();
            let pending = state.pending.remove(chat_id);
            state.grants.remove(chat_id);
            pending
        };
        if let Some(pending) = &pending
            && let Some(tool_id) = pending.view.tool_id.as_deref()
        {
            self.activities.resolve_waiting(chat_id.as_str(), tool_id);
        }
        (self.invalidate)(chat_id);
    }

    pub(crate) fn invalidate_all(&self) {
        let (ids, pendings) = {
            let mut state = self.state.borrow_mut();
            let pendings: Vec<_> = std::mem::take(&mut state.pending).into_values().collect();
            let ids = pendings
                .iter()
                .map(|pending| pending.policy.origin.chat_id.clone())
                .chain(std::mem::take(&mut state.grants).into_keys())
                .collect::<std::collections::BTreeSet<_>>();
            (ids, pendings)
        };
        for pending in pendings {
            if let Some(tool_id) = pending.view.tool_id.as_deref() {
                self.activities
                    .resolve_waiting(pending.policy.origin.chat_id.as_str(), tool_id);
            }
        }
        for id in ids {
            (self.invalidate)(&id);
        }
    }

    pub(crate) fn invalidate_stale(&self) {
        let mut changed = std::collections::BTreeSet::new();
        let mut removed_pending = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let pending = std::mem::take(&mut state.pending);
            for (chat, candidate) in pending {
                let current = (self.current)(&candidate.policy.origin);
                let keep = current.is_some_and(|current| {
                    current.stamp == candidate.policy.stamp
                        && current.effective == candidate.policy.effective
                });
                if keep {
                    state.pending.insert(chat, candidate);
                } else {
                    changed.insert(chat);
                    removed_pending.push(candidate);
                }
            }
            state.grants.retain(|chat, grants| {
                let count = grants.len();
                grants.retain(|grant| {
                    (self.current)(&grant.origin)
                        .is_some_and(|current| current.stamp == grant.stamp)
                });
                if grants.len() != count {
                    changed.insert(chat.clone());
                }
                !grants.is_empty()
            });
        }
        for pending in removed_pending {
            if let Some(tool_id) = pending.view.tool_id.as_deref() {
                self.activities
                    .resolve_waiting(pending.policy.origin.chat_id.as_str(), tool_id);
            }
        }
        for id in changed {
            (self.invalidate)(&id);
        }
    }

    pub(crate) fn seal(&self) {
        self.state.borrow_mut().sealed = true;
        self.invalidate_all();
    }
}

fn has_grant_capacity(state: &State, chat_id: &ChatId) -> bool {
    state.grants.get(chat_id).map_or(0, Vec::len) < MAX_GRANTS_PER_CHAT
        && state.grants.values().map(Vec::len).sum::<usize>() < MAX_GRANTS
}

struct PendingGuard<'a> {
    broker: &'a ScriptApprovalBroker,
    chat_id: &'a ChatId,
    id: &'a str,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.broker.withdraw_pending(self.chat_id, self.id);
    }
}
