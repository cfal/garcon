pub(crate) mod broker;
mod service;

pub(crate) use service::{ScriptPermissionService, ScriptPermissionServiceDeps};

use garcon_contract::{
    executors::LOCAL_EXECUTOR_ID,
    script_permissions::{ExecutorScriptLimits, WorkspaceScriptPolicySnapshot},
};
use garcon_remote_client::executor_manager::ExecutorManager;

pub(crate) fn executor_policy(
    executors: &ExecutorManager,
    workspace: &WorkspaceScriptPolicySnapshot,
    executor_id: &str,
) -> Option<(ExecutorScriptLimits, String)> {
    if executor_id == LOCAL_EXECUTOR_ID {
        Some((workspace.local_script_limits, String::new()))
    } else {
        let config = executors.config.require(executor_id).ok()?;
        config
            .enabled
            .then_some((config.script_limits, config.script_policy_revision))
    }
}
