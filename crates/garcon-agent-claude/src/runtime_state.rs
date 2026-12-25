use std::{cell::RefCell, rc::Rc, time::Duration};

use garcon_contract::chat_modes::{ClaudeThinkingMode, PermissionMode, ThinkingMode};
use garcon_interface::transcript::AgentNativeSessionRef;
use garcon_js::{Clock, InvalidTimeValue, SystemClock, json::Opaque, to_iso_string};
use indexmap::IndexMap;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::{
    active_turn::ClaudeActiveTurn,
    cli_process_transport::{ClaudeProcessTransport, Retirement},
    cli_protocol::ClaudeProviderSessionState,
    session_options::{ClaudeSessionOptions, normalize_claude_thinking_mode_for_state},
};

pub(crate) const CONVERSATION_RESET_FAILURE: &str = "Claude CLI cleared the conversation mid-turn. The chat transcript is unchanged; send the message again to continue from it.";
pub(crate) const INTERRUPT_RECEIPT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const INTERRUPT_COMPLETION_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) enum InterruptFallbackStage {
    Receipt,
    Completion,
}

pub(crate) struct ClaudeRunningSession {
    pub id: String,
    pub chat_id: String,
    clock: Rc<dyn Clock>,
    state: RefCell<SessionState>,
}

struct SessionState {
    initialization: Option<CancellationToken>,
    turn: TurnOwnership,
    last_activity_at: Instant,
    provider_state: ClaudeProviderSessionState,
    background_tasks: usize,
    unowned_provider_activity: bool,
    process: Option<ClaudeSessionProcess>,
    bypass_suspended: bool,
    unconfirmed_permission_update: Option<Rc<()>>,
    unconfirmed_native_bypass: bool,
    retirement: Option<Rc<Retirement>>,
    native_session: Option<AgentNativeSessionRef>,
    options: ClaudeSessionOptions,
    applied: AppliedSettings,
}

enum TurnOwnership {
    Idle,
    Resuming(Rc<()>),
    Active {
        turn: Rc<ClaudeActiveTurn>,
        owner: Option<Rc<()>>,
    },
}

struct AppliedSettings {
    launched_with_skip_permissions: bool,
    permission_mode: PermissionMode,
    thinking_mode: ThinkingMode,
    claude_thinking_mode: ClaudeThinkingMode,
    model: String,
    env_overrides: Option<IndexMap<String, String>>,
}

impl AppliedSettings {
    fn of(options: &ClaudeSessionOptions) -> Self {
        Self {
            launched_with_skip_permissions: options.permission_mode
                == PermissionMode::BypassPermissions,
            permission_mode: options.permission_mode,
            thinking_mode: options.thinking_mode,
            claude_thinking_mode: normalize_claude_thinking_mode_for_state(
                options.claude_thinking_mode,
            ),
            model: options.model.clone(),
            env_overrides: options.env_overrides.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ClaudeSessionProcess {
    pub identity: Rc<()>,
    pub transport: ClaudeProcessTransport,
}

impl ClaudeRunningSession {
    pub(crate) fn new(options: ClaudeSessionOptions) -> Self {
        Self::with_clock(options, Rc::new(SystemClock))
    }

    pub(crate) fn with_clock(options: ClaudeSessionOptions, clock: Rc<dyn Clock>) -> Self {
        Self {
            id: options.agent_session_id.clone(),
            chat_id: options.chat_id.clone(),
            clock,
            state: RefCell::new(SessionState {
                initialization: None,
                turn: TurnOwnership::Idle,
                last_activity_at: Instant::now(),
                provider_state: ClaudeProviderSessionState::Unknown,
                background_tasks: 0,
                unowned_provider_activity: false,
                process: None,
                bypass_suspended: false,
                unconfirmed_permission_update: None,
                unconfirmed_native_bypass: false,
                retirement: None,
                native_session: None,
                applied: AppliedSettings::of(&options),
                options,
            }),
        }
    }

    pub(crate) fn now_iso(&self) -> Result<String, InvalidTimeValue> {
        to_iso_string(self.clock.now_ms())
    }

    pub(crate) fn initialization(&self) -> Option<CancellationToken> {
        self.state.borrow().initialization.clone()
    }

    pub(crate) fn begin_initialization(&self) {
        let displaced = self
            .state
            .borrow_mut()
            .initialization
            .replace(CancellationToken::new());
        drop(displaced);
    }

    pub(crate) fn take_initialization(&self) -> Option<CancellationToken> {
        self.state.borrow_mut().initialization.take()
    }

    pub(crate) fn active_turn(&self) -> Option<Rc<ClaudeActiveTurn>> {
        match &self.state.borrow().turn {
            TurnOwnership::Active { turn, .. } => Some(turn.clone()),
            TurnOwnership::Idle | TurnOwnership::Resuming(_) => None,
        }
    }

    pub(crate) fn has_active_turn(&self) -> bool {
        matches!(self.state.borrow().turn, TurnOwnership::Active { .. })
    }

    pub(crate) fn is_current_turn(&self, turn: &ClaudeActiveTurn) -> bool {
        matches!(&self.state.borrow().turn, TurnOwnership::Active { turn: current, .. } if std::ptr::eq(Rc::as_ptr(current), turn))
    }

    pub(crate) fn activate_turn(&self, turn: Rc<ClaudeActiveTurn>) {
        let mut state = self.state.borrow_mut();
        let (owner, displaced) = match std::mem::replace(&mut state.turn, TurnOwnership::Idle) {
            TurnOwnership::Idle => (None, None),
            TurnOwnership::Resuming(owner) => (Some(owner), None),
            TurnOwnership::Active {
                turn: previous,
                owner,
            } => (owner, Some(previous)),
        };
        state.turn = TurnOwnership::Active { turn, owner };
        drop(state);
        drop(displaced);
    }

    pub(crate) fn take_active_turn(&self) -> Option<Rc<ClaudeActiveTurn>> {
        let mut state = self.state.borrow_mut();
        match std::mem::replace(&mut state.turn, TurnOwnership::Idle) {
            TurnOwnership::Active { turn, owner } => {
                if let Some(owner) = owner {
                    state.turn = TurnOwnership::Resuming(owner);
                }
                Some(turn)
            }
            other => {
                state.turn = other;
                None
            }
        }
    }

    pub(crate) fn has_turn_or_resume_owner(&self) -> bool {
        !matches!(self.state.borrow().turn, TurnOwnership::Idle)
    }

    pub(crate) fn claim_resume(&self, owner: Rc<()>) {
        let mut state = self.state.borrow_mut();
        state.turn = match std::mem::replace(&mut state.turn, TurnOwnership::Idle) {
            TurnOwnership::Active { turn, .. } => TurnOwnership::Active {
                turn,
                owner: Some(owner),
            },
            TurnOwnership::Idle | TurnOwnership::Resuming(_) => TurnOwnership::Resuming(owner),
        };
    }

    pub(crate) fn is_resume_owner(&self, owner: &Rc<()>) -> bool {
        match &self.state.borrow().turn {
            TurnOwnership::Resuming(current)
            | TurnOwnership::Active {
                owner: Some(current),
                ..
            } => Rc::ptr_eq(current, owner),
            TurnOwnership::Idle | TurnOwnership::Active { owner: None, .. } => false,
        }
    }

    pub(crate) fn release_resume_owner(&self) {
        let mut state = self.state.borrow_mut();
        state.turn = match std::mem::replace(&mut state.turn, TurnOwnership::Idle) {
            TurnOwnership::Active { turn, .. } => TurnOwnership::Active { turn, owner: None },
            TurnOwnership::Idle | TurnOwnership::Resuming(_) => TurnOwnership::Idle,
        };
    }

    pub(crate) fn last_activity_at(&self) -> Instant {
        self.state.borrow().last_activity_at
    }

    pub(crate) fn touch(&self, at: Instant) {
        self.state.borrow_mut().last_activity_at = at;
    }

    pub(crate) fn provider_state(&self) -> ClaudeProviderSessionState {
        self.state.borrow().provider_state
    }

    pub(crate) fn replace_provider_state(
        &self,
        next: ClaudeProviderSessionState,
    ) -> ClaudeProviderSessionState {
        std::mem::replace(&mut self.state.borrow_mut().provider_state, next)
    }

    pub(crate) fn background_task_count(&self) -> usize {
        self.state.borrow().background_tasks
    }

    pub(crate) fn replace_background_task_count(&self, count: usize) -> usize {
        std::mem::replace(&mut self.state.borrow_mut().background_tasks, count)
    }

    pub(crate) fn replace_unowned_provider_activity(&self, unowned: bool) -> bool {
        std::mem::replace(
            &mut self.state.borrow_mut().unowned_provider_activity,
            unowned,
        )
    }

    pub(crate) fn process(&self) -> Option<ClaudeSessionProcess> {
        self.state.borrow().process.clone()
    }

    pub(crate) fn has_process(&self) -> bool {
        self.state.borrow().process.is_some()
    }

    pub(crate) fn attach_process(&self, process: ClaudeSessionProcess) {
        let displaced = {
            let mut state = self.state.borrow_mut();
            state.bypass_suspended = false;
            state.unconfirmed_permission_update = None;
            state.unconfirmed_native_bypass = false;
            state.process.replace(process)
        };
        drop(displaced);
    }

    pub(crate) fn take_process(&self) -> Option<ClaudeSessionProcess> {
        self.state.borrow_mut().process.take()
    }

    pub(crate) fn process_id(&self) -> Option<u32> {
        self.state
            .borrow()
            .process
            .as_ref()
            .and_then(|process| process.transport.pid())
    }

    pub(crate) fn is_current_process(&self, identity: &Rc<()>) -> bool {
        self.state
            .borrow()
            .process
            .as_ref()
            .is_some_and(|process| Rc::ptr_eq(identity, &process.identity))
    }

    pub(crate) fn retirement(&self) -> Option<Rc<Retirement>> {
        self.state.borrow().retirement.clone()
    }

    pub(crate) fn set_retirement(&self, retirement: Rc<Retirement>) {
        let displaced = self.state.borrow_mut().retirement.replace(retirement);
        drop(displaced);
    }

    pub(crate) fn clear_retirement(&self, retirement: &Rc<Retirement>) {
        let displaced = self
            .state
            .borrow_mut()
            .retirement
            .take_if(|current| Rc::ptr_eq(current, retirement));
        drop(displaced);
    }

    pub(crate) fn native_session(&self) -> Option<AgentNativeSessionRef> {
        self.state.borrow().native_session.clone()
    }

    pub(crate) fn replace_native_session(&self, native_session: Option<AgentNativeSessionRef>) {
        self.state.borrow_mut().native_session = native_session;
    }

    pub(crate) fn options(&self) -> ClaudeSessionOptions {
        self.state.borrow().options.clone()
    }

    pub(crate) fn set_options(&self, options: ClaudeSessionOptions) {
        self.state.borrow_mut().options = options;
    }

    pub(crate) fn update_options(&self, update: impl FnOnce(&mut ClaudeSessionOptions)) {
        update(&mut self.state.borrow_mut().options);
    }

    pub(crate) fn requires_permission_restart(&self, mode: PermissionMode) -> bool {
        let state = self.state.borrow();
        let skip = mode == PermissionMode::BypassPermissions;
        state.process.is_some()
            && (state.applied.launched_with_skip_permissions != skip
                || (state.applied.permission_mode == PermissionMode::BypassPermissions) != skip)
    }

    pub(crate) fn current_permission_mode(&self) -> PermissionMode {
        self.state.borrow().applied.permission_mode
    }

    pub(crate) fn set_current_permission_mode(&self, mode: PermissionMode) {
        let mut state = self.state.borrow_mut();
        state.applied.permission_mode = mode;
        state.bypass_suspended = false;
        state.unconfirmed_permission_update = None;
        state.unconfirmed_native_bypass = false;
    }

    pub(crate) fn begin_permission_update(&self, mode: PermissionMode) -> Rc<()> {
        let update = Rc::new(());
        let mut state = self.state.borrow_mut();
        state.unconfirmed_permission_update = Some(update.clone());
        state.unconfirmed_native_bypass |= mode == PermissionMode::BypassPermissions
            && state.applied.launched_with_skip_permissions;
        update
    }

    pub(crate) fn may_run_in_native_bypass(&self) -> bool {
        let state = self.state.borrow();
        state.applied.permission_mode == PermissionMode::BypassPermissions
            || state.unconfirmed_native_bypass
    }

    pub(crate) fn is_latest_permission_update(&self, update: &Rc<()>) -> bool {
        self.state
            .borrow()
            .unconfirmed_permission_update
            .as_ref()
            .is_some_and(|latest| Rc::ptr_eq(latest, update))
    }

    pub(crate) fn has_installed_permission_mode(&self, mode: PermissionMode) -> bool {
        let state = self.state.borrow();
        state.unconfirmed_permission_update.is_none() && state.applied.permission_mode == mode
    }

    pub(crate) fn suspend_bypass(&self) {
        self.state.borrow_mut().bypass_suspended = true;
    }

    pub(crate) fn bypass_suspended(&self) -> bool {
        self.state.borrow().bypass_suspended
    }

    pub(crate) fn current_thinking_mode(&self) -> ThinkingMode {
        self.state.borrow().applied.thinking_mode
    }

    pub(crate) fn current_claude_thinking_mode(&self) -> ClaudeThinkingMode {
        self.state.borrow().applied.claude_thinking_mode
    }

    pub(crate) fn current_model(&self) -> String {
        self.state.borrow().applied.model.clone()
    }

    pub(crate) fn set_current_model(&self, model: &str) {
        self.state.borrow_mut().applied.model = model.to_owned();
    }

    pub(crate) fn current_env_overrides(&self) -> Option<IndexMap<String, String>> {
        self.state.borrow().applied.env_overrides.clone()
    }

    pub(crate) fn apply_process_options(&self, options: ClaudeSessionOptions) {
        let mut state = self.state.borrow_mut();
        state.provider_state = ClaudeProviderSessionState::Unknown;
        state.background_tasks = 0;
        state.unowned_provider_activity = false;
        state.applied = AppliedSettings::of(&options);
        state.options = options;
    }
}

pub(crate) struct PendingPermission {
    pub permission_occurrence_id: String,
    pub cli_request_id: Option<String>,
    pub agent_session_id: String,
    pub tool_name: String,
    pub tool_input: Opaque,
    pub tool_use_id: Option<String>,
    pub turn: Rc<ClaudeActiveTurn>,
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Weak};

    use futures::FutureExt;
    use garcon_agents_common::execution::runtime_events::runtime_operation;
    use garcon_test_doubles::RecordingLogger;
    use tokio::task::LocalSet;

    use super::*;
    use crate::cli_process_transport::{ClaudeProcessTransportOptions, ClaudeSubprocess};

    struct ReadsSessionOnDrop {
        session: Weak<ClaudeRunningSession>,
        reads: Rc<Cell<usize>>,
    }

    impl Drop for ReadsSessionOnDrop {
        fn drop(&mut self) {
            if let Some(session) = self.session.upgrade() {
                session.has_active_turn();
                session.retirement();
                self.reads.set(self.reads.get() + 1);
            }
        }
    }

    fn process(guard: ReadsSessionOnDrop, exited: Rc<Cell<bool>>) -> ClaudeSessionProcess {
        ClaudeSessionProcess {
            identity: Rc::new(()),
            transport: ClaudeProcessTransport::new(ClaudeProcessTransportOptions {
                process: ClaudeSubprocess {
                    stdin: None,
                    stdout: None,
                    stderr: None,
                    exited: Box::pin(async { Ok(0) }),
                    pid: None,
                    kill: Rc::new(move |_| {
                        assert!(guard.session.upgrade().is_some());
                        Ok(())
                    }),
                },
                logger: Rc::new(RecordingLogger::default()),
                session_id: "session-1".into(),
                on_message: Rc::new(|_| {}),
                on_failure: Rc::new(|_| {}),
                on_eof: Rc::new(|| {}),
                on_exit: Rc::new(move |_| exited.set(true)),
                max_stdout_frame_bytes: None,
            }),
        }
    }

    #[tokio::test]
    async fn values_displaced_from_the_state_drop_after_its_borrow_is_released() {
        LocalSet::new()
            .run_until(displace_values_whose_destructors_read_the_session())
            .await;
    }

    async fn displace_values_whose_destructors_read_the_session() {
        let session = Rc::new(ClaudeRunningSession::new(ClaudeSessionOptions {
            agent_session_id: "session-1".into(),
            chat_id: "chat-1".into(),
            project_path: "synthetic-cwd".into(),
            model: "synthetic-model".into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            claude_thinking_mode: None,
            env_overrides: None,
        }));
        let reads = Rc::new(Cell::new(0));
        let guard = || ReadsSessionOnDrop {
            session: Rc::downgrade(&session),
            reads: reads.clone(),
        };
        let turn = |guard: ReadsSessionOnDrop| {
            Rc::new(ClaudeActiveTurn::new(
                0,
                runtime_operation(
                    "run-1".into(),
                    Rc::new(move |_| assert!(guard.session.upgrade().is_some())),
                ),
            ))
        };
        let retirement = |guard: ReadsSessionOnDrop| {
            Rc::new(
                async move {
                    drop(guard);
                    Ok(())
                }
                .boxed_local()
                .shared(),
            )
        };

        session.activate_turn(turn(guard()));
        session.activate_turn(turn(guard()));
        assert_eq!(reads.get(), 1);

        session.set_retirement(retirement(guard()));
        session.set_retirement(retirement(guard()));
        assert_eq!(reads.get(), 2);

        let exited = Rc::new(Cell::new(false));
        session.attach_process(process(guard(), exited.clone()));
        while !exited.get() {
            tokio::task::yield_now().await;
        }
        session.attach_process(process(guard(), Rc::new(Cell::new(false))));
        assert_eq!(reads.get(), 3);
    }
}
