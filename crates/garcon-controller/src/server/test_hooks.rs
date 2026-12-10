use std::{rc::Rc, time::Duration};

use garcon_base::subscription::Subscription;
use garcon_stores::{
    pull_request_reviews::store::ReviewStoreTestOptions,
    telegram_settings_store::testing::WriteGate,
    tickets::{setup::TicketRuntime, store::TicketStoreOptions},
};

use super::{ShutdownPhases, local_executor::SupervisionTimings};
use crate::{
    chat_surface::ChatSurfaceTestHooks,
    pull_request_reviews::setup_worker::PullRequestReviewsRuntime, telegram::TelegramTransport,
};

pub(crate) type ObserveStores = Box<dyn FnOnce(Rc<TicketRuntime>, Rc<PullRequestReviewsRuntime>)>;

#[derive(Default)]
pub(crate) struct ControllerTestHooks {
    pub closed: ShutdownPhases,
    pub clock: Option<Rc<dyn garcon_js::Clock>>,
    pub shutdown_timeout: Option<Duration>,
    pub telegram_transport: Option<TelegramTransport>,
    pub local_timings: Option<SupervisionTimings>,
    pub local_spawned: Option<tokio::sync::mpsc::UnboundedSender<u32>>,
    pub workspace_route_inventory: Vec<(String, bool)>,
    pub metadata_repair_gate: Option<tokio::sync::oneshot::Receiver<()>>,
    pub chat_surface: ChatSurfaceTestHooks,
    pub before_listener_bind: Option<ObserveStores>,
    pub review_store: ReviewStoreTestOptions,
    pub ticket_store: TicketStoreOptions,
    pub telegram_settings_writes: Option<Rc<WriteGate>>,
    pub close_reviews_on_start: bool,
    pub local_hold_reap: bool,
    pub last_drop_probe: Option<Subscription>,
}
