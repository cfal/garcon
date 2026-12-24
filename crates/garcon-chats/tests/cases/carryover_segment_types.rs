use garcon_cases::{CaseError, replay, unknown};
use garcon_chats::carryover::segment_types::is_carry_over_segment_id;
use serde_json::json;

#[test]
fn carryover_segment_ids_match_bun() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/carryover-segment-types"
        ),
        |function, args| {
            let input = unknown(function, args.first())?;
            match function {
                "isCarryOverSegmentId" => Ok(json!(is_carry_over_segment_id(&input))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}
