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
    let mut starts = 0;
    for _ in 0..10 {
        if answer_call(&mut script, false)["call"]["kind"] == "start_child_chat" {
            starts += 1;
        }
    }
    assert_eq!(starts, 4);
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
        "{example}\namp_reset('profile:medium')\nreturn amp_settings()"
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
        json!({"kind":"delete_preamble_data","id":PANEL,"key":"profile:medium"}),
        json!({"kind":"preamble_data"}),
    );
    assert_eq!(value(&script)["chat"]["oracle"], json!(["opus:high"]));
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
