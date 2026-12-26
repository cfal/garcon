use std::{cell::RefCell, collections::BTreeMap, time::Duration};

use async_trait::async_trait;
use garcon_contract::{
    chat_modes::PermissionMode,
    settings::{RemoteExecutionDefaults, default_execution_defaults},
    workflows::{
        WorkflowAction, WorkflowActionKind, WorkflowFieldType, WorkflowProgram, WorkflowSettings,
        WorkflowSimulateRequest, WorkflowSimulateResponse, WorkflowSimulationKind,
        WorkflowSimulationStatus, WorkflowValidateRequest, WorkflowValidateResponse,
    },
};
use garcon_execution::managed_operation::{
    ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork, ManagedStopOutcome,
    ManagedTurnKey, observer::ManagedWatchError,
};
use garcon_remote_client::operation_result::ExecutionOperationResult;
use garcon_workflows::Interrupt;
use serde_json::{Value, json};

pub(crate) use super::driver::{dispatch::ManagedExecutionAdapter, ports::ManagedExecution};
use super::{
    driver::ports::{AdmissionGeneration, TurnEvents},
    evaluator::WorkflowEvaluator,
    launch::{LaunchContext, ProjectLookupError},
    preview::LiteralAgent,
};

pub(crate) struct FakeLaunchContext {
    pub(crate) scripts_unavailable: RefCell<Option<String>>,
    pub(crate) permission_mode: RefCell<PermissionMode>,
    pub(crate) provider_revision: RefCell<i64>,
    pub(crate) generation: RefCell<AdmissionGeneration>,
    pub(crate) ready_remote: Option<String>,
    pub(crate) folders: RefCell<BTreeMap<(String, String), Result<String, String>>>,
    pub(crate) catalog_lookups: RefCell<Vec<String>>,
    pub(crate) folder_lookups: RefCell<Vec<(String, String)>>,
}

impl FakeLaunchContext {
    pub(crate) fn new() -> Self {
        Self {
            scripts_unavailable: RefCell::default(),
            permission_mode: RefCell::new(PermissionMode::Default),
            provider_revision: RefCell::new(1),
            generation: RefCell::default(),
            ready_remote: None,
            folders: RefCell::default(),
            catalog_lookups: RefCell::default(),
            folder_lookups: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl LaunchContext for FakeLaunchContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults {
        let mut global = default_execution_defaults();
        global.permission_mode = *self.permission_mode.borrow();
        RemoteExecutionDefaults {
            global,
            by_agent: Default::default(),
        }
    }

    fn script_ready(&self, executor_id: &str) -> bool {
        self.scripts_unavailable.borrow().as_deref() != Some(executor_id)
    }

    fn executor_ready(&self, executor_id: &str) -> bool {
        executor_id == "local" || self.ready_remote.as_deref() == Some(executor_id)
    }

    fn generation(&self) -> AdmissionGeneration {
        *self.generation.borrow()
    }

    async fn project_key(
        &self,
        executor_id: &str,
        requested: &str,
        _: Duration,
    ) -> Result<String, ProjectLookupError> {
        self.folder_lookups
            .borrow_mut()
            .push((executor_id.to_owned(), requested.to_owned()));
        if let Some(resolved) = self
            .folders
            .borrow()
            .get(&(executor_id.to_owned(), requested.to_owned()))
        {
            return resolved.clone().map_err(ProjectLookupError::InvalidFolder);
        }
        if executor_id == "local" {
            let trimmed = requested.trim_end_matches('/');
            Ok(if trimmed.is_empty() { "/" } else { trimmed }.to_owned())
        } else {
            Err(ProjectLookupError::ExecutorUnavailable(
                "executor unavailable".to_owned(),
            ))
        }
    }

    fn literal_commands(&self, executor_id: &str, agent_id: &str) -> Option<Vec<String>> {
        (executor_id == "local" && agent_id == "shell").then(|| vec!["bash".to_owned()])
    }

    fn literal_agent(&self, executor_id: &str) -> Result<LiteralAgent, String> {
        if executor_id == "local" {
            Ok(LiteralAgent {
                agent_id: "shell".into(),
                command_models: vec!["bash".into()],
            })
        } else {
            Err(format!(
                "Executor {executor_id} has no literal Shell integration."
            ))
        }
    }

    async fn catalog(&self, executor_id: &str, agent_id: &str) -> Option<Value> {
        self.catalog_lookups.borrow_mut().push(executor_id.into());
        tokio::task::yield_now().await;
        if executor_id == "local" && agent_id == "shell" {
            return Some(json!({"catalog": {
                "agents": [{
                    "id": agent_id, "executionPolicy": "literal", "selectionLabel": "Mode",
                    "inputFormatByModel": {},
                    "models": [
                        {"value": "notes", "label": "Notes"},
                        {"value": "bash", "label": "Bash"}
                    ],
                    "defaultModel": "notes",
                    "supportedPermissionModes": [], "supportedThinkingModes": [],
                    "supportedProtocols": [], "acceptsApiProviderEndpoints": false,
                    "requiresStrictModelDiscovery": false,
                    "supportsFork": false, "supportsForkAtMessage": false,
                    "defaultSettings": {"ownerId": agent_id, "schemaVersion": 1, "values": {}}
                }],
                "apiProviders": []
            }}));
        }
        self.executor_ready(executor_id).then(|| {
            json!({"catalog": {
                "agents": [{
                    "id": agent_id, "executionPolicy": "conversation", "selectionLabel": "Model",
                    "inputFormatByModel": {},
                    "models": [
                        {"value": "native-a", "label": "Native A", "rawModel": "native-a"},
                        {"value": "routed:remote-a", "label": "Routed", "rawModel": "remote-a",
                         "apiProviderId": "provider-a", "endpointId": "endpoint-a",
                         "protocol": "openai-compatible"}
                    ],
                    "defaultModel": "native-a",
                    "supportedPermissionModes": ["default", "bypassPermissions", "plan"],
                    "supportedThinkingModes": ["none"],
                    "supportedProtocols": ["openai-compatible"], "acceptsApiProviderEndpoints": true,
                    "requiresStrictModelDiscovery": false,
                    "supportsFork": true, "supportsForkAtMessage": true,
                    "defaultSettings": {"ownerId": agent_id, "schemaVersion": 1, "values": {}}
                }],
                "apiProviders": [{
                    "id": "provider-a", "revision": *self.provider_revision.borrow(),
                    "label": "Provider A",
                    "endpoints": [{"id": "endpoint-a", "protocol": "openai-compatible"}]
                }]
            }})
        })
    }
}

pub(crate) fn agent_program() -> WorkflowProgram {
    WorkflowProgram {
        name: "Synthetic review".into(),
        inputs: BTreeMap::from([("topic".to_owned(), WorkflowFieldType::Text)]),
        actions: vec![WorkflowAction {
            id: "write".into(),
            kind: WorkflowActionKind::Agent,
            prompt: Some("Draft a synthetic note.".into()),
            script: None,
            settings: WorkflowSettings::default(),
            choices: Vec::new(),
            signals: BTreeMap::new(),
            source: None,
        }],
    }
}

pub(crate) struct FixedProgramEvaluator;

impl WorkflowEvaluator for FixedProgramEvaluator {
    fn validate(
        &self,
        request: &WorkflowValidateRequest,
        _: Option<garcon_contract::workflows::WorkflowTarget>,
        _: Option<&garcon_contract::workflows::WorkflowData>,
        _: &Interrupt,
    ) -> WorkflowValidateResponse {
        WorkflowValidateResponse {
            draft_revision: request.draft_revision,
            bundle_digest: request.bundle.digest(),
            program: Some(agent_program()),
            diagnostics: Vec::new(),
        }
    }

    fn simulate(
        &self,
        request: &WorkflowSimulateRequest,
        _: &Interrupt,
    ) -> WorkflowSimulateResponse {
        WorkflowSimulateResponse {
            kind: WorkflowSimulationKind::Simulation,
            draft_revision: request.draft_revision,
            bundle_digest: request.bundle.digest(),
            scenario_digest: String::new(),
            status: WorkflowSimulationStatus::Invalid,
            pending: Vec::new(),
            trace: Vec::new(),
            diagnostics: Vec::new(),
            unused_fixtures: Vec::new(),
            truncated: false,
            result: None,
        }
    }
}

pub(crate) struct RefusingManagedExecution;

#[async_trait(?Send)]
impl super::driver::WorkspaceWorkflowOperations for RefusingManagedExecution {
    fn directory(&self) -> &garcon_remote_client::directory::AgentDirectory {
        unreachable!()
    }
    fn archived(&self, _: &garcon_contract::chat_id::ChatId) -> bool {
        true
    }
    fn rules(&self, _: &str) -> Option<garcon_contract::script_permissions::ExecutorScriptRules> {
        Some(Default::default())
    }

    async fn execute(
        &self,
        _: &garcon_contract::workflow_workspace::WorkflowWorkspaceCall,
        _: super::driver::workspace::WorkspaceCallContext<'_>,
    ) -> garcon_interface::resources::ExecutorResult<super::driver::workspace::WorkspaceEvidence>
    {
        Err(garcon_interface::domain_error::DomainError::new_validation(
            "Unexpected workflow workspace operation",
        )
        .into())
    }
}

#[async_trait(?Send)]
impl ManagedExecution for RefusingManagedExecution {
    fn watch(
        &self,
        turn: ManagedTurnKey,
        _: garcon_execution::managed_operation::ManagedSignalIntake,
    ) -> Result<Box<dyn TurnEvents>, ManagedWatchError> {
        Err(ManagedWatchError::AlreadyWatched {
            chat_id: turn.chat_id.to_string(),
        })
    }

    async fn start(&self, _: ManagedChatStart) -> Result<ManagedDispatch, ManagedDispatchError> {
        Err(ManagedDispatchError::Refused(
            "no dispatch in this fake".into(),
        ))
    }

    async fn fork(&self, _: ManagedPointFork) -> Result<ManagedDispatch, ManagedDispatchError> {
        Err(ManagedDispatchError::Refused(
            "no dispatch in this fake".into(),
        ))
    }

    async fn stop(&self, _: &ManagedTurnKey) -> ExecutionOperationResult<ManagedStopOutcome> {
        Ok(ManagedStopOutcome::NotCurrent)
    }
}
