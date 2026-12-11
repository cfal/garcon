mod cli;
mod config;
pub mod converter;
mod models;
pub mod native;
mod policy;
mod status;
mod steering;
mod tools;

use std::rc::Rc;

use async_trait::async_trait;
use garcon_agents_acp::{
    agent_runtime::{AcpAgentRuntime, AcpAgentRuntimeOptions},
    execution::AcpExecution,
};
use garcon_agents_common::{
    execution::{
        control_adapters::{RuntimeSteering, create_agent_steering},
        producer_adapter::create_agent_producer_adapter,
        runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget},
    },
    lifecycle::integration_lifecycle::{IntegrationLifecycle, IntegrationLifecycleOptions},
    logging::scoped_agent_logger::create_scoped_agent_logger,
    native_session::path_native_session::PathNativeSessionCodec,
};
use garcon_contract::{
    agent_integration::{
        AgentConfigurationDescriptor, AgentConfigurationSource, AgentDescriptor,
        AgentSettingsEnvelope,
    },
    chat_modes::PermissionMode,
};
use garcon_interface::{
    host::{AgentHost, AgentScopedStorage},
    integration::{AgentIntegration, AgentIntegrationDefinition},
    resources::ExecutorResult,
    services::AgentSteerResult,
    versioned_settings::VersionedSettings,
};
use serde_json::json;

use crate::{
    config::{FX_AGENT_ID, FX_BINARY_VARIABLE, FxConfig},
    converter::FxAcpEventConverter,
    models::create_fx_catalog,
    policy::{FX_THINKING_MODES, FxSessionConfiguration, create_fx_acp_policy},
    status::{FxAuth, FxProbes},
};

#[derive(Clone)]
pub struct FxNativeContext {
    pub config: FxConfig,
    pub codec: Rc<PathNativeSessionCodec>,
    pub runtime: AcpAgentRuntime,
    pub storage: Rc<dyn AgentScopedStorage>,
}

fn fx_descriptor() -> AgentDescriptor {
    AgentDescriptor {
        id: FX_AGENT_ID.into(),
        label: "Vercel fx".into(),
        icon: None,
        supported_permission_modes: vec![PermissionMode::Default],
        supported_thinking_modes: FX_THINKING_MODES.to_vec(),
        supports_images: false,
        supports_project_path_update: false,
        requires_native_path_for_project_path_update: false,
        supported_endpoint_protocols: vec![],
        configuration: [(
            FX_BINARY_VARIABLE,
            "Vercel fx coding-agent CLI (fx) binary.",
        )]
        .into_iter()
        .map(|(key, description)| AgentConfigurationDescriptor {
            key: key.into(),
            source: AgentConfigurationSource::Environment,
            description: description.into(),
        })
        .collect(),
    }
}

pub struct FxAgentIntegration;

impl AgentIntegrationDefinition for FxAgentIntegration {
    fn integration_id(&self) -> &str {
        FX_AGENT_ID
    }

    fn create(&self, host: AgentHost) -> AgentIntegration {
        let logger = create_scoped_agent_logger(host.logger.clone(), FX_AGENT_ID);
        let mut config = FxConfig::new(host.environment);
        config.proxy = host.proxy;
        let probes = Rc::new(FxProbes::new(config));
        let codec = Rc::new(PathNativeSessionCodec::new(FX_AGENT_ID));
        let runtime = AcpAgentRuntime::new(
            create_fx_acp_policy(Rc::clone(&probes)),
            AcpAgentRuntimeOptions {
                converter: Rc::new(FxAcpEventConverter::default()),
                logger: Some(logger.clone()),
                create_transport: None,
                cancel_settle_timeout_ms: None,
                steer_decision_timeout_ms: None,
                clock: None,
                new_permission_id: None,
            },
        );
        probes.attach(runtime.shutdown_scope());
        let settings = Rc::new(VersionedSettings::new(
            AgentSettingsEnvelope {
                owner_id: FX_AGENT_ID.into(),
                schema_version: 1,
                values: json!({}).into(),
            },
            vec![],
            None,
        ));
        let execution = Rc::new(AcpExecution {
            runtime: runtime.clone(),
            native_sessions: Rc::clone(&codec),
        });
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let producer = create_agent_producer_adapter(
            execution.clone(),
            host.logger,
            host.scope,
            new_id.clone(),
        );
        let lifecycle = IntegrationLifecycle::new(IntegrationLifecycleOptions {
            start: Some(Box::new({
                let runtime = runtime.clone();
                move || {
                    let runtime = runtime.clone();
                    Box::pin(async move {
                        runtime.start_purge_timer();
                        Ok(())
                    })
                }
            })),
            stop: Some(Box::new({
                let runtime = runtime.clone();
                move || {
                    let runtime = runtime.clone();
                    Box::pin(async move { runtime.shutdown().await.map_err(Into::into) })
                }
            })),
        });
        let context = FxNativeContext {
            config: probes.config.clone(),
            codec: Rc::clone(&codec),
            runtime: runtime.clone(),
            storage: host.storage,
        };
        let session_configuration = Rc::new(FxSessionConfiguration);
        AgentIntegration {
            descriptor: fx_descriptor(),
            literal_execution: None,
            attachments: None,
            execution: producer.clone(),
            producers: producer.clone(),
            permissions: producer.clone(),
            catalog: Rc::new(create_fx_catalog(Rc::clone(&probes), logger)),
            settings,
            lifecycle: Rc::new(lifecycle),
            readiness: None,
            auth: Some(Rc::new(FxAuth(Rc::clone(&probes)))),
            commands: None,
            compaction: None,
            forking: None,
            steering: Some(create_agent_steering(
                producer,
                Rc::new(Steering(runtime.clone())),
                new_id,
            )),
            endpoints: None,
            single_query: None,
            native_history_import: Some(native::create_history_import(context.clone())),
            native_availability: None,
            native_activity: None,
            native_sessions: Some(native::create_native_sessions(context)),
            configuration_validation: Some(session_configuration.clone()),
            session_configuration: Some(session_configuration),
            project_path_updates: None,
            usage_history: None,
            cli_updates: None,
        }
    }
}

struct Steering(AcpAgentRuntime);

#[async_trait(?Send)]
impl RuntimeSteering for Steering {
    fn capture_target(&self, id: &str) -> Option<RuntimeSteerTarget> {
        self.0.capture_steer_target(id)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        self.0.steer(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_the_modes_fx_backs_with_matching_semantics() {
        let descriptor = fx_descriptor();
        assert_eq!(descriptor.id, FX_AGENT_ID);
        assert_eq!(descriptor.label, "Vercel fx");
        assert_eq!(
            descriptor.supported_permission_modes,
            [PermissionMode::Default]
        );
        assert_eq!(
            descriptor
                .supported_thinking_modes
                .iter()
                .map(|mode| mode.as_str())
                .collect::<Vec<_>>(),
            ["none", "low", "medium", "high", "xhigh", "max"]
        );
        assert!(!descriptor.supports_images);
        assert!(!descriptor.supports_project_path_update);
        assert!(descriptor.supported_endpoint_protocols.is_empty());
        assert_eq!(
            descriptor
                .configuration
                .iter()
                .map(|entry| (entry.key.as_str(), entry.source))
                .collect::<Vec<_>>(),
            [(FX_BINARY_VARIABLE, AgentConfigurationSource::Environment)]
        );
    }
}
