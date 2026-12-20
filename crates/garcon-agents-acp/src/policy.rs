use std::collections::BTreeMap;
use std::rc::Rc;

use futures::future::LocalBoxFuture;
use garcon_interface::resources::ExecutorResult;
use garcon_interface::services::AgentSteerRejectionReason;
use serde_json::{Map, Value};

use garcon_agents_common::chats::artificial_native_path::create_artificial_native_path;

use super::client::AcpClient;
use super::errors::AcpRpcError;
use super::protocol::{AcpJsonRpcId, AcpSessionPromptResult};
use super::runtime_helpers::{build_env_fallback, build_prompt_fallback};
use super::runtime_session::SessionRef;
use super::runtime_types::AcpExecutionRequest;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AcpAbortStrategy {
    #[default]
    Cancel,
    ProcessRestart,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AcpResumeStrategy {
    #[default]
    Immediate,
    AfterChildExit,
}

pub type AcpPrompt = Vec<Value>;
pub type AcpChildEnv = BTreeMap<String, Option<String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpPredecessorOutcome {
    Superseded,
    Completed,
    Inconclusive,
}

pub trait AcpSteeringProtocol {
    fn predecessor_outcome(&self, result: &AcpSessionPromptResult) -> AcpPredecessorOutcome;
    fn rejection_reason(&self, error: &AcpRpcError) -> Option<AgentSteerRejectionReason>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpSteerDelivery {
    Absorbed,
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpSteerRefusal {
    Rejected(AgentSteerRejectionReason),
    NotSent,
}

pub trait AcpTurnSteering {
    fn mark_steering(&self, params: &mut Map<String, Value>);
    fn echoed_request(&self, update: &Map<String, Value>) -> Option<AcpJsonRpcId>;
    fn delivered(&self, result: &AcpSessionPromptResult) -> Option<AcpSteerDelivery>;
    fn refusal(&self, error: &AcpRpcError) -> Option<AcpSteerRefusal>;
}

pub trait AcpTerminalStatus {
    fn failure_reason(&self, result: &AcpSessionPromptResult) -> Option<String>;
}

#[derive(Default)]
pub struct AcpSessionStatePatch {
    pub config_options: Option<Value>,
    pub models: Option<Value>,
}

pub type ApplySessionState = Rc<dyn Fn(AcpSessionStatePatch)>;

pub struct AcpSessionConfigurationContext<'a> {
    pub client: Rc<AcpClient>,
    pub session_id: String,
    pub request: &'a AcpExecutionRequest,
    pub config_options: Option<Value>,
    pub models: Option<Value>,
    pub agent_default_model_id: Option<String>,
    pub apply_state: ApplySessionState,
}

pub type ConfigureSession = Rc<
    dyn for<'a> Fn(AcpSessionConfigurationContext<'a>) -> LocalBoxFuture<'a, ExecutorResult<()>>,
>;
pub(crate) type BuildEnv = Rc<dyn Fn(&AcpExecutionRequest) -> ExecutorResult<AcpChildEnv>>;
pub(crate) type BuildPrompt = Rc<dyn Fn(&AcpExecutionRequest) -> ExecutorResult<AcpPrompt>>;
pub(crate) type ResolveNativePath = Rc<dyn Fn(&str) -> Option<String>>;

pub(crate) type ResolveCommand = Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<String>>>;

pub struct AcpAgentPolicy {
    pub proxy: Rc<dyn garcon_interface::host::AgentProxyReader>,
    pub agent_id: String,
    pub command: ResolveCommand,
    pub args: Option<Vec<String>>,
    pub abort_strategy: AcpAbortStrategy,
    pub resume_strategy: AcpResumeStrategy,
    pub steering: Option<Rc<dyn AcpSteeringProtocol>>,
    pub steering_delivery: Option<Rc<dyn AcpTurnSteering>>,
    pub terminal_status: Option<Rc<dyn AcpTerminalStatus>>,
    pub accepts_edits_on_client: bool,
    pub authenticate_method_id: Option<Rc<dyn Fn() -> ExecutorResult<String>>>,
    pub mcp_servers: Option<Vec<Value>>,
    pub client_capabilities: Option<Value>,
    pub configure_session: Option<ConfigureSession>,
    pub build_env: Option<BuildEnv>,
    pub build_prompt: Option<BuildPrompt>,
    pub resolve_native_path: Option<ResolveNativePath>,
}

impl AcpAgentPolicy {
    pub fn new(agent_id: impl Into<String>, command: impl Into<String>) -> Self {
        let command = command.into();
        Self {
            proxy: Rc::new(garcon_interface::host::InheritProxy),
            agent_id: agent_id.into(),
            command: Rc::new(move || Box::pin(std::future::ready(Ok(command.clone())))),
            args: None,
            abort_strategy: AcpAbortStrategy::default(),
            resume_strategy: AcpResumeStrategy::default(),
            steering: None,
            steering_delivery: None,
            terminal_status: None,
            accepts_edits_on_client: false,
            authenticate_method_id: None,
            mcp_servers: None,
            client_capabilities: None,
            configure_session: None,
            build_env: None,
            build_prompt: None,
            resolve_native_path: None,
        }
    }
}

pub fn explicit_acp_model(model: Option<&str>) -> Option<&str> {
    model.filter(|model| !model.is_empty() && *model != "default")
}

pub(super) async fn configure_session_for(
    policy: &AcpAgentPolicy,
    session: &SessionRef,
    request: &AcpExecutionRequest,
    agent_default_model_id: Option<String>,
) -> ExecutorResult<()> {
    let Some(configure) = &policy.configure_session else {
        return Ok(());
    };
    let context = {
        let current = session.borrow();
        AcpSessionConfigurationContext {
            client: Rc::clone(&current.client),
            session_id: current.id.clone(),
            request,
            config_options: current.config_options.clone(),
            models: current.models.clone(),
            agent_default_model_id,
            apply_state: Rc::new({
                let session = Rc::clone(session);
                move |patch| {
                    let mut current = session.borrow_mut();
                    if let Some(config_options) = patch.config_options {
                        current.config_options = Some(config_options);
                    }
                    if let Some(models) = patch.models {
                        current.models = Some(models);
                    }
                }
            }),
        }
    };
    configure(context).await
}

pub fn prompt_for(
    policy: &AcpAgentPolicy,
    request: &AcpExecutionRequest,
) -> ExecutorResult<AcpPrompt> {
    if let Some(build_prompt) = policy.build_prompt.as_ref() {
        let prompt = build_prompt(request)?;
        if !prompt.is_empty() {
            return Ok(prompt);
        }
    }
    Ok(build_prompt_fallback(request))
}

pub fn child_environment_for(
    policy: &AcpAgentPolicy,
    request: &AcpExecutionRequest,
) -> ExecutorResult<AcpChildEnv> {
    match &policy.build_env {
        Some(build_env) => build_env(request),
        None => Ok(build_env_fallback(request)),
    }
}

pub fn native_path_for(policy: &AcpAgentPolicy, session_id: &str) -> Option<String> {
    match &policy.resolve_native_path {
        Some(resolve) => resolve(session_id),
        None => create_artificial_native_path(Some(&policy.agent_id), Some(session_id)),
    }
}

#[cfg(test)]
mod tests {
    use super::explicit_acp_model;

    #[test]
    fn selects_explicit_acp_models() {
        for (case, model, expected) in [
            ("missing argument", None, None),
            ("null argument", None, None),
            ("empty", Some(""), None),
            ("default", Some("default"), None),
            ("explicit", Some("model-a"), Some("model-a")),
            ("mixed case", Some("Default"), Some("Default")),
            ("surrounding spaces", Some(" default "), Some(" default ")),
            ("qualified", Some("custom/model"), Some("custom/model")),
        ] {
            assert_eq!(explicit_acp_model(model), expected, "{case}");
        }
    }
}
