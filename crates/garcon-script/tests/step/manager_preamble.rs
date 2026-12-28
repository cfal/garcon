use garcon_contract::script::{
    ScriptAnswer, ScriptCall, ScriptErrorCode, ScriptObject, ScriptOutcome, ScriptProfile,
    ScriptReturn, ScriptStepReply, ScriptStepRequest,
};
use serde_json::{Value, json};

use super::script_libraries::{CHILD, MANAGER, TEAM, evaluate, location, manager_line, selected};

const SOURCE_CHAT: &str = "1700000000000009";

fn block(source: &str, chat_data: Value, data: Value) -> ScriptStepRequest {
    let mut library = selected(MANAGER, TEAM, "default");
    library.data = Some(serde_json::from_value(data).unwrap());
    let mut script = super::request(source);
    script.libraries = vec![library];
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(serde_json::from_value(chat_data).unwrap()),
    };
    script
}

fn child(label: &str, chat_id: &str, archived: bool) -> Value {
    json!({"chat_id":chat_id,"executor_id":"local","title":format!("{label}: Owns {label}"),
        "agent_id":"codex","project_path":"/synthetic","tags":[],"pinned":false,"unread":false,
        "archived":archived,"ref":format!("manager-{label}"),"turn_id":"first","phase":"idle"})
}

fn children(items: &[Value]) -> Value {
    json!({"kind":"list_child_chats","items":items,"total":items.len()})
}

fn need(script: &ScriptStepRequest) -> (ScriptCall, Value, Option<ScriptObject>) {
    match evaluate(script) {
        ScriptStepReply::Need {
            call, chat_data, ..
        } => {
            let wire = serde_json::to_value(&call).unwrap();
            (call, wire, chat_data)
        }
        other => panic!("{other:?}"),
    }
}

fn settle(script: &mut ScriptStepRequest, outcome: ScriptOutcome) {
    let (call, ..) = need(script);
    script.answers.push(ScriptAnswer {
        index: script.answers.len() as u32,
        call_digest: call.digest().unwrap(),
        outcome,
    });
}

fn answer(script: &mut ScriptStepRequest, receipt: Value) -> Value {
    let (_, wire, _) = need(script);
    settle(
        script,
        ScriptOutcome::Success(serde_json::from_value(receipt).unwrap()),
    );
    wire
}

fn done(script: &ScriptStepRequest) -> (Value, Value) {
    match evaluate(script) {
        ScriptStepReply::Done {
            result: ScriptReturn::Value(result),
            chat_data,
        } => (json!(result), json!(chat_data)),
        other => panic!("{other:?}"),
    }
}

fn started(chat_id: &str) -> Value {
    json!({"kind":"start_child_chat","chat_id":chat_id,"turn_id":"first"})
}

fn start(source: &str, data: Value) -> Value {
    let script = block(source, json!({"manager:members":{}}), data);
    need(&script).1
}

#[test]
fn five_members_start_within_the_call_limit() {
    let mut script = block(
        "return [add_member('m' + str(n), 'Check part ' + str(n)) for n in range(5)]",
        json!({}),
        json!({}),
    );
    assert_eq!(
        answer(&mut script, children(&[]))["kind"],
        "list_child_chats"
    );
    for index in 0..5 {
        let call = answer(&mut script, started(&format!("170000000000001{index}")));
        assert_eq!(call["ref"], format!("manager-m{index}"));
    }
    let (members, _) = done(&script);
    assert_eq!(members.as_array().unwrap().len(), 5);
    assert!(script.answers.len() <= 16);
}

#[test]
fn a_member_gets_its_profile_the_reply_group_and_only_the_reply_right() {
    let call = start(
        "return add_member('audit', 'Check inputs', description='Owns inputs', profile='review')",
        json!({}),
    );
    assert_eq!(call["preambles"], json!([format!("{TEAM}:member")]));
    assert_eq!(call["script_permissions"], json!({"reply_parent":"allow"}));
    assert_eq!(call["title"], "audit: Owns inputs");
    let prompt = call["prompt"].as_str().unwrap();
    for part in [
        "Never create, invoke, resume or delegate",
        "# Review",
        "Responsibility: Owns inputs",
        "Assignment:\nCheck inputs",
    ] {
        assert!(prompt.contains(part), "{part}");
    }
    for setting in ["agent_id", "model", "provider_id", "reasoning_effort"] {
        assert!(call.get(setting).is_none_or(Value::is_null), "{setting}");
    }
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
    let saved = json!(need(&script).2.expect("state saved before the start"));
    assert_eq!(saved["manager:members"]["review"]["state"], "starting");
    settle(
        &mut script,
        ScriptOutcome::Unknown {
            message: "sensitive".into(),
        },
    );
    location(
        &script,
        ScriptErrorCode::HostUnknown,
        TEAM,
        manager_line("turn = start_child_chat("),
    );

    let mut absent = block(add, saved.clone(), json!({}));
    answer(&mut absent, children(&[]));
    let (result, kept) = done(&absent);
    assert!(result["error"].as_str().unwrap().contains("not repeated"));
    assert_eq!(kept["manager:members"]["review"]["state"], "starting");

    let mut present = block(add, saved.clone(), json!({}));
    answer(&mut present, children(&[child("review", CHILD, false)]));
    let (result, found) = done(&present);
    assert_eq!(result["error"], "This label is taken");
    assert_eq!(result["chat_id"], CHILD);
    assert_eq!(found["manager:members"]["review"]["state"], "active");

    let mut hidden = block("return remove_member('review')", saved, json!({}));
    answer(&mut hidden, children(&[]));
    let (result, state) = done(&hidden);
    assert_eq!(result["archived"], false);
    let mut again = block(add, state, json!({}));
    assert_eq!(done(&again).0["error"], "This label is taken");
    again.source = "return roster()".into();
    answer(&mut again, children(&[child("review", CHILD, false)]));
    let (result, _) = done(&again);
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
    answer(&mut script, first);
    let mut unrelated = child("other", "1700000000000004", false);
    unrelated["ref"] = json!("amp-1");
    let mut last = children(&[
        unrelated,
        child("audit", "1700000000000002", true),
        child("storage", "1700000000000003", false),
    ]);
    last["total"] = json!(5);
    let second = answer(&mut script, last);
    assert_eq!(second["offset"], 2);
    let (result, state) = done(&script);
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
    ] {
        let mut refused = block(source, state.clone(), json!({}));
        answer(
            &mut refused,
            children(&[
                child("storage", CHILD, false),
                child("storage", "1700000000000003", false),
            ]),
        );
        assert_eq!(
            done(&refused).0["chat_ids"],
            json!([CHILD, "1700000000000003"]),
            "{source}"
        );
    }
    let mut settled = block(
        "return message_member('storage', 'Go on')",
        state,
        json!({}),
    );
    answer(
        &mut settled,
        children(&[child("storage", "1700000000000003", false)]),
    );
    assert_eq!(need(&settled).1["chat_id"], "1700000000000003");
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
        let call = answer(&mut script, json!({"kind":"preamble_data"}));
        assert_eq!(call["kind"], "set_preamble_data");
        assert_eq!(call["value"], expected);
        assert_eq!(done(&script).0["stored"], expected);
    }
    for source in [
        "return save_member_profile('empty', reply=False)",
        "return save_member_profile('review', spec='missing')",
        "return save_member_profile('review', reply='no')",
        "return save_member_profile('-bad', prompt='Text')",
        "return save_member_alias('fast', 'agent')",
        "return add_member('audit', 'Check', profile='missing')",
        "return add_member('12', 'Check')",
    ] {
        let (result, _) = done(&block(source, json!({}), stored.clone()));
        assert!(result["error"].is_string(), "{source}: {result}");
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
        manager_line("fields[field] = stored.get("),
    );
    let refused = block(
        "return add_member('audit', 'Check', profile='find')",
        members,
        data.clone(),
    );
    assert_eq!(
        done(&refused).0["error"],
        "reply and common must be True or False"
    );
    assert_eq!(
        start("return add_member('audit', 'Check')", data.clone())["kind"],
        "start_child_chat"
    );
    let shown = block(
        "return [member_profiles()['stored'], show_member_profile('review')['stored']]",
        json!({}),
        data.clone(),
    );
    assert_eq!(done(&shown).0, json!([["find", "review"], "agent:small"]));
    let mut deleted = block("return delete_member_profile('review')", json!({}), data);
    answer(&mut deleted, json!({"kind":"preamble_data"}));
    assert_eq!(done(&deleted).0, json!({"profile":"review","shipped":true}));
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
    answer(&mut taken, agents.clone());
    assert_eq!(done(&taken).0["error"], "An agent has this name");
    let mut free = block(
        "return save_member_alias('fast', 'agent:small')",
        json!({}),
        json!({}),
    );
    answer(&mut free, agents);
    assert_eq!(need(&free).1["key"], "alias:fast");
}

fn team(entries: Value) -> Value {
    json!({ "manager:members": entries })
}

fn status(chat_id: &str, active: Option<&str>) -> Value {
    let mut status = json!({"kind":"chat_status","chat_id":chat_id,"executor_id":"local","agent_id":"codex",
        "phase":if active.is_some() { "running" } else { "idle" },
        "queue_count":0,"queue_paused":false,"pending_requests":[]});
    if let Some(turn) = active {
        status["active_turn_id"] = json!(turn);
    }
    status
}

#[test]
fn a_saved_roster_never_names_a_turn_before_the_last_message() {
    let members = team(json!({"audit":{"state":"active","chat_id":CHILD,"turn_id":"old"}}));
    let mut script = block(
        "return message_member('audit', 'Go on')",
        members,
        json!({}),
    );
    let saved = json!(need(&script).2.expect("state saved before the message"));
    assert_eq!(
        saved["manager:members"]["audit"],
        json!({"state":"active","chat_id":CHILD})
    );
    answer(
        &mut script,
        json!({"kind":"resume_child_chat","chat_id":CHILD,"turn_id":"new","delivery":"started"}),
    );
    assert_eq!(
        done(&script).1["manager:members"]["audit"]["turn_id"],
        "new"
    );

    for (source, kind) in [
        ("return read_member('audit')", "get_child_turn"),
        ("return watch_members(['audit'])", "watch_child_turns"),
    ] {
        let mut idle = block(source, saved.clone(), json!({}));
        answer(&mut idle, status(CHILD, None));
        let (result, _) = done(&idle);
        assert!(
            result["error"].as_str().unwrap().contains("unknown"),
            "{source}"
        );
        assert_eq!(result["chat_id"], CHILD);

        let mut running = block(source, saved.clone(), json!({}));
        answer(&mut running, status(CHILD, Some("current")));
        let call = need(&running).1;
        assert_eq!(call["kind"], kind);
        assert!(call.to_string().contains("current"), "{call}");
    }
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
    answer(&mut script, live.clone());
    answer(&mut script, status(CHILD, Some("current")));
    answer(&mut script, status("1700000000000003", None));
    let (rows, state) = done(&script);
    assert_eq!(rows[0]["status"]["phase"], "running");
    assert_eq!(rows[1]["error"], "The chat of this member was not found");
    assert_eq!(rows[2]["status"]["phase"], "idle");
    assert_eq!(state["manager:members"]["audit"]["turn_id"], "current");

    let mut watch = block(
        "return watch_members(['audit', 'review'])",
        members.clone(),
        json!({}),
    );
    answer(&mut watch, live.clone());
    answer(&mut watch, status(CHILD, Some("a")));
    answer(&mut watch, status("1700000000000003", Some("b")));
    assert_eq!(need(&watch).1["kind"], "watch_child_turns");

    let mut removed = block("return remove_member('gone')", members, json!({}));
    answer(&mut removed, live);
    let (result, state) = done(&removed);
    assert_eq!(result["archived"], false);
    assert_eq!(
        done(&block("return restore_member('gone')", state, json!({}))).0["error"],
        "No removed member with a chat has this label"
    );
}

#[test]
fn a_scan_beyond_the_call_limit_starts_nothing() {
    let mut script = block("return add_member('audit', 'Check')", json!({}), json!({}));
    let mut other = child("other", CHILD, false);
    other["ref"] = json!("amp-1");
    for step in 1..=16 {
        answer(
            &mut script,
            json!({"kind":"list_child_chats","items":[other],"total":17,"next_offset":step}),
        );
    }
    assert!(matches!(evaluate(&script), ScriptStepReply::Failed { .. }));
}

#[test]
fn a_fork_is_registered_after_it_succeeds_and_gets_its_task_later() {
    let empty = team(json!({}));
    let source = format!("return fork_member('copy', '{SOURCE_CHAT}', description='Checks it')");
    let mut script = block(&source, empty.clone(), json!({}));
    answer(
        &mut script,
        json!({"kind":"chat_id","chat_id":"1700000000000008"}),
    );
    let (_, fork, saved) = need(&script);
    assert_eq!(fork["chat_id"], SOURCE_CHAT);
    assert_eq!(json!(saved), empty);
    let refused = script.clone();
    answer(&mut script, json!({"kind":"fork_chat","chat_id":CHILD}));
    let (result, state) = done(&script);
    assert_eq!(result, json!({"label":"copy","chat_id":CHILD}));

    let mut unknown = refused;
    settle(
        &mut unknown,
        ScriptOutcome::Unknown {
            message: "sensitive".into(),
        },
    );
    location(
        &unknown,
        ScriptErrorCode::HostUnknown,
        TEAM,
        manager_line("fork_id = fork_chat("),
    );
    let mut confirm = block(
        &format!(
            "return confirm_fork('copy', '{CHILD}', '{SOURCE_CHAT}', description='Checks it')"
        ),
        empty.clone(),
        json!({}),
    );
    let mut item = child("copy", CHILD, false);
    item.as_object_mut().unwrap().remove("ref");
    item.as_object_mut().unwrap().remove("turn_id");
    let call = answer(
        &mut confirm,
        json!({"kind":"list_chats","items":[item],"total":1}),
    );
    assert_eq!(call["filter"], format!("id:{CHILD} source:{SOURCE_CHAT}"));
    assert_eq!(done(&confirm).1, state);

    let mut own = block(&source, empty, json!({}));
    answer(&mut own, json!({"kind":"chat_id","chat_id":SOURCE_CHAT}));
    assert!(
        done(&own).0["error"]
            .as_str()
            .unwrap()
            .contains("cannot be forked")
    );

    let mut message = block(
        "return [message_member('copy', 'Review it'), message_member('copy', 'Go on')]",
        state.clone(),
        json!({}),
    );
    let turn = json!({"kind":"resume_chat","chat_id":CHILD,"turn_id":"t","delivery":"started"});
    let first = answer(&mut message, turn.clone());
    assert_eq!(first["kind"], "resume_chat");
    let prompt = first["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("This chat is a copy"));
    assert!(prompt.ends_with("Assignment:\nReview it"));
    assert_eq!(answer(&mut message, turn)["prompt"], "Go on");
    let (_, state) = done(&message);
    let mut watch = block("return watch_members(['copy'])", state, json!({}));
    let call = answer(&mut watch, json!({"kind":"watch_turns","watch_id":"w"}));
    assert_eq!(call["turns"], json!([{"chat_id":CHILD,"turn_id":"t"}]));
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
        item.as_object_mut().unwrap().remove("turn_id");
        json!({"kind":"list_chats","items":[item],"total":2})
    };
    let mut first = page(CHILD, "running");
    first["next_offset"] = json!(1);
    let mut script = block("return roster()", members.clone(), json!({}));
    answer(&mut script, children(&[]));
    answer(&mut script, first.clone());
    assert_eq!(answer(&mut script, page(other, "idle"))["offset"], 1);
    let (result, _) = done(&script);
    assert_eq!(result["members"][0]["phase"], "running");
    assert_eq!(result["members"][1]["phase"], "idle");

    script.source = "return remove_member('one')".into();
    assert!(
        done(&script).0["error"]
            .as_str()
            .unwrap()
            .contains("working")
    );
    script.source = "return remove_member('two')".into();
    assert_eq!(need(&script).1["kind"], "archive_chat");
    let mut deleted = block("return remove_member('one')", members, json!({}));
    answer(&mut deleted, children(&[]));
    answer(
        &mut deleted,
        json!({"kind":"list_chats","items":[],"total":0}),
    );
    assert_eq!(done(&deleted).0["archived"], false);
}
