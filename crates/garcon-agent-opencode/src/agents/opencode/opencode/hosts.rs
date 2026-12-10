//! The runtime as host of the components it owns. Each component holds the
//! runtime weakly through its host trait.
//!
//! Where a host method shares its name with an inherent method, the call names
//! `OpenCodeRuntime` explicitly: inherent methods take precedence there, so it
//! cannot resolve back to the trait method.

use std::rc::Rc;

use async_trait::async_trait;
use futures::{FutureExt, future::LocalBoxFuture};
use garcon_base::errors::SharedDiagnosticError as SharedError;
use garcon_interface::resources::ExecutorResult;

use super::{
    super::{
        global_event_listener::{ConfirmEventDeliveryInput, OpenCodeGlobalEventListenerHost},
        idle_lifecycle::OpenCodeIdleLifecycleHost,
        model_discovery::OpenCodeModelDiscoveryHost,
        sdk_client::OpenCodeClient,
        sse_events::SseEvent,
        turn_events::OpenCodeSession,
    },
    OpenCodeRuntime,
};

impl OpenCodeIdleLifecycleHost for OpenCodeRuntime {
    fn sessions(&self) -> Vec<(String, OpenCodeSession)> {
        self.session_snapshot()
    }

    fn purge_session(&self, id: String) {
        self.sessions.borrow_mut().shift_remove(&id);
    }

    fn has_instance(&self) -> bool {
        self.instance.borrow().is_some()
    }

    fn has_startup(&self) -> bool {
        self.startup.borrow().is_some()
    }

    fn routes_idle(&self) -> bool {
        self.routes.idle()
    }

    fn decisions_idle(&self) -> bool {
        self.decisions.idle()
    }

    fn has_pending_turn_waiters(&self) -> bool {
        !self.turn_waiters.borrow().is_empty()
    }

    fn is_shutting_down(&self) -> bool {
        self.shutting_down.get()
    }

    fn invalidate_models(&self) {
        self.models.invalidate();
    }

    fn close_instance(&self) {
        OpenCodeRuntime::close_instance(self);
    }
}

#[async_trait(?Send)]
impl OpenCodeGlobalEventListenerHost for OpenCodeRuntime {
    async fn client(self: Rc<Self>) -> ExecutorResult<Rc<dyn OpenCodeClient>> {
        self.get_client().await
    }

    fn is_shutting_down(&self) -> bool {
        self.shutting_down.get()
    }

    fn is_temporarily_unavailable(&self) -> bool {
        OpenCodeRuntime::is_temporarily_unavailable(self)
    }

    fn unavailable_retry_after_ms(&self) -> f64 {
        self.unavailable_remaining_ms()
    }

    fn instance_generation(&self) -> u64 {
        self.generation.get()
    }

    fn mark_temporarily_unavailable(&self, reason: String, generation: Option<u64>) -> bool {
        OpenCodeRuntime::mark_temporarily_unavailable(self, reason, generation)
    }

    fn fail_running_turns(&self, failure: SharedError) {
        self.fail_running_turns_for_stream_error(failure);
    }

    fn close_unavailable_instance_if_idle(&self) -> bool {
        self.idle.close_instance_if_idle()
    }

    fn confirm_event_delivery(
        self: Rc<Self>,
        input: ConfirmEventDeliveryInput,
    ) -> LocalBoxFuture<'static, ExecutorResult<()>> {
        if !self.options.requires_executable {
            return async { Ok(()) }.boxed_local();
        }
        OpenCodeRuntime::confirm_event_delivery(self, input)
    }

    fn handle_event(&self, client: Rc<dyn OpenCodeClient>, event: SseEvent) -> ExecutorResult<()> {
        self.handle_global_event(client, event)
    }

    fn retire_instance(
        self: Rc<Self>,
        failure: SharedError,
        generation: Option<u64>,
    ) -> LocalBoxFuture<'static, ()> {
        self.retire_after_reader_failure(failure, generation)
    }
}

#[async_trait(?Send)]
impl OpenCodeModelDiscoveryHost for OpenCodeRuntime {
    async fn is_available(&self) -> bool {
        OpenCodeRuntime::is_available(self).await
    }

    fn is_temporarily_unavailable(&self) -> bool {
        OpenCodeRuntime::is_temporarily_unavailable(self)
    }

    fn instance_generation(&self) -> u64 {
        self.generation.get()
    }

    fn mark_available(&self, generation: u64) {
        OpenCodeRuntime::mark_available(self, Some(generation));
    }

    fn mark_temporarily_unavailable(&self, reason: String, generation: u64) -> bool {
        OpenCodeRuntime::mark_temporarily_unavailable(self, reason, Some(generation))
    }
}
