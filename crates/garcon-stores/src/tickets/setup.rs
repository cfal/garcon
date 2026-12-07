use std::{path::Path, rc::Rc};

use garcon_base::log::{Logger, create_logger};

use super::{
    errors::{Result, ticket_storage_unavailable},
    service::{PreparedTicketService, TicketService, TicketServiceOptions},
    store::TicketStoreOptions,
};

pub struct TicketRuntime(Option<TicketService>);

pub struct PreparedTickets(Option<PreparedTicketService>);

impl PreparedTickets {
    pub fn bind(self, options: TicketServiceOptions) -> TicketRuntime {
        TicketRuntime(self.0.map(|prepared| prepared.bind(options)))
    }
}

/// Shuts down the database even when a route still holds the serving handle.
pub struct TicketRuntimeOwner {
    runtime: Rc<TicketRuntime>,
}

impl TicketRuntime {
    pub fn into_owned(self) -> (Rc<Self>, TicketRuntimeOwner) {
        let runtime = Rc::new(self);
        (runtime.clone(), TicketRuntimeOwner { runtime })
    }

    pub fn service(&self) -> Result<&TicketService> {
        self.0.as_ref().ok_or_else(ticket_storage_unavailable)
    }

    pub async fn close(&self) {
        if let Some(service) = &self.0 {
            service.close().await;
        }
    }
}

impl TicketRuntimeOwner {
    pub async fn close(&self) {
        self.runtime.close().await;
    }

    #[cfg(feature = "test-support")]
    pub fn runtime_for_test(&self) -> Rc<TicketRuntime> {
        self.runtime.clone()
    }

    #[cfg(feature = "test-support")]
    pub fn seal_observer_for_test(&self) -> impl Future<Output = ()> + Send + 'static {
        self.runtime.service().unwrap().seal_observer_for_test()
    }
}

impl Drop for TicketRuntimeOwner {
    fn drop(&mut self) {
        let TicketRuntime(service) = self.runtime.as_ref();
        if let Some(service) = service {
            service.close_blocking();
        }
    }
}

pub async fn initialize_tickets(
    workspace_dir: &Path,
    options: TicketServiceOptions,
) -> TicketRuntime {
    prepare_tickets(workspace_dir).await.bind(options)
}

pub async fn prepare_tickets(workspace_dir: &Path) -> PreparedTickets {
    let store_options = TicketStoreOptions::default();
    #[cfg(all(feature = "test-support", not(test)))]
    let store_options = NEXT_STORE_OPTIONS.take().unwrap_or(store_options);
    prepare_tickets_with_options(workspace_dir, store_options).await
}

async fn prepare_tickets_with_options(
    workspace_dir: &Path,
    store_options: TicketStoreOptions,
) -> PreparedTickets {
    match PreparedTicketService::open(workspace_dir, store_options).await {
        Ok(prepared) => PreparedTickets(Some(prepared)),
        Err(_) => {
            create_logger("tickets")
                .warn("Ticket storage could not open; Tickets remain unavailable until restart.");
            PreparedTickets(None)
        }
    }
}

// Mounted controller tests still inject through their production open path.
#[cfg(all(feature = "test-support", not(test)))]
thread_local! {
    static NEXT_STORE_OPTIONS: std::cell::Cell<Option<TicketStoreOptions>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(feature = "test-support", not(test)))]
pub fn use_store_options_for_next_open(options: TicketStoreOptions) -> impl Drop {
    let previous = NEXT_STORE_OPTIONS.replace(Some(options));
    garcon_base::panic_containment::defer(move || NEXT_STORE_OPTIONS.set(previous))
}
