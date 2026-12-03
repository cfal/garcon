use garcon_cases::{NativeRetirements, replay_with_native_retirements};

#[test]
fn retired_loopback_urls_are_still_bound_to_the_original_corpus() {
    let stats = replay_with_native_retirements(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/discovery"),
        NativeRetirements {
            sha256: "9fd88f42f04b18c0d486bb10efbc0d610a78efe75fb59988c604f63dc56c9ade",
            cases: &[("parseLoopbackServerUrl", 0..=82)],
        },
        |function, _| panic!("unexpected surviving discovery function {function}"),
    );
    assert_eq!((stats.total, stats.native_retired), (0, 83));
}
