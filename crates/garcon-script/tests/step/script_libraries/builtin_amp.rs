use super::*;

const SOURCE: &str = include_str!("../../../../garcon-stores/src/preambles/garcon-amp.py");

fn amp(source: &str) -> Evaluation {
    amp_with_data(source, json!({}))
}

fn amp_with_data(source: &str, data: Value) -> Evaluation {
    let library = selected(SOURCE, PANEL, "default");
    evaluate_with_data(source, library, json!({}), data)
}

#[test]
fn default_inherits_every_role() {
    assert_eq!(
        amp("return amp_configure()").done().0,
        json!({
            "oracle":[{}],"finder":[{}],"librarian":[{}],"reporter":[{}]
        })
    );
}

#[test]
fn resolves_specs_and_overlays() {
    let script = amp_with_data(
        "return amp_configure(roles={'oracle':['inherit','opus','fable:high','agy:test:default','pi:vendor:m:off','opencode:fireworks-ai:accounts/x/models/y:high']})",
        json!({
            "alias:opus":"codex:sample","default-profile":"medium",
            "profile:medium":{"finder":["inherit"]},"unknown":42
        }),
    );
    let roles = script.done().0;
    assert_eq!(
        roles["oracle"],
        json!([
            {},{"agent_id":"codex","model":"sample"},
            {"agent_id":"claude","model":"fable","reasoning_effort":"high"},
            {"agent_id":"antigravity","model":"test"},
            {"agent_id":"pi","provider_id":"vendor","model":"m","reasoning_effort":"off"},
            {"agent_id":"opencode","provider_id":"fireworks-ai","model":"accounts/x/models/y","reasoning_effort":"high"}
        ])
    );
    assert_eq!(roles["finder"], json!([{}]));
    assert_eq!(roles["librarian"][0]["model"], "gpt-6.1-sol");
}

#[test]
fn missing_settings_name_the_key_before_any_call() {
    for (source, expected) in [
        (
            "oracle('check', specs=['inherit','opsu'])",
            "Unknown alias: opsu",
        ),
        (
            "amp_configure(profile='missing')",
            "Unknown profile: missing",
        ),
        (
            "amp_save('profile:test', {'oracle':['bad']})",
            "Unknown alias: bad",
        ),
    ] {
        assert_eq!(failure_message(&amp(source)), expected);
    }
}

#[test]
fn malformed_second_spec_and_broken_storage_fail_before_any_call() {
    for bad in [
        "opus:",
        "pi:m:low",
        "codex::high",
        "pi:bad/name:m:high",
        "a:b,c:d",
    ] {
        let script = amp(&format!("oracle('check', specs=['inherit','{bad}'])"));
        assert!(failure_message(&script).ends_with(bad));
    }
    let script = amp_with_data("finder('check')", json!({"profile:default":42}));
    let reply = &script.reply;
    assert!(matches!(reply, ScriptStepReply::Failed { .. }), "{reply:?}");
}

#[test]
fn host_decides_which_agents_models_and_efforts_exist() {
    let mut script = amp("oracle('check', specs=['custom:sample:extended'])");
    answer_call(&mut script, false);
    let start = answer_call(&mut script, true);
    assert_eq!(start["call"]["agent_id"], "custom");
    assert_eq!(start["call"]["reasoning_effort"], "extended");
    assert!(matches!(script.reply, ScriptStepReply::Failed { .. }));
}

fn answer_call(script: &mut Evaluation, fail: bool) -> Value {
    let (call, data) = (script.call().clone(), script.saved());
    assert!(call.is_valid());
    let receipt = match &call {
        ScriptCall::AddRow(_) => {
            json!({"kind":"add_row","chat_id":CHILD,"transcript_view_id":"view","ordinal":1,"duplicate":false})
        }
        ScriptCall::StartChildChat(_) => {
            let index = script.request.answers.len();
            json!({"kind":"start_child_chat","chat_id":format!("17000000000000{index:02}"),"turn_id":"turn"})
        }
        ScriptCall::DeleteChildChat(_) => {
            json!({"kind":"delete_child_chat","chat_id":json!(call)["chat_id"]})
        }
        ScriptCall::WatchChildTurns(_) => json!({"kind":"watch_child_turns","watch_id":"watch"}),
        _ => panic!("{call:?}"),
    };
    if fail {
        script.settle(ScriptOutcome::Refused {
            message: "second start refused".into(),
        });
    } else {
        script.answer(receipt);
    }
    json!({"call":call,"data":data})
}

const REVIEW: &str = "oracle('review', specs=['opus','sol'], review=True)";

#[test]
fn failed_second_start_preserves_number() {
    let mut script = amp(REVIEW);
    answer_call(&mut script, false);
    let first = answer_call(&mut script, false);
    assert_eq!(first["data"]["amp:count"], 1);
    assert_eq!(
        answer_call(&mut script, true)["call"]["ref"],
        "amp-oracle-1-2"
    );
    assert!(matches!(script.reply, ScriptStepReply::Failed { .. }));
    let library = selected(SOURCE, PANEL, "default");
    let mut next = evaluate_with_data("oracle('again')", library, first["data"].clone(), json!({}));
    answer_call(&mut next, false);
    assert_eq!(
        answer_call(&mut next, false)["call"]["ref"],
        "amp-oracle-2-1"
    );
}

#[test]
fn directly_selected_specialists_cannot_use_skills_or_delegate() {
    let parsed = parse_library(SOURCE).unwrap();
    for role in ["oracle", "finder", "librarian", "reporter"] {
        let guidance = &parsed.groups[role].guidance;
        assert!(guidance.contains("Never invoke a skill."), "{role}");
        assert!(
            guidance.contains(
                "Never create, invoke, resume, message, or delegate to another agent or subagent."
            ),
            "{role}"
        );
        assert!(guidance.contains("Never use an agent, task, orchestration, or delegation tool, and never launch another coding-agent CLI or Garcon-Amp specialist."), "{role}");
    }
}

#[test]
fn combined_review_fits_one_block() {
    let mut script = amp(&format!("{REVIEW}\nfinder('find')\nlibrarian('research')"));
    let mut index = 0;
    for count in [2, 1, 1] {
        answer_call(&mut script, false);
        index += 1;
        let mut turns = vec![];
        for _ in 0..count {
            let start = answer_call(&mut script, false);
            assert_eq!(start["call"]["kind"], "start_child_chat");
            assert_eq!(start["call"]["script_permissions"], json!({}));
            turns.push(json!({"chat_id":format!("17000000000000{index:02}"),"turn_id":"turn"}));
            index += 1;
        }
        let watch = answer_call(&mut script, false);
        assert_eq!(watch["call"]["turns"], json!(turns));
        if count == 2 {
            assert_eq!(watch["call"]["title"], "Oracle review response [opus, sol]");
        }
        index += 1;
    }
    let reply = &script.reply;
    assert!(matches!(reply, ScriptStepReply::Done { .. }), "{reply:?}");
}

#[test]
fn guidance_changes_only_the_shared_oracle_and_reset_restores_defaults() {
    let parsed = parse_library(SOURCE).unwrap();
    let group = &parsed.groups["default"];
    assert!(!group.exports.iter().any(|name| name == "consult"));
    let example = group
        .guidance
        .split("~~~python\n")
        .nth(2)
        .unwrap()
        .split_once("\n~~~")
        .unwrap()
        .0;
    let mut script = amp_with_data(
        &format!(
            "{example}\namp_save('default-profile', 'default')\namp_reset('profile:medium')\nreturn amp_settings()"
        ),
        json!({
            "default-profile":"medium","profile:medium":{"finder":["inherit"]}
        }),
    );
    record(
        &mut script,
        json!({"kind":"set_preamble_data","id":PANEL,"key":"profile:medium","value":{"oracle":["fable"],"finder":["inherit"]}}),
        json!({"kind":"preamble_data"}),
    );
    record(
        &mut script,
        json!({"kind":"set_preamble_data","id":PANEL,"key":"default-profile","value":"default"}),
        json!({"kind":"preamble_data"}),
    );
    record(
        &mut script,
        json!({"kind":"delete_preamble_data","id":PANEL,"key":"profile:medium"}),
        json!({"kind":"preamble_data"}),
    );
    assert_eq!(
        script.done().0["profiles"]["medium"]["oracle"],
        json!(["opus:high"])
    );
}

#[test]
fn ships_only_shared_defaults_and_resolves_a_new_alias() {
    assert_eq!(
        amp("return amp_settings()").done().0["default-profile"],
        "default"
    );
    assert_eq!(
        amp("return sorted(amp_settings()['profiles'])").done().0,
        json!(["default", "medium", "ultra"])
    );
    let mut script = amp(
        "amp_save('alias:fast', 'codex:sample')\nreturn amp_configure(roles={'finder':['fast:low']})",
    );
    record(
        &mut script,
        json!({"kind":"set_preamble_data","id":PANEL,"key":"alias:fast","value":"codex:sample"}),
        json!({"kind":"preamble_data"}),
    );
    assert_eq!(
        script.done().0["finder"],
        json!([{"agent_id":"codex","model":"sample","reasoning_effort":"low"}])
    );
}

#[test]
fn invalid_batches_stop_before_a_call() {
    for (source, expected) in [
        ("amp_delete('amp')", "expected a complete consultation ref"),
        (
            "amp_delete('amp-oracle')",
            "expected a complete consultation ref",
        ),
        (
            "amp_delete('amp-finder-1-1')",
            "expected a complete consultation ref",
        ),
        (
            "oracle('check',specs=['inherit' for i in range(17)])",
            "Expected a list of 1 to 16 specs for oracle.",
        ),
        (
            "amp_save('alias:x','opus:high')",
            "An alias must name an agent directly: opus:high",
        ),
        (
            "amp_reset('profile:default')",
            "choose another default profile first",
        ),
    ] {
        assert_eq!(failure_message(&amp(source)), expected, "{source}");
    }
}

#[test]
fn broken_settings_can_be_inspected_and_reset() {
    let data = json!({"default-profile":"gone","alias:bad":"pi:missing","profile:medium":{"typo":["inherit"]},"profile:test":{"oracle":["missing"]}});
    let mut script = amp_with_data("return amp_settings()", data);
    let result = script.done().0;
    assert_eq!(result["default-profile"], "gone");
    assert_eq!(result["aliases"]["bad"], "pi:missing");
    assert_eq!(result["aliases"]["opus"], "claude:opus");
    assert_eq!(result["profiles"]["medium"]["typo"], json!(["inherit"]));
    assert!(result.get("problems").is_none());
    script.change(|request| {
        request.source = "amp_configure(profile='medium')\nfinder('check')".into()
    });
    assert_eq!(failure_message(&script), "unknown role: typo");
    script.change(|request| request.source = "amp_reset('profile:medium')".into());
    record(
        &mut script,
        json!({"kind":"delete_preamble_data","id":PANEL,"key":"profile:medium"}),
        json!({"kind":"preamble_data"}),
    );
}

fn child(i: usize, name: &str) -> Value {
    json!({
        "ref":name,"turn_id":"start","chat_id":format!("17000000000000{i:02}"),"executor_id":"local",
        "title":"Renamed","agent_id":"codex","project_path":"/work","tags":[],"pinned":false,
        "unread":false,"archived":false,"phase":if i==0 {"running"} else {"idle"}
    })
}

fn listed(source: &str, refs: &[String]) -> Evaluation {
    let mut script = amp(source);
    let items: Vec<_> = refs
        .iter()
        .enumerate()
        .rev()
        .map(|(i, name)| child(i, name))
        .collect();
    record(
        &mut script,
        json!({"kind":"list_child_chats","limit":100,"offset":0}),
        json!({"kind":"list_child_chats","items":items,"total":refs.len()}),
    );
    script
}

#[test]
fn collection_watches_five_renamed_reviewers_and_lists_reporters() {
    let mut refs: Vec<_> = (1..=5).map(|i| format!("amp-oracle-1-{i}")).collect();
    refs.push("amp-reporter-2-1".into());
    let mut script = listed("return amp_collect()", &refs);
    let watch = answer_call(&mut script, false);
    let turns: Vec<_> = (0..5)
        .map(|i| json!({"chat_id":format!("17000000000000{i:02}"),"turn_id":"start"}))
        .collect();
    assert_eq!(watch["call"]["turns"], json!(turns));
    assert_eq!(watch["call"]["ref"], "amp-oracle-1");
    assert_eq!(watch["call"]["color"], "0891b2,22d3ee");
    assert_eq!(watch["call"]["collapsible"], true);
    assert_eq!(
        script.done().0,
        json!({"watching":["amp-oracle-1"],"later":[],"reporters":[{"ref":"amp-reporter-2","chat_id":"1700000000000005","title":"Renamed","phase":"idle"}]})
    );
}

#[test]
fn collection_repeats_only_the_requested_running_watch() {
    let mut script = listed(
        "return amp_collect('amp-oracle-1')",
        &[
            "amp-oracle-1-1".into(),
            "amp-oracle-1-2".into(),
            "amp-finder-2-1".into(),
            "amp-reporter-3-1".into(),
        ],
    );
    let replay = answer_call(&mut script, false);
    assert_eq!(replay["call"]["title"], "Oracle response amp-oracle-1");
    assert_eq!(
        script.done().0,
        json!({"watching":["amp-oracle-1"],"later":[],"reporters":[]})
    );
}

#[test]
fn deletion_is_bounded() {
    let refs: Vec<_> = (1..=64).map(|i| format!("amp-oracle-1-{i}")).collect();
    let mut delete = listed("return amp_delete('amp-oracle-1')", &refs);
    for _ in 0..63 {
        answer_call(&mut delete, false);
    }
    assert_eq!(delete.done().0.as_array().unwrap().len(), 1);
}

#[test]
fn reporter_prompt_carries_batch_ref_and_long_titles_are_bounded() {
    let mut script = amp(&format!(
        "amp_configure(roles={{'reporter':['claude:{}[1m]:high']}})\nreporter('brief')",
        "a".repeat(120)
    ));
    answer_call(&mut script, false);
    let call = answer_call(&mut script, false);
    let start = &call["call"];
    assert_eq!(start["ref"], "amp-reporter-1-1");
    assert!(start["title"].as_str().unwrap().len() <= 120);
    assert!(
        start["prompt"]
            .as_str()
            .unwrap()
            .contains("report(\"amp-reporter-1\")")
    );
}

#[test]
fn only_one_reporter_can_share_a_consultation_ref() {
    for source in [
        "amp_configure(roles={'reporter':['inherit','inherit']})",
        "amp_save('profile:test',{'reporter':['inherit','inherit']})",
    ] {
        assert_eq!(
            failure_message(&amp(source)),
            "Choose exactly one Reporter."
        );
    }
    let mut script = amp_with_data(
        "return amp_settings()",
        json!({
            "profile:default":{"reporter":["inherit","inherit"]},
            "profile:test":{"finder":"opus"}
        }),
    );
    assert_eq!(script.done().0["profiles"]["test"]["finder"], "opus");
    for source in [
        "reporter('brief')",
        "amp_save('profile:default',{'oracle':['inherit']})",
    ] {
        script.change(|request| request.source = source.into());
        assert_eq!(failure_message(&script), "Choose exactly one Reporter.");
    }
}

#[test]
fn collection_defers_only_watches_that_exceed_the_remaining_budget() {
    let refs: Vec<_> = (1..=65).map(|i| format!("amp-finder-{i}-1")).collect();
    let mut script = listed("return amp_collect()", &refs);
    let mut watches = vec![];
    for _ in 0..63 {
        watches.push(answer_call(&mut script, false)["call"]["ref"].clone());
    }
    assert_eq!(
        script.done().0,
        json!({"watching":watches,"reporters":[],"later":["amp-finder-2","amp-finder-1"]})
    );
}

#[test]
fn a_search_that_uses_every_call_fails_instead_of_repeating_refs() {
    let mut script = amp("return amp_collect()");
    for page in 1..=64 {
        script.answer(json!({
            "kind":"list_child_chats","items":[child(1, "amp-oracle-1-1")],"total":65,"next_offset":page
        }));
    }
    let message = "Too many child chats to search. Delete finished ones in Garcon.";
    assert_eq!(failure_message(&script), message);
    script.change(|request| request.source = "return amp_delete('amp-oracle-1')".into());
    assert_eq!(failure_message(&script), message);
}

#[test]
fn collection_skips_archives_and_unbound_children() {
    let mut script = amp("return amp_collect()");
    let mut first = child(0, "amp-finder-1-1");
    first["archived"] = json!(true);
    let mut second = child(1, "amp-reporter-2-1");
    second.as_object_mut().unwrap().remove("turn_id");
    record(
        &mut script,
        json!({"kind":"list_child_chats","limit":100,"offset":0}),
        json!({"kind":"list_child_chats","items":[first,second],"total":2}),
    );
    assert_eq!(
        script.done().0,
        json!({"watching":[],"reporters":[],"later":[]})
    );
    script.change(|request| request.source = "return amp_delete('amp-finder-1')".into());
    assert_eq!(script.done().0, json!([]));
}

fn reporter_read(script: &mut Evaluation, texts: &[&str], clipped: bool) {
    let ScriptCall::ReadChat(read) = script.call() else {
        panic!("{:?}", script.reply)
    };
    if clipped {
        assert_eq!(read.text_limit, Some(24000));
    }
    let messages:Vec<_>=texts.iter().enumerate().map(|(i,text)|json!({
        "ordinal":read.ordinal.unwrap_or(i as u64+1),"textTruncated":clipped,
        "message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":text}
    })).collect();
    script.settle(ScriptOutcome::Success(
        garcon_contract::script::ScriptCallResult::ReadChat(serde_json::from_value(json!({
            "chatId":CHILD,"transcriptViewId":"synthetic-view","messages":messages,"truncated":false
        })).unwrap())));
}

#[test]
fn reporter_outline_advances_past_a_wide_first_row() {
    let mut script = request(
        &format!("return outline('{CHILD}', width=30000)"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &["older", &"x".repeat(25000)], false);
    assert_eq!(script.done().0["before"], 2);
}

#[test]
fn reporter_pages_four_byte_text_in_both_views() {
    let text = "\u{1f600}".repeat(6000);
    let mut script = request(
        &format!("return outline('{CHILD}', width=6000)"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &[&text, &text], false);
    assert_eq!(script.done().0["before"], 2);
    let mut script = request(
        &format!("return read_rows('{CHILD}',[1,2])"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &[&text], true);
    reporter_read(&mut script, &[&text], false);
    let page = script.done().0;
    assert_eq!(page["rows"][0][2], format!("{text} [clipped]"));
    assert_eq!(page["not_read"], json!([2]));
}
