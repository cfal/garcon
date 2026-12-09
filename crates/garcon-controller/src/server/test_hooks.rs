//! Explicit controller startup and teardown seams for controller tests.

use std::{cell::RefCell, rc::Rc, time::Duration};

use garcon_base::subscription::Subscription;
use garcon_stores::{
    pull_request_reviews::store::ReviewStoreTestOptions,
    telegram_settings_store::testing::WriteGate,
    tickets::{setup::TicketRuntime, store::TicketStoreOptions},
};

#[cfg(unix)]
use super::local_executor::LocalExecutorTestHooks;
use crate::{
    chat_surface::ChatSurfaceTestHooks,
    pull_request_reviews::setup_worker::PullRequestReviewsRuntime, telegram::ScriptedTransport,
};

pub(crate) type ObserveStores = Box<dyn FnOnce(Rc<TicketRuntime>, Rc<PullRequestReviewsRuntime>)>;

#[derive(Default)]
pub(crate) struct ControllerTestHooks {
    /// Names each resource as teardown closes it, in order.
    pub closed: Rc<RefCell<Vec<&'static str>>>,
    pub workspace_route_inventory: Vec<(String, bool)>,
    pub clock: Option<Rc<dyn garcon_js::Clock>>,
    pub metadata_repair_gate: Option<tokio::sync::oneshot::Receiver<()>>,
    pub chat_surface: ChatSurfaceTestHooks,
    pub shutdown_timeout: Option<Duration>,
    pub before_listener_bind: Option<ObserveStores>,
    pub review_store: ReviewStoreTestOptions,
    pub ticket_store: TicketStoreOptions,
    pub telegram_transport: Option<ScriptedTransport>,
    pub telegram_settings_writes: Option<Rc<WriteGate>>,
    pub close_reviews_on_start: bool,
    #[cfg(unix)]
    pub local_executor: LocalExecutorTestHooks,
    /// Runs after every production resource has dropped.
    pub last_drop_probe: Option<Subscription>,
}
