use serde_json::{Value, json};

use crate::chat_id::ChatId;
use crate::strict_json;

use super::*;

const CHAT_A: &str = "1783725900000123";
const CHAT_B: &str = "1783725900000456";
const RUN_A: &str = "run-0123456789abcdef0123456789abcdef";
const RUN_B: &str = "run-feedfacefeedfacefeedfacefeedface";
const ATTENTION_FIELDS: [&str; 5] = [
    "running",
    "awaitingDecision",
    "failed",
    "unknown",
    "budgetLimited",
];

fn attention(running: u64, awaiting: u64, failed: u64, unknown: u64, limited: u64) -> Value {
    json!({
        "running": running,
        "awaitingDecision": awaiting,
        "failed": failed,
        "unknown": unknown,
        "budgetLimited": limited
    })
}

fn valid_run(run_id: &str) -> Value {
    json!({
        "runId": run_id,
        "name": "Release review",
        "status": "running",
        "origin": {"kind": "manual"},
        "updatedAt": "2026-12-11T00:00:00.000Z",
        "journalVersion": 3,
        "attention": attention(1, 2, 0, 0, 0),
        "hasUnresolvedAttempts": true,
        "links": [{
            "operationId": "run/run-a/1",
            "attempt": 2,
            "chatId": CHAT_A,
            "attemptCount": 3
        }],
        "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
        "linksTruncated": false
    })
}

fn scheduled_run() -> Value {
    json!({
        "runId": RUN_B,
        "name": "Scheduled check",
        "status": "needs-attention",
        "origin": {
            "kind": "schedule",
            "scheduleId": "schedule-a",
            "slotUtc": "2026-12-11T00:00:00.000Z"
        },
        "definitionId": "release-check",
        "updatedAt": "2026-12-10T23:59:59.999Z",
        "journalVersion": 0,
        "attention": attention(0, 0, 1, 1, 1),
        "hasUnresolvedAttempts": false,
        "links": [],
        "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
        "linksTruncated": true
    })
}

fn rejects(case: &str, body: &Value) {
    assert!(
        serde_json::from_value::<WorkflowSidebarRun>(body.clone()).is_err(),
        "{case} was accepted by value decoding"
    );
    assert!(
        strict_json::decode::<WorkflowSidebarRun>(body).is_err(),
        "{case} was accepted by strict decoding"
    );
}

fn link(operation_id: &str, attempt: u32, chat_id: &str, attempt_count: u32) -> SidebarAttemptLink {
    SidebarAttemptLink {
        operation_id: operation_id.to_owned(),
        attempt,
        chat_id: chat_id.to_owned(),
        attempt_count,
        active: false,
    }
}

#[test]
fn sidebar_run_round_trips_through_value_text_and_strict_decoding() {
    for body in [valid_run(RUN_A), scheduled_run()] {
        let run: WorkflowSidebarRun = serde_json::from_value(body.clone()).unwrap();
        assert!(run.validate());
        assert_eq!(serde_json::to_value(&run).unwrap(), body);
        let text = serde_json::to_string(&run).unwrap();
        let decoded: WorkflowSidebarRun = garcon_js::json::from_str(&text).unwrap();
        assert_eq!(decoded, run);
        let strict: WorkflowSidebarRun = strict_json::decode(&body).unwrap();
        assert_eq!(strict, run);
    }
    let scheduled: WorkflowSidebarRun = strict_json::decode(&scheduled_run()).unwrap();
    assert_eq!(scheduled.definition_id.as_deref(), Some("release-check"));
    assert!(scheduled.links.is_empty());
    assert!(!scheduled.has_unresolved_attempts);
    let manual: WorkflowSidebarRun = strict_json::decode(&valid_run(RUN_A)).unwrap();
    assert_eq!(manual.definition_id, None);
}

#[test]
fn sidebar_serialization_keeps_field_order_and_omits_absent_definition_id() {
    let manual: WorkflowSidebarRun = serde_json::from_value(valid_run(RUN_A)).unwrap();
    assert_eq!(
        serde_json::to_string(&manual).unwrap(),
        concat!(
            r#"{"runId":"run-0123456789abcdef0123456789abcdef","#,
            r#""name":"Release review","status":"running","origin":{"kind":"manual"},"#,
            r#""updatedAt":"2026-12-11T00:00:00.000Z","journalVersion":3,"#,
            r#""attention":{"running":1,"awaitingDecision":2,"failed":0,"unknown":0,"#,
            r#""budgetLimited":0},"hasUnresolvedAttempts":true,"links":[{"operationId":"run/run-a/1","#,
            r#""attempt":2,"chatId":"1783725900000123","attemptCount":3}],"linksTruncated":false,"childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":""}"#
        )
    );
    let scheduled: WorkflowSidebarRun = serde_json::from_value(scheduled_run()).unwrap();
    assert_eq!(
        serde_json::to_string(&scheduled).unwrap(),
        concat!(
            r#"{"runId":"run-feedfacefeedfacefeedfacefeedface","#,
            r#""name":"Scheduled check","status":"needs-attention","origin":{"kind":"schedule","#,
            r#""scheduleId":"schedule-a","slotUtc":"2026-12-11T00:00:00.000Z"},"definitionId":"release-check","#,
            r#""updatedAt":"2026-12-10T23:59:59.999Z","journalVersion":0,"#,
            r#""attention":{"running":0,"awaitingDecision":0,"failed":1,"unknown":1,"budgetLimited":1},"#,
            r#""hasUnresolvedAttempts":false,"links":[],"linksTruncated":true,"childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":""}"#
        )
    );
}

#[test]
fn rejects_invalid_journal_versions_and_attention_counts() {
    let body = valid_run(RUN_A);
    for invalid in [
        json!(-1),
        json!(1.5),
        json!("3"),
        json!(9_007_199_254_740_992_u64),
        Value::Null,
        json!(true),
    ] {
        let mut version = body.clone();
        version["journalVersion"] = invalid.clone();
        rejects("journalVersion", &version);
        for field in ATTENTION_FIELDS {
            let mut counts = body.clone();
            counts["attention"][field] = invalid.clone();
            rejects(field, &counts);
        }
    }
    for invalid in [json!(-1), json!(1.5), json!("0"), json!(4_294_967_296_u64)] {
        for field in ATTENTION_FIELDS {
            let mut counts = body.clone();
            counts["attention"][field] = invalid.clone();
            rejects(field, &counts);
        }
    }
    for field in ATTENTION_FIELDS {
        let mut missing = body.clone();
        missing["attention"].as_object_mut().unwrap().remove(field);
        rejects("missing attention count", &missing);
    }
    let mut extra = body;
    extra["attention"]["pending"] = json!(0);
    rejects("extra attention count", &extra);
}

#[test]
fn rejects_missing_or_non_boolean_unresolved_attempt_flags() {
    for body in [valid_run(RUN_A), scheduled_run()] {
        for invalid in [Value::Null, json!(0), json!("false"), json!([]), json!({})] {
            let mut unresolved = body.clone();
            unresolved["hasUnresolvedAttempts"] = invalid;
            rejects("hasUnresolvedAttempts", &unresolved);
        }
        let mut missing = body.clone();
        missing
            .as_object_mut()
            .unwrap()
            .remove("hasUnresolvedAttempts");
        rejects("missing hasUnresolvedAttempts", &missing);
    }
}

#[test]
fn sidebar_link_activity_is_explicit_and_omitted_when_inactive() {
    let inactive = valid_run(RUN_A);
    for active in [true, false] {
        let mut body = inactive.clone();
        body["links"][0]["active"] = json!(active);
        let run: WorkflowSidebarRun = strict_json::decode(&body).unwrap();
        assert_eq!(run.links[0].active, active);
        let expected = if active { &body } else { &inactive };
        assert_eq!(&serde_json::to_value(&run).unwrap(), expected);
    }
}

#[test]
fn rejects_invalid_attempt_links() {
    let body = valid_run(RUN_A);
    for (field, invalid) in [
        ("attempt", json!(0)),
        ("attempt", json!(-1)),
        ("attempt", json!(1.5)),
        ("attempt", json!("1")),
        ("attempt", json!(4_294_967_296_u64)),
        ("active", Value::Null),
        ("active", json!(1)),
        ("active", json!("true")),
        ("attemptCount", json!(0)),
        ("attemptCount", json!(-1)),
        ("attemptCount", json!(1.5)),
        ("attemptCount", json!("1")),
        ("attemptCount", json!(4_294_967_296_u64)),
        ("operationId", Value::Null),
        ("operationId", json!(1)),
    ] {
        let mut run = body.clone();
        run["links"][0][field] = invalid;
        rejects(field, &run);
    }
    for chat_id in [
        json!(""),
        json!("123"),
        json!("178372590000012"),
        json!("17837259000001234"),
        json!("178372590000012a"),
        json!("1783725900000123 "),
        json!(" 1783725900000123"),
        json!("9007199254740992"),
        json!("sim:sim/run-a:1"),
        json!(1_783_725_900_000_123_u64),
        Value::Null,
    ] {
        let mut run = body.clone();
        run["links"][0]["chatId"] = chat_id;
        rejects("chatId", &run);
    }
    for field in ["operationId", "attempt", "chatId", "attemptCount"] {
        let mut missing = body.clone();
        missing["links"][0].as_object_mut().unwrap().remove(field);
        rejects("missing link field", &missing);
    }
    let mut extra = body;
    extra["links"][0]["sequence"] = json!(1);
    rejects("extra link field", &extra);
}

#[test]
fn rejects_non_canonical_or_malformed_updated_timestamps() {
    let body = valid_run(RUN_A);
    for updated_at in [
        json!(""),
        json!("2026-12-11"),
        json!("2026-12-11T00:00:00Z"),
        json!("2026-12-11T00:00:00.000+00:00"),
        json!("2026-12-11T00:00:00.0000Z"),
        json!("2026-02-30T00:00:00.000Z"),
        json!("2026-12-11T24:00:00.000Z"),
        json!("2026-12-11 00:00:00.000Z"),
        json!(0),
        Value::Null,
    ] {
        let mut run = body.clone();
        run["updatedAt"] = updated_at;
        rejects("updatedAt", &run);
    }
    let mut valid = body;
    valid["updatedAt"] = json!("2026-12-11T00:00:00.000Z");
    assert!(serde_json::from_value::<WorkflowSidebarRun>(valid.clone()).is_ok());
    assert!(strict_json::decode::<WorkflowSidebarRun>(&valid).is_ok());
}

#[test]
fn rejects_unknown_missing_and_malformed_run_fields() {
    let body = valid_run(RUN_A);
    let mut extra = body.clone();
    extra["bundleDigest"] = json!("sha256:private");
    rejects("extra run field", &extra);
    for field in [
        "runId",
        "name",
        "status",
        "origin",
        "updatedAt",
        "journalVersion",
        "attention",
        "hasUnresolvedAttempts",
        "links",
        "linksTruncated",
        "childChatIds",
        "ownedChatIds",
    ] {
        let mut missing = body.clone();
        missing.as_object_mut().unwrap().remove(field);
        rejects("missing run field", &missing);
    }
    for (field, invalid) in [
        ("status", json!("active")),
        ("status", json!("RUNNING")),
        ("status", Value::Null),
        ("definitionId", Value::Null),
        ("definitionId", json!(1)),
        ("links", Value::Null),
        ("linksTruncated", json!("false")),
    ] {
        let mut run = body.clone();
        run[field] = invalid;
        rejects(field, &run);
    }
}

#[test]
fn rejects_duplicate_chat_and_attempt_identities_within_a_run() {
    let body = valid_run(RUN_A);
    let mut duplicate_chat = body.clone();
    duplicate_chat["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 1, "chatId": CHAT_A, "attemptCount": 1},
        {"operationId": "run/run-b/2", "attempt": 1, "chatId": CHAT_A, "attemptCount": 1}
    ]);
    rejects("duplicate chatId", &duplicate_chat);

    let mut duplicate_attempt = body.clone();
    duplicate_attempt["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_A, "attemptCount": 2},
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_B, "attemptCount": 2}
    ]);
    rejects("duplicate operation attempt", &duplicate_attempt);

    let mut distinct = body;
    distinct["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 1, "chatId": CHAT_A, "attemptCount": 2},
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_B, "attemptCount": 2}
    ]);
    let run: WorkflowSidebarRun = strict_json::decode(&distinct).unwrap();
    assert_eq!(serde_json::to_value(&run).unwrap(), distinct);

    let mut cross_run = scheduled_run();
    cross_run["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_A, "attemptCount": 1}
    ]);
    let other: WorkflowSidebarRun = strict_json::decode(&cross_run).unwrap();
    assert!(validate_workflow_sidebar_runs(&[run, other]).is_ok());
}

#[test]
fn rejects_repeated_run_ids_across_runs() {
    let first: WorkflowSidebarRun = strict_json::decode(&valid_run(RUN_A)).unwrap();
    let repeated: WorkflowSidebarRun = strict_json::decode(&valid_run(RUN_A)).unwrap();
    let other: WorkflowSidebarRun = strict_json::decode(&scheduled_run()).unwrap();
    assert!(validate_workflow_sidebar_runs(&[]).is_ok());
    assert!(validate_workflow_sidebar_runs(std::slice::from_ref(&first)).is_ok());
    assert!(validate_workflow_sidebar_runs(&[first.clone(), other]).is_ok());
    assert_eq!(
        validate_workflow_sidebar_runs(&[first.clone(), repeated, first]),
        Err("runId appears more than once in the workflow sidebar runs")
    );
}

#[test]
fn live_parent_must_match_the_origin_and_cannot_be_owned() {
    let mut run = valid_run(RUN_A);
    run["parentChatId"] = json!(CHAT_B);
    rejects("manual parent", &run);
    run["origin"] = json!({"kind":"chat", "chatId":CHAT_A});
    rejects("other parent", &run);
    run["parentChatId"] = json!(CHAT_A);
    let parsed: WorkflowSidebarRun = strict_json::decode(&run).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), run);
    run["ownedChatIds"] = json!([CHAT_A]);
    rejects("owned parent", &run);
}

#[test]
fn origin_round_trips_and_rejects_malformed_shapes() {
    for origin in [
        json!({"kind": "chat", "chatId": "1700000000000001"}),
        json!({"kind": "manual"}),
        json!({"kind": "schedule", "scheduleId": "schedule-a", "slotUtc": "2026-12-11T00:00:00.000Z"}),
    ] {
        let typed: WorkflowRunOrigin = serde_json::from_value(origin.clone()).unwrap();
        assert_eq!(serde_json::to_value(&typed).unwrap(), origin);
        let strict: WorkflowRunOrigin = strict_json::decode(&origin).unwrap();
        assert_eq!(strict, typed);
    }
    for invalid in [
        json!({"kind": "chat"}),
        json!({"kind": "chat", "chatId": "bad"}),
        json!({"kind": "chat", "chatId": "1700000000000001", "scheduleId": "schedule-a"}),
        json!({"kind": "manual", "chatId": null}),
        json!({"kind": "manual", "scheduleId": "schedule-a"}),
        json!({"kind": "manual", "slotUtc": "2026-12-11T00:00:00.000Z"}),
        json!({"kind": "schedule", "scheduleId": "schedule-a"}),
        json!({"kind": "schedule", "slotUtc": "2026-12-11T00:00:00.000Z"}),
        json!({"kind": "schedule", "scheduleId": "schedule-a", "slotUtc": null}),
        json!({"kind": "schedule", "scheduleId": "schedule-a", "slotUtc": "2026-12-11T00:00:00.000Z", "extra": true}),
        json!({"kind": "other"}),
        json!({"kind": 1}),
        json!({}),
        json!([]),
        Value::Null,
    ] {
        assert!(
            serde_json::from_value::<WorkflowRunOrigin>(invalid.clone()).is_err(),
            "{invalid}"
        );
        assert!(
            strict_json::decode::<WorkflowRunOrigin>(&invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn validate_and_serialization_refuse_invalid_constructed_dtos() {
    let valid: WorkflowSidebarRun = serde_json::from_value(valid_run(RUN_A)).unwrap();
    assert!(valid.validate());
    assert!(serde_json::to_value(&valid).is_ok());
    assert!(garcon_js::json::to_vec(&valid).is_ok());

    let mut invalid = Vec::new();

    let mut bad_timestamp = valid.clone();
    bad_timestamp.updated_at = "2026-12-11T00:00:00Z".to_owned();
    invalid.push(bad_timestamp);

    let mut duplicate_chat = valid.clone();
    duplicate_chat.links.push(link("run/run-b/1", 1, CHAT_A, 1));
    invalid.push(duplicate_chat);

    let mut duplicate_attempt = valid.clone();
    duplicate_attempt
        .links
        .push(link("run/run-a/1", 2, CHAT_B, 1));
    invalid.push(duplicate_attempt);

    let mut unowned_child = valid.clone();
    unowned_child.child_chat_ids = vec![ChatId::parse_str(CHAT_B).unwrap()];
    invalid.push(unowned_child);

    let mut repeated_chat = valid.clone();
    repeated_chat.owned_chat_ids = vec![
        ChatId::parse_str(CHAT_A).unwrap(),
        ChatId::parse_str(CHAT_A).unwrap(),
    ];
    invalid.push(repeated_chat);

    for (field, candidate_link) in [
        ("attempt", link("run/run-b/1", 0, CHAT_B, 1)),
        ("attemptCount", link("run/run-b/1", 1, CHAT_B, 0)),
        ("chatId", link("run/run-b/1", 1, "invalid", 1)),
    ] {
        let mut candidate = valid.clone();
        candidate.links = vec![candidate_link];
        assert!(!candidate.validate(), "{field}");
        assert!(serde_json::to_string(&candidate).is_err(), "{field}");
        assert!(garcon_js::json::to_vec(&candidate).is_err(), "{field}");
    }

    let mut too_many_links = valid.clone();
    too_many_links.links = (0..33_usize)
        .map(|index| {
            link(
                &format!("run/run-a/{index}"),
                1,
                &format!("{:016}", 1_700_000_000_000_000_u64 + index as u64),
                1,
            )
        })
        .collect();
    invalid.push(too_many_links);

    for candidate in invalid {
        assert!(!candidate.validate());
        assert!(serde_json::to_string(&candidate).is_err());
        assert!(garcon_js::json::to_vec(&candidate).is_err());
        assert!(validate_workflow_sidebar_runs(std::slice::from_ref(&candidate)).is_err());
    }
}

fn link_json(index: usize, chat_offset: usize) -> Value {
    json!({
        "operationId": format!("run/run-a/{index}"),
        "attempt": 1,
        "chatId": format!("{:016}", 1_700_000_000_000_000_u64 + chat_offset as u64),
        "attemptCount": 1
    })
}

fn links_json(count: usize, chat_offset: usize) -> Value {
    Value::Array(
        (0..count)
            .map(|index| link_json(index, chat_offset + index))
            .collect(),
    )
}

fn capped_run_json(run_id: &str, links: Value) -> Value {
    json!({
        "runId": run_id,
        "name": "Synthetic run",
        "status": "running",
        "origin": {"kind": "manual"},
        "updatedAt": "2026-12-11T00:00:00.000Z",
        "journalVersion": 1,
        "attention": attention(0, 0, 0, 0, 0),
        "hasUnresolvedAttempts": false,
        "links": links,
        "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
        "linksTruncated": false
    })
}

#[test]
fn keeps_the_per_run_link_cap_and_no_longer_caps_the_links_of_a_page() {
    let at_run_limit = capped_run_json("run-a", links_json(32, 0));
    let run: WorkflowSidebarRun = strict_json::decode(&at_run_limit).unwrap();
    assert!(run.validate());
    assert_eq!(run.links.len(), 32);

    rejects("33 run links", &capped_run_json("run-a", links_json(33, 0)));

    let runs: Vec<WorkflowSidebarRun> = (0..300_usize)
        .map(|run_index| {
            let body = capped_run_json(&format!("run-{run_index}"), links_json(32, run_index * 32));
            let run: WorkflowSidebarRun = strict_json::decode(&body).unwrap();
            assert_eq!(serde_json::to_value(&run).unwrap(), body);
            run
        })
        .collect();
    assert!(runs.len() > 256);
    let total_links = runs.iter().map(|run| run.links.len()).sum::<usize>();
    assert!(total_links > 1024);
    assert!(validate_workflow_sidebar_runs(&runs).is_ok());
}

#[test]
fn sidebar_membership_and_detached_owned_chats_round_trip() {
    let mut body = valid_run("1783725900001111");
    body["ownedChatIds"] = json!([CHAT_A, CHAT_B]);
    for direct in [json!([CHAT_A]), json!([])] {
        body["childChatIds"] = direct;
        let run: WorkflowSidebarRun = strict_json::decode(&body).unwrap();
        assert_eq!(serde_json::to_value(&run).unwrap(), body);
        assert_eq!(run.owned_chat_ids.len(), 2);
    }
    for invalid in [Value::Null, json!(["invalid"]), json!([CHAT_A, CHAT_A])] {
        for field in ["childChatIds", "ownedChatIds"] {
            let mut bad = body.clone();
            bad[field] = invalid.clone();
            rejects(field, &bad);
        }
    }
    body["childChatIds"] = json!([CHAT_B]);
    body["ownedChatIds"] = json!([CHAT_A]);
    rejects("unowned direct chat", &body);
}
