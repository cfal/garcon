use garcon_agent_codex::cli_updates::{codex_standalone_home, parse_codex_channel_release};
use garcon_cases::{CaseError, replay, text};
use serde_json::json;

#[test]
fn recorded_codex_install_home_and_release_tags_match() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/cli-updates"),
        |function, args| {
            let input = text(function, args.first())?.unwrap();
            Ok(match function {
                "codexStandaloneHome" => json!(codex_standalone_home(input)),
                "parseCodexChannelRelease" => json!(parse_codex_channel_release(input)),
                _ => return Err(CaseError::unhandled(function)),
            })
        },
    );
}
