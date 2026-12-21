use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::commands::transcript_search::format_transcript_search_status;
use serde_json::json;

#[test]
fn search_status_text_matches_the_original() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/transcript-search"),
        |function, args| {
            if function != "formatTranscriptSearchStatus" {
                return Err(CaseError::unhandled(function));
            }
            let input = unknown(function, args.first())?;
            let status = garcon_contract::strict_json::decode(input.as_ref())
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            Ok(json!(format_transcript_search_status(&status)))
        },
    );
}
