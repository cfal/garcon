use std::{rc::Rc, time::Duration};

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
        if !self
            .state
            .borrow()
            .permission_writes
            .get(&id)
            .is_some_and(|write| write.keeps_instance_alive())
        {
            self.remove_session(&id);
        }
    }

    fn has_instance(&self) -> bool {
        self.instance().is_some()
    }

    fn has_startup(&self) -> bool {
        OpenCodeRuntime::has_startup(self)
    }

    fn routes_idle(&self) -> bool {
        self.routes.idle()
    }

    fn decisions_idle(&self) -> bool {
        self.decisions.idle()
    }

    fn has_pending_work(&self) -> bool {
        let state = self.state.borrow();
        self.models.is_refreshing()
            || state
                .permission_writes
                .values()
                .any(|write| write.generation == state.generation && write.keeps_instance_alive())
            || !state.turn_waiters.is_empty()
            || !state.pending_session_aborts.is_empty()
            || !state.pending_session_deletions.is_empty()
    }

    fn has_overdue_permission_write(&self) -> bool {
        let state = self.state.borrow();
        state
            .permission_writes
            .values()
            .any(|write| write.generation == state.generation && !write.keeps_instance_alive())
    }

    fn is_shutting_down(&self) -> bool {
        OpenCodeRuntime::is_shutting_down(self)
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
        OpenCodeRuntime::is_shutting_down(self)
    }

    fn is_temporarily_unavailable(&self) -> bool {
        OpenCodeRuntime::is_temporarily_unavailable(self)
    }

    fn unavailable_retry_after(&self) -> Duration {
        self.unavailable_remaining()
    }

    fn instance_generation(&self) -> u64 {
        self.generation()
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
        self.generation()
    }

    fn mark_available(&self, generation: u64) {
        OpenCodeRuntime::mark_available(self, Some(generation));
    }

    fn mark_temporarily_unavailable(&self, reason: String, generation: u64) -> bool {
        OpenCodeRuntime::mark_temporarily_unavailable(self, reason, Some(generation))
    }
}
