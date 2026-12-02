use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::{
    connection_options::CliConnectionOptions,
    parse_options::{OptionSpec, OptionType, parse_options},
    schedule_args::parse_schedule_cli_command,
};
use garcon_contract::cli_runtime_paths::RuntimeSelection;
use garcon_js::json;

#[test]
fn schedule_verbs_match_the_original_parser() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/schedule-args"),
        |function, args| {
            if function != "parseScheduleOptions" {
                return Err(CaseError::unhandled(function));
            }
            let args: Vec<String> =
                serde_json::from_value(unknown(function, args.first())?.into_owned()).unwrap();
            let argv = std::iter::once("schedule")
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>();
            let args = parse_options(
                &argv,
                &[
                    OptionSpec::new("json", OptionType::Boolean),
                    OptionSpec::new("definition", OptionType::String),
                    OptionSpec::new("limit", OptionType::String),
                    OptionSpec::new("expected-revision", OptionType::String),
                ],
            )
            .unwrap();
            let command = parse_schedule_cli_command(
                &args,
                CliConnectionOptions {
                    config_dir: "/synthetic/config".into(),
                    runtime: RuntimeSelection::Auto,
                    server_url: None,
                },
            )
            .map_err(|error| {
                CaseError::new("CliError", error.message)
                    .with_property("phase", error.phase.to_string())
                    .with_property("exitCode", error.exit_code as u8)
            })?;
            Ok(json::from_slice(&serde_json::to_vec(&command).unwrap()).unwrap())
        },
    );
}
