use crate::{
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::CliOutput,
};
use garcon_contract::chat_id::ChatId;
use serde::Serialize;
use serde_json::json;
use std::io::Write;
use tokio_util::sync::CancellationToken;

#[derive(Serialize)]
pub struct Show {
    pub name: String,
    pub json: bool,
    pub expand: bool,
    pub arguments: Option<String>,
    pub chat: Option<ChatId>,
    pub cwd: Option<String>,
}

pub async fn show(
    command: Show,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    use garcon_contract::{
        preambles::{ExpandPreambleRequest, PreambleExpansionContext},
        snippets::SnippetArgumentsInput,
    };
    let expand = command.expand
        || command.arguments.is_some()
        || command.chat.is_some()
        || command.cwd.is_some();
    let request = expand.then(|| ExpandPreambleRequest {
        id: command.name.clone(),
        arguments: command
            .arguments
            .map_or(SnippetArgumentsInput::Default, |value| {
                SnippetArgumentsInput::Value { value }
            }),
        context: PreambleExpansionContext::Cli {
            chat_id: command.chat,
            project_path: command.cwd,
        },
    });
    for _ in 0..2 {
        let expansion = if let Some(request) = &request {
            let response = client.expand_prompt(request, signal).await?;
            if !command.json {
                return output.source(&response.expanded_text).map_err(output_error);
            }
            Some(response)
        } else {
            None
        };
        let mut info = client
            .get_preambles(crate::client::LibraryQuery::Show(&command.name), signal)
            .await?;
        if !command.json {
            if let Some(error) = info["error"].as_str() {
                return Err(argument_error(error).into());
            }
            let source = info["script"]
                .as_str()
                .or_else(|| info["content"].as_str())
                .unwrap_or_default();
            return output.source(source).map_err(output_error);
        }
        if let Some(response) = expansion {
            if info["id"] != response.source_id || info["updatedAt"] != response.source_updated_at {
                continue;
            }
            info["expandedText"] = json!(response.expanded_text);
        }
        return output
            .result(&serde_json::to_string_pretty(&info).map_err(output_error)?)
            .map_err(output_error);
    }
    Err(argument_error("This snippet changed during expansion. Try again.").into())
}

fn output_error(error: impl std::fmt::Display) -> GarconClientError {
    CliError::new(
        CliErrorPhase::CatalogResolution,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn expands_by_alias_and_retries_json_when_the_prompt_changed() {
        use crate::client::fake_runtime::{FakeRuntime, Reply};
        let mut server = FakeRuntime::start().await;
        let client = server.client().await;
        let expanded = |stamp: &str| {
            Reply::ok(
                json!({"success":true,"sourceId":"id","sourceUpdatedAt":stamp,
            "contextProjectPath":"","contextExecutorId":"local","expandedText":stamp}),
            )
        };
        let catalog = || {
            Reply::ok(json!({"revision":2,"id":"id","alias":"note",
            "updatedAt":"new","content":"current"}))
        };
        let command = |json| Show {
            name: "note".into(),
            json,
            expand: true,
            arguments: None,
            chat: None,
            cwd: None,
        };
        let mut bytes = vec![];
        let mut output = CliOutput::new(&mut bytes, Vec::new(), false);
        let (result, requests) = server
            .serve(
                [expanded("old")],
                show(command(false), &client, &mut output, None),
            )
            .await;
        result.unwrap();
        assert_eq!(requests[0].body["id"], "note");
        assert_eq!(bytes, b"old");
        bytes.clear();
        let mut output = CliOutput::new(&mut bytes, Vec::new(), false);
        let (result, requests) = server
            .serve(
                [expanded("old"), catalog(), expanded("new"), catalog()],
                show(command(true), &client, &mut output, None),
            )
            .await;
        result.unwrap();
        assert_eq!(requests[1].target, "/api/v1/preambles?id=note");
        let value: serde_json::Value = garcon_js::json::from_slice(&bytes).unwrap();
        assert_eq!(value["expandedText"], "new");
        assert_eq!(value["content"], "current");
    }
}
