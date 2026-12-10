use std::{cell::RefCell, rc::Rc};

use garcon_base::log::{Logger, create_logger};

use garcon_js::{Clock, SystemClock};
use tokio::sync::mpsc::UnboundedSender;

use super::{
    cleanup::ControllerResources,
    local_executor::{SUPERVISION, SupervisionTimings},
};
use crate::{config::ServerConfig, telegram::TelegramTransport};

pub(super) type ShutdownPhases = Rc<RefCell<Vec<&'static str>>>;

pub struct ControllerOptions {
    pub(crate) config: ServerConfig,
    pub(crate) local: LocalExecutorStart,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) logger: Rc<dyn Logger>,
    pub(crate) telegram_transport: Option<TelegramTransport>,
    pub(crate) ledger_connection_cache_size: Option<usize>,
    pub(super) resources: ControllerResources,
}

pub(crate) enum LocalExecutorStart {
    Disabled,
    Managed(LocalExecutorOptions),
    #[cfg(any(test, feature = "test-support"))]
    Runtime(Rc<dyn garcon_interface::execution_runtime::ExecutionRuntimeApi>),
}

pub(crate) struct LocalExecutorOptions {
    pub(crate) timings: SupervisionTimings,
    pub(crate) on_spawned: Option<UnboundedSender<u32>>,
    #[cfg(test)]
    pub(crate) hold_reap: bool,
}

impl Default for LocalExecutorOptions {
    fn default() -> Self {
        Self {
            timings: SUPERVISION,
            on_spawned: None,
            #[cfg(test)]
            hold_reap: false,
        }
    }
}

impl ControllerOptions {
    pub fn new(config: ServerConfig) -> Self {
        let local = if config.local_executor_enabled {
            LocalExecutorStart::Managed(LocalExecutorOptions::default())
        } else {
            LocalExecutorStart::Disabled
        };
        Self {
            config,
            local,
            clock: Rc::new(SystemClock),
            logger: Rc::new(create_logger("server")),
            telegram_transport: None,
            ledger_connection_cache_size: None,
            resources: ControllerResources::default(),
        }
    }

    pub fn without_local(mut config: ServerConfig) -> Self {
        config.local_executor_enabled = false;
        Self::new(config)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_local_runtime(
        config: ServerConfig,
        local: Rc<dyn garcon_interface::execution_runtime::ExecutionRuntimeApi>,
    ) -> Self {
        Self {
            local: LocalExecutorStart::Runtime(local),
            ..Self::new(config)
        }
    }
}
