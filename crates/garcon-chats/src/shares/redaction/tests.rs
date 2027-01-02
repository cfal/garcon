use garcon_stores::shares::{ShareIndexEntry, ShareSnapshotHeader};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::shares::render;
use serde_json::json;

const AT: &str = "2026-01-01T00:00:00.000Z";
const THREAD_A: &str = "11111111-1111-4111-8111-111111111111";
const THREAD_B: &str = "22222222-2222-4222-8222-222222222222";
const THREAD_INTERNAL: &str = "33333333-3333-4333-8333-333333333333";

fn header(messages: &[Value]) -> ShareSnapshotHeader {
    ShareSnapshotHeader {
        entry: ShareIndexEntry {
            share_token: "synthetic-share".into(),
            chat_id: "chat".into(),
            title: "Synthetic".into(),
            agent_id: "codex".into(),
            model: "synthetic-model".into(),
            project_path: "/synthetic".into(),
            shared_at: AT.into(),
        },
        origin: None,
        message_count: messages.len() as u64,
        frozen_message_count: None,
    }
}

fn shared(messages: Vec<Value>) -> (Vec<Value>, String) {
    let share = render(header(&messages), messages, &CancellationToken::new(), true).unwrap();
    let snapshot = std::str::from_utf8(&share.snapshot).unwrap();
    let rows = snapshot
        .split('\n')
        .skip(1)
        .map(|row| garcon_js::json::from_str(row).unwrap())
        .collect();
    (rows, String::from_utf8(share.text).unwrap())
}

fn whole_output(rows: &[Value], text: &str) -> String {
    format!(
        "{}\n{text}",
        garcon_js::json::stringify(&Value::Array(rows.to_vec()))
    )
}

fn answered(answers: Value) -> Value {
    json!({"type":"ask-user-question-response","outcome":"answered","answers":answers})
}

fn withheld(id: &str) -> Value {
    json!({"questionId": id, "selectedOptionIds":[], "text":ANSWER_WITHHELD})
}

fn codex_questions() -> Value {
    json!([
        {"id":"mode","prompt":"Which mode?","options":[
            {"id":"option-0","label":"Fast","description":"Quick path"},
            {"id":"option-1","label":"Careful","description":"Detailed path"}],
         "header":"Mode","allowFreeText":true,"allowNotes":true,"isSecret":false},
        {"id":"token","prompt":"Access token?","options":[],"allowFreeText":true,"allowNotes":true,"isSecret":true}
    ])
}

fn codex_public_answers() -> Value {
    answered(json!([
        {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
        withheld("token")
    ]))
}

fn older_public_answers() -> Value {
    answered(json!([
        {"questionId":"mode","selectedOptionIds":["option-1"],"text":" Only tests\n "},
        withheld("token")
    ]))
}

fn codex_live_question(token: &str) -> Vec<Value> {
    vec![
        json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":"occurrence-1",
            "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"item-1",
                "questions":codex_questions()}}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"occurrence-1","allowed":true,
            "questionResponse":answered(json!([
                {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
                {"questionId":"token","selectedOptionIds":[],"text":token}]))}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"item-1","isError":false,
            "content":{"answers":{
                "mode":{"answers":["Careful","user_note: PUBLIC_NOTE"]},
                "token":{"answers":[token]}}}}),
    ]
}

fn codex_older_question(token: &str) -> Vec<Value> {
    vec![
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"call-1",
            "questions":codex_questions()}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-1","isError":false,"content":{
            "answers":{
                "mode":{"answers":["Careful","user_note:  Only tests\n "]},
                "token":{"answers":[token]}},
            "toolUseResult":{
                "answers":{"mode":["Careful"],"token":[token]},
                "textAnswers":{"mode":" Only tests\n "}}}}),
    ]
}

#[test]
fn a_secret_answer_is_rebuilt_from_the_known_questions_in_codex_live_rows() {
    let (rows, text) = shared(codex_live_question("SECRET_TOKEN"));
    assert_eq!(rows[1]["questionResponse"], codex_public_answers());
    assert_eq!(rows[2]["content"], codex_public_answers());
    assert!(text.contains("PUBLIC_NOTE"));
    assert!(text.contains("Answer withheld"));
    assert!(!whole_output(&rows, &text).contains("SECRET_TOKEN"));
}

#[test]
fn a_secret_answer_is_rebuilt_from_the_known_questions_in_older_codex_rows() {
    let (rows, text) = shared(codex_older_question("SECRET_TOKEN"));
    assert_eq!(rows[1]["content"], older_public_answers());
    assert!(text.contains("Only tests"));
    assert!(text.contains("Answer withheld"));
    assert!(!whole_output(&rows, &text).contains("SECRET_TOKEN"));
}

#[test]
fn a_marker_in_every_field_of_a_secret_answer_stays_out_of_the_whole_output() {
    let marker = "MARKER_5f1c0d9e";
    let mut messages = codex_older_question(marker);
    let content = messages.last_mut().unwrap()["content"]
        .as_object_mut()
        .unwrap();
    for field in ["raw", "content", "textAnswers", "unexpected"] {
        content.insert(field.into(), json!(format!("{field} {marker}")));
    }
    content.insert("items".into(), json!([{"text": marker}]));
    content.insert("rawOutput".into(), json!({"output": marker}));
    content["toolUseResult"]["unexpected"] = json!(marker);
    messages.push(json!({"type":"permission-resolved","timestamp":AT,
        "permissionOccurrenceId":"untracked","allowed":true,
        "questionResponse":answered(json!([
            {"questionId":"token","selectedOptionIds":[marker],"text":marker}]))}));
    let (rows, text) = shared(messages);
    let whole = whole_output(&rows, &text);
    assert!(!whole.contains(marker), "{whole}");
    assert!(whole.contains("Only tests"));
}

#[test]
fn answers_to_questions_that_are_not_marked_secret_stay_as_they_are() {
    let rows = vec![
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"claude-1","title":"Release","questions":[
            {"id":"Which release?","prompt":"Which release?","header":"Release","options":[
                {"id":"Minor","label":"Minor","description":"Patch fixes","preview":"1.2.3"}],
             "allowMultiple":false}]}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"claude-1","isError":false,
            "content":"User has answered your questions: \"Release\"=\"Minor\""}),
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"fx-1","questions":[
            {"id":"question-1","prompt":"Ship?","options":[],"allowMultiple":false,"allowFreeText":true}]}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"fx-1","isError":false,"content":{
            "raw":"[{\"question\":\"Ship?\",\"answer\":\"PUBLIC_FX\"}]",
            "toolUseResult":{"answers":{"question-1":"PUBLIC_FX"}}}}),
        json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":"opencode-1",
            "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"ope-1","questions":[
                {"id":"question-1","prompt":"Deploy?","options":[{"id":"question-1-option-1","label":"Yes"}],
                 "header":"Deploy","allowMultiple":false}]}}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"opencode-1","allowed":true,
            "questionResponse":answered(json!([
                {"questionId":"question-1","selectedOptionIds":["question-1-option-1"]}]))}),
    ];
    let (public, text) = shared(rows.clone());
    assert_eq!(public, rows);
    assert!(text.contains("PUBLIC_FX"));
    assert!(text.contains("Deploy?: Yes"));
}

#[test]
fn partial_malformed_and_mixed_answers_do_not_switch_the_filter_off() {
    let mut messages = codex_live_question("SECRET_TOKEN");
    messages[1]["questionResponse"] = json!({"type":"ask-user-question-response","outcome":"answered",
        "answers":[{"questionId":"mode","selectedOptionIds":"option-1","text":"PUBLIC_NOTE"}]});
    messages[2]["content"] = json!({"answers":{
        "mode":{"answers":["Careful", 7]},
        "token":{"answers":["SECRET_TOKEN"]},
        "stranger":{"answers":["SECRET_TOKEN"]}}});
    let (rows, text) = shared(messages);
    let without_public_answers = answered(json!([
        {"questionId":"mode","selectedOptionIds":[]},
        withheld("token")
    ]));
    assert_eq!(rows[1]["questionResponse"], without_public_answers);
    assert_eq!(
        rows[2]["content"],
        answered(json!([
            {"questionId":"mode","selectedOptionIds":[]},
            withheld("token"),
            withheld("withheld")
        ]))
    );
    assert!(!whole_output(&rows, &text).contains("SECRET_TOKEN"));

    let mut skipped = codex_live_question("SECRET_TOKEN");
    skipped[1]["questionResponse"] =
        json!({"type":"ask-user-question-response","outcome":"skipped"});
    let (rows, _) = shared(skipped);
    assert_eq!(
        rows[1]["questionResponse"],
        json!({"type":"ask-user-question-response","outcome":"skipped"})
    );
}

#[test]
fn the_old_question_tool_name_and_an_unreadable_answer_are_handled() {
    let mut cursor = codex_older_question("SECRET_CURSOR");
    cursor[0]["type"] = json!("cursor-ask-question-tool-use");
    let (rows, text) = shared(cursor);
    assert_eq!(rows[1]["content"], older_public_answers());
    assert!(!text.contains("SECRET_CURSOR"));

    let mut unreadable = codex_live_question("SECRET_TOKEN");
    unreadable[1]["questionResponse"] = json!({"answers":{"token":"SECRET_TOKEN"}});
    unreadable[2]["content"] = json!("SECRET_TOKEN");
    let (rows, text) = shared(unreadable);
    assert_eq!(
        rows[1]["questionResponse"],
        answered(json!([
            {"questionId":"mode","selectedOptionIds":[]},
            withheld("token")
        ]))
    );
    assert_eq!(rows[2]["content"], rows[1]["questionResponse"]);
    assert!(!text.contains("SECRET_TOKEN"));
}

#[test]
fn empty_ids_are_not_stored_or_looked_up() {
    let mut public = codex_older_question("PUBLIC_TOKEN");
    public[0]["questions"][1]["isSecret"] = json!(false);
    public[0]["toolId"] = json!("");
    public[1]["toolId"] = json!("");
    let (rows, _) = shared(public);
    assert_eq!(rows[1]["content"], answered(json!([withheld("withheld")])));

    let untracked = json!({"type":"tool-result","timestamp":AT,"toolId":"","isError":false,
        "content":answered(json!([
            {"questionId":"token","selectedOptionIds":[],"text":"UNTRACKED_ANSWER"}]))});
    let (rows, text) = shared(vec![untracked]);
    assert_eq!(rows[0]["content"], answered(json!([withheld("withheld")])));
    assert!(!text.contains("UNTRACKED_ANSWER"));
    assert!(!whole_output(&rows, &text).contains("token"));

    let mut unnamed = codex_live_question("SECRET_TOKEN");
    unnamed[0]["requestedTool"]["questions"][1]["id"] = json!("");
    let (rows, text) = shared(unnamed);
    let rebuilt = answered(json!([
        {"questionId":"mode","selectedOptionIds":["option-1"],"text":"PUBLIC_NOTE"},
        withheld("withheld")
    ]));
    assert_eq!(rows[1]["questionResponse"], rebuilt);
    assert_eq!(rows[2]["content"], rebuilt);
    assert!(!whole_output(&rows, &text).contains("SECRET_TOKEN"));
}

#[test]
fn rows_without_optional_fields_render_and_hex_case_is_ignored() {
    let rows = vec![
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1","action":"spawn_agent"}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-2","action":"wait",
            "details":{}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-1"}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-2","isError":true,"content":[]}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-3","action":"send_input",
            "details":{"target":THREAD_A.to_ascii_uppercase()}}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("done: {}", THREAD_A.to_ascii_uppercase())}),
        json!({"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"call-4","questions":[]}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-4","isError":true}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"call-4"}),
    ];
    let (public, text) = shared(rows);
    assert_eq!(public[2]["content"], Value::Null);
    assert_eq!(public[4]["details"]["target"], "Agent 1");
    assert_eq!(public[5]["content"], "done: Agent 1");
    assert!(public[7].get("content").is_none());
    assert!(text.contains("done: Agent 1"));
    assert!(!whole_output(&public, &text).contains(&THREAD_A.to_ascii_uppercase()));
}

#[test]
fn reused_tool_ids_apply_questions_in_transcript_order() {
    let request = |occurrence: &str, id: &str, secret: bool| {
        json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":occurrence,
            "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"shared-tool",
                "questions":[{"id":id,"prompt":format!("Question {id}"),"options":[],"allowFreeText":true,"isSecret":secret}]}})
    };
    let resolved = |occurrence: &str, id: &str, text: &str| {
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":occurrence,"allowed":true,
            "questionResponse":answered(json!([
                {"questionId":id,"selectedOptionIds":[],"text":text}]))})
    };
    let result = |id: &str, text: &str| {
        json!({"type":"tool-result","timestamp":AT,"toolId":"shared-tool","isError":false,
            "content":answered(json!([
                {"questionId":id,"selectedOptionIds":[],"text":text}]))})
    };
    let (rows, text) = shared(vec![
        request("first", "first", false),
        result("first", "FIRST_PUBLIC"),
        request("second", "second", true),
        resolved("first", "first", "FIRST_PUBLIC"),
        resolved("second", "second", "SECOND_SECRET"),
        result("second", "SECOND_SECRET"),
    ]);
    assert_eq!(
        rows[1]["content"],
        answered(json!([
            {"questionId":"first","selectedOptionIds":[],"text":"FIRST_PUBLIC"}
        ]))
    );
    assert_eq!(rows[3]["questionResponse"], rows[1]["content"]);
    assert_eq!(
        rows[4]["questionResponse"],
        answered(json!([withheld("second")]))
    );
    assert_eq!(rows[5]["content"], rows[4]["questionResponse"]);
    assert!(text.contains("FIRST_PUBLIC"));
    assert!(!whole_output(&rows, &text).contains("SECOND_SECRET"));
}

#[test]
fn answer_shapes_without_a_question_row_are_replaced() {
    let tagged = answered(json!([
        {"questionId":"token","selectedOptionIds":[],"text":"SECRET"}
    ]));
    let mut extra = tagged.clone();
    extra["unexpected"] = json!(true);
    for content in [
        json!({"answers":{"token":{"answers":["SECRET"]}}}),
        json!({"toolUseResult":{"answers":{"token":{"answers":["SECRET"]}},"textAnswers":{"token":"SECRET"}}}),
        json!({"textAnswers":{"token":"SECRET"}}),
        json!("  {\"answers\":{\"token\":{\"answers\":[\"SECRET\"]}}}"),
        extra,
    ] {
        let (rows, text) = shared(vec![json!({"type":"tool-result","timestamp":AT,
            "toolId":"","isError":false,"content":content})]);
        assert_eq!(
            rows[0]["content"],
            answered(json!([withheld("withheld")])),
            "{}",
            rows[0]
        );
        assert!(!whole_output(&rows, &text).contains("SECRET"));
    }
}

#[test]
fn an_incomplete_secret_question_is_still_secret() {
    let (rows, text) = shared(vec![
        json!({"type":"permission-request","timestamp":AT,"permissionOccurrenceId":"incomplete",
            "requestedTool":{"type":"ask-user-question-tool-use","timestamp":AT,"toolId":"incomplete-tool",
                "questions":[{"isSecret":true}]}}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"incomplete","allowed":true,
        "questionResponse":answered(json!([
            {"questionId":"token","selectedOptionIds":[],"text":"SECRET"}
        ]))}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"incomplete-tool","isError":false,
            "content":{"answers":{"token":{"answers":["SECRET"]}}}}),
    ]);
    assert_eq!(
        rows[1]["questionResponse"],
        answered(json!([withheld("withheld")]))
    );
    assert_eq!(rows[2]["content"], rows[1]["questionResponse"]);
    assert!(!whole_output(&rows, &text).contains("SECRET"));
}

#[test]
fn a_secret_question_with_the_same_id_as_a_public_one_is_ambiguous() {
    let mut rows = codex_live_question("SECRET_TOKEN");
    rows[0]["requestedTool"]["questions"][1] = json!({"id":"mode","isSecret":true});
    rows[1]["questionResponse"]["answers"][0]["text"] = json!("SECRET_TOKEN");
    rows[2]["content"]["answers"]["mode"] = json!({"answers":["SECRET_TOKEN"]});
    let (rows, text) = shared(rows);
    assert!(!whole_output(&rows, &text).contains("SECRET_TOKEN"));
    assert!(text.contains("Answer withheld"));
}

#[test]
fn upgraded_titles_use_the_labels_of_the_shared_rows() -> Result<(), Box<dyn std::error::Error>> {
    let messages = codex_live_agents();
    let mut header = header(&messages);
    header.entry.title = format!("Review {THREAD_B}");
    let bytes = garcon_stores::shares::encode_share_snapshot(&header, &messages)?;
    let upgraded = crate::shares::upgrade_share(
        &header.entry.share_token,
        garcon_stores::shares::ShareSnapshotFormat::Lines,
        &bytes,
        &CancellationToken::new(),
    )
    .map_err(|error| format!("{error:?}"))?
    .ok_or("missing share")?;
    assert_eq!(upgraded.header.entry.title, "Review Agent 2");
    assert!(!std::str::from_utf8(&upgraded.snapshot)?.contains(THREAD_B));
    assert!(std::str::from_utf8(&upgraded.text)?.starts_with("Title: Review Agent 2\n"));
    Ok(())
}

#[test]
fn nested_status_maps_teach_thread_ids_in_objects_and_strings() {
    for content in [
        json!({"status":{(THREAD_B):{"completed":"done"}}}),
        json!(format!("  {{\"status\":{{\"{THREAD_B}\":\"running\"}}}}")),
        json!({"agentStates":{(THREAD_B):"running"}}),
        json!({"agentsStates":{(THREAD_B):{"status":"completed"}}}),
    ] {
        let (rows, text) = shared(vec![
            json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1","action":"send_input",
                "details":{"target":THREAD_A}}),
            json!({"type":"tool-result","timestamp":AT,"toolId":"call-1","isError":false,
                "content":content}),
            json!({"type":"assistant-message","timestamp":AT,"content":format!("finished {THREAD_B}")}),
        ]);
        assert_eq!(rows[2]["content"], "finished Agent 2");
        assert!(!whole_output(&rows, &text).contains(THREAD_B));
    }
}

#[test]
fn a_note_matching_an_option_is_text_not_another_selection() {
    let mut messages = codex_older_question("SECRET_TOKEN");
    messages[1]["content"]["toolUseResult"]["textAnswers"]["mode"] = json!("Careful");
    let (rows, text) = shared(messages);
    assert_eq!(
        rows[1]["content"],
        answered(json!([
            {"questionId":"mode","selectedOptionIds":["option-1"],"text":"Careful"},
            withheld("token")
        ]))
    );
    assert!(text.contains("Careful"));
}

#[test]
fn overlapping_thread_ids_do_not_panic_or_slice_backwards() {
    let (rows, text) = shared(vec![
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1","action":"send_input",
            "details":{"target":THREAD_A}}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("{THREAD_A}{}", &THREAD_A[1..])}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("{THREAD_A}-1111-4111-8111-111111111111")}),
    ]);
    assert_eq!(rows[1]["content"], format!("Agent 1{}", &THREAD_A[1..]));
    assert_eq!(rows[2]["content"], "Agent 1-1111-4111-8111-111111111111");
    assert!(text.contains("Agent 1"));
}

#[test]
fn empty_answers_get_a_placeholder_and_null_other_responses_stay_null() {
    let (rows, text) = shared(vec![
        json!({"type":"tool-result","timestamp":AT,"toolId":"","isError":false,
            "content":answered(json!([]))}),
        json!({"type":"permission-resolved","timestamp":AT,"permissionOccurrenceId":"other",
            "allowed":true,"questionResponse":null}),
    ]);
    assert_eq!(rows[0]["content"], answered(json!([withheld("withheld")])));
    assert!(rows[1]["questionResponse"].is_null());
    assert!(text.contains("withheld: Answer withheld"));
    assert!(!text.contains("Answers:\n\n"));
}

fn codex_live_agents() -> Vec<Value> {
    vec![
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1","action":"send_input",
            "details":{"target":THREAD_A,"message":"Inspect",
                "agentStates":{(THREAD_A):{"status":"running"}},
                "threadId":THREAD_B,"sourceFingerprint":"codex-subagent:private-fingerprint"}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-1","isError":false,
            "content":{(THREAD_A):{"status":"completed","message":"Done"}}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-2","action":"wait_agent",
            "details":{"targets":[THREAD_A,THREAD_B],
                "agentStates":{(THREAD_A):{"status":"completed"},(THREAD_B):{"status":"errored","message":"Failed"}},
                "threadId":THREAD_B,"sourceFingerprint":"codex-subagent:private-fingerprint"}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-2","isError":false,
            "content":{(THREAD_A):{"status":"completed"},(THREAD_B):{"status":"errored","message":"Failed"}}}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("Agent {THREAD_A} finished; {THREAD_B} failed.")}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-9","isError":false,
            "content":format!("{{\"agent_id\":\"{THREAD_A}\",\"nickname\":\"reviewer\"}}")}),
    ]
}

#[test]
fn codex_thread_ids_become_share_local_labels_in_live_rows() {
    let (rows, text) = shared(codex_live_agents());
    assert_eq!(rows[0]["details"]["target"], "Agent 1");
    assert_eq!(
        rows[0]["details"]["agentStates"]["Agent 1"]["status"],
        "running"
    );
    assert!(rows[0]["details"].get("threadId").is_none());
    assert!(rows[0]["details"].get("sourceFingerprint").is_none());
    assert_eq!(rows[1]["content"]["Agent 1"]["message"], "Done");
    assert_eq!(rows[2]["details"]["targets"], json!(["Agent 1", "Agent 2"]));
    assert_eq!(rows[3]["content"]["Agent 2"]["status"], "errored");
    assert_eq!(
        rows[4]["content"],
        "Agent Agent 1 finished; Agent 2 failed."
    );
    assert_eq!(
        rows[5]["content"],
        "{\"agent_id\":\"Agent 1\",\"nickname\":\"reviewer\"}"
    );
    for forbidden in [THREAD_A, THREAD_B, "private-fingerprint"] {
        assert!(
            !whole_output(&rows, &text).contains(forbidden),
            "{forbidden}"
        );
    }
    assert!(text.contains("Targets: Agent 1, Agent 2"));
    assert!(text.contains("- Agent 1: running"));
}

#[test]
fn an_internal_thread_id_is_labelled_last_but_still_replaced_in_text() {
    let rows = vec![
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1","action":"send_input",
            "details":{"target":THREAD_A,"threadId":THREAD_INTERNAL}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-2","action":"wait_agent",
            "details":{"targets":[THREAD_B]}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-2","isError":true,
            "content":format!("thread {THREAD_INTERNAL} blocked waiting for {THREAD_B}")}),
        json!({"type":"assistant-message","timestamp":AT,
            "content":format!("Earlier text already named {THREAD_INTERNAL}.")}),
    ];
    let (public, text) = shared(rows);
    assert_eq!(public[0]["details"]["target"], "Agent 1");
    assert!(public[0]["details"].get("threadId").is_none());
    assert_eq!(public[1]["details"]["targets"], json!(["Agent 2"]));
    assert_eq!(
        public[2]["content"],
        "thread Agent 3 blocked waiting for Agent 2"
    );
    assert_eq!(public[3]["content"], "Earlier text already named Agent 3.");
    for forbidden in [THREAD_A, THREAD_B, THREAD_INTERNAL] {
        assert!(
            !whole_output(&public, &text).contains(forbidden),
            "{forbidden}"
        );
    }
}

#[test]
fn codex_thread_ids_in_older_transcript_results_and_names_are_handled() {
    let rows = vec![
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1","action":"spawn_agent",
            "details":{"message":"inspect this repo","forkContext":true}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-1","isError":false,
            "content":{"agent_id":THREAD_A,"nickname":"reviewer"}}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"activity-1","action":"agent_status",
            "details":{"target":THREAD_A,"threadId":"worker-thread-1",
                "agentStates":{(THREAD_A):{"status":"running"},"/root/reviewer":{"status":"running"}},
                "lifecycleSource":"structured"}}),
        json!({"type":"tool-result","timestamp":AT,"toolId":"call-2","isError":true,
            "content":format!("agent {THREAD_B} not found")}),
        json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-3","action":"wait_agent",
            "details":{"targets":[THREAD_B],"agentStates":{}}}),
        json!({"type":"user-message","timestamp":AT,
            "content":format!("<subagent_notification>{{\"agent_id\":\"{THREAD_A}\",\"status\":\"completed\"}}</subagent_notification>")}),
    ];
    let (public, text) = shared(rows);
    assert_eq!(
        public[1]["content"],
        json!({"agent_id":"Agent 1","nickname":"reviewer"})
    );
    assert_eq!(public[2]["details"]["target"], "Agent 1");
    assert!(public[2]["details"].get("threadId").is_none());
    assert_eq!(
        public[2]["details"]["agentStates"]["Agent 1"]["status"],
        "running"
    );
    assert_eq!(
        public[2]["details"]["agentStates"]["/root/reviewer"]["status"],
        "running"
    );
    assert_eq!(public[3]["content"], "agent Agent 2 not found");
    assert_eq!(public[4]["details"]["targets"], json!(["Agent 2"]));
    assert_eq!(
        public[5]["content"],
        "<subagent_notification>{\"agent_id\":\"Agent 1\",\"status\":\"completed\"}</subagent_notification>"
    );
    for forbidden in [THREAD_A, THREAD_B] {
        assert!(
            !whole_output(&public, &text).contains(forbidden),
            "{forbidden}"
        );
    }
}

#[test]
fn a_codex_tool_inside_a_permission_request_loses_its_thread_internals() {
    let nested = json!({"type":"codex-subagent-tool-use","timestamp":AT,"toolId":"call-1",
        "action":"send_input","details":{"target":THREAD_A,"threadId":THREAD_B,
            "sourceFingerprint":"codex-subagent:private-fingerprint"}});
    let (rows, text) = shared(vec![json!({"type":"permission-request","timestamp":AT,
        "permissionOccurrenceId":"occurrence-1","requestedTool":nested})]);
    assert_eq!(rows[0]["requestedTool"]["details"]["target"], "Agent 1");
    assert!(
        rows[0]["requestedTool"]["details"]
            .get("threadId")
            .is_none()
    );
    assert!(
        rows[0]["requestedTool"]["details"]
            .get("sourceFingerprint")
            .is_none()
    );
    assert!(!text.contains("private-fingerprint"));
}

#[test]
fn withholding_redacts_presented_script_evidence() {
    let tool = withhold_execution_context(json!({
        "type": "garcon-script-tool-use",
        "timestamp": "2026-11-28T09:00:00.000Z",
        "toolId": "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae",
        "source": {"code": "return private_value"},
        "kind": "ordinary"
    }));
    assert_eq!(tool["source"], json!({"unavailable":"redacted"}));
    let result = withhold_execution_context(json!({
        "type": "tool-result",
        "timestamp": "2026-11-28T09:00:00.000Z",
        "toolId": "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae",
        "content": {
            "type": "garcon-script-result",
            "requestViewId": "41a9eae5-d032-4acd-97d9-411408afc8ae",
            "requestOrdinal": 2,
            "status": "error",
            "returnKind": "silent",
            "effectCount": 1,
            "effects": [{"kind":"workspace","operation":"add_row","callIndex":0,"status":"accepted"}],
            "message": "private error",
            "code": "SYNTAX",
            "denialCause": "executor-limit",
            "executorId": "remote-1"
        },
        "isError": true
    }));
    for field in ["executorId", "message", "effects"] {
        assert!(result["content"].get(field).is_none());
    }
    assert_eq!(result["content"]["code"], "SYNTAX");
    let permission = withhold_execution_context(json!({
        "type": "permission-request",
        "timestamp": "2026-11-28T09:00:00.000Z",
        "permissionOccurrenceId": "occurrence",
        "requestedTool": {
            "type": "garcon-script-tool-use",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "toolId": "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae",
            "source": {"code": "return private_value"},
            "kind": "ordinary"
        }
    }));
    assert_eq!(
        permission["requestedTool"]["source"],
        json!({"unavailable":"redacted"})
    );
    let ordinary = withhold_execution_context(json!({
        "type": "transcript-notice",
        "timestamp": "t",
        "content": "kept"
    }));
    assert_eq!(ordinary["content"], "kept");
}

#[test]
fn withholding_removes_executor_ids_from_agent_switches() {
    let message = withhold_execution_context(json!({
        "type": "agent-switch",
        "timestamp": "2026-11-28T09:00:00.000Z",
        "fromAgentId": "claude",
        "toAgentId": "codex",
        "fromModel": "model-a",
        "toModel": "model-b",
        "fromExecutorId": "11111111-1111-4111-8111-111111111111",
        "toExecutorId": "22222222-2222-4222-8222-222222222222"
    }));
    assert_eq!(
        message,
        json!({
            "type": "agent-switch",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "fromAgentId": "claude",
            "toAgentId": "codex",
            "fromModel": "model-a",
            "toModel": "model-b"
        })
    );
}

#[test]
fn withholding_removes_executor_assignees_from_ticket_notices() {
    let executor = "11111111-1111-4111-8111-111111111111";
    let message = withhold_execution_context(json!({
        "type": "transcript-notice",
        "timestamp": "2026-11-28T09:00:00.000Z",
        "content": format!("Listed tickets with filters project \"Synthetic\", assignee \"executor {executor}\""),
        "detail": {
            "type": "ticket-command-outcome",
            "command": "list",
            "context": {"filters": {
                "project": "Synthetic",
                "assignee": {"kind": "executor", "executorId": executor}
            }},
            "requestViewId": "33333333-3333-4333-8333-333333333333",
            "requestOrdinal": 1,
            "status": "ok"
        }
    }));
    assert_eq!(
        message["content"],
        "Listed tickets with filters project \"Synthetic\""
    );
    assert_eq!(
        message["detail"]["context"]["filters"]["project"],
        "Synthetic"
    );
    assert!(
        message["detail"]["context"]["filters"]
            .get("assignee")
            .is_none()
    );
    assert!(!garcon_js::json::stringify(&message).contains(executor));
}

#[test]
fn withholding_drops_opaque_tool_arguments_but_keeps_names_and_reasons() {
    for (kind, argument) in [
        ("mcp-tool-use", "input"),
        ("external-tool-use", "input"),
        ("request-permissions-tool-use", "permissions"),
    ] {
        let tool = json!({
            "type": kind,
            "timestamp": "2026-11-28T09:00:00.000Z",
            "toolId": "tool",
            "server": "fixture",
            "tool": "inspect",
            "name": "inspect",
            "namespace": "fixture",
            "reason": "Synthetic reason",
            argument: {"secret": "opaque-sentinel-value"}
        });
        let filtered = withhold_execution_context(tool.clone());
        assert_eq!(filtered[argument], json!({}));
        assert_eq!(filtered["reason"], "Synthetic reason");
        assert!(!garcon_js::json::stringify(&filtered).contains("opaque-sentinel-value"));

        let permission = withhold_execution_context(json!({
            "type": "permission-request",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "permissionOccurrenceId": "occurrence",
            "requestedTool": tool,
            "reason": "Synthetic reason"
        }));
        assert_eq!(permission["requestedTool"][argument], json!({}));
        assert_eq!(permission["reason"], "Synthetic reason");
        assert!(!garcon_js::json::stringify(&permission).contains("opaque-sentinel-value"));
    }
    let unknown = json!({
        "type": "unknown-tool-use",
        "timestamp": "2026-11-28T09:00:00.000Z",
        "toolId": "tool",
        "rawName": "fixture",
        "input": {"secret": "opaque-sentinel-value"}
    });
    assert_eq!(withhold_execution_context(unknown.clone()), unknown);
}

#[test]
fn codex_empty_questions_clear_public_definitions_on_publish_and_upgrade()
-> Result<(), Box<dyn std::error::Error>> {
    let mut messages = codex_live_question("PRIVATE_VALUE");
    let mut prior = messages[0].clone();
    prior["requestedTool"]["questions"][1]["isSecret"] = json!(false);
    messages[0]["requestedTool"]["questions"] = json!([]);
    messages.insert(0, prior);
    messages[3]["content"] = json!({"toolUseResult":{"answers":{"token":["PRIVATE_VALUE"]}}});
    messages.push(json!({"type":"tool-result","timestamp":AT,"toolId":"item-1","isError":true,"content":"Request failed"}));
    let header = header(&messages);
    let stop = CancellationToken::new();
    let bytes = garcon_stores::shares::encode_share_snapshot(&header, &messages)?;
    let upgraded = crate::shares::upgrade_share(
        &header.entry.share_token,
        garcon_stores::shares::ShareSnapshotFormat::Lines,
        &bytes,
        &stop,
    )
    .map_err(|error| format!("{error:?}"))?
    .ok_or("missing share")?;
    let published = render(header, messages, &stop, true).map_err(|error| format!("{error:?}"))?;
    for share in [published, upgraded] {
        let snapshot = std::str::from_utf8(&share.snapshot)?;
        let text = std::str::from_utf8(&share.text)?;
        for output in [snapshot, text] {
            assert!(!output.contains("PRIVATE_VALUE"));
            assert!(output.contains("Answer withheld"));
            assert!(output.contains("Request failed"));
        }
        let rows = snapshot
            .lines()
            .skip(1)
            .map(garcon_js::json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let placeholder = answered(json!([withheld("withheld")]));
        assert_eq!(rows[2]["questionResponse"], placeholder);
        assert_eq!(rows[3]["content"], placeholder);
    }
    Ok(())
}

#[test]
fn codex_empty_answer_map_means_skipped() {
    let mut messages = codex_older_question("PRIVATE_VALUE");
    messages[1]["content"] = json!({"answers":{}});
    let (rows, text) = shared(messages);
    assert_eq!(
        rows[1]["content"],
        json!({"type":"ask-user-question-response","outcome":"skipped"})
    );
    assert!(text.contains("Questions skipped."));
    assert!(!text.contains("Answer withheld"));
}

#[test]
fn codex_native_option_id_is_free_text() {
    let mut messages = codex_live_question("PRIVATE_VALUE");
    messages[2]["content"]["answers"]["mode"]["answers"] = json!(["option-0"]);
    let (rows, text) = shared(messages);
    assert_eq!(
        rows[2]["content"]["answers"][0],
        json!({"questionId":"mode","selectedOptionIds":[],"text":"option-0"})
    );
    assert!(text.contains("Which mode?: option-0"));
}

#[test]
fn private_sender_title_is_not_shared_but_attribution_is_kept() {
    use garcon_contract::script::{ScriptCall, ScriptReplyParent};
    assert!(
        !ScriptCall::ReplyParent(ScriptReplyParent {
            body: "\u{feff}".into(),
            ..Default::default()
        })
        .is_valid()
    );
    let (rows, text) = shared(vec![json!({
        "type":"transcript-notice","timestamp":AT,"content":"Hello","title":"Message from Private",
        "detail":{"type":"inter-agent-message-received","fromChatId":null}
    })]);
    assert!(!whole_output(&rows, &text).contains("Private"));
    let id = "1787974832309199";
    for content in [
        format!("<garcon-message from=\"{id}\" name=\"Private\">\nHello\n</garcon-message>"),
        "<garcon-message name=\"Private\">\nHello\n</garcon-message>".into(),
        format!("Reply from child chat {id}:\nHello"),
    ] {
        let mut row = json!({"type":"user-message","timestamp":AT,"content":content});
        let pasted = row.clone();
        row["presentation"] = json!({"origin":"cli","replyFrom":id});
        let (rows, text) = shared(vec![row]);
        assert_eq!(
            rows[0]["content"],
            format!("Reply from child chat {id}:\nHello")
        );
        assert_eq!(rows[0]["presentation"]["replyFrom"], id);
        assert!(text.contains("[User]"));
        assert!(text.contains(id));
        assert!(!whole_output(&rows, &text).contains("Private"));
        assert!(!whole_output(&rows, &text).contains("garcon-message"));
        assert_eq!(shared(vec![pasted.clone()]).0[0]["content"], content);
        let mut styled = pasted;
        styled["presentation"] = json!({"origin":"cli","style":"notice","replyFrom":id});
        let (rows, text) = shared(vec![styled]);
        assert_eq!(
            rows[0]["presentation"],
            json!({"origin":"cli","style":"notice","replyFrom":id})
        );
        assert!(text.contains("[User (CLI Notice)]"));
    }
}
