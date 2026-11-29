use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::{
    connection_options::CliConnectionOptions,
    errors::CliError,
    parse_options::{OptionSpec, OptionType, parse_options},
    ticket_args::{parse_ticket_cli_command, ticket_parse_options},
};
use garcon_contract::{
    cli_runtime_paths::RuntimeSelection, ticket_validation::TicketValidationError,
};
use garcon_js::json;
use serde_json::json as value;

#[test]
fn ticket_verbs_match_the_original_parser() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/ticket-args"),
        |function, args| {
            if function != "parseTicketOptions" {
                return Err(CaseError::unhandled(function));
            }
            let args: Vec<String> =
                serde_json::from_value(unknown(function, args.first())?.into_owned()).unwrap();
            let argv = std::iter::once("ticket")
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>();
            let specs = ticket_parse_options()
                .chain([OptionSpec::new("json", OptionType::Boolean)])
                .collect::<Vec<_>>();
            let args = parse_options(&argv, &specs).unwrap();
            let command = parse_ticket_cli_command(
                &args,
                CliConnectionOptions {
                    config_dir: "/synthetic/config".into(),
                    runtime: RuntimeSelection::Auto,
                    server_url: None,
                },
                "/synthetic/work",
            )
            .map_err(|error| {
                let cause = error.cause.as_deref().expect("ticket parse error has a cause");
                let cause = if let Some(error) = cause.downcast_ref::<CliError>() {
                    value!({"$":"error","name":"CliError","message":error.message,
                        "properties":{"phase":error.phase.to_string(),"exitCode":error.exit_code as u8}})
                } else {
                    assert!(cause.is::<TicketValidationError>());
                    value!({"$":"error","name":"TicketValidationError","message":cause.to_string(),"properties":{}})
                };
                CaseError::new("CliError", error.message)
                    .with_property("cause", cause)
                    .with_property("phase", error.phase.to_string())
                    .with_property("exitCode", error.exit_code as u8)
            })?;
            Ok(json::from_slice(&serde_json::to_vec(&command).unwrap()).unwrap())
        },
    );
}
