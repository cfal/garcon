use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs,
    future::poll_fn,
    path::Path,
    task::Poll,
};

use garcon_ledger::sqlite_operations::run_transaction;
use rusqlite::Connection;

mod provider_tiers;

#[test]
fn cts_coverage_lists_every_requirement_exactly_once() {
    let catalog = include_str!("../../../../docs/transcript-ledger-v5-cts.md");
    let mut requirements = BTreeSet::new();
    let mut in_registry = false;
    for line in catalog.lines() {
        if line.starts_with("## ") {
            in_registry = matches!(
                line,
                "## Atomic Requirement Registry"
                    | "## Accepted-Loss Negative Contracts"
                    | "## Outside-Design Robustness Requirements"
            );
        }
        if in_registry && let Some(row) = line.strip_prefix("| TLV5-") {
            let id = row.split_whitespace().next().unwrap();
            assert!(requirements.insert(id), "duplicate catalog ID TLV5-{id}");
        }
    }
    let map = include_str!("../cts-coverage.md");
    let mut mapped = BTreeMap::new();
    for line in map.lines() {
        let Some(row) = line.strip_prefix("| [`TLV5-") else {
            continue;
        };
        let (id, columns) = row.split_once('`').unwrap();
        assert!(
            requirements.remove(id),
            "extra or duplicate mapped ID TLV5-{id}"
        );
        let mut cells = columns.split(" | ").skip(1);
        let state = cells.next().unwrap();
        let evidence = cells.next().unwrap();
        assert!(
            matches!(state, "covered" | "partial" | "missing"),
            "invalid state for TLV5-{id}"
        );
        mapped.insert(id, (state, evidence != "-"));
    }
    assert!(
        requirements.is_empty(),
        "unmapped CTS requirements: {requirements:?}"
    );

    let provider_evidence = cts_provider_evidence(map, &mapped);
    for (id, (state, core_evidence)) in &mapped {
        assert_eq!(
            *state == "missing",
            !core_evidence && !provider_evidence.contains(id),
            "invalid combined evidence state for TLV5-{id}"
        );
    }

    let count = |state| mapped.values().filter(|(value, _)| *value == state).count();
    assert!(
        map.contains(&format!(
            "The current map has {} covered, {} partial, and {} missing.",
            count("covered"),
            count("partial"),
            count("missing")
        )),
        "stale CTS tally"
    );
    let (_, blockers) = map
        .split_once("| Remaining blocker | Partial requirements (TLV5) |\n| --- | --- |\n")
        .expect("partial requirement blockers");
    let mut partial: BTreeSet<_> = mapped
        .iter()
        .filter_map(|(&id, &(state, _))| (state == "partial").then_some(id))
        .collect();
    for line in blockers.lines().take_while(|line| line.starts_with("| ")) {
        let (_, ids) = line
            .strip_prefix("| ")
            .unwrap()
            .strip_suffix(" |")
            .unwrap()
            .split_once(" | ")
            .unwrap();
        for id in ids.split(", ").filter(|id| !id.is_empty()) {
            assert!(partial.remove(id), "extra or duplicate blocker TLV5-{id}");
        }
    }
    assert!(
        partial.is_empty(),
        "partial rows without blockers: {partial:?}"
    );
}

fn provider_evidence_rows(map: &str) -> impl Iterator<Item = [&str; 5]> {
    let (_, table) = map
        .split_once("\n## Provider evidence\n")
        .expect("provider table");
    let (_, table) = table
        .split_once("| --- | --- | --- | --- | --- |\n")
        .expect("provider table header");
    table
        .lines()
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            let row = line
                .strip_prefix("| `TLV5-")
                .unwrap_or_else(|| panic!("invalid provider row: {line}"));
            let [id, provider, tier, evidence, limits] = row
                .strip_suffix(" |")
                .unwrap()
                .split(" | ")
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or_else(|_| panic!("invalid provider row: {line}"));
            [
                id.strip_suffix('`').unwrap(),
                provider,
                tier,
                evidence,
                limits,
            ]
        })
}

fn provider_evidence_links(evidence: &str) -> impl Iterator<Item = (&str, &str)> {
    evidence.split("; ").map(|link| {
        let (name, target) = link
            .strip_prefix('[')
            .and_then(|link| link.strip_suffix(')')?.split_once("]("))
            .unwrap_or_else(|| panic!("expected a named test link: {link}"));
        (name, target.split('#').next().unwrap())
    })
}

fn cts_provider_evidence<'a>(
    map: &'a str,
    mapped: &BTreeMap<&str, (&str, bool)>,
) -> BTreeSet<&'a str> {
    let mut previous = None;
    let mut rows = BTreeSet::new();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for [id, provider, tier, evidence, limits] in provider_evidence_rows(map) {
        assert!(
            mapped.contains_key(id),
            "unknown provider CTS row: TLV5-{id}"
        );
        assert!(
            !provider.is_empty()
                && provider
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
            "invalid provider id: {provider}"
        );
        assert!(
            previous.is_none_or(|key| key < (id, provider)),
            "provider rows out of order or duplicated: TLV5-{id}/{provider}"
        );
        previous = Some((id, provider));
        assert!(
            matches!(tier, "scripted" | "protocol fake" | "unit" | "conformance"),
            "invalid provider tier: {tier}"
        );
        assert!(
            !limits.is_empty(),
            "missing provider scope: TLV5-{id}/{provider}"
        );
        let mut native_links = provider_evidence_links(evidence)
            .filter(|(_, path)| {
                path.starts_with("../../garcon-agent-")
                    || path.starts_with("../../../integration-tests/")
            })
            .peekable();
        assert!(
            native_links.peek().is_some(),
            "missing native provider evidence: TLV5-{id}/{provider}"
        );
        for (name, path) in native_links {
            let source = fs::read_to_string(directory.join(path))
                .unwrap_or_else(|error| panic!("missing provider test file {path}: {error}"));
            let exists = if path.ends_with(".rs") {
                source
                    .match_indices(&format!("fn {name}"))
                    .any(|(at, declaration)| {
                        source[at + declaration.len()..]
                            .trim_start()
                            .starts_with('(')
                            && source[..at]
                                .rsplit_once('\n')
                                .is_some_and(|(before, prefix)| {
                                    matches!(prefix.trim(), "" | "async" | "pub" | "pub async")
                                        && before
                                            .lines()
                                            .rev()
                                            .map(str::trim)
                                            .take_while(|line| {
                                                line.starts_with("#[") || line.is_empty()
                                            })
                                            .any(|line| {
                                                line == "#[test]"
                                                    || line.starts_with("#[tokio::test")
                                            })
                                })
                    })
            } else {
                let has_title = |line: &str| {
                    ['\'', '"', '`']
                        .iter()
                        .any(|quote| line.contains(&format!("{quote}{name}{quote}")))
                };
                source
                    .lines()
                    .zip(source.lines().skip(1).chain(std::iter::once("")))
                    .any(|(declaration, next)| {
                        let declaration = declaration.trim();
                        ["test(", "it(", "test.each(", "it.each("]
                            .iter()
                            .any(|start| declaration.starts_with(start))
                            && (has_title(declaration)
                                || declaration.ends_with('(') && has_title(next))
                    })
            };
            assert!(exists, "missing provider test {name} in {path}");
        }
        rows.insert(id);
    }
    assert!(!rows.is_empty(), "provider evidence table is empty");
    rows
}

#[test]
fn tlv5_adopt_01_core_static_01_keeps_legacy_adoption_and_native_reload_facets_at_separate_call_sites()
 {
    let adoption_adapter = include_str!("../../../garcon-execution/src/agent_registry/adoption.rs");
    let adoption = include_str!("../../src/adoption.rs");
    let reload_adapter = include_str!("../../../garcon-execution/src/transcript_mutation.rs");
    let reload = include_str!("../../src/reload.rs");
    let fork = include_str!("../../../garcon-execution/src/fork_native_history_reader.rs");
    assert!(adoption_adapter.contains(".legacy_history_import"));
    for source in [adoption_adapter, adoption] {
        assert!(!source.contains("native_history_import"));
        assert!(!source.contains("import_native_history_drafts"));
    }
    for source in [reload_adapter, reload, fork] {
        assert!(source.contains("native_history_import"));
        assert!(!source.contains("legacy_history_import"));
    }
}

#[test]
fn tlv5_adopt_09_server_static_01_wires_genesis_adoption_to_the_lossless_frozen_prefix_source() {
    let adoption = include_str!("../../src/adoption.rs");
    let source = include_str!("../../../garcon-chats/src/carryover/transcript_store/adoption.rs");
    assert!(adoption.contains(".load_all("));
    assert!(source.contains("self.load_all(carryover, Some(&signal))"));
    assert!(!source.contains("load_projection_source"));
}

#[test]
fn tlv5_l11_02_only_an_absent_view_can_enter_genesis_import() {
    let adoption = include_str!("../../src/adoption.rs");
    let (_, ensure) = adoption
        .split_once("async fn ensure_existing_key(")
        .unwrap();
    let (ensure, _) = ensure.split_once("async fn repair_existing_key(").unwrap();
    let (unlocked, locked) = ensure.split_once(".run_exclusive(").unwrap();
    let (locked, _) = locked.split_once(".import_seed(").unwrap();
    for check in [unlocked, locked] {
        assert!(check.contains(
            "if let Some(view) = self.repair_existing_key(key, &ownership, signal).await?"
        ));
        assert!(check.contains("return Ok(view);"));
    }
    let reader = include_str!("../../src/view_reader.rs");
    for fallback in [
        "legacy_history_import",
        "native_history_import",
        "seed_current_view",
    ] {
        assert!(
            !reader.contains(fallback),
            "reader acquired a reconstruction path: {fallback}"
        );
    }
}

#[test]
fn tlv5_l01_04_ordinary_readers_do_not_reach_native_or_private_history() {
    let reader = include_str!("../../src/view_reader.rs");
    for (surface, source, read) in [
        (
            "page",
            include_str!("../../../garcon-http/src/routes/chat_messages.rs"),
            ".page(",
        ),
        (
            "combined",
            include_str!("../../../garcon-http/src/routes/combined_messages.rs"),
            ".anchor_page(",
        ),
        (
            "replay",
            include_str!("../../../garcon-http/src/ws/chat_subscribe.rs"),
            ".replay(",
        ),
        (
            "share",
            include_str!("../../../garcon-http/src/routes/shares.rs"),
            ".with_stored_snapshot(",
        ),
        (
            "export",
            include_str!("../../../garcon-chats/src/transcript_export/mod.rs"),
            ".with_stored_snapshot(",
        ),
    ] {
        assert!(
            source.contains(read),
            "{surface} no longer uses the ledger read boundary"
        );
        for forbidden in [
            "AgentHistoryImport",
            "AgentNativeSessionAccess",
            "legacy_history_import",
            "native_history_import",
            "import_native_history_drafts",
            "load_legacy(",
            "read_forked_native_history",
            "garcon_agent_",
            "garcon_agents_common",
        ] {
            assert!(
                !source.contains(forbidden),
                "{surface} can access {forbidden}"
            );
            assert!(
                !reader.contains(forbidden),
                "view reader can access {forbidden}"
            );
        }
    }
}

#[test]
fn tlv5_l12_02_explicit_transcript_operations_dispatch_through_provider_facets() {
    for (source, required, forbidden) in [
        (
            include_str!("../../src/service/producer.rs"),
            &["event: AgentProducerEvent", "AgentProducerEvent::Rows"][..],
            &[
                ".legacy_history_import",
                ".native_history_import",
                ".forking",
            ][..],
        ),
        (
            include_str!("../../../garcon-execution/src/agent_registry/adoption.rs"),
            &["integration.legacy_history_import.clone()"][..],
            &[".native_history_import", ".forking", ".native_sessions"][..],
        ),
        (
            include_str!("../../src/adoption.rs"),
            &["integration.importer", "importer.load("][..],
            &[".native_history_import", ".forking", ".native_sessions"][..],
        ),
        (
            include_str!("../../../garcon-execution/src/transcript_mutation.rs"),
            &["integration.native_history_import.clone()"][..],
            &[".legacy_history_import", ".forking", ".native_sessions"][..],
        ),
        (
            include_str!("../../src/native_history_seed.rs"),
            &["dyn AgentHistoryImport", "input.importer.load("][..],
            &[".legacy_history_import", ".forking", ".native_sessions"][..],
        ),
        (
            include_str!("../../../garcon-chats/src/native_activity.rs"),
            &["dyn AgentNativeActivityProbe", "probe.last_activity("][..],
            &[
                ".legacy_history_import",
                ".native_history_import",
                ".forking",
            ][..],
        ),
        (
            include_str!("../../../garcon-execution/src/runtime_router/fork.rs"),
            &["&integration.forking", "let outcome = forking", ".fork("][..],
            &[
                ".legacy_history_import",
                ".native_history_import",
                ".native_sessions",
            ][..],
        ),
        (
            include_str!("../../../garcon-execution/src/fork_native_history_reader.rs"),
            &["&integration.native_history_import", "self.history.load("][..],
            &[".legacy_history_import", ".forking", ".native_sessions"][..],
        ),
    ] {
        for marker in required {
            assert!(source.contains(marker), "Missing typed dispatch {marker}");
        }
        for marker in forbidden {
            assert!(
                !source.contains(marker),
                "Transcript operation crossed facet {marker}"
            );
        }
    }
}

#[test]
fn tlv5_page_08_store_static_01_derives_continuation_from_the_bounded_row_query_without_an_existence_query()
 {
    for source in [
        include_str!("../../src/store.rs"),
        include_str!("../../src/raw_page.rs"),
    ] {
        let source = source.to_ascii_lowercase();
        let words = source.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!words.contains("select 1 as found from transcript_rows"));
        assert!(!source.contains("has_older"));
    }
}

#[test]
fn tlv5_obs_02_uses_bounded_replay_pages_without_the_temporary_slow_replay_watchdog() {
    let subscribe = include_str!("../../../garcon-http/src/ws/chat_subscribe.rs");
    let reader = include_str!("../../src/view_reader.rs");
    assert!(subscribe.contains(".replay("));
    assert!(reader.contains("CHAT_MESSAGES_MAX_LIMIT"));
    for source in [subscribe, reader] {
        let source = source.to_ascii_lowercase();
        for marker in [
            "slow_replay_warning_ms",
            "watch_slow_replay",
            "chat-subscribe replay is still pending",
        ] {
            assert!(
                !source.contains(marker),
                "temporary replay instrumentation: {marker}"
            );
        }
    }
}

#[test]
fn tlv5_l05_02_the_local_sink_only_accepts_events_and_does_not_expose_a_retry_protocol() {
    let source = include_str!("../../../garcon-interface/src/producer.rs");
    let (_, events) = source.split_once("pub enum AgentProducerEvent {").unwrap();
    let (events, sink) = events.split_once("pub trait AgentProducerSink {").unwrap();
    let (sink, _) = sink.split_once('}').unwrap();
    assert_eq!(
        sink.trim(),
        "fn publish(&self, event: AgentProducerEvent) -> ExecutorResult<()>;"
    );
    for field in [
        "event_id",
        "producer_id",
        "sequence:",
        "retry:",
        "deduplication_id",
    ] {
        assert!(
            !events.contains(field),
            "local event carries recovery identity: {field}"
        );
    }
}

#[tokio::test]
async fn tlv5_l06_01_commits_synchronous_work_before_polling_a_returned_future() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE evidence (ordinal INTEGER NOT NULL)")
        .unwrap();
    let polled = Cell::new(false);
    let after = run_transaction(&db, || {
        assert!(!db.is_autocommit());
        db.execute("INSERT INTO evidence VALUES (1)", [])?;
        Ok(poll_fn(|_| {
            assert!(db.is_autocommit());
            polled.set(true);
            Poll::Ready(())
        }))
    })
    .unwrap();
    assert!(db.is_autocommit());
    assert!(!polled.get());
    let count = db
        .query_row("SELECT count(*) FROM evidence", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    after.await;
    assert!(polled.get());
}
