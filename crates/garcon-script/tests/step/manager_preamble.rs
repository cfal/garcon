use garcon_contract::script::{ScriptErrorCode, ScriptOutcome, ScriptProfile, ScriptStepReply};
use serde_json::{Value, json};

use super::script_libraries::{CHILD, Evaluation, MANAGER, TEAM, location, manager_line, selected};

const SOURCE_CHAT: &str = "1700000000000009";

fn block(source: &str, chat_data: Value, data: Value) -> Evaluation {
    let mut library = selected(MANAGER, TEAM, "default");
    library.data = Some(serde_json::from_value(data).unwrap());
    let mut script = super::request(source);
    script.libraries = vec![library];
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(serde_json::from_value(chat_data).unwrap()),
    };
    Evaluation::new(script)
}

fn child(label: &str, chat_id: &str, archived: bool) -> Value {
    json!({"chat_id":chat_id,"executor_id":"local","title":format!("{label}: Owns {label}"),
        "agent_id":"codex","project_path":"/synthetic","tags":[],"pinned":false,"unread":false,
        "archived":archived,"ref":format!("manager-{label}"),"turn_id":"first","phase":"idle"})
}

fn children(items: &[Value]) -> Value {
    json!({"kind":"list_child_chats","items":items,"total":items.len()})
}

fn started(chat_id: &str) -> Value {
    json!({"kind":"start_child_chat","chat_id":chat_id,"turn_id":"first"})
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
        let call = script.answer(started(&format!("170000000000001{index}")));
        assert_eq!(call["ref"], format!("manager-m{index}"));
    }
    let (members, _) = script.done();
    assert_eq!(members.as_array().unwrap().len(), 5);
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
    let (result, kept) = absent.done();
    assert!(result["error"].as_str().unwrap().contains("not repeated"));
    assert_eq!(kept["manager:members"]["review"]["state"], "starting");

    let mut present = block(add, saved.clone(), json!({}));
    present.answer(children(&[child("review", CHILD, false)]));
    let (result, found) = present.done();
    assert_eq!(result["error"], "This label is taken");
    assert_eq!(result["chat_id"], CHILD);
    assert_eq!(found["manager:members"]["review"]["state"], "active");

    let mut hidden = block("return remove_member('review')", saved, json!({}));
    hidden.answer(children(&[]));
    let (result, state) = hidden.done();
    assert_eq!(result["archived"], false);
    let mut again = block(add, state, json!({}));
    assert_eq!(again.done().0["error"], "This label is taken");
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
    ] {
        let mut refused = block(source, state.clone(), json!({}));
        refused.answer(children(&[
            child("storage", CHILD, false),
            child("storage", "1700000000000003", false),
        ]));
        assert_eq!(
            refused.done().0["chat_ids"],
            json!([CHILD, "1700000000000003"]),
            "{source}"
        );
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
        "return add_member('audit', 'Check', profile='missing')",
        "return add_member('12', 'Check')",
    ] {
        let (result, _) = block(source, json!({}), stored.clone()).done();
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
        manager_line("fields.update(stored)"),
    );
    let refused = block(
        "return add_member('audit', 'Check', profile='find')",
        members,
        data.clone(),
    );
    assert_eq!(
        refused.done().0["error"],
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
    assert_eq!(taken.done().0["error"], "An agent has this name");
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
    let saved = script.saved();
    assert_eq!(
        saved["manager:members"]["audit"],
        json!({"state":"active","chat_id":CHILD})
    );
    script.answer(
        json!({"kind":"resume_child_chat","chat_id":CHILD,"turn_id":"new","delivery":"started"}),
    );
    assert_eq!(
        script.done().1["manager:members"]["audit"]["turn_id"],
        "new"
    );

    for (source, kind) in [
        ("return read_member('audit')", "get_child_turn"),
        ("return watch_members(['audit'])", "watch_child_turns"),
    ] {
        let mut idle = block(source, saved.clone(), json!({}));
        idle.answer(status(CHILD, None));
        let (result, _) = idle.done();
        assert!(
            result["error"].as_str().unwrap().contains("unknown"),
            "{source}"
        );
        assert_eq!(result["chat_id"], CHILD);

        let mut running = block(source, saved.clone(), json!({}));
        running.answer(status(CHILD, Some("current")));
        let call = json!(running.call());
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
    script.answer(live.clone());
    script.answer(status(CHILD, Some("current")));
    script.answer(status("1700000000000003", None));
    let (rows, state) = script.done();
    assert_eq!(rows[0]["status"]["phase"], "running");
    assert_eq!(rows[1]["error"], "The chat of this member was not found");
    assert_eq!(rows[2]["status"]["phase"], "idle");
    assert_eq!(state["manager:members"]["audit"]["turn_id"], "current");

    let mut watch = block(
        "return watch_members(['audit', 'review'])",
        members.clone(),
        json!({}),
    );
    watch.answer(live.clone());
    watch.answer(status(CHILD, Some("a")));
    watch.answer(status("1700000000000003", Some("b")));
    assert_eq!(json!(watch.call())["kind"], "watch_child_turns");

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
fn a_scan_beyond_the_call_limit_starts_nothing() {
    let mut script = block("return add_member('audit', 'Check')", json!({}), json!({}));
    let mut other = child("other", CHILD, false);
    other["ref"] = json!("amp-1");
    for step in 1..=16 {
        script.answer(
            json!({"kind":"list_child_chats","items":[other],"total":17,"next_offset":step}),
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
    confirm.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
    let call = confirm.answer(json!({"kind":"list_chats","items":[item],"total":1}));
    assert_eq!(call["filter"], format!("id:{CHILD} source:{SOURCE_CHAT}"));
    assert_eq!(confirm.done().1, state);

    let mut own = block(&source, empty, json!({}));
    own.answer(json!({"kind":"chat_id","chat_id":SOURCE_CHAT}));
    assert!(
        own.done().0["error"]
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
    assert!(
        message.saved()["manager:members"]["copy"]
            .get("unused")
            .is_none()
    );
    let first = message.answer(turn.clone());
    assert_eq!(first["kind"], "resume_chat");
    let prompt = first["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("This chat is a copy"));
    assert!(prompt.ends_with("Assignment:\nReview it"));
    assert_eq!(message.answer(turn)["prompt"], "Go on");
    let (_, state) = message.done();
    let mut watch = block("return watch_members(['copy'])", state, json!({}));
    let call = watch.answer(json!({"kind":"watch_turns","watch_id":"w"}));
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
    script.answer(children(&[]));
    script.answer(first.clone());
    assert_eq!(script.answer(page(other, "idle"))["offset"], 1);
    let (result, _) = script.done();
    assert_eq!(result["members"][0]["phase"], "running");
    assert_eq!(result["members"][1]["phase"], "idle");

    script.change(|request| request.source = "return remove_member('one')".into());
    assert!(
        script.done().0["error"]
            .as_str()
            .unwrap()
            .contains("working")
    );
    script.change(|request| request.source = "return remove_member('two')".into());
    assert_eq!(json!(script.call())["kind"], "archive_chat");
    let mut deleted = block("return remove_member('one')", members, json!({}));
    deleted.answer(children(&[]));
    deleted.answer(json!({"kind":"list_chats","items":[],"total":0}));
    assert_eq!(deleted.done().0["archived"], false);
}

#[test]
fn confirming_a_fork_refuses_other_members_archived_chats_and_forks_of_the_manager() {
    let own = json!({"kind":"chat_id","chat_id":"1700000000000008"});
    let confirm = format!("return confirm_fork('copy', '{CHILD}', '{SOURCE_CHAT}')");
    for entry in [
        json!({"state":"active","chat_id":CHILD}),
        json!({"state":"duplicate","chat_ids":[CHILD,"1700000000000002"]}),
    ] {
        let mut script = block(&confirm, team(json!({ "audit": entry })), json!({}));
        script.answer(own.clone());
        let (result, _) = script.done();
        assert_eq!(result["error"], "This chat already belongs to a label");
        assert_eq!(result["label"], "audit");
    }

    let mut item = child("copy", CHILD, true);
    item.as_object_mut().unwrap().remove("ref");
    item.as_object_mut().unwrap().remove("turn_id");
    let mut archived = block(&confirm, team(json!({})), json!({}));
    archived.answer(own);
    archived.answer(json!({"kind":"list_chats","items":[item],"total":1}));
    let (result, state) = archived.done();
    assert_eq!(result["error"], "This chat is archived");
    assert_eq!(state, team(json!({})));

    let mut manager = block(&confirm, team(json!({})), json!({}));
    manager.answer(json!({"kind":"chat_id","chat_id":SOURCE_CHAT}));
    assert!(
        manager.done().0["error"]
            .as_str()
            .unwrap()
            .contains("cannot be forked")
    );
}

#[test]
fn an_unsettled_source_is_checked_before_it_is_forked() {
    for source in [
        "return fork_member('copy', 'audit')",
        "return confirm_fork('copy', '1700000000000002', 'audit')",
    ] {
        let members = team(json!({"audit":{"state":"starting"}}));
        let mut script = block(source, members, json!({}));
        script.answer(children(&[child("audit", CHILD, false)]));
        script.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
        let call = json!(script.call()).to_string();
        assert!(call.contains(CHILD), "{call}");
    }
}

#[test]
fn a_child_with_the_label_of_a_fork_never_replaces_it() {
    let other = "1700000000000002";
    let fork = json!({"state":"active","chat_id":CHILD,"source":SOURCE_CHAT});
    let members = team(json!({ "copy": fork }));
    let mut script = block("return roster()", members.clone(), json!({}));
    script.answer(children(&[child("copy", other, false)]));
    let (result, state) = script.done();
    assert_eq!(result["members"][0]["state"], "duplicate");
    assert_eq!(result["members"][0]["chat_ids"], json!([CHILD, other]));

    let message = "return message_member('copy', 'Go on')";
    let mut refused = block(message, state.clone(), json!({}));
    refused.answer(children(&[child("copy", other, false)]));
    assert_eq!(refused.done().0["chat_ids"], json!([CHILD, other]));

    let mut settled = block(message, state, json!({}));
    settled.answer(children(&[]));
    assert_eq!(json!(settled.call())["chat_id"], CHILD);
    assert_eq!(settled.saved(), members);
}

#[test]
fn a_source_with_a_duplicate_label_is_not_forked() {
    let other = "1700000000000002";
    let members = team(json!({
        "audit":{"state":"duplicate","chat_id":CHILD,"source":SOURCE_CHAT,"chat_ids":[CHILD,other]}
    }));
    for source in [
        "return fork_member('copy', 'audit')",
        "return confirm_fork('copy', '1700000000000003', 'audit')",
    ] {
        let mut script = block(source, members.clone(), json!({}));
        script.answer(children(&[child("audit", other, false)]));
        let (result, _) = script.done();
        assert_eq!(result["label"], "audit", "{source}");
        assert_eq!(result["chat_ids"], json!([CHILD, other]), "{source}");
    }
}

#[test]
fn a_child_found_while_resolving_the_source_keeps_its_label() {
    let other = "1700000000000002";
    for source in [
        "return fork_member('copy', 'audit')",
        "return confirm_fork('copy', '1700000000000003', 'audit')",
    ] {
        let members = team(json!({"audit":{"state":"starting"}}));
        let mut script = block(source, members, json!({}));
        script.answer(children(&[
            child("audit", CHILD, false),
            child("copy", other, false),
        ]));
        script.answer(json!({"kind":"chat_id","chat_id":"1700000000000008"}));
        let (result, state) = script.done();
        assert_eq!(result["error"], "This label is taken", "{source}");
        assert_eq!(state["manager:members"]["copy"]["chat_id"], other);
    }
}
