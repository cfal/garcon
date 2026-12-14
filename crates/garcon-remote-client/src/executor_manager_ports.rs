use std::rc::Rc;

use garcon_base::{log::Logger, subscription::Subscription};
use garcon_contract::executors::ExecutorBulkStatus;
use garcon_interface::execution_runtime::ExecutionRuntimeApi;
use garcon_link::{
    rpc::ExecutorRpc, rpc_connection::RpcConnectionDiagnostics, rpc_protocol::IntegrationManifest,
    websocket_link::WebSocketLink,
};

use crate::operation_result::ExecutionOperationResult;

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteExecutorInventory {
    pub integrations: Vec<IntegrationManifest>,
}

pub(crate) type RemoteBulkListener = Rc<dyn Fn(ExecutorBulkStatus)>;
pub type BindReverseRequests = Rc<dyn Fn(Rc<ExecutorRpc>)>;
pub(crate) type ReportRemoteSetupError = Rc<dyn Fn(&str)>;

pub struct CreateRemoteExecutor {
    pub executor_id: String,
    pub link: Rc<WebSocketLink>,
    pub bind_reverse_requests: BindReverseRequests,
    pub report_setup_error: ReportRemoteSetupError,
    pub previous_inventory: Option<RemoteExecutorInventory>,
    pub logger: Rc<dyn Logger>,
}

pub trait ManagedRemoteExecutor: ExecutionRuntimeApi {
    fn refresh_script_evaluation(&self) -> futures::future::LocalBoxFuture<'_, Option<bool>> {
        Box::pin(async { None })
    }
    fn on_script_unavailable(&self, _listener: Rc<dyn Fn(&str)>) -> Subscription {
        Subscription::new(|| ())
    }
    fn inventory(&self) -> Option<RemoteExecutorInventory>;
    fn bulk_status(&self) -> ExecutorBulkStatus;
    fn on_bulk_changed(&self, listener: RemoteBulkListener) -> Subscription;
    fn diagnostics(&self) -> Option<RpcConnectionDiagnostics>;
    fn worker_process_exited(&self, expected_instance_id: Option<&str>) -> bool;
}

pub trait RemoteExecutorFactory {
    fn create(
        &self,
        options: CreateRemoteExecutor,
    ) -> ExecutionOperationResult<Rc<dyn ManagedRemoteExecutor>>;
}
