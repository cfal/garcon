use std::rc::{Rc, Weak};

use garcon_interface::abort_signal::AbortSignal;
use indexmap::IndexMap;
use tokio::sync::oneshot;

use super::{
    super::{
        instance_lifecycle::OpenCodeInstance, sdk_result::OpenCodeRequestScope,
        turn_events::OpenCodeSession,
    },
    AbortWork, Shutdown, Startup, TurnResult,
};

#[derive(Default)]
pub(super) enum RuntimeLifecycle {
    #[default]
    Open,
    ShuttingDown(Shutdown),
}

#[derive(Default)]
pub(super) enum ServerState {
    #[default]
    Stopped,
    Starting {
        startup: Startup,
        signal: AbortSignal,
    },
    Running(Rc<OpenCodeInstance>),
}

pub(super) struct Cooldown {
    pub(super) until: i64,
    pub(super) reason: String,
}

#[derive(Default)]
pub(super) struct RuntimeState {
    pub(super) lifecycle: RuntimeLifecycle,
    pub(super) server: ServerState,
    pub(super) generation: u64,
    pub(super) permission_writes: IndexMap<String, super::turn_permissions::PermissionWrite>,
    pub(super) deliberately_closed: Vec<Weak<OpenCodeInstance>>,
    pub(super) cooldown: Option<Cooldown>,
    pub(super) sessions: IndexMap<String, OpenCodeSession>,
    pub(super) pending_session_aborts: IndexMap<OpenCodeSession, AbortWork>,
    pub(super) pending_session_deletions: IndexMap<String, OpenCodeRequestScope>,
    pub(super) turn_waiters: IndexMap<String, oneshot::Sender<TurnResult>>,
}

impl RuntimeState {
    pub(super) fn instance(&self) -> Option<&Rc<OpenCodeInstance>> {
        match &self.server {
            ServerState::Running(instance) => Some(instance),
            ServerState::Stopped | ServerState::Starting { .. } => None,
        }
    }

    pub(super) fn is_shutting_down(&self) -> bool {
        matches!(self.lifecycle, RuntimeLifecycle::ShuttingDown(_))
    }
}
