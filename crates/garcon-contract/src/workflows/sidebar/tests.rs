use serde_json::{Value, json};

use crate::strict_json;

use super::*;

const CHAT_A: &str = "1783725900000123";
const CHAT_B: &str = "1783725900000456";
const RUN_A: &str = "run-0123456789abcdef0123456789abcdef";
const RUN_B: &str = "run-feedfacefeedfacefeedfacefeedface";

fn valid_response() -> Value {
    json!({
        "revision": 7,
        "runs": [
            {
                "runId": RUN_A,
                "name": "Release review",
                "status": "running",
                "origin": {"kind": "manual"},
                "updatedAt": "2026-12-11T00:00:00.000Z",
                "journalVersion": 3,
                "attention": {
                    "running": 1,
                    "awaitingDecision": 2,
                    "failed": 0,
                    "unknown": 0,
                    "budgetLimited": 0
                },
                "hasUnresolvedAttempts": true,
                "links": [{
                    "operationId": "run/run-a/1",
                    "attempt": 2,
                    "chatId": CHAT_A,
                    "attemptCount": 3
                }],
                "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
                "linksTruncated": false
            },
            {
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
                "attention": {
                    "running": 0,
                    "awaitingDecision": 0,
                    "failed": 1,
                    "unknown": 1,
                    "budgetLimited": 1
                },
                "hasUnresolvedAttempts": false,
                "links": [],
                "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
                "linksTruncated": true
            }
        ],
        "orders":{"pinned":[],"normal":[],"archived":[]},
        "hasMoreTerminal": true
    })
}

fn rejects(case: &str, body: &Value) {
    assert!(
        serde_json::from_value::<WorkflowSidebarResponse>(body.clone()).is_err(),
        "{case} was accepted by value decoding"
    );
    assert!(
        strict_json::decode::<WorkflowSidebarResponse>(body).is_err(),
        "{case} was accepted by strict decoding"
    );
}

#[test]
fn sidebar_response_round_trips_through_value_text_and_strict_decoding() {
    let body = valid_response();
    let response: WorkflowSidebarResponse = serde_json::from_value(body.clone()).unwrap();
    assert!(response.validate());
    assert_eq!(serde_json::to_value(&response).unwrap(), body);
    let text = serde_json::to_string(&response).unwrap();
    let decoded: WorkflowSidebarResponse = garcon_js::json::from_str(&text).unwrap();
    assert_eq!(decoded, response);
    let strict: WorkflowSidebarResponse = strict_json::decode(&body).unwrap();
    assert_eq!(strict, response);
    assert_eq!(
        strict.runs[1].definition_id.as_deref(),
        Some("release-check")
    );
    assert_eq!(strict.runs[0].definition_id, None);
    assert!(strict.runs[1].links.is_empty());
    assert!(!strict.runs[1].has_unresolved_attempts);
}

#[test]
fn sidebar_serialization_keeps_field_order_and_omits_absent_definition_id() {
    let body = valid_response();
    let mut without_definition = body.clone();
    without_definition["runs"] = json!([body["runs"][0].clone()]);
    let response: WorkflowSidebarResponse = serde_json::from_value(without_definition).unwrap();
    assert_eq!(
        serde_json::to_string(&response).unwrap(),
        concat!(
            r#"{"revision":7,"runs":[{"runId":"run-0123456789abcdef0123456789abcdef","#,
            r#""name":"Release review","status":"running","origin":{"kind":"manual"},"#,
            r#""updatedAt":"2026-12-11T00:00:00.000Z","journalVersion":3,"#,
            r#""attention":{"running":1,"awaitingDecision":2,"failed":0,"unknown":0,"#,
            r#""budgetLimited":0},"hasUnresolvedAttempts":true,"links":[{"operationId":"run/run-a/1","#,
            r#""attempt":2,"chatId":"1783725900000123","attemptCount":3}],"linksTruncated":false,"childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":""}],"#,
            r#""orders":{"pinned":[],"normal":[],"archived":[]},"hasMoreTerminal":true}"#
        )
    );
    let mut with_definition = body;
    let scheduled = with_definition["runs"][1].clone();
    with_definition["runs"] = json!([scheduled]);
    let response: WorkflowSidebarResponse = serde_json::from_value(with_definition).unwrap();
    assert_eq!(
        serde_json::to_string(&response).unwrap(),
        concat!(
            r#"{"revision":7,"runs":[{"runId":"run-feedfacefeedfacefeedfacefeedface","#,
            r#""name":"Scheduled check","status":"needs-attention","origin":{"kind":"schedule","#,
            r#""scheduleId":"schedule-a","slotUtc":"2026-12-11T00:00:00.000Z"},"definitionId":"release-check","#,
            r#""updatedAt":"2026-12-10T23:59:59.999Z","journalVersion":0,"#,
            r#""attention":{"running":0,"awaitingDecision":0,"failed":1,"unknown":1,"budgetLimited":1},"#,
            r#""hasUnresolvedAttempts":false,"links":[],"linksTruncated":true,"childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":""}],"orders":{"pinned":[],"normal":[],"archived":[]},"hasMoreTerminal":true}"#
        )
    );
}

#[test]
fn rejects_invalid_revisions_journal_versions_and_attention_counts() {
    let body = valid_response();
    for invalid in [
        json!(-1),
        json!(1.5),
        json!("3"),
        json!(9_007_199_254_740_992_u64),
        Value::Null,
        json!(true),
    ] {
        let mut top = body.clone();
        top["revision"] = invalid.clone();
        rejects("revision", &top);
        let mut run = body.clone();
        run["runs"][0]["journalVersion"] = invalid.clone();
        rejects("journalVersion", &run);
        for field in [
            "running",
            "awaitingDecision",
            "failed",
            "unknown",
            "budgetLimited",
        ] {
            let mut attention = body.clone();
            attention["runs"][0]["attention"][field] = invalid.clone();
            rejects(field, &attention);
        }
    }
    for invalid in [json!(-1), json!(1.5), json!("0"), json!(4_294_967_296_u64)] {
        for field in [
            "running",
            "awaitingDecision",
            "failed",
            "unknown",
            "budgetLimited",
        ] {
            let mut attention = body.clone();
            attention["runs"][0]["attention"][field] = invalid.clone();
            rejects(field, &attention);
        }
    }
    for field in [
        "running",
        "awaitingDecision",
        "failed",
        "unknown",
        "budgetLimited",
    ] {
        let mut missing = body.clone();
        missing["runs"][0]["attention"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        rejects("missing attention count", &missing);
    }
    let mut extra = body;
    extra["runs"][0]["attention"]["pending"] = json!(0);
    rejects("extra attention count", &extra);
}

#[test]
fn rejects_missing_or_non_boolean_unresolved_attempt_flags() {
    let body = valid_response();
    for index in [0, 1] {
        for invalid in [Value::Null, json!(0), json!("false"), json!([]), json!({})] {
            let mut response = body.clone();
            response["runs"][index]["hasUnresolvedAttempts"] = invalid;
            rejects("hasUnresolvedAttempts", &response);
        }
        let mut missing = body.clone();
        missing["runs"][index]
            .as_object_mut()
            .unwrap()
            .remove("hasUnresolvedAttempts");
        rejects("missing hasUnresolvedAttempts", &missing);
    }
    for invalid in [Value::Null, json!(0), json!("true")] {
        let mut response = body.clone();
        response["hasMoreTerminal"] = invalid;
        rejects("hasMoreTerminal", &response);
    }
    let mut missing = body;
    missing.as_object_mut().unwrap().remove("hasMoreTerminal");
    rejects("missing hasMoreTerminal", &missing);
}

#[test]
fn sidebar_link_activity_is_explicit_and_omitted_when_inactive() {
    let mut body = valid_response();
    let inactive = body.clone();
    for active in [true, false] {
        body["runs"][0]["links"][0]["active"] = json!(active);
        let response: WorkflowSidebarResponse = strict_json::decode(&body).unwrap();
        assert_eq!(response.runs[0].links[0].active, active);
        let expected = if active { &body } else { &inactive };
        assert_eq!(&serde_json::to_value(&response).unwrap(), expected);
    }
}

#[test]
fn rejects_invalid_attempt_links() {
    let body = valid_response();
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
        let mut response = body.clone();
        response["runs"][0]["links"][0][field] = invalid.clone();
        rejects(field, &response);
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
        let mut response = body.clone();
        response["runs"][0]["links"][0]["chatId"] = chat_id;
        rejects("chatId", &response);
    }
    for field in ["operationId", "attempt", "chatId", "attemptCount"] {
        let mut missing = body.clone();
        missing["runs"][0]["links"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        rejects("missing link field", &missing);
    }
    let mut extra = body;
    extra["runs"][0]["links"][0]["sequence"] = json!(1);
    rejects("extra link field", &extra);
}

#[test]
fn rejects_non_canonical_or_malformed_updated_timestamps() {
    let body = valid_response();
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
        let mut response = body.clone();
        response["runs"][0]["updatedAt"] = updated_at;
        rejects("updatedAt", &response);
    }
    let mut valid = body;
    valid["runs"][0]["updatedAt"] = json!("2026-12-11T00:00:00.000Z");
    assert!(serde_json::from_value::<WorkflowSidebarResponse>(valid.clone()).is_ok());
    assert!(strict_json::decode::<WorkflowSidebarResponse>(&valid).is_ok());
}

#[test]
fn rejects_unknown_missing_and_malformed_run_fields() {
    let body = valid_response();
    let mut extra = body.clone();
    extra["runs"][0]["bundleDigest"] = json!("sha256:private");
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
        missing["runs"][0].as_object_mut().unwrap().remove(field);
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
        let mut response = body.clone();
        response["runs"][0][field] = invalid;
        rejects(field, &response);
    }
    let mut top_extra = body.clone();
    top_extra["journalVersion"] = json!(3);
    rejects("extra response field", &top_extra);
    for field in ["revision", "runs", "hasMoreTerminal"] {
        let mut missing = body.clone();
        missing.as_object_mut().unwrap().remove(field);
        rejects("missing response field", &missing);
    }
}

#[test]
fn rejects_duplicate_run_chat_and_attempt_identities() {
    let body = valid_response();
    let mut duplicate_run = body.clone();
    let duplicate = duplicate_run["runs"][0].clone();
    duplicate_run["runs"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    rejects("duplicate runId", &duplicate_run);

    let mut duplicate_chat = body.clone();
    duplicate_chat["runs"][0]["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 1, "chatId": CHAT_A, "attemptCount": 1},
        {"operationId": "run/run-b/2", "attempt": 1, "chatId": CHAT_A, "attemptCount": 1}
    ]);
    rejects("duplicate chatId", &duplicate_chat);

    let mut duplicate_attempt = body.clone();
    duplicate_attempt["runs"][0]["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_A, "attemptCount": 2},
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_B, "attemptCount": 2}
    ]);
    rejects("duplicate operation attempt", &duplicate_attempt);

    let mut distinct = body.clone();
    distinct["runs"][0]["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 1, "chatId": CHAT_A, "attemptCount": 2},
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_B, "attemptCount": 2}
    ]);
    distinct["runs"][1]["links"] = json!([
        {"operationId": "run/run-a/1", "attempt": 2, "chatId": CHAT_A, "attemptCount": 1}
    ]);
    assert!(serde_json::from_value::<WorkflowSidebarResponse>(distinct.clone()).is_ok());
    assert!(strict_json::decode::<WorkflowSidebarResponse>(&distinct).is_ok());
}

#[test]
fn origin_round_trips_and_rejects_malformed_shapes() {
    for origin in [
        json!({"kind": "manual"}),
        json!({"kind": "schedule", "scheduleId": "schedule-a", "slotUtc": "2026-12-11T00:00:00.000Z"}),
    ] {
        let typed: WorkflowRunOrigin = serde_json::from_value(origin.clone()).unwrap();
        assert_eq!(serde_json::to_value(&typed).unwrap(), origin);
        let strict: WorkflowRunOrigin = strict_json::decode(&origin).unwrap();
        assert_eq!(strict, typed);
    }
    for invalid in [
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
    let body = valid_response();
    let response: WorkflowSidebarResponse = serde_json::from_value(body.clone()).unwrap();
    assert!(response.validate());
    assert!(serde_json::to_value(&response).is_ok());
    assert!(garcon_js::json::to_vec(&response).is_ok());

    let mut invalid = Vec::new();
    let mut duplicate_run = response.clone();
    duplicate_run.runs.push(response.runs[0].clone());
    invalid.push(duplicate_run);

    let mut bad_timestamp = response.clone();
    bad_timestamp.runs[0].updated_at = "2026-12-11T00:00:00Z".to_owned();
    invalid.push(bad_timestamp);

    let mut duplicate_chat = response.clone();
    duplicate_chat.runs[0].links.push(SidebarAttemptLink {
        operation_id: "run/run-b/1".to_owned(),
        attempt: 1,
        chat_id: CHAT_A.to_owned(),
        attempt_count: 1,
        active: false,
    });
    invalid.push(duplicate_chat);

    let mut duplicate_attempt = response.clone();
    duplicate_attempt.runs[0].links.push(SidebarAttemptLink {
        operation_id: "run/run-a/1".to_owned(),
        attempt: 2,
        chat_id: CHAT_B.to_owned(),
        attempt_count: 1,
        active: false,
    });
    invalid.push(duplicate_attempt);

    for (field, link) in [
        (
            "attempt",
            SidebarAttemptLink {
                operation_id: "run/run-b/1".to_owned(),
                attempt: 0,
                chat_id: CHAT_B.to_owned(),
                attempt_count: 1,
                active: false,
            },
        ),
        (
            "attemptCount",
            SidebarAttemptLink {
                operation_id: "run/run-b/1".to_owned(),
                attempt: 1,
                chat_id: CHAT_B.to_owned(),
                attempt_count: 0,
                active: false,
            },
        ),
        (
            "chatId",
            SidebarAttemptLink {
                operation_id: "run/run-b/1".to_owned(),
                attempt: 1,
                chat_id: "invalid".to_owned(),
                attempt_count: 1,
                active: false,
            },
        ),
    ] {
        let mut candidate = response.clone();
        candidate.runs[0].links = vec![link];
        assert!(!candidate.validate(), "{field}");
        assert!(serde_json::to_string(&candidate).is_err(), "{field}");
        assert!(garcon_js::json::to_vec(&candidate).is_err(), "{field}");
    }

    let mut too_many_links = response.clone();
    too_many_links.runs[0].links = (0..33_usize)
        .map(|index| SidebarAttemptLink {
            operation_id: format!("run/run-a/{index}"),
            attempt: 1,
            chat_id: format!("{:016}", 1_700_000_000_000_000_u64 + index as u64),
            attempt_count: 1,
            active: false,
        })
        .collect();
    invalid.push(too_many_links);

    let mut too_many_total_links = response.clone();
    too_many_total_links.runs = (0..33_usize)
        .map(|run_index| WorkflowSidebarRun {
            project_path: Default::default(),
            executor_id: Default::default(),
            is_pinned: Default::default(),
            is_archived: Default::default(),
            child_chat_ids: Default::default(),
            run_id: format!("run-{run_index}"),
            links: (0..32_usize)
                .map(|link_index| SidebarAttemptLink {
                    operation_id: format!("run/run-{run_index}/{link_index}"),
                    attempt: 1,
                    chat_id: format!("{:016}", 1_700_000_000_000_000_u64 + link_index as u64),
                    attempt_count: 1,
                    active: false,
                })
                .collect(),
            ..response.runs[0].clone()
        })
        .collect();
    invalid.push(too_many_total_links);

    for candidate in invalid {
        assert!(!candidate.validate());
        assert!(serde_json::to_string(&candidate).is_err());
        assert!(garcon_js::json::to_vec(&candidate).is_err());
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
        "attention": {
            "running": 0,
            "awaitingDecision": 0,
            "failed": 0,
            "unknown": 0,
            "budgetLimited": 0
        },
        "hasUnresolvedAttempts": false,
        "links": links,
        "childChatIds":[],"ownedChatIds":[],"isPinned":false,"isArchived":false,"executorId":"","projectPath":"",
        "linksTruncated": false
    })
}

#[test]
fn enforces_sidebar_link_caps() {
    let at_run_limit = json!({
        "revision": 1,
        "runs": [capped_run_json("run-a", links_json(32, 0))],
        "orders":{"pinned":[],"normal":[],"archived":[]},
        "hasMoreTerminal": false
    });
    assert!(serde_json::from_value::<WorkflowSidebarResponse>(at_run_limit.clone()).is_ok());
    let response: WorkflowSidebarResponse = strict_json::decode(&at_run_limit).unwrap();
    assert!(response.validate());

    let over_run_limit = json!({
        "revision": 1,
        "runs": [capped_run_json("run-a", links_json(33, 0))],
        "orders":{"pinned":[],"normal":[],"archived":[]},
        "hasMoreTerminal": false
    });
    rejects("33 run links", &over_run_limit);

    let runs_at_limit: Vec<Value> = (0..32_usize)
        .map(|run_index| {
            capped_run_json(&format!("run-{run_index}"), links_json(32, run_index * 32))
        })
        .collect();
    let at_total_limit = json!({
        "revision": 1,
        "runs": runs_at_limit,
        "orders":{"pinned":[],"normal":[],"archived":[]},
        "hasMoreTerminal": false
    });
    let response: WorkflowSidebarResponse = strict_json::decode(&at_total_limit).unwrap();
    assert!(response.validate());
    assert_eq!(
        response
            .runs
            .iter()
            .map(|run| run.links.len())
            .sum::<usize>(),
        1024
    );
    assert!(serde_json::from_value::<WorkflowSidebarResponse>(at_total_limit.clone()).is_ok());

    let mut over_total_limit = at_total_limit;
    over_total_limit["runs"]
        .as_array_mut()
        .unwrap()
        .push(capped_run_json("run-extra", links_json(1, 0)));
    rejects("1025 response links", &over_total_limit);
}

#[test]
fn sidebar_membership_and_detached_owned_chats_round_trip() {
    let mut body = valid_response();
    body["runs"][0]["runId"] = json!("1783725900001111");
    body["runs"][1]["runId"] = json!("1783725900002222");
    body["runIds"] = json!(["1783725900001111", "1783725900002222", "1783725900003333"]);
    body["runs"][0]["ownedChatIds"] = json!([CHAT_A, CHAT_B]);
    for direct in [json!([CHAT_A]), json!([])] {
        body["runs"][0]["childChatIds"] = direct;
        let response: WorkflowSidebarResponse = strict_json::decode(&body).unwrap();
        assert_eq!(serde_json::to_value(&response).unwrap(), body);
        assert_eq!(response.runs[0].owned_chat_ids.len(), 2);
    }
    for invalid in [Value::Null, json!(["invalid"]), json!([CHAT_A, CHAT_A])] {
        let mut bad = body.clone();
        bad["runIds"] = invalid.clone();
        rejects("invalid runIds", &bad);
        for field in ["childChatIds", "ownedChatIds"] {
            let mut bad = body.clone();
            bad["runs"][0][field] = invalid.clone();
            rejects(field, &bad);
        }
    }
    body["runs"][0]["childChatIds"] = json!([CHAT_B]);
    body["runs"][0]["ownedChatIds"] = json!([CHAT_A]);
    rejects("unowned direct chat", &body);
}
