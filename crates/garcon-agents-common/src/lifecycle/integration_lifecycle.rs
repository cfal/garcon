use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_interface::resources::ExecutorResult;
use garcon_interface::services::AgentLifecycle;
use tokio::sync::Mutex;

pub(crate) type LifecycleOperation = Box<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<()>>>;

#[derive(Default)]
pub struct IntegrationLifecycleOptions {
    pub start: Option<LifecycleOperation>,
    pub stop: Option<LifecycleOperation>,
}

pub struct IntegrationLifecycle {
    phase: Mutex<Phase>,
    options: IntegrationLifecycleOptions,
}

enum Phase {
    Stopped,
    Active,
    CleanupRequired,
}

impl IntegrationLifecycle {
    pub fn new(options: IntegrationLifecycleOptions) -> Self {
        Self {
            phase: Mutex::new(Phase::Stopped),
            options,
        }
    }

    async fn cleanup(&self, phase: &mut Phase) -> ExecutorResult<()> {
        *phase = Phase::CleanupRequired;
        run(self.options.stop.as_ref()).await?;
        *phase = Phase::Stopped;
        Ok(())
    }
}

async fn run(operation: Option<&LifecycleOperation>) -> ExecutorResult<()> {
    if let Some(operation) = operation {
        operation().await?;
    }
    Ok(())
}

#[async_trait(?Send)]
impl AgentLifecycle for IntegrationLifecycle {
    async fn start(&self) -> ExecutorResult<()> {
        let mut phase = self
            .phase
            .try_lock()
            .map_err(|_| "Agent integration is already starting or stopping.")?;
        match *phase {
            Phase::Active => return Ok(()),
            Phase::CleanupRequired => self.cleanup(&mut phase).await?,
            Phase::Stopped => {}
        }
        *phase = Phase::CleanupRequired;
        if let Err(error) = run(self.options.start.as_ref()).await {
            self.cleanup(&mut phase).await?;
            return Err(error);
        }
        *phase = Phase::Active;
        Ok(())
    }

    async fn stop(&self) -> ExecutorResult<()> {
        let mut phase = self.phase.lock().await;
        if matches!(*phase, Phase::Stopped) {
            return Ok(());
        }
        self.cleanup(&mut phase).await
    }
}

#[cfg(test)]
mod tests;
