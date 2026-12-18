use super::syntax::{Position, Scope, Source};
use super::{crate_sources, crates_root};

const SITES: &[(&str, &str)] = &[
    ("garcon-agent-claude/src/cli_version.rs", "version"),
    (
        "garcon-agent-claude/src/slash_command_discovery.rs",
        "discover",
    ),
    ("garcon-agent-codex/src/app_server/client.rs", "connect"),
    (
        "garcon-agent-codex/src/app_server/client.rs",
        "release_closed_wiring",
    ),
    (
        "garcon-agent-codex/src/app_server/runtime/interrupt.rs",
        "begin",
    ),
    (
        "garcon-agent-codex/src/app_server/runtime/utility.rs",
        "thread_list",
    ),
    (
        "garcon-agent-codex/src/slash_command_discovery.rs",
        "ensure",
    ),
    (
        "garcon-agent-direct/src/direct_chat_runtime_base.rs",
        "run_turn_inner",
    ),
    (
        "garcon-agent-direct/src/direct_chat_runtime_base.rs",
        "run_turn_internal",
    ),
    ("garcon-agent-shell/src/execution.rs", "launch"),
    (
        "garcon-agents-common/src/cli_update/cli_update_service.rs",
        "fail_stopped_run",
    ),
    (
        "garcon-agents-common/src/cli_update/cli_update_service.rs",
        "shared_inspection",
    ),
    (
        "garcon-agents-common/src/cli_update/cli_update_service.rs",
        "start_update",
    ),
    (
        "garcon-agents-common/src/cli_update/latest_version.rs",
        "get",
    ),
    (
        "garcon-agents-common/src/shared/shared_probe.rs",
        "shared_probe",
    ),
    ("garcon-chats/src/metadata_store.rs", "repair"),
    (
        "garcon-pull-request-reviews/src/scanner_worker.rs",
        "release_claim",
    ),
    (
        "garcon-search/src/schema/database.rs",
        "register_chunk_body_function",
    ),
    (
        "garcon-search/src/transcript_search_service/ingest.rs",
        "drop",
    ),
    (
        "garcon-search/src/transcript_search_service/status.rs",
        "note_status",
    ),
];

fn borrows(scope: &Scope<'_>) -> Vec<Position> {
    let mut calls = scope.method_calls(None, "try_borrow_mut");
    calls.extend(scope.calls_to("try_borrow_mut"));
    calls.sort_unstable();
    calls
}

#[test]
fn production_try_borrow_mut_sites_require_review() {
    let mut remaining = SITES.to_vec();
    for (_, path) in crate_sources() {
        let text = std::fs::read_to_string(&path).unwrap();
        if !text.contains("try_borrow_mut") {
            continue;
        }
        let relative = path
            .strip_prefix(crates_root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let source = Source::parse(&relative, &text);
        let mut expected = Vec::new();
        for &(file, function) in SITES {
            if file == relative {
                let calls = borrows(&source.function(function));
                assert_eq!(calls.len(), 1, "{file}::{function} borrow sites changed");
                expected.extend(calls);
            }
        }
        remaining.retain(|&(file, _)| file != relative);
        expected.sort_unstable();
        assert_eq!(
            borrows(&source.production()),
            expected,
            "{relative}: review failed borrow handling"
        );
    }
    assert!(remaining.is_empty(), "Missing borrow sites {remaining:?}");
}

#[test]
fn borrow_scan_counts_repeated_and_qualified_calls_and_skips_tests() {
    let source = Source::parse(
        "example.rs",
        "fn f() { a.try_borrow_mut(); a.try_borrow_mut(); }
        fn g() { RefCell::try_borrow_mut(&a); }
        #[cfg(test)] fn h() { a.try_borrow_mut(); }",
    );
    let calls = borrows(&source.production());
    assert_eq!(calls.iter().map(|p| p.0).collect::<Vec<_>>(), [1, 1, 2]);
}
