use garcon_cases::{CaseError, replay, text, unknown};
use garcon_cli::{
    args::connection_options::CliConnectionOptions,
    output::{
        terminal::{terminal_body, terminal_line},
        ticket::{ticket_json_output, ticket_retry_diagnostic, ticket_shell_argument},
    },
};
use garcon_contract::ticket_commands::parse_http_ticket_mutation_request;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetryOptions {
    kind: String,
    connection: CliConnectionOptions,
    executor_id: String,
}

#[test]
fn ticket_output_matches_the_original() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/ticket-output"),
        |function, args| {
            let string = || text(function, args.first()).map(|value| value.unwrap());
            let output = match function {
                "ticketLineOutput" => terminal_line(string()?),
                "ticketBodyOutput" => terminal_body(string()?),
                "ticketShellArgument" => ticket_shell_argument(string()?),
                "ticketJsonOutput" => {
                    ticket_json_output(&unknown(function, args.first())?).unwrap()
                }
                "ticketRetryDiagnostic" => {
                    let request = parse_http_ticket_mutation_request(
                        unknown(function, args.first())?.as_ref(),
                    )
                    .map_err(|error| CaseError::undeliverable(error.to_string()))?;
                    let options: RetryOptions =
                        serde_json::from_value(unknown(function, args.get(1))?.into_owned())
                            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
                    ticket_retry_diagnostic(
                        &request,
                        &options.kind,
                        &options.connection,
                        &options.executor_id,
                    )
                }
                _ => return Err(CaseError::unhandled(function)),
            };
            Ok(json!(output))
        },
    );
}
