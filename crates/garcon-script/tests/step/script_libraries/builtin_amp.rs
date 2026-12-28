use super::*;

const SOURCE: &str = include_str!("../../../../garcon-stores/src/preambles/garcon-amp.py");

fn amp(source: &str) -> ScriptStepRequest {
    let mut script = request(source, vec![selected(SOURCE, PANEL, "default")]);
    script.libraries[0].data = Some(Default::default());
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(Default::default()),
    };
    script
}

fn value(script: &ScriptStepRequest) -> Value {
    let reply = evaluate(script);
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(value),
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    json!(value)
}

#[test]
fn default_inherits_every_role() {
    assert_eq!(
        value(&amp("return amp_configure()")),
        json!({
            "oracle":[{}],"finder":[{}],"librarian":[{}],"reporter":[{}]
        })
    );
}

#[test]
fn resolves_specs_and_overlays() {
    let mut script = amp(
        "return amp_configure(roles={'oracle':['inherit','opus','fable:high','agy:test:default','pi:vendor:m:off','opencode:fireworks-ai:accounts/x/models/y:high']})",
    );
    script.libraries[0].data = Some(
        serde_json::from_value(json!({
            "alias:opus":"codex:sample","default-profile":"medium",
            "profile:medium":{"finder":["inherit"]},"unknown":42
        }))
        .unwrap(),
    );
    let roles = value(&script);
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
    use garcon_contract::script::ScriptFailureDetail;
    for (source, expected) in [
        ("oracle('check', specs=['inherit','opsu'])", "alias:opsu"),
        ("amp_configure(profile='missing')", "profile:missing"),
        ("amp_save('profile:test', {'oracle':['bad']})", "alias:bad"),
    ] {
        let reply = evaluate(&amp(source));
        assert!(
            matches!(&reply, ScriptStepReply::Failed {
            detail: Some(ScriptFailureDetail::MissingPreambleKey { key }), ..
        } if key == expected),
            "{reply:?}"
        );
    }
}

#[test]
fn malformed_second_spec_and_broken_storage_fail_before_any_call() {
    for bad in ["opus:", "pi:m:low", "codex::high", "pi:bad/name:m:high"] {
        let script = amp(&format!("oracle('check', specs=['inherit','{bad}'])"));
        let reply = evaluate(&script);
        assert!(matches!(reply, ScriptStepReply::Failed { .. }), "{reply:?}");
    }
    let mut script = amp("finder('check')");
    script.libraries[0].data = Some(serde_json::from_value(json!({"profile:default":42})).unwrap());
    let reply = evaluate(&script);
    assert!(matches!(reply, ScriptStepReply::Failed { .. }), "{reply:?}");
}

#[test]
fn host_decides_which_agents_models_and_efforts_exist() {
    let mut script = amp("oracle('check', specs=['custom:sample:extended'])");
    answer_call(&mut script, false);
    let start = answer_call(&mut script, true);
    assert_eq!(start["call"]["agent_id"], "custom");
    assert_eq!(start["call"]["reasoning_effort"], "extended");
    assert!(matches!(evaluate(&script), ScriptStepReply::Failed { .. }));
}

fn answer_call(script: &mut ScriptStepRequest, fail: bool) -> Value {
    let reply = evaluate(script);
    let ScriptStepReply::Need {
        index,
        call,
        chat_data,
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert!(call.is_valid());
    let receipt = match &call {
        ScriptCall::AddRow(_) => {
            json!({"kind":"add_row","chat_id":CHILD,"transcript_view_id":"view","ordinal":1,"duplicate":false})
        }
        ScriptCall::StartChildChat(_) => {
            json!({"kind":"start_child_chat","chat_id":format!("17000000000000{index:02}"),"turn_id":"turn"})
        }
        ScriptCall::DeleteChildChat(_) => {
            json!({"kind":"delete_child_chat","chat_id":json!(call)["chat_id"]})
        }
        ScriptCall::WatchChildTurns(_) => json!({"kind":"watch_child_turns","watch_id":"watch"}),
        _ => panic!("{call:?}"),
    };
    script.answers.push(ScriptAnswer {
        index,
        call_digest: call.digest().unwrap(),
        outcome: if fail {
            ScriptOutcome::Refused {
                message: "second start refused".into(),
            }
        } else {
            ScriptOutcome::Success(serde_json::from_value(receipt).unwrap())
        },
    });
    json!({"call":call,"data":chat_data})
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
    assert!(matches!(evaluate(&script), ScriptStepReply::Failed { .. }));
    let mut next = amp("oracle('again')");
    next.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(serde_json::from_value(first["data"].clone()).unwrap()),
    };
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
fn amp_keeps_consult_private() {
    let library = selected(SOURCE, PANEL, "default");
    assert!(!library.exports.iter().any(|name| name == "consult"));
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
    let reply = evaluate(&script);
    assert!(matches!(reply, ScriptStepReply::Done { .. }), "{reply:?}");
}

#[test]
fn guidance_changes_only_the_shared_oracle_and_reset_restores_defaults() {
    let parsed = parse_library(SOURCE).unwrap();
    let example = parsed.groups["default"]
        .guidance
        .split("~~~python\n")
        .nth(2)
        .unwrap()
        .split_once("\n~~~")
        .unwrap()
        .0;
    let mut script = amp(&format!(
        "{example}\namp_save('default-profile', 'default')\namp_reset('profile:medium')\nreturn amp_settings()"
    ));
    script.libraries[0].data = Some(
        serde_json::from_value(json!({
            "default-profile":"medium","profile:medium":{"finder":["inherit"]}
        }))
        .unwrap(),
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
        value(&script)["profiles"]["medium"]["oracle"],
        json!(["opus:high"])
    );
}

#[test]
fn ships_only_shared_defaults_and_resolves_a_new_alias() {
    let settings = value(&amp("return amp_settings()"));
    assert_eq!(
        settings["aliases"],
        json!({
            "opus":"claude:opus", "fable":"claude:fable", "terra":"codex:gpt-5.6-terra",
            "sol":"codex:gpt-6.1-sol", "glm":"opencode:fireworks-ai:accounts/fireworks/models/glm-5p3"
        })
    );
    assert_eq!(settings["default-profile"], "default");
    assert_eq!(
        value(&amp("return sorted(amp_settings()['profiles'])")),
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
        value(&script)["finder"],
        json!([{"agent_id":"codex","model":"sample","reasoning_effort":"low"}])
    );
}

#[test]
fn invalid_batches_stop_before_a_call() {
    for source in [
        "amp_delete('amp')",
        "amp_delete('amp-oracle')",
        "amp_delete('amp-finder-1-1')",
        "oracle('check',specs=['inherit' for i in range(15)])",
        "amp_save('alias:x','opus:high')",
        "amp_reset('profile:default')",
    ] {
        assert!(
            matches!(evaluate(&amp(source)), ScriptStepReply::Failed { .. }),
            "{source}"
        );
    }
}

#[test]
fn broken_settings_can_be_inspected_and_reset() {
    let data = json!({"default-profile":"gone","alias:bad":"pi:missing","profile:medium":{"typo":["inherit"]},"profile:test":{"oracle":["missing"]}});
    let mut script = amp("return amp_settings()");
    script.libraries[0].data = Some(serde_json::from_value(data).unwrap());
    let result = value(&script);
    for key in [
        "default-profile",
        "alias:bad",
        "profile:medium",
        "profile:test",
    ] {
        assert!(result["problems"][key].is_string(), "{result}");
    }
    script.source = "amp_configure(profile='medium')\nfinder('check')".into();
    assert!(matches!(evaluate(&script), ScriptStepReply::Failed { .. }));
    script.source = "amp_reset('profile:medium')".into();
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

fn listed(source: &str, refs: &[String]) -> ScriptStepRequest {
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
        value(&script),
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
        value(&script),
        json!({"watching":["amp-oracle-1"],"later":[],"reporters":[]})
    );
}

#[test]
fn deletion_is_bounded() {
    let refs: Vec<_> = (1..=16).map(|i| format!("amp-oracle-1-{i}")).collect();
    let mut delete = listed("return amp_delete('amp-oracle-1')", &refs);
    for _ in 0..15 {
        answer_call(&mut delete, false);
    }
    assert_eq!(value(&delete).as_array().unwrap().len(), 1);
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
        assert!(
            matches!(evaluate(&amp(source)), ScriptStepReply::Failed { .. }),
            "{source}"
        );
    }
    let mut script = amp("return amp_settings()");
    script.libraries[0].data = Some(
        serde_json::from_value(json!({
            "profile:default":{"reporter":["inherit","inherit"]},
            "profile:test":{"finder":"opus"}
        }))
        .unwrap(),
    );
    let problems = &value(&script)["problems"];
    assert!(problems["profile:default"].is_string());
    assert!(problems["profile:test"].is_string());
    for source in [
        "reporter('brief')",
        "amp_save('profile:default',{'oracle':['inherit']})",
    ] {
        script.source = source.into();
        assert!(
            matches!(evaluate(&script), ScriptStepReply::Failed { .. }),
            "{source}"
        );
    }
}

#[test]
fn collection_defers_only_watches_that_exceed_the_remaining_budget() {
    let refs: Vec<_> = (1..=17).map(|i| format!("amp-finder-{i}-1")).collect();
    let mut script = listed("return amp_collect()", &refs);
    let mut watches = vec![];
    for _ in 0..15 {
        watches.push(answer_call(&mut script, false)["call"]["ref"].clone());
    }
    assert_eq!(
        value(&script),
        json!({"watching":watches,"reporters":[],"later":["amp-finder-2","amp-finder-1"]})
    );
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
        value(&script),
        json!({"watching":[],"reporters":[],"later":[]})
    );
    script.source = "return amp_delete('amp-finder-1')".into();
    assert_eq!(value(&script), json!([]));
}

fn reporter_read(script: &mut ScriptStepRequest, texts: &[&str], clipped: bool) {
    let ScriptStepReply::Need { call, index, .. } = evaluate(script) else {
        panic!("expected a read")
    };
    let ScriptCall::ReadChat(read) = &call else {
        panic!("{call:?}")
    };
    if clipped {
        assert_eq!(read.text_limit, Some(24000));
    }
    let messages:Vec<_>=texts.iter().enumerate().map(|(i,text)|json!({
        "ordinal":read.ordinal.unwrap_or(i as u64+1),"textTruncated":clipped,
        "message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":text}
    })).collect();
    script.answers.push(ScriptAnswer{index,call_digest:call.digest().unwrap(),outcome:ScriptOutcome::Success(
        garcon_contract::script::ScriptCallResult::ReadChat(serde_json::from_value(json!({
            "chatId":CHILD,"transcriptViewId":"synthetic-view","messages":messages,"truncated":false
        })).unwrap()))});
}

#[test]
fn reporter_outline_advances_past_a_wide_first_row() {
    let mut script = request(
        &format!("return outline('{CHILD}', width=30000)"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &["older", &"x".repeat(25000)], false);
    assert_eq!(value(&script)["before"], 2);
}

#[test]
fn reporter_pages_four_byte_text_in_both_views() {
    let text = "\u{1f600}".repeat(6000);
    let mut script = request(
        &format!("return outline('{CHILD}', width=6000)"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &[&text, &text], false);
    assert_eq!(value(&script)["before"], 2);
    let mut script = request(
        &format!("return read_rows('{CHILD}',[1,2])"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &[&text], false);
    reporter_read(&mut script, &[&text], false);
    assert_eq!(value(&script)["not_read"], json!([2]));
}

#[test]
fn reporter_limits_the_host_read_and_marks_truncated_text() {
    let mut script = request(
        &format!("return read_rows('{CHILD}',[1])"),
        vec![selected(SOURCE, PANEL, "reporter")],
    );
    reporter_read(&mut script, &["partial"], true);
    assert_eq!(value(&script)["rows"][0][2], "partial [clipped]");
}
