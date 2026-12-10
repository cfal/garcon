use garcon_cases::{CaseError, replay, text, unknown};
use garcon_cli::{
    args::{
        connection_options::{connection_command_prefix, connection_option_entries},
        executor_path::is_absolute_executor_path,
    },
    output::shell_quote::shell_quote,
};
use serde_json::json;

#[test]
fn connection_options_match_bun() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/connection-options"
        ),
        |function, args| {
            let options = serde_json::from_value(unknown(function, args.first())?.into_owned())
                .expect("recorded connection options");
            match function {
                "connectionOptionEntries" => Ok(json!(connection_option_entries(&options))),
                "connectionCommandPrefix" => Ok(json!(connection_command_prefix(&options))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}

#[test]
fn shell_quoting_matches_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/shell-quote"),
        |function, args| {
            if function != "shellQuote" {
                return Err(CaseError::unhandled(function));
            }
            Ok(json!(shell_quote(
                text(function, args.first())?.expect("recorded string")
            )))
        },
    );
}

#[test]
fn portable_absolute_paths_match_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/executor-path"),
        |function, args| {
            if function != "isAbsoluteExecutorPath" {
                return Err(CaseError::unhandled(function));
            }
            let value = unknown(function, args.first())?;
            Ok(json!(is_absolute_executor_path(&value)))
        },
    );
}
