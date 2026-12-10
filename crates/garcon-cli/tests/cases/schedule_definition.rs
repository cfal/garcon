use garcon_cases::{CaseError, replay, text};
use garcon_cli::args::schedule_definition::parse_schedule_definition;
use garcon_js::json;

#[test]
fn schedule_definitions_match_bun() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/schedule-definition"
        ),
        |function, args| {
            if function != "parseScheduleDefinition" {
                return Err(CaseError::unhandled(function));
            }
            let input = text(function, args.first())?.expect("recorded definition string");
            let definition = parse_schedule_definition(input).map_err(|error| {
                CaseError::new("CliError", error.message)
                    .with_property("phase", error.phase.to_string())
                    .with_property("exitCode", error.exit_code as u8)
            })?;
            Ok(json::from_slice(&serde_json::to_vec(&definition).unwrap()).unwrap())
        },
    );
}
