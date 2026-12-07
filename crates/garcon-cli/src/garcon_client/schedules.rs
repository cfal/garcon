//! Scheduled prompts.

use garcon_contract::scheduled_prompts::{
    CreateScheduledPromptResponse, ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
};
use garcon_js::json;
use http::Method;
use tokio_util::sync::CancellationToken;

use crate::{
    errors::CliErrorPhase,
    schedule_responses::{schedule_creation, schedule_mutation, schedule_snapshot},
};

use super::{
    GarconClient, GarconClientError, REQUEST_TIMEOUT, is_definitive_schedule_mutation_rejection,
    one_shot_mutation,
};

impl GarconClient {
    pub async fn get_scheduled_prompts(
        &self,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsSnapshot, GarconClientError> {
        let raw = self
            .request(
                CliErrorPhase::Schedules,
                Method::GET,
                "/api/v1/scheduled-prompts",
                None,
                signal,
                Some(REQUEST_TIMEOUT),
            )
            .await?;
        Ok(schedule_snapshot(&raw)?)
    }

    pub async fn create_scheduled_prompt(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<CreateScheduledPromptResponse, GarconClientError> {
        one_shot_mutation(
            CliErrorPhase::Schedules,
            signal,
            is_definitive_schedule_mutation_rejection,
            async {
                let raw = self
                    .request(
                        CliErrorPhase::Schedules,
                        Method::POST,
                        "/api/v1/scheduled-prompts",
                        Some(body),
                        signal,
                        Some(REQUEST_TIMEOUT),
                    )
                    .await?;
                Ok(schedule_creation(&raw)?)
            },
        )
        .await
    }

    pub async fn update_scheduled_prompt(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.mutate_schedule(Method::PUT, "/api/v1/scheduled-prompts", body, signal)
            .await
    }

    pub async fn set_scheduled_prompt_enabled(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.mutate_schedule(
            Method::PUT,
            "/api/v1/scheduled-prompts/enabled",
            body,
            signal,
        )
        .await
    }

    pub async fn delete_scheduled_prompt(
        &self,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        self.mutate_schedule(Method::DELETE, "/api/v1/scheduled-prompts", body, signal)
            .await
    }

    async fn mutate_schedule(
        &self,
        method: Method,
        route: &str,
        body: &json::Opaque,
        signal: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        one_shot_mutation(
            CliErrorPhase::Schedules,
            signal,
            is_definitive_schedule_mutation_rejection,
            async {
                let raw = self
                    .request(
                        CliErrorPhase::Schedules,
                        method,
                        route,
                        Some(body),
                        signal,
                        Some(REQUEST_TIMEOUT),
                    )
                    .await?;
                Ok(schedule_mutation(&raw)?)
            },
        )
        .await
    }
}
