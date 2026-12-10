use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::args::{
    parse_options::{OptionSpec, OptionType, parse_options},
    shared_options::SHARED_PARSE_OPTIONS,
};
use serde_json::json;

#[test]
fn option_scanning_matches_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/parse-options"),
        |function, args| {
            if function != "parseOptions" {
                return Err(CaseError::unhandled(function));
            }
            let input: Vec<String> =
                serde_json::from_value(unknown(function, args.first())?.into_owned()).unwrap();
            let argv = input.iter().map(String::as_str).collect::<Vec<_>>();
            let parsed = parse_options(
                &argv,
                &[
                    SHARED_PARSE_OPTIONS[3],
                    SHARED_PARSE_OPTIONS[0],
                    OptionSpec::new("json", OptionType::Boolean),
                    OptionSpec::new("before-context", OptionType::String).with_short('B'),
                    OptionSpec::new("after-context", OptionType::String).with_short('A'),
                ],
            )
            .map_err(|error| CaseError::new("TypeError", error.to_string()))?;
            Ok(json!(parsed))
        },
    );
}
