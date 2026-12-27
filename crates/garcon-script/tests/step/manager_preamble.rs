use garcon_contract::script::{
    ScriptAnswer, ScriptCall, ScriptErrorCode, ScriptObject, ScriptOutcome, ScriptProfile,
    ScriptReturn, ScriptStepReply, ScriptStepRequest,
};
use garcon_contract::script_library::parse_library;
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
    assert_eq!(done(&again).0["members"][0]["chat_id"], CHILD);
}

#[test]
fn a_lost_roster_is_rebuilt_from_every_page_of_references() {
    let mut script = block("return roster(removed=True)", json!({}), json!({}));
    let mut first = children(&[
        child("storage", CHILD, false),
        child("audit", "1700000000000002", true),
    ]);
    first["next_offset"] = json!(2);
    first["total"] = json!(4);
    answer(&mut script, first);
    let mut unrelated = child("other", "1700000000000004", false);
    unrelated["ref"] = json!("amp-1");
    let mut last = children(&[unrelated, child("storage", "1700000000000003", false)]);
    last["total"] = json!(4);
    let second = answer(&mut script, last);
    assert_eq!(second["offset"], 2);
    let (result, state) = done(&script);
    assert_eq!(
        result["members"],
        json!([
            {"label":"audit","description":"Owns audit","chat_id":"1700000000000002","state":"removed","turn_id":"first","phase":"idle"},
            {"label":"storage","description":"Owns storage","chat_id":CHILD,"state":"active","turn_id":"first","phase":"idle"},
        ])
    );
    assert_eq!(
        result["duplicates"],
        json!([{"label":"storage","chat_id":"1700000000000003"}])
    );
    assert_eq!(state["manager:members"]["storage"]["chat_id"], CHILD);
}

#[test]
fn stored_fields_and_aliases_apply_on_top_of_the_shipped_profile() {
    let add = "return add_member('audit', 'Check inputs', profile='review')";
    for (spec, model, effort) in [
        ("fast", "small", None),
        ("fast:high", "small", Some("high")),
        ("other:route:model:max", "route:model", Some("max")),
        ("other:model:default", "model", None),
    ] {
        let agent = if spec.starts_with("fast") {
            "agent"
        } else {
            "other"
        };
        let call = start(
            add,
            json!({"alias:fast":"agent:small","profile:review":{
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
fn a_fork_uses_the_calls_for_any_chat_and_an_uncertain_one_needs_confirmation() {
    let source = format!("return fork_member('copy', '{SOURCE_CHAT}', task='Review it')");
    let mut script = block(&source, json!({"manager:members":{}}), json!({}));
    let saved = json!(need(&script).2.expect("state saved before the fork"));
    let fork = answer(&mut script, json!({"kind":"fork_chat","chat_id":CHILD}));
    assert_eq!(fork["chat_id"], SOURCE_CHAT);
    let resume = answer(
        &mut script,
        json!({"kind":"resume_chat","chat_id":CHILD,"turn_id":"t","delivery":"started"}),
    );
    assert_eq!(resume["kind"], "resume_chat");
    let prompt = resume["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("This chat is a copy"));
    assert!(prompt.ends_with("Assignment:\nReview it"));
    let (_, state) = done(&script);
    let mut watch = block("return watch_members(['copy'])", state, json!({}));
    let call = answer(&mut watch, json!({"kind":"watch_turns","watch_id":"w"}));
    assert_eq!(call["turns"], json!([{"chat_id":CHILD,"turn_id":"t"}]));

    let mut confirm = block(
        &format!("return confirm_fork('copy', '{CHILD}')"),
        saved,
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
    assert_eq!(
        done(&confirm).1["manager:members"]["copy"]["state"],
        "active"
    );
}

#[test]
fn every_example_of_both_groups_runs() {
    let library = parse_library(MANAGER).unwrap();
    let mut examples = 0;
    for (name, group) in &library.groups {
        for fence in group.guidance.split("~~~python\n").skip(1) {
            let mut script = block(fence.split_once("\n~~~").unwrap().0, json!({}), json!({}));
            script.libraries = vec![selected(MANAGER, TEAM, name)];
            script.libraries[0].data = Some(Default::default());
            while let ScriptStepReply::Need { .. } = evaluate(&script) {
                let (_, call, _) = need(&script);
                let receipt = match call["kind"].as_str().unwrap() {
                    "list_child_chats" => children(&[]),
                    "start_child_chat" => {
                        started(&format!("17000000000000{:02}", script.answers.len()))
                    }
                    "watch_child_turns" => json!({"kind":"watch_child_turns","watch_id":"w"}),
                    "reply_parent" => {
                        json!({"kind":"reply_parent","turn_id":"t","delivery":"started"})
                    }
                    other => panic!("{other}"),
                };
                answer(&mut script, receipt);
            }
            done(&script);
            examples += 1;
        }
    }
    assert_eq!(examples, 3);
}
