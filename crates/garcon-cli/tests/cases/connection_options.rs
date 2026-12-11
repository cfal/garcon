use garcon_cases::{CaseError, replay, unknown};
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
fn quotes_shell_arguments() {
    for (input, expected) in [
        ("", "''"),
        ("plain", "'plain'"),
        ("a'b''c'", "'a'\"'\"'b'\"'\"''\"'\"'c'\"'\"''"),
        (
            "$HOME; $(echo 'text')\nnext line",
            "'$HOME; $(echo '\"'\"'text'\"'\"')\nnext line'",
        ),
        ("C:\\with space\\\"file\"", "'C:\\with space\\\"file\"'"),
        ("\u{212a}\u{1f680}\t\0", "'\u{212a}\u{1f680}\t\0'"),
    ] {
        assert_eq!(shell_quote(input), expected, "{input:?}");
    }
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
