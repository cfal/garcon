use garcon_cli::{
    connection_options::CliConnectionOptions,
    errors::CliExitCode,
    garcon_client::GarconClientError,
    output::CliOutput,
    schedule_args::{ScheduleCliCommand, ScheduleOperation},
    schedule_commands::{ScheduleCommandClient, run_schedule_command},
    schedule_definition::parse_schedule_definition,
};
use garcon_contract::{
    cli_runtime_paths::RuntimeSelection,
    scheduled_prompts::{
        CreateScheduledPromptResponse, ScheduledPromptsMutationResponse, ScheduledPromptsSnapshot,
    },
};
use garcon_js::json::Opaque;
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct NoRequests;

#[async_trait::async_trait(?Send)]
impl ScheduleCommandClient for NoRequests {
    async fn get_scheduled_prompts(
        &self,
        _: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsSnapshot, GarconClientError> {
        panic!("unexpected schedule baseline read");
    }

    async fn create_scheduled_prompt(
        &self,
        _: &Opaque,
        _: Option<&CancellationToken>,
    ) -> Result<CreateScheduledPromptResponse, GarconClientError> {
        panic!("unexpected schedule creation");
    }

    async fn update_scheduled_prompt(
        &self,
        _: &Opaque,
        _: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        panic!("unexpected schedule update");
    }

    async fn set_scheduled_prompt_enabled(
        &self,
        _: &Opaque,
        _: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        panic!("unexpected schedule enablement mutation");
    }

    async fn delete_scheduled_prompt(
        &self,
        _: &Opaque,
        _: Option<&CancellationToken>,
    ) -> Result<ScheduledPromptsMutationResponse, GarconClientError> {
        panic!("unexpected schedule deletion");
    }
}

#[tokio::test]
async fn unread_definitions_fail_before_baseline_reads_or_submission() {
    for operation in [
        ScheduleOperation::Create {
            definition: None,
            expected_revision: None,
        },
        ScheduleOperation::Update {
            id: "11111111-1111-4111-8111-111111111111".into(),
            definition: None,
            expected_revision: 0,
        },
    ] {
        let command = ScheduleCliCommand {
            connection: CliConnectionOptions {
                config_dir: "/synthetic".into(),
                runtime: RuntimeSelection::Controller,
                server_url: None,
            },
            operation,
            reads_definition_from_stdin: true,
            json: true,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut output = CliOutput::new(&mut stdout, &mut stderr, false);
        let error = run_schedule_command(&command, &NoRequests, &mut output, None, || {
            panic!("command marked a mutation before reading its definition");
        })
        .await
        .unwrap_err();
        assert_eq!(error.diagnostic().exit_code, CliExitCode::InvalidArguments);
        assert_eq!(error.to_string(), "schedule definition has not been read");
        assert!(stdout.is_empty());
        assert!(stderr.is_empty());
    }
}

#[test]
fn rejects_large_prompt_before_it_can_reach_submission() {
    let invalid = json!({
        "schedule": { "type": "once", "runAtUtc": "2099-01-01T00:00:00.000Z" },
        "target": { "type": "existing-chat", "chatId": "1000000000000001", "busyBehavior": "skip" },
        "prompt": "x".repeat(32_001),
    });
    let error = parse_schedule_definition(&invalid.to_string()).unwrap_err();
    assert_eq!(error.exit_code, CliExitCode::InvalidArguments);
}
