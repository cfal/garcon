//! Applies the transcript search setting: enables, disables, and rebuilds the
//! index.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::{
    errors::{DiagnosticError, ErrorMetadata},
    event_loop::microtask_hop,
    keyed_lock::KeyedLock,
};
use garcon_contract::{error_codes::ErrorCode, settings::TranscriptSearchFeatureSettings};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::settings::{SettingsFeaturePatch, SettingsStore};

const SETTINGS_LOCK_KEY: &str = "transcript-search-setting";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptSearchSettingsErrorCode {
    Disabled,
    EnableFailed,
    CleanupFailed,
}

impl TranscriptSearchSettingsErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => ErrorCode::TRANSCRIPT_SEARCH_DISABLED.as_str(),
            Self::EnableFailed => "TRANSCRIPT_SEARCH_ENABLE_FAILED",
            Self::CleanupFailed => "TRANSCRIPT_SEARCH_CLEANUP_FAILED",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct TranscriptSearchSettingsError {
    pub code: TranscriptSearchSettingsErrorCode,
    pub message: String,
}

impl DiagnosticError for TranscriptSearchSettingsError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "TranscriptSearchSettingsError",
            code: Some(self.code.as_str()),
        }
    }
}

#[async_trait(?Send)]
pub trait TranscriptSearchLifecycle {
    async fn start(&self) -> ExecutorResult<()>;
    async fn disable_and_delete(&self) -> ExecutorResult<()>;
}

#[async_trait(?Send)]
pub trait TranscriptSearchFeatureStore {
    async fn confirm_durability(&self) -> ExecutorResult<()>;
    fn is_enabled(&self) -> bool;
    async fn set_features(&self, patch: SettingsFeaturePatch) -> ExecutorResult<()>;
}

#[async_trait(?Send)]
impl TranscriptSearchFeatureStore for SettingsStore {
    async fn confirm_durability(&self) -> ExecutorResult<()> {
        SettingsStore::confirm_durability(self).await
    }

    fn is_enabled(&self) -> bool {
        self.feature_settings().transcript_search.enabled
    }

    async fn set_features(&self, patch: SettingsFeaturePatch) -> ExecutorResult<()> {
        self.set_feature_settings(patch).await.map(|_| ())
    }
}

pub struct TranscriptSearchSettingsCoordinator {
    settings: Rc<dyn TranscriptSearchFeatureStore>,
    controller: Rc<dyn TranscriptSearchLifecycle>,
    lock: KeyedLock,
}

impl TranscriptSearchSettingsCoordinator {
    pub fn new(
        settings: Rc<dyn TranscriptSearchFeatureStore>,
        controller: Rc<dyn TranscriptSearchLifecycle>,
    ) -> Self {
        Self {
            settings,
            controller,
            lock: KeyedLock::new(),
        }
    }

    pub async fn set_enabled(
        &self,
        enabled: bool,
        additional_patch: SettingsFeaturePatch,
    ) -> ExecutorResult<()> {
        self.lock
            .run_exclusive(
                SETTINGS_LOCK_KEY,
                || async {
                    self.settings.confirm_durability().await?;
                    let current = self.settings.is_enabled();
                    let has_additional_patch = additional_patch.transcript_search.is_some()
                        || additional_patch.agent_commands.is_some();
                    let feature_patch = SettingsFeaturePatch {
                        transcript_search: Some(TranscriptSearchFeatureSettings { enabled }),
                        ..additional_patch
                    };
                    if current == enabled {
                        if enabled {
                            self.start().await?;
                            if has_additional_patch {
                                self.settings.set_features(feature_patch).await?;
                            }
                        } else {
                            if has_additional_patch {
                                self.settings.set_features(feature_patch).await?;
                            }
                            self.disable_and_delete().await?;
                        }
                        return Ok(());
                    }
                    if enabled {
                        let result = async {
                            self.start().await?;
                            self.settings.set_features(feature_patch).await
                        }
                        .await;
                        if let Err(error) = result {
                            let _ = self.controller.disable_and_delete().await;
                            return Err(TranscriptSearchSettingsError {
                                code: TranscriptSearchSettingsErrorCode::EnableFailed,
                                message: error.to_string(),
                            }
                            .into());
                        }
                        return Ok(());
                    }
                    self.settings.set_features(feature_patch).await?;
                    self.disable_and_delete().await?;
                    Ok(())
                },
                None,
            )
            .await?
    }

    pub async fn rebuild(&self) -> ExecutorResult<()> {
        self.lock
            .run_exclusive(
                SETTINGS_LOCK_KEY,
                || async {
                    let confirmed = self.settings.confirm_durability().await;
                    // A ready confirmation must not disable the index in the caller's stack.
                    microtask_hop().await;
                    confirmed?;
                    if !self.settings.is_enabled() {
                        return Err(TranscriptSearchSettingsError {
                            code: TranscriptSearchSettingsErrorCode::Disabled,
                            message:
                                "Transcript search must be enabled before rebuilding the index"
                                    .into(),
                        }
                        .into());
                    }
                    self.disable_and_delete().await?;
                    self.start().await?;
                    Ok(())
                },
                None,
            )
            .await?
    }

    async fn start(&self) -> Result<(), TranscriptSearchSettingsError> {
        self.controller
            .start()
            .await
            .map_err(|error| TranscriptSearchSettingsError {
                code: TranscriptSearchSettingsErrorCode::EnableFailed,
                message: error.to_string(),
            })
    }

    async fn disable_and_delete(&self) -> Result<(), TranscriptSearchSettingsError> {
        self.controller
            .disable_and_delete()
            .await
            .map_err(|error| TranscriptSearchSettingsError {
                code: TranscriptSearchSettingsErrorCode::CleanupFailed,
                message: error.to_string(),
            })
    }
}

#[cfg(test)]
mod tests;
