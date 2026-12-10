//! The conformance kit every agent integration runs against.

use std::{cell::Cell, collections::HashSet, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_js::is_safe_integer;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    execution::{AgentExecutionAdmission, AgentRunningSession},
    execution_v5::{AgentExecutionContextV5, AgentStartRequestV5},
    integration::AgentIntegration,
    producer::{AgentProducerBindRequest, AgentProducerNotification},
    resources::{
        AgentProducerBinding, AgentProducerBindingKind, ExecutorCallOptions, ExecutorResult,
    },
};

const CANCELLED_ADMISSION_CHAT: &str = "conformance-cancelled-admission";
const CANCELLED_ADMISSION_REASON: &str = "The conformance admission was cancelled";

#[derive(Clone, Copy)]
pub struct AgentIntegrationConformanceOptions<'a> {
    pub integration_id: &'a str,
    pub api_version: u64,
    pub integration: &'a AgentIntegration,
}

pub fn validate_agent_integration(
    options: AgentIntegrationConformanceOptions<'_>,
) -> ExecutorResult<()> {
    options
        .integration
        .validate_contract(options.integration_id, options.api_version)
}

pub async fn run_agent_integration_conformance(
    options: AgentIntegrationConformanceOptions<'_>,
) -> ExecutorResult<()> {
    validate_agent_integration(options)?;
    let integration = options.integration;
    let agent_id = &integration.descriptor.id;
    let descriptors = integration.settings.describe();
    let descriptor_keys: HashSet<_> = descriptors.iter().map(|value| value.key.as_str()).collect();
    if descriptor_keys.len() != descriptors.len() {
        return Err(format!("Agent integration {agent_id} declares duplicate setting keys").into());
    }

    let defaults = integration.settings.defaults()?;
    let values = settings_values(agent_id, &defaults)?;
    for key in values.keys() {
        if !descriptor_keys.contains(key.as_str()) {
            return Err(format!(
                "Agent integration {agent_id} has an undescribed default setting: {key}"
            )
            .into());
        }
    }
    let parsed = integration.settings.parse(defaults)?;
    settings_values(agent_id, &parsed)?;
    let migrated = integration.settings.migrate(parsed).await?;
    let migrated_again = integration.settings.migrate(migrated.clone()).await?;
    settings_values(agent_id, &migrated)?;
    settings_values(agent_id, &migrated_again)?;
    if !same_settings(&migrated_again, &migrated) {
        return Err(
            format!("Agent integration {agent_id} settings migration is not idempotent").into(),
        );
    }
    let patched = integration
        .settings
        .apply_patch(migrated.clone(), IndexMap::new())?;
    settings_values(agent_id, &patched)?;
    if !same_settings(&patched, &migrated) {
        return Err(
            format!("Agent integration {agent_id} changed settings for an empty patch").into(),
        );
    }

    integration.lifecycle.start().await?;
    let checks = async {
        integration.lifecycle.start().await?;
        assert_running_sessions(
            agent_id,
            &integration.execution.running_sessions(None).await?,
        )?;
        assert_cancelled_admission_refused(integration, migrated).await
    }
    .await;
    integration.lifecycle.stop().await?;
    integration.lifecycle.stop().await?;
    checks
}

/// An admission its caller cancelled before the start reached the integration.
struct CancelledAdmission {
    signal: CancellationToken,
    marked_started: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for CancelledAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    fn abort_reason(&self) -> Option<String> {
        Some(CANCELLED_ADMISSION_REASON.to_owned())
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.marked_started.set(true);
        Err(CANCELLED_ADMISSION_REASON.into())
    }
}

/// A start whose admission is already cancelled must be refused for that
/// reason, without marking the execution started or publishing for its
/// producer binding. A remote facet forwards only the cancellation, so its
/// refusal is a call that was not dispatched.
async fn assert_cancelled_admission_refused(
    integration: &AgentIntegration,
    settings: AgentSettingsEnvelope,
) -> ExecutorResult<()> {
    let binding = AgentProducerBinding {
        scope: integration.producers.scope()?,
        kind: AgentProducerBindingKind::Producer,
        id: CANCELLED_ADMISSION_CHAT.to_owned(),
    };
    integration
        .producers
        .bind(
            AgentProducerBindRequest {
                binding: binding.clone(),
                chat_id: CANCELLED_ADMISSION_CHAT.to_owned(),
            },
            None,
        )
        .await?;
    let published = Rc::new(Cell::new(false));
    let unsubscribe = integration.producers.subscribe(Rc::new({
        let published = published.clone();
        let binding = binding.clone();
        move |notification: AgentProducerNotification| {
            if notification.binding == binding {
                published.set(true);
            }
            Ok(())
        }
    }));
    let admission = Rc::new(CancelledAdmission {
        signal: CancellationToken::new(),
        marked_started: Cell::new(false),
    });
    admission.signal.cancel();
    let descriptor = &integration.descriptor;
    let request = AgentStartRequestV5 {
        context: AgentExecutionContextV5 {
            chat_id: CANCELLED_ADMISSION_CHAT.to_owned(),
            project_path: String::new(),
            model: String::new(),
            permission_mode: descriptor
                .supported_permission_modes
                .first()
                .copied()
                .unwrap_or(PermissionMode::Default),
            thinking_mode: descriptor
                .supported_thinking_modes
                .first()
                .copied()
                .unwrap_or(ThinkingMode::None),
            settings,
            endpoint: None,
            run_id: CANCELLED_ADMISSION_CHAT.to_owned(),
            producer_binding: binding.clone(),
            submission: None,
        },
        prompt: "Synthetic conformance prompt".to_owned(),
        prompt_had_unpaired_surrogate: false,
        raw_prompt: None,
        attachments: Vec::new(),
        carried_context: None,
    };
    let options = ExecutorCallOptions {
        signal: Some(admission.signal.clone()),
        timeout_ms: None,
        dispatch_deadline: None,
    };
    let started = integration
        .execution
        .start_with_admission(request, Some(options), Some(admission.clone()))
        .await;
    let closed = integration.producers.close(binding, None).await;
    unsubscribe();
    closed?;
    let agent_id = &descriptor.id;
    let error = match started {
        Err(error) if !admission.marked_started.get() && !published.get() => error,
        _ => {
            return Err(format!(
                "Agent integration {agent_id} started an execution whose admission was cancelled"
            )
            .into());
        }
    };
    // The remote facet refuses a cancelled call before dispatch as unavailable.
    let not_dispatched = error.downcast_ref::<AgentCallError>().is_some_and(|call| {
        call.outcome == AgentDeliveryOutcome::NotDispatched
            && call.code == AgentIntegrationErrorCode::UNAVAILABLE
    });
    if error.to_string() != CANCELLED_ADMISSION_REASON && !not_dispatched {
        return Err(format!(
            "Agent integration {agent_id} refused a cancelled admission for another reason: {error}"
        )
        .into());
    }
    Ok(())
}

fn assert_running_sessions(agent_id: &str, sessions: &[AgentRunningSession]) -> ExecutorResult<()> {
    let mut seen = HashSet::new();
    if sessions.iter().any(|session| {
        session.agent_session_id.is_empty() || !seen.insert(session.agent_session_id.as_str())
    }) {
        return Err(format!(
            "Agent integration {agent_id} returned an invalid running session snapshot"
        )
        .into());
    }
    Ok(())
}

fn settings_values<'a>(
    agent_id: &str,
    settings: &'a AgentSettingsEnvelope,
) -> ExecutorResult<&'a Map<String, Value>> {
    settings
        .values
        .as_object()
        .filter(|_| {
            settings.owner_id == agent_id
                && is_safe_integer(settings.schema_version as f64)
                && settings.schema_version >= 1
        })
        .ok_or_else(|| {
            format!("Agent integration {agent_id} returned an invalid settings envelope").into()
        })
}

fn same_settings(left: &AgentSettingsEnvelope, right: &AgentSettingsEnvelope) -> bool {
    left.owner_id == right.owner_id
        && left.schema_version == right.schema_version
        && same_json(&left.values, &right.values)
}

fn same_json(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            // isDeepStrictEqual distinguishes positive and negative zero.
            left.as_f64().map(f64::to_bits) == right.as_f64().map(f64::to_bits)
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_json(a, b))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .all(|(key, value)| right.get(key).is_some_and(|other| same_json(value, other)))
        }
        _ => left == right,
    }
}
