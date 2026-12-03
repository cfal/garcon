//! Ports `server/legacy/server-agents/interface/src/contracts/integration.ts`.

use std::{collections::HashSet, hash::Hash, rc::Rc};

use garcon_contract::{
    agent_integration::AgentDescriptor,
    attachments::{ANY_FILE_ATTACHMENT_MIME_TYPE, FileAttachmentMimeTypes},
    input_format::is_input_format_by_model,
};
use garcon_js::is_safe_integer;

use crate::{
    cli_updates::AgentCliUpdates,
    execution::{
        AgentConfigurationValidation, AgentProjectPathUpdates, AgentSessionConfigurationUpdates,
    },
    execution_v5::AgentExecutionV5,
    host::AgentHost,
    native_fork::AgentNativeFork,
    native_history::{AgentHistoryImport, AgentNativeActivityProbe, AgentNativeSessionAccess},
    producer::{AgentPermissions, AgentProducers},
    resources::ExecutorResult,
    services::{
        AgentAttachments, AgentAuth, AgentCatalog, AgentCommands, AgentCompaction, AgentEndpoints,
        AgentLifecycle, AgentLiteralExecution, AgentMigration, AgentReadiness, AgentSettings,
        AgentSingleQuery, AgentSteering,
    },
    usage_history::AgentUsageHistory,
};

pub struct AgentIntegration {
    pub descriptor: AgentDescriptor,
    pub literal_execution: Option<AgentLiteralExecution>,
    pub attachments: Option<AgentAttachments>,
    pub execution: Rc<dyn AgentExecutionV5>,
    pub producers: Rc<dyn AgentProducers>,
    pub permissions: Rc<dyn AgentPermissions>,
    pub catalog: Rc<dyn AgentCatalog>,
    pub settings: Rc<dyn AgentSettings>,
    pub lifecycle: Rc<dyn AgentLifecycle>,
    pub migration: Rc<dyn AgentMigration>,
    // The capability order on the executor link.
    pub readiness: Option<Rc<dyn AgentReadiness>>,
    pub auth: Option<Rc<dyn AgentAuth>>,
    pub commands: Option<Rc<dyn AgentCommands>>,
    pub compaction: Option<Rc<dyn AgentCompaction>>,
    pub forking: Option<Rc<dyn AgentNativeFork>>,
    pub steering: Option<Rc<dyn AgentSteering>>,
    pub endpoints: Option<Rc<dyn AgentEndpoints>>,
    pub single_query: Option<Rc<dyn AgentSingleQuery>>,
    pub legacy_history_import: Option<Rc<dyn AgentHistoryImport>>,
    pub native_history_import: Option<Rc<dyn AgentHistoryImport>>,
    pub native_activity: Option<Rc<dyn AgentNativeActivityProbe>>,
    pub native_sessions: Option<Rc<dyn AgentNativeSessionAccess>>,
    pub configuration_validation: Option<Rc<dyn AgentConfigurationValidation>>,
    pub session_configuration: Option<Rc<dyn AgentSessionConfigurationUpdates>>,
    pub project_path_updates: Option<Rc<dyn AgentProjectPathUpdates>>,
    pub usage_history: Option<Rc<dyn AgentUsageHistory>>,
    pub cli_updates: Option<Rc<dyn AgentCliUpdates>>,
}

pub const AGENT_INTEGRATION_API_VERSION: u64 = 5;

impl AgentIntegration {
    /// Validates the runtime contract before the integration is registered.
    pub fn validate_contract(&self, integration_id: &str, api_version: u64) -> ExecutorResult<()> {
        let descriptor = &self.descriptor;
        let agent_id = &descriptor.id;
        if api_version != AGENT_INTEGRATION_API_VERSION {
            return Err(format!("Unsupported agent integration API version: {api_version}").into());
        }
        if integration_id != agent_id {
            return Err(
                format!("Agent integration ID mismatch: {integration_id} != {agent_id}").into(),
            );
        }
        if let Some(attachments) = &self.attachments
            && (matches!(&attachments.file_mime_types, FileAttachmentMimeTypes::Text(text)
                    if text != ANY_FILE_ATTACHMENT_MIME_TYPE)
                || attachments
                    .inline_text_max_bytes
                    .is_some_and(|value| !is_safe_integer(value.0) || value.0 < 0.0))
        {
            return Err(
                format!("Agent integration {agent_id} has an invalid attachments facet").into(),
            );
        }
        if let Some(literal) = &self.literal_execution
            && (literal.selection_label.is_empty()
                || !is_input_format_by_model(&literal.input_format_by_model)
                || self.single_query.is_some()
                || self.compaction.is_some()
                || self.steering.is_some())
        {
            return Err(format!(
                "Agent integration {agent_id} has an invalid literal execution contract"
            )
            .into());
        }
        unique_descriptor_values(
            agent_id,
            "permission modes",
            &descriptor.supported_permission_modes,
        )?;
        unique_descriptor_values(
            agent_id,
            "thinking modes",
            &descriptor.supported_thinking_modes,
        )?;
        unique_descriptor_values(
            agent_id,
            "endpoint protocols",
            &descriptor.supported_endpoint_protocols,
        )
    }
}

fn unique_descriptor_values<T: Eq + Hash>(
    agent_id: &str,
    label: &str,
    values: &[T],
) -> ExecutorResult<()> {
    let unique: HashSet<_> = values.iter().collect();
    if unique.len() != values.len() {
        return Err(format!("Agent integration {agent_id} declares duplicate {label}").into());
    }
    Ok(())
}

pub trait AgentIntegrationClass {
    fn integration_id(&self) -> &str;
    fn api_version(&self) -> u64;
    fn create(&self, host: AgentHost) -> AgentIntegration;
}
