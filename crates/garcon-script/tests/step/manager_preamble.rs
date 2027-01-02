use garcon_contract::script::{ScriptErrorCode, ScriptOutcome, ScriptStepReply};
use serde_json::{Value, json};

use super::script_libraries::{
    CHILD, Evaluation, MANAGER, TEAM, evaluate_with_data, failure_message, location, manager_line,
    selected,
};

const SOURCE_CHAT: &str = "1700000000000009";

fn block(source: &str, chat_data: Value, data: Value) -> Evaluation {
    let library = selected(MANAGER, TEAM, "default");
    evaluate_with_data(source, library, chat_data, data)
}

fn child(label: &str, chat_id: &str, archived: bool) -> Value {
    json!({"chat_id":chat_id,"executor_id":"local","title":format!("{label}: Owns {label}"),
        "agent_id":"codex","project_path":"/synthetic","tags":[],"pinned":false,"unread":false,
        "archived":archived,"ref":format!("manager-{label}"),"phase":"idle"})
}

fn children(items: &[Value]) -> Value {
    json!({"kind":"list_child_chats","items":items,"total":items.len()})
}

fn start(source: &str, data: Value) -> Value {
    let script = block(source, json!({"manager:members":{}}), data);
    json!(script.call())
}

#[test]
fn five_members_start_within_the_call_limit() {
    let mut script = block(
        "return [add_member('m' + str(n), 'Check part ' + str(n)) for n in range(5)]",
        json!({}),
        json!({}),
    );
    assert_eq!(script.answer(children(&[]))["kind"], "list_child_chats");
    for index in 0..5 {
        let call = script.answer(json!({
            "kind":"start_child_chat","chat_id":format!("170000000000001{index}")
        }));
        assert_eq!(call["ref"], format!("manager-m{index}"));
        assert_eq!(call["script_permissions"], json!({"reply_parent":"allow"}));
    }
    let (members, _) = script.done();
    assert_eq!(members.as_array().unwrap().len(), 5);
}

#[test]
fn a_member_without_reply_gets_no_group_and_no_scripts() {
    let call = start(
        "return add_member('audit', 'Check inputs', reply=False)",
        json!({}),
    );
    assert_eq!(call["script_permissions"], "off");
    assert!(
        call.get("preambles")
            .is_none_or(|value| value.is_null() || value == &json!([]))
    );
    let prompt = call["prompt"].as_str().unwrap();
    assert!(prompt.contains("You have no report function."));
}

#[test]
fn an_uncertain_start_stays_reserved_and_is_never_repeated() {
    let add = "return add_member('review', 'Assess')";
    let mut script = block(add, json!({"manager:members":{}}), json!({}));
    let saved = script.saved();
    assert_eq!(saved["manager:members"]["review"]["state"], "starting");
    script.settle(ScriptOutcome::Unknown {
        message: "sensitive".into(),
    });
    location(
        &script,
        ScriptErrorCode::HostUnknown,
        TEAM,
        manager_line("turn = start_child_chat("),
    );

    let mut absent = block(add, saved.clone(), json!({}));
    absent.answer(children(&[]));
    assert!(failure_message(&absent).contains("not repeated"));
    let mut present = block(add, saved.clone(), json!({}));
    present.answer(children(&[child("review", CHILD, false)]));
    assert!(failure_message(&present).contains(CHILD));
    let mut hidden = block("return remove_member('review')", saved, json!({}));
    hidden.answer(children(&[]));
    let (result, state) = hidden.done();
    assert_eq!(result["archived"], false);
    let mut again = block(add, state, json!({}));
    assert!(failure_message(&again).contains("This label is taken"));
    again.change(|request| request.source = "return roster()".into());
    again.answer(children(&[child("review", CHILD, false)]));
    let (result, _) = again.done();
    assert_eq!(result["members"][0]["chat_id"], CHILD);
    assert!(result["members"][0].get("turn_id").is_none());
}

#[test]
fn a_lost_roster_is_rebuilt_from_every_page_of_references() {
    let mut script = block("return roster(removed=True)", json!({}), json!({}));
    let mut first = children(&[
        child("storage", CHILD, false),
        child("audit", "1700000000000002", true),
    ]);
    first["next_offset"] = json!(2);
    first["total"] = json!(5);
    script.answer(first);
    let mut unrelated = child("other", "1700000000000004", false);
    unrelated["ref"] = json!("amp-1");
    let mut last = children(&[
        unrelated,
        child("audit", "1700000000000002", true),
        child("storage", "1700000000000003", false),
    ]);
    last["total"] = json!(5);
    let second = script.answer(last);
    assert_eq!(second["offset"], 2);
    let (result, state) = script.done();
    assert_eq!(
        result["members"],
        json!([
            {"label":"audit","description":"Owns audit","chat_id":"1700000000000002","state":"removed","phase":"idle"},
            {"label":"storage","description":"Owns storage","chat_ids":[CHILD,"1700000000000003"],"state":"duplicate","phase":"unknown"},
        ])
    );

    for source in [
        "return message_member('storage', 'Go on')",
        "return add_member('storage', 'Again')",
        "return remove_member('storage')",
        "return fork_member('copy', 'storage')",
    ] {
        let mut refused = block(source, state.clone(), json!({}));
        refused.answer(children(&[
            child("storage", CHILD, false),
            child("storage", "1700000000000003", false),
        ]));
        for text in ["storage", CHILD, "1700000000000003"] {
            assert!(failure_message(&refused).contains(text), "{source}");
        }
    }
    let mut settled = block(
        "return message_member('storage', 'Go on')",
        state,
        json!({}),
    );
    settled.answer(children(&[child("storage", "1700000000000003", false)]));
    assert_eq!(json!(settled.call())["chat_id"], "1700000000000003");
}

#[test]
fn stored_fields_and_aliases_apply_on_top_of_the_shipped_profile() {
    let add = "return add_member('audit', 'Check inputs', profile='review')";
    for (spec, model, effort) in [
        ("fast", "small", None),
        ("fast:high", "small", Some("high")),
        ("other:route:model:max", "route:model", Some("max")),
        ("other:model:default", "model", None),
        ("tuned", "small", Some("low")),
        ("tuned:high", "small", Some("high")),
        ("other:fast", "fast", None),
    ] {
        let agent = if spec.starts_with("fast") || spec.starts_with("tuned") {
            "agent"
        } else {
            "other"
        };
        let call = start(
            add,
            json!({"alias:fast":"agent:small","alias:tuned":"agent:small:low","alias:other":"agent:small","profile:review":{
                "spec":spec,"provider":"provider","endpoint":"endpoint","common":false,"later":1
            }}),
        );
        assert_eq!(call["agent_id"], agent, "{spec}");
        assert_eq!(call["model"], model, "{spec}");
        assert_eq!(call["provider_id"], "provider");
        assert_eq!(call["endpoint_id"], "endpoint");
        assert_eq!(
            call.get("reasoning_effort").and_then(Value::as_str),
            effort,
            "{spec}"
        );
        let prompt = call["prompt"].as_str().unwrap();
        assert!(prompt.starts_with("# Review"), "{spec}");
    }
}

#[test]
fn saving_a_profile_stores_only_the_given_fields() {
    let stored = json!({"alias:fast":"agent:small","profile:review":{"spec":"fast","provider":"p","endpoint":"e"}});
    for (source, expected) in [
        (
            "return save_member_profile('review', reply=False)",
            json!({"spec":"fast","provider":"p","endpoint":"e","reply":false}),
        ),
        (
            "return save_member_profile('review', spec='inherit')",
            json!({"spec":"inherit"}),
        ),
        (
            "return save_member_profile('api', prompt='Find the API.')",
            json!({"prompt":"Find the API."}),
        ),
    ] {
        let mut script = block(source, json!({}), stored.clone());
        let call = script.answer(json!({"kind":"preamble_data"}));
        assert_eq!(call["kind"], "set_preamble_data");
        assert_eq!(call["value"], expected);
        assert_eq!(script.done().0["stored"], expected);
    }
    for source in [
        "return save_member_profile('empty', reply=False)",
        "return save_member_profile('review', spec='missing')",
        "return save_member_profile('review', reply='no')",
        "return save_member_profile('-bad', prompt='Text')",
        "return save_member_alias('fast', 'agent')",
        "return save_member_alias('inherit', 'agent:small')",
        "return add_member('audit', 'Check', profile='missing')",
        "return add_member('12', 'Check')",
    ] {
        failure_message(&block(source, json!({}), stored.clone()));
    }
}

#[test]
fn a_broken_stored_profile_starts_nothing_and_can_be_shown_and_deleted() {
    let data = json!({"profile:review":"agent:small","profile:find":{"reply":"no"}});
    let members = json!({"manager:members":{}});
    let broken = block(
        "return add_member('audit', 'Check', profile='review')",
        members.clone(),
        data.clone(),
    );
    location(
        &broken,
        ScriptErrorCode::Runtime,
        TEAM,
        manager_line("fields.update(stored)"),
    );
    let refused = block(
        "return add_member('audit', 'Check', profile='find')",
        members,
        data.clone(),
    );
    assert!(failure_message(&refused).contains("reply and common must be True or False"));
    assert_eq!(
        start("return add_member('audit', 'Check')", data.clone())["kind"],
        "start_child_chat"
    );
    let shown = block(
        "return [member_profiles()['stored'], show_member_profile('review')['stored']]",
        json!({}),
        data.clone(),
    );
    assert_eq!(shown.done().0, json!([["find", "review"], "agent:small"]));
    let mut deleted = block("return delete_member_profile('review')", json!({}), data);
    deleted.answer(json!({"kind":"preamble_data"}));
    assert_eq!(deleted.done().0, json!({"profile":"review","shipped":true}));
}

#[test]
fn an_alias_cannot_have_the_name_of_an_agent() {
    let agents = json!({"kind":"list_agents","executor_id":"local","total":1,"items":[{
        "agent_id":"codex","label":"Example","permission_modes":["default"],"reasoning_efforts":["none"],
        "default_model":"example","supports_steering":true,"supports_fork":true
    }]});
    let mut taken = block(
        "return save_member_alias('codex', 'agent:small')",
        json!({}),
        json!({}),
    );
    taken.answer(agents.clone());
    assert!(failure_message(&taken).contains("This name means an agent or inherit"));
    let mut free = block(
        "return save_member_alias('fast', 'agent:small')",
        json!({}),
        json!({}),
    );
    free.answer(agents);
    assert_eq!(json!(free.call())["key"], "alias:fast");
}

fn team(entries: Value) -> Value {
    json!({ "manager:members": entries })
}

fn status(chat_id: &str, active: Option<&str>) -> Value {
    json!({"kind":"chat_status","chat_id":chat_id,"executor_id":"local","agent_id":"codex",
        "phase":if active.is_some() { "running" } else { "idle" },
        "queue_count":0,"queue_paused":false,"pending_requests":[]})
}

fn read_window(chat_id: &str, kind: &str, text: &str) -> Value {
    json!({"kind":"read_chat","chatId":chat_id,"transcriptViewId":"view","messages":[{
        "ordinal":1,"message":{"type":kind,"content":text}
    }],"truncated":false})
}

#[test]
fn an_old_turn_id_survives_saving_until_roster_drops_it() {
    let members = team(json!({"audit":{"state":"active","chat_id":CHILD,"turn_id":"old"}}));
    let mut script = block(
        "return message_member('audit', 'Go on')",
        members,
        json!({}),
    );
    let saved = script.saved();
    assert_eq!(
        saved["manager:members"]["audit"],
        json!({"state":"active","chat_id":CHILD,"turn_id":"old"})
    );
    let call =
        script.answer(json!({"kind":"resume_child_chat","chat_id":CHILD,"delivery":"steered"}));
    assert_eq!(call["allow_steer"], true);
    let (result, state) = script.done();
    assert_eq!(result["delivery"], "steered");
    let mut roster = block("return roster()", state, json!({}));
    roster.answer(children(&[child("audit", CHILD, false)]));
    let (result, _) = roster.done();
    assert!(result["members"][0].get("turn_id").is_none());
}

#[test]
fn a_status_check_scans_once_and_reports_deleted_members_beside_the_others() {
    let members = team(json!({
        "audit":{"state":"starting"},
        "gone":{"state":"active","chat_id":"1700000000000002","turn_id":"t"},
        "review":{"state":"starting"},
    }));
    let mut script = block(
        "return member_status(['audit', 'gone', 'review'])",
        members.clone(),
        json!({}),
    );
    let live = children(&[
        child("audit", CHILD, false),
        child("review", "1700000000000003", false),
    ]);
    script.answer(live.clone());
    script.answer(status(CHILD, Some("current")));
    script.answer(read_window(CHILD, "assistant-progress", "Working on it"));
    script.answer(status("1700000000000003", None));
    script.answer(read_window("1700000000000003", "assistant-message", "Done"));
    let (rows, _) = script.done();
    assert_eq!(rows[0]["status"]["phase"], "running");
    assert_eq!(rows[0]["last"], "Working on it");
    assert_eq!(rows[1]["error"], "The chat of this member was not found");
    assert_eq!(rows[2]["status"]["phase"], "idle");
    assert_eq!(rows[2]["last"], "Done");

    let mut removed = block("return remove_member('gone')", members, json!({}));
    removed.answer(live);
    let (result, state) = removed.done();
    assert_eq!(result["archived"], false);
    let restore = block("return restore_member('gone')", state, json!({}));
    assert_eq!(
        json!(restore.call()),
        json!({"kind":"unarchive_chat","chat_id":"1700000000000002"})
    );
}

#[test]
fn member_status_defaults_to_active_members_and_bounds_answer_and_error_previews() {
    let review = "1700000000000002";
    let fresh = "1700000000000003";
    let members = team(json!({
        "fresh":{"state":"active","chat_id":fresh},
        "removed":{"state":"removed","chat_id":"1700000000000004"},
        "review":{"state":"active","chat_id":review},
        "audit":{"state":"active","chat_id":CHILD},
    }));
    let mut script = block("return member_status()", members, json!({}));
    let mut live = children(&[
        child("audit", CHILD, false),
        child("review", review, false),
        child("fresh", fresh, false),
    ]);
    live["items"][0]["last_turn"] = json!("failed");
    live["items"][1]["phase"] = json!("running");
    script.answer(live);
    let read = script.answer(
        json!({"kind":"read_chat","chatId":CHILD,"transcriptViewId":"view","messages":[
        {"ordinal":1,"message":{"type":"user-message","content":"Manager prompt"}},
        {"ordinal":2,"message":{"type":"error","content":"\nUsage limit reached\nDetails"}}
    ],"truncated":false}),
    );
    assert_eq!(read["limit"], 3);
    assert_eq!(read["textLimit"], 200);
    script.answer(json!({"kind":"read_chat","chatId":fresh,"transcriptViewId":"view","messages":[
        {"ordinal":1,"message":{"type":"assistant-message","content":"Old answer before the follow-up"}},
        {"ordinal":2,"message":{"type":"user-message","content":"Follow-up without an answer"}}
    ],"truncated":false}));
    let long = "x".repeat(250);
    script.answer(json!({"kind":"read_chat","chatId":review,"transcriptViewId":"view","messages":[
        {"ordinal":1,"message":{"type":"user-message","content":"Another manager prompt"}},
        {"ordinal":2,"message":{"type":"assistant-message","content":format!("\n  {long}\nSecond line")}}
    ],"truncated":false}));
    let (rows, _) = script.done();
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(rows[0]["label"], "audit");
    assert_eq!(rows[0]["status"]["last_turn"], "failed");
    assert_eq!(rows[0]["last"], "Usage limit reached");
    assert_eq!(rows[0]["error"], true);
    assert_eq!(rows[1]["label"], "fresh");
    assert!(rows[1].get("last").is_none());
    assert!(rows[1].get("error").is_none());
    assert_eq!(rows[2]["label"], "review");
    assert_eq!(rows[2]["status"]["phase"], "running");
    assert_eq!(rows[2]["last"], "x".repeat(200));
    assert!(rows[2].get("error").is_none());
    for row in rows.as_array().unwrap() {
        assert!(row["status"].get("pending_requests").is_none());
    }
}

#[test]
fn a_received_assignment_hides_the_previous_answer_preview() {
    let members = team(json!({"audit":{"state":"active","chat_id":CHILD}}));
    let mut script = block("return member_status(['audit'])", members, json!({}));
    script.answer(children(&[child("audit", CHILD, false)]));
    script.answer(status(CHILD, None));
    script.answer(
        json!({"kind":"read_chat","chatId":CHILD,"transcriptViewId":"view","messages":[
        {"ordinal":1,"message":{"type":"assistant-message","content":"Old answer"}},
        {"ordinal":2,"message":{"type":"transcript-notice","content":"New assignment","detail":{
            "type":"inter-agent-message-received","fromChatId":SOURCE_CHAT
        }}}
    ],"truncated":false}),
    );
    let (rows, _) = script.done();
    assert!(rows[0].get("last").is_none());
    assert!(rows[0].get("error").is_none());
}

#[test]
fn member_status_overview_handles_32_active_members_with_one_read_each() {
    let entries = (0..32)
        .map(|i| {
            (
                format!("m{i:02}"),
                json!({"state":"active","chat_id":format!("17000000000000{i:02}")}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let mut script = block("return member_status()", team(json!(entries)), json!({}));
    let items = (0..32)
        .map(|i| child(&format!("m{i:02}"), &format!("17000000000000{i:02}"), false))
        .collect::<Vec<_>>();
    script.answer(children(&items));
    for i in 0..32 {
        script.answer(read_window(
            &format!("17000000000000{i:02}"),
            "assistant-message",
            &format!("Answer {i}"),
        ));
    }
    let (rows, _) = script.done();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 32);
    assert!(serde_json::to_string(rows).unwrap().len() < 10_000);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["label"], format!("m{i:02}"));
        assert_eq!(row["last"], format!("Answer {i}"));
        assert_eq!(row["status"]["phase"], "idle");
        assert!(row["status"].get("pending_requests").is_none());
    }
}

#[test]
fn a_scan_beyond_the_call_limit_starts_nothing() {
    let mut script = block("return add_member('audit', 'Check')", json!({}), json!({}));
    let mut other = child("other", CHILD, false);
    other["ref"] = json!("amp-1");
    for step in 1..=64 {
        script.answer(
            json!({"kind":"list_child_chats","items":[other],"total":65,"next_offset":step}),
        );
    }
    assert!(matches!(script.reply, ScriptStepReply::Failed { .. }));
}

#[test]
fn a_fork_is_registered_after_it_succeeds_and_gets_its_task_later() {
    let empty = team(json!({}));
    let source = format!("return fork_member('copy', '{SOURCE_CHAT}', description='Checks it')");
    let mut script = block(&source, empty.clone(), json!({}));
    script.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
    assert_eq!(json!(script.call())["chat_id"], SOURCE_CHAT);
    assert_eq!(script.saved(), empty);
    script.answer(json!({"kind":"fork_chat","chat_id":CHILD}));
    let (result, state) = script.done();
    assert_eq!(result, json!({"label":"copy","chat_id":CHILD}));

    let mut unknown = block(&source, empty.clone(), json!({}));
    unknown.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
    unknown.settle(ScriptOutcome::Unknown {
        message: "sensitive".into(),
    });
    location(
        &unknown,
        ScriptErrorCode::HostUnknown,
        TEAM,
        manager_line("fork_id = fork_chat("),
    );
    let mut own = block(&source, empty, json!({}));
    own.answer(json!({"kind":"chat_id","chat_id":SOURCE_CHAT}));
    assert!(failure_message(&own).contains("cannot be forked"));

    let mut message = block(
        "return [message_member('copy', 'Review it'), message_member('copy', 'Go on')]",
        state.clone(),
        json!({}),
    );
    let turn = json!({"kind":"resume_chat","chat_id":CHILD,"delivery":"started"});
    assert_eq!(message.saved(), state);
    let first = message.answer(turn.clone());
    assert_eq!(first["kind"], "resume_chat");
    assert_eq!(first["allow_steer"], true);
    let prompt = first["prompt"].as_str().unwrap();
    assert!(prompt.starts_with(&format!("# Assignment for chat {CHILD}\n")));
    assert!(prompt.contains("Only earlier assignments under a heading with this chat ID"));
    assert!(prompt.ends_with("Assignment:\nReview it"));
    assert_eq!(message.answer(turn)["prompt"], "Go on");
    let (_, state) = message.done();
    let mut check = block("return member_status(['copy'])", state, json!({}));
    check.answer(children(&[]));
    let mut fork = child("copy", CHILD, false);
    fork.as_object_mut().unwrap().remove("ref");
    check.answer(json!({"kind":"list_chats","items":[fork],"total":1}));
    check.answer(status(CHILD, None));
    check.answer(read_window(CHILD, "assistant-message", "Copied answer"));
    let (rows, _) = check.done();
    assert_eq!(rows[0]["last"], "Copied answer");
}

#[test]
fn forks_are_listed_from_every_page_and_only_removed_while_idle() {
    let other = "1700000000000002";
    let members = team(json!({
        "one":{"state":"active","chat_id":CHILD,"source":SOURCE_CHAT},
        "two":{"state":"active","chat_id":other,"source":SOURCE_CHAT},
    }));
    let page = |chat: &str, phase: &str| {
        let mut item = child("copy", chat, false);
        item["phase"] = json!(phase);
        item.as_object_mut().unwrap().remove("ref");
        json!({"kind":"list_chats","items":[item],"total":2})
    };
    let mut first = page(CHILD, "running");
    first["next_offset"] = json!(1);
    let mut script = block("return roster()", members.clone(), json!({}));
    script.answer(children(&[]));
    script.answer(first.clone());
    assert_eq!(script.answer(page(other, "idle"))["offset"], 1);
    let (result, _) = script.done();
    assert_eq!(result["members"][0]["phase"], "running");
    assert_eq!(result["members"][1]["phase"], "idle");

    script.change(|request| request.source = "return remove_member('one')".into());
    assert!(failure_message(&script).contains("working"));
    script.change(|request| request.source = "return remove_member('two')".into());
    assert_eq!(json!(script.call())["kind"], "archive_chat");
    let mut deleted = block("return remove_member('one')", members, json!({}));
    deleted.answer(children(&[]));
    deleted.answer(json!({"kind":"list_chats","items":[],"total":0}));
    assert_eq!(deleted.done().0["archived"], false);
}

#[test]
fn an_unsettled_source_is_checked_before_it_is_forked() {
    let members = team(json!({"audit":{"state":"starting"}}));
    let mut script = block("return fork_member('copy', 'audit')", members, json!({}));
    script.answer(children(&[child("audit", CHILD, false)]));
    script.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
    assert_eq!(json!(script.call())["chat_id"], CHILD);
}

#[test]
fn a_child_with_the_label_of_a_fork_never_replaces_it() {
    let other = "1700000000000002";
    let members = team(json!({
        "copy":{"state":"active","chat_id":CHILD,"source":SOURCE_CHAT}
    }));
    let mut script = block("return roster()", members.clone(), json!({}));
    script.answer(children(&[child("copy", other, false)]));
    let mut fork = child("copy", CHILD, false);
    fork.as_object_mut().unwrap().remove("ref");
    script.answer(json!({"kind":"list_chats","items":[fork],"total":1}));
    let (result, state) = script.done();
    assert_eq!(result["members"][0]["chat_id"], CHILD);
    assert_eq!(state, members);
}

#[test]
fn a_child_found_while_resolving_the_source_keeps_its_label() {
    let other = "1700000000000002";
    let members = team(json!({"audit":{"state":"starting"}}));
    let mut script = block("return fork_member('copy', 'audit')", members, json!({}));
    script.answer(children(&[
        child("audit", CHILD, false),
        child("copy", other, false),
    ]));
    script.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
    assert!(failure_message(&script).contains("This label is taken"));
    assert!(failure_message(&script).contains(other));
}
