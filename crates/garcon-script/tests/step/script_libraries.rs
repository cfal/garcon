use garcon_contract::script::{
    SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptErrorCode, ScriptOutcome, ScriptProfile,
    ScriptReturn, ScriptStepReply, ScriptStepRequest,
};
use garcon_contract::script_library::{
    MAX_LIBRARY_BYTES, MAX_SELECTED_BYTES, ScriptLibrary, parse_library,
};
use garcon_script::Interrupt;
use serde_json::{Value, json};

const MANAGER: &str =
    include_str!("../../../garcon-stores/src/preambles/bundled/garcon-manager.py");
const AMP: &str = include_str!("../../../garcon-stores/src/preambles/bundled/garcon-amp.py");
const TEAM: &str = "11111111-1111-4111-8111-111111111111";
const PANEL: &str = "22222222-2222-4222-8222-222222222222";
const CHILD: &str = "1700000000000001";

fn selected(source: &str, id: &str, group: &str) -> ScriptLibrary {
    assert!(source.len() <= MAX_LIBRARY_BYTES);
    parse_library(source).unwrap().select(id, group).unwrap()
}

fn request(source: &str, libraries: Vec<ScriptLibrary>) -> ScriptStepRequest {
    assert!(libraries.iter().map(|lib| lib.source.len()).sum::<usize>() <= MAX_SELECTED_BYTES);
    ScriptStepRequest {
        version: SCRIPT_VERSION,
        profile: ScriptProfile::Interactive {
            args: None,
            persist: None,
        },
        source: source.into(),
        libraries,
        answers: vec![],
    }
}

fn evaluate(script: &ScriptStepRequest) -> ScriptStepReply {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    garcon_script::step(script, &Interrupt::new()).unwrap()
}

fn record(script: &mut ScriptStepRequest, expected: Value, receipt: Value) {
    record_checked(script, receipt, |call| {
        assert_eq!(
            call,
            &serde_json::from_value::<ScriptCall>(expected).unwrap()
        );
    });
}

fn record_checked(script: &mut ScriptStepRequest, receipt: Value, check: impl FnOnce(&ScriptCall)) {
    let reply = evaluate(script);
    let ScriptStepReply::Need { index, call } = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(index as usize, script.answers.len());
    check(&call);
    script.answers.push(ScriptAnswer {
        index,
        call_digest: call.digest().unwrap(),
        outcome: ScriptOutcome::Success(serde_json::from_value(receipt).unwrap()),
    });
}

fn authored_line(source: &str, fragment: &str) -> u32 {
    let index = source
        .lines()
        .position(|line| line.contains(fragment))
        .unwrap();
    u32::try_from(index + 1).unwrap()
}

fn location(script: &ScriptStepRequest, code: ScriptErrorCode, file: &str, line: u32) {
    let reply = evaluate(script);
    let ScriptStepReply::Failed {
        code: actual,
        library_id,
        line: position,
        message,
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(actual, code, "{message}");
    assert_eq!(library_id.as_deref(), (file != "main").then_some(file));
    assert_eq!(position, Some(line), "{message}");
    assert!(message.contains(&format!("{file}.py:{line}:")), "{message}");
    assert!(!message.contains("sensitive"));
}

fn record_roster(script: &mut ScriptStepRequest, items: Vec<Value>) {
    record(
        script,
        json!({"kind":"list_children","limit":100,"offset":0}),
        json!({"kind":"list_children","items":items,"page":{"limit":100,"offset":0,"total":items.len(),"hasMore":false}}),
    );
}

fn teammate(id: &str) -> Value {
    json!({"ref":"team-review","chatId":id,"turnId":"a","executorId":"local","title":"review","agentId":"codex"})
}

#[test]
fn manager_replays_roster_launch_steering_and_retirement() {
    let mut script = request(
        "ROSTER = 'local'\nadd_agent(task='Assess', label='review')\nmessage_team('review', 'Check')\nreturn remove_agent('review')",
        vec![selected(MANAGER, TEAM, "default")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    record_roster(&mut script, vec![]);
    record(
        &mut script,
        json!({"kind":"start_chat","prompt":"Assess","title":"review","ref":"team-review","preambles":[format!("{TEAM}:member")]}),
        json!({"kind":"start_chat","chat_id":CHILD,"turn_id":"a"}),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    record(
        &mut script,
        json!({"kind":"resume_chat","chat_id":CHILD,"prompt":"Check","notify":false,"allow_steer":true}),
        json!({"kind":"resume_chat","chat_id":CHILD,"turn_id":"a","delivery":"steered"}),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    record(
        &mut script,
        json!({"kind":"retire_child","chat_id":CHILD}),
        json!({"kind":"retire_child","chat_id":CHILD}),
    );
    assert_eq!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value(json!({"chat_id":CHILD})).unwrap()),
            persist: Some(serde_json::from_value(json!({"garcon_manager_roster":{}})).unwrap())
        }
    );
    script.answers[1].call_digest = "f".repeat(64);
    location(
        &script,
        ScriptErrorCode::HistoryMismatch,
        TEAM,
        authored_line(MANAGER, "child = start_chat"),
    );
}

#[test]
fn manager_checks_membership_and_only_forwards_target_options() {
    let mut script = request(
        "return add_agent('review', 'Assess', agent_id='codex', model='selected', provider_id='configured', executor_id='local', reasoning_effort='low', permission_mode='plan')",
        vec![selected(MANAGER, TEAM, "default")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    record_roster(&mut script, vec![]);
    record(
        &mut script,
        json!({"kind":"start_chat","prompt":"Assess","ref":"team-review","title":"review",
            "agent_id":"codex","model":"selected","provider_id":"configured","executor_id":"local",
            "reasoning_effort":"low","permission_mode":"plan","preambles":[format!("{TEAM}:member")]}),
        json!({"kind":"start_chat","chat_id":CHILD,"turn_id":"a"}),
    );
    let ScriptStepReply::Done {
        persist: Some(roster),
        ..
    } = evaluate(&script)
    else {
        panic!("missing roster");
    };
    assert_eq!(json!(roster)["garcon_manager_roster"]["review"], CHILD);
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(roster),
    };
    script.source = "return message_team('review', 'Check')".into();
    for (items, error) in [
        (vec![], "Check missing or changed child"),
        (
            vec![teammate("1700000000000002")],
            "Check missing or changed child",
        ),
        (
            vec![teammate(CHILD), teammate("1700000000000002")],
            "Ambiguous child reference",
        ),
    ] {
        script.answers.clear();
        record_roster(&mut script, items);
        let ScriptStepReply::Done {
            result: ScriptReturn::Value(result),
            persist,
        } = evaluate(&script)
        else {
            panic!("stale member received a message")
        };
        assert_eq!(json!(result)["error"], error);
        assert_eq!(json!(persist)["garcon_manager_roster"]["review"], CHILD);
    }
}

#[test]
fn a_full_child_page_allows_member_actions_but_no_new_launch() {
    let mut script = request(
        "return add_agent('extra', 'Assess')",
        vec![selected(MANAGER, TEAM, "default")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    let children = (1..=100)
        .map(|i| {
            let mut child = teammate(&format!("1700000000000{i:03}"));
            if i > 1 {
                child.as_object_mut().unwrap().remove("ref");
            }
            child
        })
        .collect();
    record_roster(&mut script, children);
    let reply = evaluate(&script);
    assert!(
        matches!(&reply, ScriptStepReply::Done { result: ScriptReturn::Value(result), .. }
            if json!(result)["error"].as_str().is_some_and(|message| message.contains("100"))),
        "{reply:?}"
    );
    script.source = "return message_team('review', 'Check')".into();
    assert!(
        matches!(evaluate(&script), ScriptStepReply::Need { call: ScriptCall::ResumeChat(target), .. } if target.chat_id.as_str() == CHILD)
    );
    script.source = "return remove_agent('review')".into();
    assert!(
        matches!(evaluate(&script), ScriptStepReply::Need { call: ScriptCall::RetireChild(target), .. } if target.chat_id.as_str() == CHILD)
    );
}

#[test]
fn bundled_helpers_reject_positional_options_and_unknown_keywords_before_dispatch() {
    let mut script = request(
        "",
        vec![
            selected(MANAGER, TEAM, "default"),
            selected(AMP, PANEL, "default"),
        ],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    for source in [
        "return add_agent('review', 'Assess', {'model': 'selected'})",
        "return add_agent('review', 'Assess', preambles=[])",
        "return consult('brief', 'Assess', ['oracle'])",
        "return read_answer('1700000000000001', 'a', 0)",
    ] {
        script.source = source.into();
        location(&script, ScriptErrorCode::Runtime, "main", 1);
    }
}

#[test]
fn invalid_requests_return_an_error_before_starting_any_chat() {
    for source in [
        "return add_agent('', 'Assess')",
        "return add_agent('review', 'Assess', agent_id='codex')",
        "return add_agent('review', 'Assess', provider_id='provider')",
        "return consult('-bad', 'Assess')",
        "return consult('!bad', 'Assess')",
        "return consult('bad ref', 'Assess')",
        "return consult('bad界', 'Assess')",
        "return consult('brief', 'Assess', targets=[])",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': None})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'model': None}})",
        "return consult('brief', 'Assess', roles=['finder', 'finder'])",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], archive='yes')",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'agent_id': 'codex'}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': []})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'model': '  '}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'model': 3}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'model': 'x' * 257}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'model': '界' * 86}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'model': 'ok\\nnext'}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'executor_id': 'remote'}})",
        "return consult('brief', 'x' * 48848, roles=['finder', 'oracle'])",
        "return consult('audit', '\"' * 32524, roles=['finder', 'oracle'])",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'permission_mode': 'invalid'}})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': {'prompt': 'override'}})",
    ] {
        let mut script = request(
            source,
            vec![
                selected(MANAGER, TEAM, "default"),
                selected(AMP, PANEL, "default"),
            ],
        );
        script.profile = ScriptProfile::Interactive {
            args: None,
            persist: Some(Default::default()),
        };
        let reply = evaluate(&script);
        let ScriptStepReply::Done {
            result: ScriptReturn::Value(result),
            ..
        } = reply
        else {
            panic!("{source}: {reply:?}")
        };
        assert!(json!(result)["error"].is_string());
    }
}

#[test]
fn amp_accepts_a_remote_target_with_a_full_length_utf8_model() {
    let script = request(
        "return consult('audit', 'Assess', targets={'oracle': {'executor_id': '11111111-1111-4111-8111-111111111111', 'agent_id': 'codex', 'model': '界' * 85 + 'a', 'permission_mode': 'plan'}})",
        vec![selected(AMP, PANEL, "default")],
    );
    let reply = evaluate(&script);
    let ScriptStepReply::Need {
        call: ScriptCall::StartChat(start),
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert_eq!(start.executor_id.as_deref(), Some(TEAM));
    assert_eq!(start.model.unwrap(), "界".repeat(85) + "a");
}

#[test]
fn amp_defaults_to_one_oracle_and_supports_role_specific_targets() {
    for (source, roles) in [
        ("return consult('one', 'Assess')", vec!["oracle"]),
        (
            "return consult('two', 'Assess', roles=['librarian', 'reporter'], archive=False, targets={'reporter': {'model': 'selected'}})",
            vec!["librarian", "reporter"],
        ),
    ] {
        let mut script = request(source, vec![selected(AMP, PANEL, "default")]);
        for (index, role) in roles.iter().enumerate() {
            record_checked(
                &mut script,
                json!({"kind":"start_chat","chat_id":format!("170000000000000{index}"),"turn_id":"a"}),
                |call| {
                    let ScriptCall::StartChat(start) = call else {
                        panic!("{call:?}")
                    };
                    assert!(start.prompt.starts_with(&format!("Garcon Amp {role}.")));
                    assert_eq!(
                        start.model.as_deref(),
                        (*role == "reporter").then_some("selected")
                    );
                },
            );
        }
        let ScriptStepReply::Need {
            call: ScriptCall::WatchTurns(watch),
            ..
        } = evaluate(&script)
        else {
            panic!("missing aggregate watch");
        };
        assert_eq!(watch.turns.len(), roles.len());
        assert_eq!(watch.archive, roles == ["oracle"]);
    }
}

#[test]
fn amp_uses_its_own_specialist_and_replays_ordered_turns() {
    let mut script = request(
        "def specialist(batch, role, task):\n    return 0\nwatch = consult('audit7', 'Assess', roles=['oracle', 'finder'])\nreturn read_answer(watch['turns'][0]['chat_id'], 'a', offset=5)",
        vec![
            selected(MANAGER, TEAM, "member"),
            selected(AMP, PANEL, "default"),
        ],
    );
    let other = "1700000000000002";
    for (role, id, turn) in [("oracle", CHILD, "a"), ("finder", other, "b")] {
        record_checked(
            &mut script,
            json!({"kind":"start_chat","chat_id":id,"turn_id":turn}),
            |call| {
                let ScriptCall::StartChat(start) = call else {
                    panic!("{call:?}")
                };
                assert!(start.prompt.starts_with(&format!("Garcon Amp {role}.")));
                assert!(start.prompt.ends_with("Assess"));
                assert_eq!(start.reference, Some(format!("amp-audit7-{role}")));
                assert_eq!(json!(start.script_permissions), json!({"mode":"off"}));
                assert!(!start.copy_history);
                assert!(start.preambles.is_empty());
            },
        );
    }
    record(
        &mut script,
        json!({"kind":"watch_turns","turns":[{"chat_id":CHILD,"turn_id":"a"},{"chat_id":other,"turn_id":"b"}],"ref":"audit7","archive":true}),
        json!({"kind":"watch_turns","watch_id":"w"}),
    );
    record(
        &mut script,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":5,"limit_bytes":4096}),
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":"ok","next_offset":7,"status":"completed","best_effort":false}),
    );
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(answer),
        persist: None,
    } = evaluate(&script)
    else {
        panic!("missing answer")
    };
    assert_eq!(json!(answer)["text"], "ok");
    script.answers[0].outcome = ScriptOutcome::Refused {
        message: "sensitive".into(),
    };
    location(
        &script,
        ScriptErrorCode::HostRefused,
        PANEL,
        authored_line(AMP, "return start_chat"),
    );
}

#[test]
fn member_only_sees_its_role_and_replays_without_persistence() {
    let mut script = request(
        "return message_manager('ready')",
        vec![
            selected(MANAGER, TEAM, "member"),
            selected(AMP, PANEL, "default"),
        ],
    );
    record(
        &mut script,
        json!({"kind":"reply_parent","body":"ready"}),
        json!({"kind":"reply_parent","turn_id":"a","delivery":"steered"}),
    );
    assert_eq!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(
                serde_json::from_value(json!({"turn_id":"a","delivery":"steered"})).unwrap()
            ),
            persist: None
        }
    );
    script.answers.clear();
    for source in [
        "return garcon_manager_init()",
        "return specialist('x','y','z')",
        "return persist",
    ] {
        script.source = source.into();
        location(&script, ScriptErrorCode::Syntax, "main", 1);
    }
    script.source = "return message_manager(' ')".into();
    location(
        &script,
        ScriptErrorCode::InvalidArgument,
        TEAM,
        authored_line(MANAGER, "return reply_parent"),
    );
}

#[test]
fn replayed_library_calls_do_not_own_later_failures() {
    let mut script = request(
        "message_manager('ready')",
        vec![selected(MANAGER, TEAM, "member")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    record(
        &mut script,
        json!({"kind":"reply_parent","body":"ready"}),
        json!({"kind":"reply_parent","turn_id":"a","delivery":"steered"}),
    );
    for (suffix, code, line) in [
        ("return (1, 2)", ScriptErrorCode::InvalidArgument, 1),
        ("persist['bad'] = None", ScriptErrorCode::InvalidPersist, 1),
        ("return str({})", ScriptErrorCode::InvalidArgument, 2),
        ("return 'bad' % 1", ScriptErrorCode::InvalidArgument, 2),
    ] {
        script.source = format!("message_manager('ready')\n{suffix}");
        location(&script, code, "main", line);
    }
    script.source = "return report()".into();
    for expr in ["str({})", "'bad' % 1", "reply_parent((1, 2))"] {
        let source = format!(
            "def report():\n    reply_parent('ready')\n    return {expr}\npreamble(name='Test', groups={{'default': {{'exports': [report]}}}})"
        );
        script.libraries = vec![selected(&source, TEAM, "default")];
        location(&script, ScriptErrorCode::InvalidArgument, TEAM, 3);
    }
}

#[test]
fn manager_diagnostics_use_the_original_file_after_role_filtering() {
    let mut script = request(
        "return add_agent(1, 'sensitive')",
        vec![
            selected(AMP, PANEL, "default"),
            selected(MANAGER, TEAM, "default"),
        ],
    );
    location(
        &script,
        ScriptErrorCode::Syntax,
        TEAM,
        authored_line(MANAGER, "in persist.get"),
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    location(
        &script,
        ScriptErrorCode::Runtime,
        TEAM,
        authored_line(MANAGER, "ref = \"team-\""),
    );
    script.source = "return message_manager('ready')".into();
    location(&script, ScriptErrorCode::Syntax, "main", 1);
}

#[test]
fn inline_reporter_replays_from_the_documented_declaration() {
    let example = include_str!("../../../../docs/garcon-script-preambles.md")
        .split_once("```python\n")
        .unwrap()
        .1
        .split_once("\n```")
        .unwrap()
        .0;
    let mut script = request(
        "return report('ready')",
        vec![selected(example, TEAM, "default")],
    );
    record(
        &mut script,
        json!({"kind":"reply_parent","body":"ready"}),
        json!({"kind":"reply_parent","turn_id":"a","delivery":"steered"}),
    );
    assert!(matches!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(_),
            persist: None
        }
    ));
    script.source = "return report('changed')".into();
    location(&script, ScriptErrorCode::HistoryMismatch, TEAM, 2);
}

#[test]
fn untrusted_library_paths_cannot_become_diagnostic_names() {
    let mut member = selected(MANAGER, TEAM, "member");
    member.id = "../sensitive".into();
    let script = request("return message_manager('ready')", vec![member]);
    let reply = evaluate(&script);
    let ScriptStepReply::Failed { message, .. } = reply else {
        panic!("{reply:?}")
    };
    assert!(!message.contains("sensitive"));
    assert!(!message.contains(".."));
}
