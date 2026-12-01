use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::{
    connection_options::CliConnectionOptions,
    executor_args::{EXECUTOR_STRING_OPTIONS, parse_executor_cli_command},
    parse_options::{OptionSpec, OptionType, parse_options},
    shared_options::SHARED_PARSE_OPTIONS,
};
use garcon_contract::cli_runtime_paths::RuntimeSelection;
use garcon_js::json;

#[test]
fn executor_verbs_match_the_original_parser() {
    let specs = SHARED_PARSE_OPTIONS
        .iter()
        .copied()
        .chain(
            EXECUTOR_STRING_OPTIONS
                .iter()
                .chain([&"provider", &"output"])
                .map(|&name| OptionSpec::new(name, OptionType::String)),
        )
        .chain([OptionSpec::new("json", OptionType::Boolean)])
        .collect::<Vec<_>>();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/executor-args"),
        |function, args| {
            if function != "parseExecutorOptions" {
                return Err(CaseError::unhandled(function));
            }
            let args: Vec<String> =
                serde_json::from_value(unknown(function, args.first())?.into_owned()).unwrap();
            let argv = std::iter::once("executor")
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>();
            let parsed = parse_options(&argv, &specs).unwrap();
            let command = parse_executor_cli_command(
                &parsed,
                CliConnectionOptions {
                    config_dir: "/synthetic/config".into(),
                    runtime: RuntimeSelection::Auto,
                    server_url: None,
                },
                "/synthetic/work",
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
