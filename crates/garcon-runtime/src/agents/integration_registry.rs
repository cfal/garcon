use std::cell::RefCell;
use std::collections::HashSet;
use std::error::Error;
use std::future::Future;
use std::rc::Rc;

use futures::future::{FutureExt, LocalBoxFuture, Shared, join_all};
use garcon_base::errors::{DiagnosticError, ErrorMetadata, SharedDiagnosticError, error_metadata};
use garcon_base::event_loop::{microtask_hop, spawn_started};
use garcon_base::log::create_logger;
use garcon_base::panic_containment::{contain_future, defer, test_fault};
use garcon_interface::integration::{
    AGENT_INTEGRATION_API_VERSION, AgentIntegration, AgentIntegrationClass,
};
use garcon_interface::resources::ExecutorResult;
use indexmap::IndexMap;
use tokio::{sync::oneshot, task::JoinHandle};

use super::integration_host::{IntegrationHostFactory, valid_agent_id};

type LifecycleTask = Shared<LocalBoxFuture<'static, Result<(), Rc<dyn Error>>>>;
type LifecycleStart = oneshot::Sender<JoinHandle<ExecutorResult<()>>>;

#[derive(Default)]
struct Lifecycle {
    start: Option<LifecycleTask>,
    stop: Option<LifecycleTask>,
    started: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("Unsupported agent integration: {0}")]
pub struct UnknownAgentIntegration(pub String);

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct IntegrationLifecycleErrors {
    message: &'static str,
    pub errors: Vec<Box<dyn Error>>,
}

impl DiagnosticError for IntegrationLifecycleErrors {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "AggregateError",
            code: None,
        }
    }
}

pub struct IntegrationRegistry {
    integrations: IndexMap<String, Rc<AgentIntegration>>,
    lifecycle: Rc<RefCell<Lifecycle>>,
}

impl IntegrationRegistry {
    pub fn from_classes(
        classes: &[&dyn AgentIntegrationClass],
        host: &IntegrationHostFactory,
    ) -> ExecutorResult<Self> {
        let mut integrations = IndexMap::new();
        for class in classes {
            let id = class.integration_id();
            let version = class.api_version();
            if version != AGENT_INTEGRATION_API_VERSION {
                return Err(format!(
                    "Unsupported agent integration API version for {id}: {version}"
                )
                .into());
            }
            if !valid_agent_id(id) {
                return Err(format!("Invalid agent integration ID: {id}").into());
            }
            check_duplicate(&integrations, id)?;
            let integration = class.create(host.for_agent(id)?);
            validate(id, version, &integration)?;
            host.bind_configuration(
                id,
                integration
                    .descriptor
                    .configuration
                    .iter()
                    .map(|entry| entry.key.clone()),
            )?;
            integrations.insert(id.into(), Rc::new(integration));
        }
        Ok(Self {
            integrations,
            lifecycle: Rc::default(),
        })
    }

    pub fn from_instances(
        instances: impl IntoIterator<Item = Rc<AgentIntegration>>,
    ) -> ExecutorResult<Self> {
        let mut integrations = IndexMap::new();
        for integration in instances {
            let id = &integration.descriptor.id;
            check_duplicate(&integrations, id)?;
            validate(id, AGENT_INTEGRATION_API_VERSION, &integration)?;
            integrations.insert(id.clone(), integration);
        }
        Ok(Self {
            integrations,
            lifecycle: Rc::default(),
        })
    }

    pub fn has(&self, id: &str) -> bool {
        self.integrations.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<Rc<AgentIntegration>> {
        self.integrations.get(id).cloned()
    }

    pub fn require(&self, id: &str) -> ExecutorResult<Rc<AgentIntegration>> {
        self.get(id)
            .ok_or_else(|| UnknownAgentIntegration(id.into()).into())
    }

    pub fn list(&self) -> Vec<Rc<AgentIntegration>> {
        self.integrations.values().cloned().collect()
    }

    pub async fn start(&self) -> ExecutorResult<()> {
        let (task, launch) = {
            let mut state = self.lifecycle.borrow_mut();
            if state.started {
                return Ok(());
            }
            if let Some(start) = &state.start {
                (start.clone(), None)
            } else {
                if state.stop.is_some() {
                    return Err("Agent integrations are stopping".into());
                }
                let (task, launch) = reserve_lifecycle(&mut state.start);
                (task, Some(launch))
            }
        };
        if let Some(launch) = launch {
            let lifecycle = self.lifecycle.clone();
            let integrations = self.list();
            let clear_slot = defer({
                let lifecycle = lifecycle.clone();
                move || lifecycle.borrow_mut().start = None
            });
            let work = spawn_started(contain_lifecycle(
                "integration_registry.start_all",
                start_all(integrations),
            ));
            // Settles in its own task, so concurrent callers share a startup that completed inline.
            let handle = tokio::task::spawn_local(async move {
                let _clear_slot = clear_slot;
                let result = match work.await {
                    Ok(result) => result,
                    Err(error) => Err(error.into()),
                };
                test_fault::maybe_panic("integration_registry.settle");
                lifecycle.borrow_mut().started = result.is_ok();
                result
            });
            let _ = launch.send(handle);
        }
        task.await.map_err(share_lifecycle_error)
    }

    pub async fn stop(&self) -> ExecutorResult<()> {
        let (task, launch) = {
            let mut state = self.lifecycle.borrow_mut();
            if let Some(stop) = &state.stop {
                (stop.clone(), None)
            } else {
                let start = state.start.clone();
                let started = start.is_none() && std::mem::take(&mut state.started);
                let (task, launch) = reserve_lifecycle(&mut state.stop);
                (task, Some((launch, start, started)))
            }
        };
        if let Some((launch, start, started)) = launch {
            let lifecycle = self.lifecycle.clone();
            let integrations = self.list();
            let clear_slot = defer({
                let lifecycle = lifecycle.clone();
                move || lifecycle.borrow_mut().stop = None
            });
            let handle = spawn_started(async move {
                let _clear_slot = clear_slot;
                let result = contain_lifecycle("integration_registry.stop_all", async {
                    let started = if let Some(start) = start {
                        let _ = start.await;
                        std::mem::take(&mut lifecycle.borrow_mut().started)
                    } else {
                        started
                    };
                    if started {
                        stop_all(integrations).await
                    } else {
                        Ok(())
                    }
                })
                .await;
                // Concurrent callers share even a shutdown that failed without suspending.
                microtask_hop().await;
                test_fault::maybe_panic("integration_registry.settle");
                result
            });
            let _ = launch.send(handle);
        }
        task.await.map_err(share_lifecycle_error)
    }
}

fn share_lifecycle_error(error: Rc<dyn Error>) -> Box<dyn Error> {
    let metadata = error
        .downcast_ref::<IntegrationLifecycleErrors>()
        .map_or_else(
            || error_metadata(error.as_ref()),
            DiagnosticError::diagnostic_metadata,
        );
    SharedDiagnosticError::new(error.clone(), metadata).into()
}

fn reserve_lifecycle(slot: &mut Option<LifecycleTask>) -> (LifecycleTask, LifecycleStart) {
    // Share only the handle; provider code is contained before it is polled inline.
    // Publish ownership before polling it outside the registry borrow.
    let (launch, handle) = oneshot::channel::<JoinHandle<ExecutorResult<()>>>();
    let task = async move {
        handle
            .await
            .map_err(|error| Rc::new(error) as Rc<dyn Error>)?
            .await
            .map_err(|error| Rc::new(error) as Rc<dyn Error>)?
            .map_err(Rc::from)
    }
    .boxed_local()
    .shared();
    *slot = Some(task.clone());
    (task, launch)
}

async fn contain_lifecycle<T>(
    site: &'static str,
    work: impl Future<Output = ExecutorResult<T>>,
) -> ExecutorResult<T> {
    match contain_future(site, work).await {
        Ok(result) => result,
        Err(report) => {
            report.log(
                &create_logger("agent-integration-registry"),
                "Agent lifecycle failed",
            );
            Err("Agent integration lifecycle failed".into())
        }
    }
}

async fn start_all(integrations: Vec<Rc<AgentIntegration>>) -> ExecutorResult<()> {
    let mut started = Vec::new();
    for integration in integrations {
        let result = contain_lifecycle(
            "integration_registry.start_provider",
            integration.lifecycle.start(),
        )
        .await;
        if let Err(cause) = result {
            let mut rollback = stop_in_reverse(&started).await;
            if rollback.is_empty() {
                return Err(cause);
            }
            rollback.insert(0, cause);
            return Err(IntegrationLifecycleErrors {
                message: "Agent integration startup failed and lifecycle rollback was incomplete",
                errors: rollback,
            }
            .into());
        }
        started.push(integration);
    }
    Ok(())
}

async fn stop_in_reverse(integrations: &[Rc<AgentIntegration>]) -> Vec<Box<dyn Error>> {
    join_all(integrations.iter().rev().map(|integration| {
        contain_lifecycle("integration_registry.stop_provider", async {
            integration.lifecycle.stop().await
        })
    }))
    .await
    .into_iter()
    .filter_map(Result::err)
    .collect()
}

async fn stop_all(integrations: Vec<Rc<AgentIntegration>>) -> ExecutorResult<()> {
    let errors = stop_in_reverse(&integrations).await;
    if !errors.is_empty() {
        return Err(IntegrationLifecycleErrors {
            message: "Agent integration shutdown failed",
            errors,
        }
        .into());
    }
    Ok(())
}

fn check_duplicate(
    integrations: &IndexMap<String, Rc<AgentIntegration>>,
    id: &str,
) -> ExecutorResult<()> {
    if integrations.contains_key(id) {
        return Err(format!("Duplicate agent integration ID: {id}").into());
    }
    Ok(())
}

fn validate(id: &str, version: u64, integration: &AgentIntegration) -> ExecutorResult<()> {
    integration.validate_contract(id, version)?;
    let descriptor = &integration.descriptor;
    if garcon_js::trim(&descriptor.label).is_empty() {
        return Err(format!("Agent integration {id} has an empty label").into());
    }
    let mut keys = HashSet::new();
    for entry in &descriptor.configuration {
        if garcon_js::trim(&entry.key).is_empty() {
            return Err(
                format!("Agent integration {id} has an invalid configuration descriptor").into(),
            );
        }
        if !keys.insert(&entry.key) {
            return Err(format!(
                "Agent integration {id} declares configuration {} twice",
                entry.key
            )
            .into());
        }
    }
    let defaults = integration.settings.defaults()?;
    if defaults.owner_id != *id || defaults.schema_version < 1 {
        return Err(format!("Agent integration {id} returned invalid default settings").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
