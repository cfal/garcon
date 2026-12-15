use std::{error::Error, fmt};

use garcon_contract::agents::AgentModelOption;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDiscoveryUnavailableError {
    pub message: String,
    pub stale_models: Vec<AgentModelOption>,
    pub diagnostic_name: Option<&'static str>,
    pub diagnostic_code: Option<&'static str>,
}

impl ModelDiscoveryUnavailableError {
    pub fn new(message: impl Into<String>, stale_models: Vec<AgentModelOption>) -> Self {
        Self {
            message: message.into(),
            stale_models,
            diagnostic_name: None,
            diagnostic_code: None,
        }
    }

    pub fn with_diagnostic(mut self, name: &'static str, code: &'static str) -> Self {
        self.diagnostic_name = Some(name);
        self.diagnostic_code = Some(code);
        self
    }
}

impl fmt::Display for ModelDiscoveryUnavailableError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ModelDiscoveryUnavailableError {}

pub fn stale_discovered_models<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a [AgentModelOption]> {
    error
        .downcast_ref::<ModelDiscoveryUnavailableError>()
        .map(|error| error.stale_models.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{errors::AgentIntegrationError, resources::ExecutorResult};

    fn strict_discovery() -> ExecutorResult<()> {
        Err(ModelDiscoveryUnavailableError::new(
            "Synthetic discovery failure",
            vec![AgentModelOption {
                value: "stale-model".into(),
                label: "Stale model".into(),
                supports_images: None,
                thinking_modes: None,
                is_local: None,
                api_provider_id: None,
                endpoint_id: None,
                raw_model: None,
                protocol: None,
            }],
        )
        .into())
    }

    #[test]
    fn strict_discovery_keeps_stale_models_after_erasure_without_becoming_a_wire_error() {
        let error = strict_discovery().unwrap_err();
        assert_eq!(error.to_string(), "Synthetic discovery failure");
        assert!(!error.is::<AgentIntegrationError>());
        let error = error
            .downcast_ref::<ModelDiscoveryUnavailableError>()
            .unwrap();
        assert_eq!(error.stale_models.len(), 1);
        assert_eq!(error.stale_models[0].value, "stale-model");
    }

    #[test]
    fn only_a_discovery_failure_has_stale_models() {
        let error = strict_discovery().unwrap_err();
        let stale = stale_discovered_models(error.as_ref()).unwrap();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].value, "stale-model");
        let empty = ModelDiscoveryUnavailableError::new("Synthetic discovery failure", Vec::new());
        assert_eq!(stale_discovered_models(&empty).map(<[_]>::len), Some(0));
        let other = std::io::Error::other("Synthetic discovery failure");
        assert!(stale_discovered_models(&other).is_none());
    }
}
