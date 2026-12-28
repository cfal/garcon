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

#[test]
fn chats_write_only_their_chosen_profile() {
    for name in ["medium", "ultra"] {
        let mut script = amp(&format!(
            "amp_save('profile:{name}', {{'oracle':['fable']}})\nreturn amp_configure(profile='{name}')"
        ));
        record(
            &mut script,
            json!({"kind":"set_preamble_data","id":PANEL,"key":format!("profile:{name}"),"value":{"oracle":["fable"]}}),
            json!({"kind":"preamble_data"}),
        );
        assert_eq!(value(&script)["oracle"][0]["model"], "fable");
    }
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

fn listed(source: &str, refs: &[String]) -> ScriptStepRequest {
    let mut script = amp(source);
    let items:Vec<_>=refs.iter().enumerate().rev().map(|(i,name)|json!({
        "ref":name,"turn_id":"start","chat_id":format!("17000000000000{i:02}"),"executor_id":"local",
        "title":"Renamed","agent_id":"codex","project_path":"/work","tags":[],"pinned":false,
        "unread":false,"archived":false,"phase":"idle"
    })).collect();
    record(
        &mut script,
        json!({"kind":"list_child_chats","limit":100,"offset":0}),
        json!({"kind":"list_child_chats","items":items,"total":refs.len()}),
    );
    script
}

fn page(script: &mut ScriptStepRequest, i: usize, offset: u32, text: &str, more: bool) {
    let id = format!("17000000000000{i:02}");
    let ScriptStepReply::Need {
        call: ScriptCall::GetChildTurn(turn),
        ..
    } = evaluate(script)
    else {
        panic!("expected turn")
    };
    let mut result = json!({"kind":"get_child_turn","chat_id":id,"turn_id":"start","status":"completed","text":text,"incomplete":false});
    if more {
        result["next_offset"] = json!(offset as usize + text.len());
    }
    record(
        script,
        json!({"kind":"get_child_turn","chat_id":id,"turn_id":"start","offset":offset,"limit_bytes":turn.limit_bytes}),
        result,
    );
}

#[test]
fn collect_pages_five_reviewers_and_recovers_a_silent_reporter() {
    let mut refs: Vec<_> = (1..=5).map(|i| format!("amp-oracle-1-{i}")).collect();
    refs.push("amp-reporter-2-1".into());
    let mut script = listed("return amp_collect()", &refs);
    page(&mut script, 0, 0, "first", true);
    page(&mut script, 0, 5, " page", false);
    for i in 1..5 {
        page(&mut script, i, 0, "more", false);
    }
    assert_eq!(
        answer_call(&mut script, false)["call"]["idempotency_key"],
        "amp-oracle-1"
    );
    page(&mut script, 5, 0, "evidence", false);
    answer_call(&mut script, false);
    let result = value(&script);
    assert!(
        result["reports"][0]
            .as_str()
            .unwrap()
            .contains("first page")
    );
    assert!(result["reports"][1].as_str().unwrap().contains("evidence"));
    assert_eq!(result["later"], json!([]));
}

#[test]
fn deferred_calls_are_finished_and_deletion_is_bounded() {
    let refs: Vec<_> = (1..=8).map(|i| format!("amp-finder-{i}-1")).collect();
    let mut script = listed("return amp_collect()", &refs);
    for i in 0..7 {
        page(&mut script, i, 0, "answer", false);
        answer_call(&mut script, false);
    }
    let result = value(&script);
    assert_eq!(result["running"], json!([]));
    assert_eq!(result["later"], json!(["amp-finder-8"]));
    let refs: Vec<_> = (1..=16).map(|i| format!("amp-oracle-1-{i}")).collect();
    let mut delete = listed("return amp_delete('amp-oracle-1')", &refs);
    for _ in 0..15 {
        answer_call(&mut delete, false);
    }
    assert_eq!(value(&delete).as_array().unwrap().len(), 1);
}

#[test]
fn oversized_result_returns_a_continuation_and_a_single_marked_row() {
    let mut script = listed("return amp_collect()", &["amp-oracle-1-1".into()]);
    let mut offset = 0;
    loop {
        let ScriptStepReply::Need { call, .. } = evaluate(&script) else {
            panic!("missing turn or row")
        };
        if let ScriptCall::AddRow(row) = call {
            assert!(row.body.contains("cut"));
            answer_call(&mut script, false);
            break;
        }
        let limit = json!(call)["limit_bytes"].as_u64().unwrap_or(10000) as usize;
        page(&mut script, 0, offset, &"x".repeat(limit), true);
        offset += limit as u32;
        assert!(script.answers.len() < 16);
    }
    let result = value(&script);
    let turn = &result["reports"][0]["turns"][0];
    assert_eq!(turn["chat_id"], "1700000000000000");
    assert_eq!(turn["turn_id"], "start");
    assert_eq!(turn["next_offset"], offset);
    assert!(serde_json::to_vec(&result).unwrap().len() < 65536);
}

#[test]
fn reporter_prompt_carries_batch_ref_and_long_titles_are_bounded() {
    let mut script = amp(&format!(
        "amp_configure(roles={{'reporter':['claude:{}[1m]:high','inherit']}})\nreporter('brief')",
        "a".repeat(120)
    ));
    answer_call(&mut script, false);
    for i in 1..=2 {
        let call = answer_call(&mut script, false);
        let start = &call["call"];
        assert_eq!(start["ref"], format!("amp-reporter-1-{i}"));
        assert!(start["title"].as_str().unwrap().len() <= 120);
        assert!(
            start["prompt"]
                .as_str()
                .unwrap()
                .contains("report(\"amp-reporter-1\")")
        );
    }
}

#[test]
fn large_batches_defer_without_a_second_row() {
    let refs = ["amp-finder-1-1".into(), "amp-finder-2-1".into()];
    let mut script = listed("return amp_collect()", &refs);
    page(&mut script, 0, 0, &"a".repeat(6000), false);
    answer_call(&mut script, false);
    page(&mut script, 1, 0, &"b".repeat(6000), false);
    let ScriptStepReply::Done {
        chat_data,
        result: ScriptReturn::Value(first),
    } = evaluate(&script)
    else {
        panic!("expected deferral")
    };
    assert_eq!(json!(first)["later"], json!(["amp-finder-2"]));
    let mut next = listed("return amp_collect()", &refs);
    next.profile = ScriptProfile::Interactive {
        args: None,
        chat_data,
    };
    page(&mut next, 1, 0, &"b".repeat(6000), false);
    assert_eq!(
        answer_call(&mut next, false)["call"]["idempotency_key"],
        "amp-finder-2"
    );
    assert_eq!(value(&next)["later"], json!([]));
}

#[test]
fn an_unknown_start_after_restart_falls_back_to_the_last_message() {
    let mut script = listed("return amp_collect()", &["amp-reporter-3-1".into()]);
    let ScriptStepReply::Need {
        call: ScriptCall::GetChildTurn(turn),
        ..
    } = evaluate(&script)
    else {
        panic!("expected start turn")
    };
    let id = "1700000000000000";
    record(
        &mut script,
        json!({"kind":"get_child_turn","chat_id":id,"turn_id":"start","offset":0,"limit_bytes":turn.limit_bytes}),
        json!({"kind":"get_child_turn","chat_id":id,"turn_id":"start","status":"unknown","incomplete":false}),
    );
    record(
        &mut script,
        json!({"kind":"read_chat","chatId":id,"limit":1}),
        json!({"kind":"read_chat","chatId":id,"transcriptViewId":"view","truncated":false,"messages":[{"ordinal":1,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"recovered"}}]}),
    );
    assert_eq!(answer_call(&mut script, false)["call"]["body"], "recovered");
    assert_eq!(value(&script)["later"], json!([]));
}
