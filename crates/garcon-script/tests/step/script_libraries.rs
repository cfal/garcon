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
const CAPTAIN: &str =
    include_str!("../../../garcon-stores/src/preambles/bundled/garcon-captain.py");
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

fn persisted(source: &str, libraries: Vec<ScriptLibrary>, persist: Value) -> ScriptStepRequest {
    let mut script = request(source, libraries);
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(serde_json::from_value(persist).unwrap()),
    };
    script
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

fn child_with_ref(id: &str, reference: &str) -> Value {
    json!({"ref":reference,"chatId":id,"turnId":"a","executorId":"local","title":"child","agentId":"codex"})
}

fn done_value(script: &ScriptStepRequest) -> (Value, Option<Value>) {
    let reply = evaluate(script);
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(result),
        persist,
    } = reply
    else {
        panic!("{reply:?}")
    };
    (json!(result), persist.map(|value| json!(value)))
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
    assert_eq!(
        json!(roster)["garcon_manager_roster"]["review"],
        json!({"chat_id": CHILD, "role": "default", "description": "", "turn_id": "a"})
    );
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
        assert_eq!(
            json!(persist)["garcon_manager_roster"]["review"]["chat_id"],
            CHILD
        );
    }
}

#[test]
fn manager_supports_role_groups_descriptions_and_inspection_helpers() {
    let mut script = request(
        "add_agent('storage-review', 'Inspect migration', role='review', description='Own diff review')\ndescribe_agent('storage-review', 'Checking rollout')\nmessage_team('storage-review', 'Check retries', notify=True)\nwatch_agents(['storage-review'], ref='batch1')\nread_agent_turn('storage-review', offset=4)\nagent_status('storage-review')\nexport_agent('storage-review', output_format='markdown')\nreturn discover_agents()",
        vec![selected(MANAGER, TEAM, "default")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    let member_row = json!({"ref":"team-storage-review","chatId":CHILD,"turnId":"a","executorId":"local","title":"storage-review","agentId":"codex"});
    let extra_row = json!({"ref":"other-1","chatId":"1700000000000009","turnId":"z","executorId":"local","title":"other","agentId":"codex"});
    record_roster(&mut script, vec![]);
    record(
        &mut script,
        json!({"kind":"start_chat","prompt":"Responsibility: Own diff review\n\nInspect migration","title":"storage-review","ref":"team-storage-review","preambles":[format!("{TEAM}:review")]}),
        json!({"kind":"start_chat","chat_id":CHILD,"turn_id":"a"}),
    );
    record_roster(&mut script, vec![member_row.clone()]);
    record_roster(&mut script, vec![member_row.clone()]);
    record(
        &mut script,
        json!({"kind":"resume_chat","chat_id":CHILD,"prompt":"Check retries","notify":true,"allow_steer":true}),
        json!({"kind":"resume_chat","chat_id":CHILD,"turn_id":"b","delivery":"started"}),
    );
    record_roster(&mut script, vec![member_row.clone()]);
    record(
        &mut script,
        json!({"kind":"watch_turns","turns":[{"chat_id":CHILD,"turn_id":"b"}],"ref":"batch1","archive":false}),
        json!({"kind":"watch_turns","watch_id":"w1"}),
    );
    record_roster(&mut script, vec![member_row.clone()]);
    record(
        &mut script,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"b","offset":4,"limit_bytes":4096}),
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"b","text":"done","status":"completed","best_effort":false}),
    );
    record_roster(&mut script, vec![member_row.clone()]);
    record(
        &mut script,
        json!({"kind":"chat_status","chat_id":CHILD}),
        json!({"kind":"chat_status","chat_id":CHILD,"executor_id":"local","agent_id":"codex","phase":"idle","queue_count":0,"queue_paused":false}),
    );
    record_roster(&mut script, vec![member_row.clone()]);
    record(
        &mut script,
        json!({"kind":"export_chat","chat_id":CHILD,"format":"markdown"}),
        json!({"kind":"export_chat","chat_id":CHILD,"document":"ok","total_bytes":2}),
    );
    record_roster(&mut script, vec![member_row, extra_row]);
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(discovered),
        persist: Some(saved),
    } = evaluate(&script)
    else {
        panic!("expected discovery result");
    };
    assert_eq!(json!(discovered)["rostered"][0]["label"], "storage-review");
    assert_eq!(json!(discovered)["rostered"][0]["chat_id"], CHILD);
    assert_eq!(
        json!(discovered)["unregistered"][0]["chat_id"],
        "1700000000000009"
    );
    assert_eq!(
        json!(saved)["garcon_manager_roster"]["storage-review"],
        json!({"chat_id": CHILD, "role": "review", "description": "Checking rollout", "turn_id": "b"})
    );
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
        "return add_agent('-bad', 'Assess')",
        "return add_agent('review', 'Assess', role='unknown')",
        "return add_agent('review', 'Assess', description='line1\\nline2')",
        "return add_agent('review', 'Assess', agent_id='codex')",
        "return add_agent('review', 'Assess', provider_id='provider')",
        "return watch_agents([])",
        "return watch_agents(['review', 'review'])",
        "return consult('-bad', 'Assess')",
        "return consult('!bad', 'Assess')",
        "return consult('bad ref', 'Assess')",
        "return consult('bad界', 'Assess')",
        "return consult('brief', 'Assess', roles='oracle')",
        "return consult('brief', 'Assess', roles=['finder'], review=True)",
        "return consult('brief', 'Assess', review='yes')",
        "return consult('brief', 'Assess', targets=[])",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': None})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': 'bad'})",
        "return consult('brief', 'Assess', roles=['finder', 'oracle'], targets={'oracle': ['bad']})",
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
        "return consult('brief', 'x' * 45459, roles=['oracle', 'finder'])",
        "return review_diff('rev', 'x' * 42782)",
        "return consult('audit', '\"' * 29000, roles=['finder', 'oracle'])",
        "return consult('a' * 50, 'Assess', roles=['librarian'], targets={'librarian': [{'model': 'm1'}, {'model': 'm2'}]})",
        "return review_diff('rev', 'Assess', targets=[{'model': 'm' + str(i)} for i in range(17)])",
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
            let heading = match *role {
                "oracle" => "# Oracle",
                "finder" => "# Finder",
                "librarian" => "# Librarian",
                "reporter" => "# Reporter",
                _ => panic!("{role}"),
            };
            record_checked(
                &mut script,
                json!({"kind":"start_chat","chat_id":format!("170000000000000{index}"),"turn_id":"a"}),
                |call| {
                    let ScriptCall::StartChat(start) = call else {
                        panic!("{call:?}")
                    };
                    assert!(
                        start
                            .prompt
                            .starts_with("# Assignment\n\nAssess\n\n---\n\n"),
                        "{role}"
                    );
                    assert!(start.prompt.contains(heading), "{role}");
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
fn amp_review_diff_appends_review_protocol_and_supports_multiple_targets() {
    let mut script = request(
        "return review_diff('rev1', 'Review diff', targets=[{'model': 'alpha'}, {'model': 'beta'}])",
        vec![selected(AMP, PANEL, "default")],
    );
    for (index, model) in ["alpha", "beta"].iter().enumerate() {
        let ordinal = index + 1;
        record_checked(
            &mut script,
            json!({"kind":"start_chat","chat_id":format!("170000000000000{ordinal}"),"turn_id":format!("t{ordinal}")}),
            |call| {
                let ScriptCall::StartChat(start) = call else {
                    panic!("{call:?}")
                };
                assert!(start.prompt.contains("# Oracle"));
                assert!(start.prompt.contains("# Completed-diff review protocol"));
                assert!(
                    start
                        .prompt
                        .starts_with("# Assignment\n\nReview diff\n\n---\n\n")
                );
                assert_eq!(start.model.as_deref(), Some(*model));
                assert_eq!(
                    start.reference.as_deref(),
                    Some(format!("amp-rev1-oracle-{ordinal}").as_str())
                );
                assert_eq!(
                    start.title.as_deref(),
                    Some(format!("rev1 · review #{ordinal}").as_str())
                );
                assert_eq!(json!(start.script_permissions), json!({"mode":"off"}));
            },
        );
    }
    record(
        &mut script,
        json!({"kind":"watch_turns","turns":[
            {"chat_id":"1700000000000001","turn_id":"t1"},
            {"chat_id":"1700000000000002","turn_id":"t2"}
        ],"ref":"rev1","archive":true}),
        json!({"kind":"watch_turns","watch_id":"w-rev"}),
    );
    assert_eq!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(
                serde_json::from_value(json!({
                    "roles": ["oracle", "oracle"],
                    "turns": [
                        {"chat_id": "1700000000000001", "turn_id": "t1"},
                        {"chat_id": "1700000000000002", "turn_id": "t2"}
                    ],
                    "watch_id": "w-rev"
                }))
                .unwrap()
            ),
            persist: None,
        }
    );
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
    for (role, heading, id, turn) in [
        ("oracle", "# Oracle", CHILD, "a"),
        ("finder", "# Finder", other, "b"),
    ] {
        record_checked(
            &mut script,
            json!({"kind":"start_chat","chat_id":id,"turn_id":turn}),
            |call| {
                let ScriptCall::StartChat(start) = call else {
                    panic!("{call:?}")
                };
                assert!(start.prompt.contains(heading), "{role}");
                assert!(
                    start
                        .prompt
                        .starts_with("# Assignment\n\nAssess\n\n---\n\n")
                );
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
    record(
        &mut script,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":7,"limit_bytes":4096}),
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":"done","status":"completed","best_effort":false}),
    );
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(answer),
        persist: None,
    } = evaluate(&script)
    else {
        panic!("missing answer")
    };
    assert_eq!(json!(answer)["text"], "okdone");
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
        "return watch_agents(1)",
        vec![
            selected(AMP, PANEL, "default"),
            selected(MANAGER, TEAM, "default"),
        ],
    );
    location(
        &script,
        ScriptErrorCode::Syntax,
        TEAM,
        authored_line(MANAGER, "saved = persist.get"),
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        persist: Some(Default::default()),
    };
    location(
        &script,
        ScriptErrorCode::Runtime,
        TEAM,
        authored_line(MANAGER, "list(labels) != labels"),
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

#[test]
fn amp_limits_batches_to_fifteen_specialists() {
    let too_many = request(
        "return consult('sixteen', 'Assess', roles=['oracle'], targets={'oracle': [{} for i in range(16)]})",
        vec![selected(AMP, PANEL, "default")],
    );
    let (result, _) = done_value(&too_many);
    assert_eq!(result["error"], "Consult at most 15 specialists per batch");

    let mut script = request(
        "return consult('fifteen', 'Assess', roles=['oracle'], targets={'oracle': [{} for i in range(15)]})",
        vec![selected(AMP, PANEL, "default")],
    );
    let mut turns = Vec::new();
    for index in 1..=15 {
        let id = format!("1700000000000{index:03}");
        let turn = format!("t{index}");
        let reference = format!("amp-fifteen-oracle-{index}");
        let title = format!("fifteen · oracle #{index}");
        record_checked(
            &mut script,
            json!({"kind":"start_chat","chat_id":id,"turn_id":turn}),
            |call| {
                let ScriptCall::StartChat(start) = call else {
                    panic!("{call:?}")
                };
                assert!(
                    start
                        .prompt
                        .starts_with("# Assignment\n\nAssess\n\n---\n\n")
                );
                assert_eq!(start.reference.as_deref(), Some(reference.as_str()));
                assert_eq!(start.title.as_deref(), Some(title.as_str()));
                assert_eq!(json!(start.script_permissions), json!({"mode":"off"}));
            },
        );
        turns.push(json!({"chat_id": id, "turn_id": turn}));
    }
    record(
        &mut script,
        json!({"kind":"watch_turns","turns":turns.clone(),"ref":"fifteen","archive":true}),
        json!({"kind":"watch_turns","watch_id":"w-fifteen"}),
    );
    let (result, _) = done_value(&script);
    assert_eq!(result["roles"], json!(vec!["oracle"; 15]));
    assert_eq!(result["turns"], json!(turns));
    assert_eq!(result["watch_id"], "w-fifteen");
}

#[test]
fn amp_rejects_when_only_a_later_role_exceeds_the_escaped_prompt_budget() {
    let oracle_only = request(
        "return consult('limit', '\"' * 28850, roles=['oracle'])",
        vec![selected(AMP, PANEL, "default")],
    );
    let reply = evaluate(&oracle_only);
    assert!(
        matches!(
            reply,
            ScriptStepReply::Need {
                call: ScriptCall::StartChat(_),
                ..
            }
        ),
        "{reply:?}"
    );
    let blocked = request(
        "return consult('limit', '\"' * 28850, roles=['oracle', 'finder'])",
        vec![selected(AMP, PANEL, "default")],
    );
    let (result, _) = done_value(&blocked);
    assert!(result["error"].is_string());
}

#[test]
fn amp_read_answer_collects_bounded_pages_and_continues_after_limits() {
    let mut script = request(
        "return read_answer('1700000000000001', 'a')",
        vec![selected(AMP, PANEL, "default")],
    );
    let mut expected = String::new();
    for index in 0..4u32 {
        let offset = index * 4096;
        let text = if index == 3 {
            "y".repeat(1000)
        } else {
            "x".repeat(4096)
        };
        let mut receipt = json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":text,
            "status":"completed","best_effort":false,
        });
        if index < 3 {
            receipt["next_offset"] = json!(offset + 4096);
        }
        record(
            &mut script,
            json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":offset,"limit_bytes":4096}),
            receipt,
        );
        expected.push_str(&text);
    }
    let (result, _) = done_value(&script);
    assert_eq!(result["text"], expected);
    assert_eq!(result["status"], "completed");
    assert_eq!(result["best_effort"], false);
    assert!(result.get("next_offset").is_none());
    assert!(expected.len() > 12_289);

    let mut continuation = request(
        "first = read_answer('1700000000000001', 'a', max_pages=1)\nsecond = read_answer('1700000000000001', 'a', offset=first['next_offset'], max_pages=1)\nreturn {'first': first, 'second': second}",
        vec![selected(AMP, PANEL, "default")],
    );
    let first_page = "a".repeat(4096);
    let second_page = "b".repeat(4096);
    record(
        &mut continuation,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":0,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":first_page,
            "next_offset":4096,"status":"completed","best_effort":false,
        }),
    );
    record(
        &mut continuation,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":4096,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":second_page,
            "status":"completed","best_effort":false,
        }),
    );
    let (result, _) = done_value(&continuation);
    assert_eq!(result["first"]["text"], first_page);
    assert_eq!(result["first"]["next_offset"], 4096);
    assert_eq!(result["second"]["text"], second_page);
    assert!(result["second"].get("next_offset").is_none());

    let quote_page = "\"".repeat(4096);
    let mut escaped = request(
        "first = read_answer('1700000000000001', 'a')\nsecond = read_answer('1700000000000001', 'a', offset=first['next_offset'])\nreturn {'first': first, 'second': second}",
        vec![selected(AMP, PANEL, "default")],
    );
    for index in 0..5u32 {
        let offset = index * 4096;
        record(
            &mut escaped,
            json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":offset,"limit_bytes":4096}),
            json!({
                "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":quote_page,
                "next_offset":offset + 4096,"status":"completed","best_effort":false,
            }),
        );
    }
    record(
        &mut escaped,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":20480,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":quote_page,
            "status":"completed","best_effort":false,
        }),
    );
    let (result, _) = done_value(&escaped);
    assert_eq!(result["first"]["text"], "\"".repeat(20_480));
    assert_eq!(result["first"]["next_offset"], 20_480);
    assert_eq!(result["second"]["text"], quote_page);
    assert!(result["second"].get("next_offset").is_none());
}

#[test]
fn amp_read_answer_rejects_invalid_paging_options_before_host_calls() {
    for source in [
        "return read_answer('1700000000000001', 'a', offset=-1)",
        "return read_answer('1700000000000001', 'a', offset=True)",
        "return read_answer('1700000000000001', 'a', offset='1')",
        "return read_answer('1700000000000001', 'a', offset=1.5)",
        "return read_answer('1700000000000001', 'a', offset=None)",
        "return read_answer('1700000000000001', 'a', offset=[])",
        "return read_answer('1700000000000001', 'a', offset={})",
        "return read_answer('1700000000000001', 'a', offset=[1])",
        "return read_answer('1700000000000001', 'a', offset={'n': 1})",
        "return read_answer('1700000000000001', 'a', max_pages=0)",
        "return read_answer('1700000000000001', 'a', max_pages=17)",
        "return read_answer('1700000000000001', 'a', max_pages=True)",
        "return read_answer('1700000000000001', 'a', max_pages='4')",
        "return read_answer('1700000000000001', 'a', max_pages=[1])",
        "return read_answer('1700000000000001', 'a', max_pages={'n': 1})",
    ] {
        let script = request(source, vec![selected(AMP, PANEL, "default")]);
        let (result, _) = done_value(&script);
        assert!(result["error"].is_string(), "{source}");
    }
}

#[test]
fn manager_watch_agents_keeps_members_for_follow_up_and_explicit_retirement() {
    let mut script = persisted(
        "watch = watch_agents(['review'])\nteam = garcon_manager_init()\nmessage_team('review', 'Check')\nremove_agent('review')\nreturn {'watch': watch, 'role': team['members']['review']['role']}",
        vec![selected(MANAGER, TEAM, "default")],
        json!({
            "garcon_manager_roster": {
                "review": {"chat_id":CHILD,"role":"review","description":"Own review","turn_id":"a"}
            }
        }),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    record(
        &mut script,
        json!({"kind":"watch_turns","turns":[{"chat_id":CHILD,"turn_id":"a"}],"archive":false}),
        json!({"kind":"watch_turns","watch_id":"w1"}),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    record_roster(&mut script, vec![teammate(CHILD)]);
    record(
        &mut script,
        json!({"kind":"resume_chat","chat_id":CHILD,"prompt":"Check","notify":false,"allow_steer":true}),
        json!({"kind":"resume_chat","chat_id":CHILD,"turn_id":"b","delivery":"started"}),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    record(
        &mut script,
        json!({"kind":"retire_child","chat_id":CHILD}),
        json!({"kind":"retire_child","chat_id":CHILD}),
    );
    let (result, saved) = done_value(&script);
    assert_eq!(result["watch"]["watch_id"], "w1");
    assert_eq!(result["role"], "review");
    assert_eq!(saved.unwrap()["garcon_manager_roster"], json!({}));
}

#[test]
fn manager_watch_agents_rejects_archive_option() {
    let script = persisted(
        "return watch_agents(['review'], archive=True)",
        vec![selected(MANAGER, TEAM, "default")],
        json!({}),
    );
    location(&script, ScriptErrorCode::Runtime, "main", 1);
}

#[test]
fn manager_prompt_and_message_limits_reject_before_listing_children() {
    for source in [
        "return add_agent('review', 'x' * 49153)",
        "return add_agent('review', '界' * 16385)",
        "return add_agent('review', '\"' * 30721)",
        "return message_team('review', 'x' * 49153)",
        "return message_team('review', '界' * 16385)",
        "return message_team('review', '\"' * 30721)",
    ] {
        let script = persisted(source, vec![selected(MANAGER, TEAM, "default")], json!({}));
        let (result, _) = done_value(&script);
        assert!(result["error"].is_string(), "{source}");
    }
}

#[test]
fn manager_rejects_invalid_team_references_and_lists_them_as_unregistered() {
    for reference in ["team-", "team--helper", "team-_helper", "team-.helper"] {
        let mut script = persisted(
            "return garcon_manager_init()",
            vec![selected(MANAGER, TEAM, "default")],
            json!({}),
        );
        record_roster(&mut script, vec![child_with_ref(CHILD, reference)]);
        let (result, _) = done_value(&script);
        assert_eq!(result["error"], "Invalid team child reference");
        assert_eq!(result["ref"], reference);
    }
    let mut script = persisted(
        "return discover_agents()",
        vec![selected(MANAGER, TEAM, "default")],
        json!({}),
    );
    record_roster(
        &mut script,
        vec![
            child_with_ref("1700000000000001", "team-"),
            child_with_ref("1700000000000002", "team--helper"),
        ],
    );
    let (result, _) = done_value(&script);
    assert_eq!(result["rostered"], json!([]));
    let unregistered: Vec<_> = result["unregistered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["ref"].as_str().unwrap())
        .collect();
    assert_eq!(unregistered, ["team-", "team--helper"]);
}

#[test]
fn manager_recovers_unknown_role_without_saved_metadata() {
    let mut script = persisted(
        "return garcon_manager_init()",
        vec![selected(MANAGER, TEAM, "default")],
        json!({}),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    let (result, saved) = done_value(&script);
    assert_eq!(
        result["members"]["review"],
        json!({"chat_id":CHILD,"role":"unknown","description":"","turn_id":"a"})
    );
    assert_eq!(
        saved.unwrap()["garcon_manager_roster"]["review"],
        json!({"chat_id":CHILD,"role":"unknown","description":"","turn_id":"a"})
    );
    let mut legacy = persisted(
        "return garcon_manager_init()",
        vec![selected(MANAGER, TEAM, "default")],
        json!({"garcon_manager_roster":{"review":CHILD}}),
    );
    record_roster(&mut legacy, vec![teammate(CHILD)]);
    let (result, saved) = done_value(&legacy);
    assert_eq!(
        result["members"]["review"],
        json!({"chat_id":CHILD,"role":"unknown","description":"","turn_id":"a"})
    );
    assert_eq!(
        saved.unwrap()["garcon_manager_roster"]["review"],
        json!({"chat_id":CHILD,"role":"unknown","description":"","turn_id":"a"})
    );
}

fn long_label(prefix: &str, index: usize) -> String {
    let base = format!("{prefix}-{index:03}-");
    format!("{base}{}", "x".repeat(59 - base.len()))
}

fn sized_roster(
    count: usize,
    description: impl Fn(usize) -> String,
    turn: impl Fn(usize) -> String,
) -> (Value, Vec<Value>) {
    let mut roster = serde_json::Map::new();
    let mut children = Vec::new();
    for index in 0..count {
        let label = long_label("member", index);
        let chat_id = format!("{:016}", 1_700_000_000_000_000u64 + index as u64);
        let turn_id = turn(index);
        roster.insert(
            label.clone(),
            json!({
                "chat_id": chat_id,
                "role": "default",
                "description": description(index),
                "turn_id": turn_id,
            }),
        );
        children.push(json!({
            "ref": format!("team-{label}"),
            "chatId": chat_id,
            "turnId": turn_id,
            "executorId": "local",
            "title": label,
            "agentId": "codex",
        }));
    }
    (Value::Object(roster), children)
}

#[test]
fn manager_rejects_oversized_roster_persist_before_start_chat() {
    let (roster, children) = sized_roster(
        99,
        |_| "\"".repeat(240),
        |index| format!("turn-{index:012}"),
    );
    let candidate = long_label("candidate", 99);
    let mut script = persisted(
        &format!("return add_agent('{candidate}', 'Assess', description='\"' * 240)"),
        vec![selected(MANAGER, TEAM, "default")],
        json!({"garcon_manager_roster": roster}),
    );
    record_roster(&mut script, children);
    let (result, saved) = done_value(&script);
    assert!(result["error"].is_string());
    assert_eq!(script.answers.len(), 1);
    let saved_roster = saved.unwrap()["garcon_manager_roster"]
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(saved_roster.len(), 99);
    assert!(!saved_roster.contains_key(&candidate));
}

#[test]
fn manager_reconcile_rejects_oversized_roster_before_mutating_persist() {
    let (roster, children) = sized_roster(
        100,
        |_| "\"".repeat(240),
        |index| format!("turn-{index:012}"),
    );
    let mut saved_roster = roster;
    for entry in saved_roster.as_object_mut().unwrap().values_mut() {
        entry.as_object_mut().unwrap().remove("turn_id");
    }
    let original = json!({"garcon_manager_roster": saved_roster});
    let mut script = persisted(
        "return garcon_manager_init()",
        vec![selected(MANAGER, TEAM, "default")],
        original.clone(),
    );
    record_roster(&mut script, children);
    let (result, saved) = done_value(&script);
    assert_eq!(result["error"], "Roster exceeds the persisted state limit");
    assert_eq!(script.answers.len(), 1);
    assert_eq!(saved.unwrap(), original);
}

#[test]
fn manager_persist_boundary_without_roster_key() {
    let mut ok_map = serde_json::Map::new();
    ok_map.insert("k".repeat(63_452), json!(true));
    let mut init = persisted(
        "return garcon_manager_init()",
        vec![selected(MANAGER, TEAM, "default")],
        Value::Object(ok_map),
    );
    record_roster(&mut init, vec![]);
    let (result, saved) = done_value(&init);
    assert_eq!(result, json!({"members": {}}));
    assert_eq!(saved.unwrap()["garcon_manager_roster"], json!({}));

    let mut too_big = serde_json::Map::new();
    too_big.insert("k".repeat(63_453), json!(true));
    let original = Value::Object(too_big);
    let mut init = persisted(
        "return garcon_manager_init()",
        vec![selected(MANAGER, TEAM, "default")],
        original.clone(),
    );
    record_roster(&mut init, vec![]);
    let (result, saved) = done_value(&init);
    assert_eq!(result["error"], "Roster exceeds the persisted state limit");
    assert_eq!(init.answers.len(), 1);
    assert_eq!(saved.unwrap(), original);
    let mut script = persisted(
        "return add_agent('review', 'Assess')",
        vec![selected(MANAGER, TEAM, "default")],
        original.clone(),
    );
    record_roster(&mut script, vec![]);
    let (result, saved) = done_value(&script);
    assert_eq!(result["error"], "Roster exceeds the persisted state limit");
    assert_eq!(script.answers.len(), 1);
    assert_eq!(saved.unwrap(), original);
}

#[test]
fn manager_rejects_unmeasurable_persist_entries_before_mutation() {
    let mut map = serde_json::Map::new();
    for index in 0..1000 {
        let value = "x".repeat(if index < 400 { 57 } else { 56 });
        map.insert(format!("{index:03}"), json!(value));
    }
    let original = Value::Object(map);
    let mut script = persisted(
        "return add_agent('review', 'Assess')",
        vec![selected(MANAGER, TEAM, "default")],
        original.clone(),
    );
    record_roster(&mut script, vec![]);
    let (result, saved) = done_value(&script);
    assert_eq!(
        result["error"],
        "Move or remove unmeasurable unrelated persist entries before managing this team"
    );
    assert_eq!(script.answers.len(), 1);
    assert_eq!(saved.unwrap(), original);
}

#[test]
fn manager_accepts_measurable_integer_persist_entries() {
    let mut map = serde_json::Map::new();
    for index in 0..2100 {
        map.insert(index.to_string(), json!(0));
    }
    let mut script = persisted(
        "return garcon_manager_init()",
        vec![selected(MANAGER, TEAM, "default")],
        Value::Object(map),
    );
    record_roster(&mut script, vec![]);
    let (result, saved) = done_value(&script);
    assert_eq!(result, json!({"members": {}}));
    assert_eq!(saved.unwrap()["garcon_manager_roster"], json!({}));
}

#[test]
fn manager_allows_a_normal_full_roster_launch() {
    let (roster, children) = sized_roster(
        99,
        |index| format!("Own task {index}"),
        |index| format!("turn-{index:012}"),
    );
    let candidate = long_label("candidate", 99);
    let mut script = persisted(
        &format!("return add_agent('{candidate}', 'Assess', description='Own task 99')"),
        vec![selected(MANAGER, TEAM, "default")],
        json!({"garcon_manager_roster": roster}),
    );
    record_roster(&mut script, children);
    record(
        &mut script,
        json!({
            "kind":"start_chat",
            "prompt":"Responsibility: Own task 99\n\nAssess",
            "title":candidate,
            "ref":format!("team-{candidate}"),
            "preambles":[format!("{TEAM}:member")],
        }),
        json!({"kind":"start_chat","chat_id":"1700000000000099","turn_id":"b"}),
    );
    let (result, saved) = done_value(&script);
    assert_eq!(result["chat_id"], "1700000000000099");
    assert_eq!(
        saved.unwrap()["garcon_manager_roster"]
            .as_object()
            .unwrap()
            .len(),
        100
    );
}

#[test]
fn manager_rejects_oversized_description_expansion_before_saving() {
    let (mut roster, mut children) = sized_roster(
        99,
        |_| "\"".repeat(240),
        |index| format!("turn-{index:012}"),
    );
    let target_id = "1700000000000099";
    roster.as_object_mut().unwrap().insert(
        "target".into(),
        json!({"chat_id":target_id,"role":"default","description":"x","turn_id":"t9"}),
    );
    children.push(json!({
        "ref":"team-target","chatId":target_id,"turnId":"t9",
        "executorId":"local","title":"target","agentId":"codex",
    }));
    let mut script = persisted(
        "return describe_agent('target', '\"' * 240)",
        vec![selected(MANAGER, TEAM, "default")],
        json!({"garcon_manager_roster": roster}),
    );
    record_roster(&mut script, children);
    let (result, saved) = done_value(&script);
    assert!(result["error"].is_string());
    assert_eq!(
        saved.unwrap()["garcon_manager_roster"]["target"]["description"],
        "x"
    );
}

#[test]
fn manager_read_agent_turn_collects_pages_and_validates_options() {
    let roster = json!({
        "garcon_manager_roster": {
            "review": {"chat_id":CHILD,"role":"review","description":"","turn_id":"a"}
        }
    });
    let mut script = persisted(
        "return read_agent_turn('review')",
        vec![selected(MANAGER, TEAM, "default")],
        roster.clone(),
    );
    record_roster(&mut script, vec![teammate(CHILD)]);
    let mut expected = String::new();
    for index in 0..4u32 {
        let offset = index * 4096;
        let text = if index == 3 {
            "y".repeat(1000)
        } else {
            "x".repeat(4096)
        };
        let mut receipt = json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":text,
            "status":"completed","best_effort":false,
        });
        if index < 3 {
            receipt["next_offset"] = json!(offset + 4096);
        }
        record(
            &mut script,
            json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":offset,"limit_bytes":4096}),
            receipt,
        );
        expected.push_str(&text);
    }
    let (result, _) = done_value(&script);
    assert_eq!(result["text"], expected);
    assert!(expected.len() > 12_289);
    assert!(result.get("next_offset").is_none());

    let mut continuation = persisted(
        "first = read_agent_turn('review', max_pages=1)\nsecond = read_agent_turn('review', offset=first['next_offset'], max_pages=2)\nreturn {'first': first, 'second': second}",
        vec![selected(MANAGER, TEAM, "default")],
        roster,
    );
    let first_page = "a".repeat(4096);
    let second_page = "b".repeat(100);
    record_roster(&mut continuation, vec![teammate(CHILD)]);
    record(
        &mut continuation,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":0,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":first_page,
            "next_offset":4096,"status":"completed","best_effort":false,
        }),
    );
    record_roster(&mut continuation, vec![teammate(CHILD)]);
    record(
        &mut continuation,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"a","offset":4096,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"a","text":second_page,
            "status":"completed","best_effort":false,
        }),
    );
    let (result, _) = done_value(&continuation);
    assert_eq!(result["first"]["text"], first_page);
    assert_eq!(result["first"]["next_offset"], 4096);
    assert_eq!(result["second"]["text"], second_page);
    assert!(result["second"].get("next_offset").is_none());

    for source in [
        "return read_agent_turn('review', offset=-1)",
        "return read_agent_turn('review', offset=True)",
        "return read_agent_turn('review', offset='1')",
        "return read_agent_turn('review', offset=1.5)",
        "return read_agent_turn('review', offset=None)",
        "return read_agent_turn('review', offset=[])",
        "return read_agent_turn('review', offset={})",
        "return read_agent_turn('review', offset=[1])",
        "return read_agent_turn('review', offset={'n': 1})",
        "return read_agent_turn('review', max_pages=0)",
        "return read_agent_turn('review', max_pages=16)",
        "return read_agent_turn('review', max_pages=True)",
        "return read_agent_turn('review', max_pages='4')",
        "return read_agent_turn('review', max_pages=[1])",
        "return read_agent_turn('review', max_pages={'n': 1})",
    ] {
        let script = persisted(source, vec![selected(MANAGER, TEAM, "default")], json!({}));
        let (result, _) = done_value(&script);
        assert!(result["error"].is_string(), "{source}");
    }
}

fn chat_summary(id: &str, title: &str) -> Value {
    json!({"chatId":id,"executorId":"local","title":title,"agentId":"codex"})
}

#[test]
fn captain_rejects_invalid_options_before_host_calls() {
    let mut cases: Vec<String> = vec![
        "return find_chats(filter=[1])".into(),
        "return find_chats(filter={'n': 1})".into(),
        "return find_chats(filter={1: 2})".into(),
        "return find_chats(filter=(1,))".into(),
        "return find_chats(filter='x' * 4097)".into(),
        "return find_chats(limit=0)".into(),
        "return find_chats(limit=101)".into(),
        "return find_chats(limit=True)".into(),
        "return find_chats(limit='50')".into(),
        "return find_chats(limit=[1])".into(),
        "return find_chats(limit={'n': 1})".into(),
        "return find_chats(offset=-1)".into(),
        "return find_chats(offset=1.5)".into(),
        "return find_chats(offset=[1])".into(),
        "return find_chats(offset={'n': 1})".into(),
        "return find_chats(max_pages=0)".into(),
        "return find_chats(max_pages=17)".into(),
        "return find_chats(max_pages=[1])".into(),
        "return find_chats(max_pages={'n': 1})".into(),
        "return search_chats('')".into(),
        "return search_chats('   ')".into(),
        "return search_chats([1])".into(),
        "return search_chats({'n': 1})".into(),
        "return search_chats({1: 2})".into(),
        "return search_chats((1,))".into(),
        "return search_chats('x' * 16385)".into(),
        "return search_chats('a' * 4097)".into(),
        "return search_chats('needle', filter=[1])".into(),
        "return search_chats('needle', filter={'n': 1})".into(),
        "return search_chats('needle', filter={1: 2})".into(),
        "return search_chats('needle', filter=(1,))".into(),
        "return search_chats('needle', filter='x' * 4097)".into(),
        "return search_chats('needle', sort='unknown')".into(),
        "return search_chats('needle', sort=[1])".into(),
        "return search_chats('needle', sort={'n': 1})".into(),
        "return search_chats('needle', limit=0)".into(),
        "return search_chats('needle', limit=101)".into(),
        "return search_chats('needle', limit=[1])".into(),
        "return search_chats('needle', offset=-1)".into(),
        "return search_chats('needle', offset=10000)".into(),
        "return search_chats('needle', offset={'n': 1})".into(),
        "return search_chats('needle', snippet_limit=0)".into(),
        "return search_chats('needle', snippet_limit=4)".into(),
        "return search_chats('needle', snippet_limit=[1])".into(),
        "return search_chats('needle', verify=-1)".into(),
        "return search_chats('needle', verify=6)".into(),
        "return search_chats('needle', verify={'n': 1})".into(),
        "return search_chats('needle', before=101)".into(),
        "return search_chats('needle', after=-1)".into(),
        "return search_chats('needle', before=[1])".into(),
        "return search_chats('needle', after=[1])".into(),
        "return search_chats('needle', include='reasoning')".into(),
        "return search_chats('needle', include=[1])".into(),
        "return search_chats('needle', include={'n': 1})".into(),
        "return search_chats('needle', include=['reasoning', 'reasoning'])".into(),
        "return search_chats('needle', include=['unknown'])".into(),
        "return inspect_chat('123')".into(),
        "return inspect_chat('9007199254740992')".into(),
        "return inspect_chat('0000000000000001')".into(),
        "return inspect_chat([1])".into(),
        "return inspect_chat({'n': 1})".into(),
        "return inspect_chat({1: 2})".into(),
        "return inspect_chat((1,))".into(),
        "return inspect_chat('1700000000000001', limit=0)".into(),
        "return inspect_chat('1700000000000001', limit=101)".into(),
        "return inspect_chat('1700000000000001', limit=[1])".into(),
        "return inspect_chat('1700000000000001', include=[1])".into(),
        "return inspect_chat('1700000000000001', include={'n': 1})".into(),
        "return inspect_chat('1700000000000001', include={1: 2})".into(),
        "return inspect_chat('1700000000000001', include=(1,))".into(),
        "return read_turn('123', 'turn')".into(),
        "return read_turn([1], 'turn')".into(),
        "return read_turn('1700000000000001', ' ')".into(),
        "return read_turn('1700000000000001', 'a b')".into(),
        "return read_turn('1700000000000001', 'a\\nb')".into(),
        "return read_turn('1700000000000001', 'x' * 257)".into(),
        "return read_turn('1700000000000001', [1])".into(),
        "return read_turn('1700000000000001', {'n': 1})".into(),
        "return read_turn('1700000000000001', {1: 2})".into(),
        "return read_turn('1700000000000001', (1,))".into(),
        "return read_turn('1700000000000001', 'turn', offset=-1)".into(),
        "return read_turn('1700000000000001', 'turn', offset=4294967296)".into(),
        "return read_turn('1700000000000001', 'turn', offset=[1])".into(),
        "return read_turn('1700000000000001', 'turn', max_pages=0)".into(),
        "return read_turn('1700000000000001', 'turn', max_pages=17)".into(),
        "return read_turn('1700000000000001', 'turn', max_pages={'n': 1})".into(),
        "return export_transcript('123')".into(),
        "return export_transcript({'n': 1})".into(),
        "return export_transcript({1: 2})".into(),
        "return export_transcript((1,))".into(),
        "return export_transcript('1700000000000001', output_format='html')".into(),
        "return export_transcript('1700000000000001', output_format=[1])".into(),
        "return export_transcript('1700000000000001', exclude=['tools'])".into(),
        "return export_transcript('1700000000000001', exclude=['reasoning', 'reasoning'])".into(),
        "return export_transcript('1700000000000001', exclude=[1])".into(),
        "return export_transcript('1700000000000001', exclude={'n': 1})".into(),
        "return export_transcript('1700000000000001', cursor='short')".into(),
        "return export_transcript('1700000000000001', cursor='A' * 96)".into(),
        "return export_transcript('1700000000000001', cursor='0' * 96)".into(),
        "return export_transcript('1700000000000001', cursor=[1])".into(),
        "return export_transcript('1700000000000001', max_pages=0)".into(),
        "return export_transcript('1700000000000001', max_pages=17)".into(),
        "return export_transcript('1700000000000001', max_pages=[1])".into(),
    ];
    cases.push(format!("return search_chats('{}')", "a".repeat(16385)));
    for source in cases {
        let script = request(&source, vec![selected(CAPTAIN, TEAM, "default")]);
        let (result, _) = done_value(&script);
        assert!(result["error"].is_string(), "{source}: {result}");
    }
}

#[test]
fn captain_find_chats_paginates_deduplicates_and_exposes_truncation() {
    let other = "1700000000000002";
    let third = "1700000000000003";
    let mut script = request(
        "return find_chats(filter='tag:review', limit=2, offset=0, max_pages=4)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({"kind":"list_chats","filter":"tag:review","limit":2,"offset":0}),
        json!({
            "kind":"list_chats",
            "items":[chat_summary(CHILD, "First"), chat_summary(other, "Second")],
            "page":{"offset":0,"limit":2,"total":4,"hasMore":true,"nextOffset":2}
        }),
    );
    record(
        &mut script,
        json!({"kind":"list_chats","filter":"tag:review","limit":2,"offset":2}),
        json!({
            "kind":"list_chats",
            "items":[chat_summary(other, "Second"), chat_summary(third, "Third")],
            "page":{"offset":2,"limit":2,"total":4,"hasMore":false}
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(
        result,
        json!({
            "items":[
                {"chat_id":CHILD,"executor_id":"local","title":"First","agent_id":"codex"},
                {"chat_id":other,"executor_id":"local","title":"Second","agent_id":"codex"},
                {"chat_id":third,"executor_id":"local","title":"Third","agent_id":"codex"}
            ],
            "page":{"offset":2,"limit":2,"total":4,"has_more":false},
            "pages_read":2,
            "deduped":1,
            "truncated":false
        })
    );

    let mut truncated = request(
        "return find_chats(limit=1, max_pages=1)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut truncated,
        json!({"kind":"list_chats","limit":1,"offset":0}),
        json!({
            "kind":"list_chats",
            "items":[chat_summary(CHILD, "First")],
            "page":{"offset":0,"limit":1,"total":2,"hasMore":true,"nextOffset":1}
        }),
    );
    let (result, _) = done_value(&truncated);
    assert_eq!(
        result,
        json!({
            "items":[{"chat_id":CHILD,"executor_id":"local","title":"First","agent_id":"codex"}],
            "page":{"offset":0,"limit":1,"total":2,"has_more":true,"next_offset":1},
            "pages_read":1,
            "deduped":0,
            "truncated":true,
            "next_offset":1
        })
    );

    let large = "x".repeat(55000);
    let mut budgeted = request(
        "return find_chats()",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut budgeted,
        json!({"kind":"list_chats","limit":50,"offset":0}),
        json!({
            "kind":"list_chats",
            "items":[chat_summary(CHILD, &large)],
            "page":{"offset":0,"limit":50,"total":2,"hasMore":true,"nextOffset":1}
        }),
    );
    let (result, _) = done_value(&budgeted);
    assert_eq!(script.answers.len(), 2);
    assert_eq!(budgeted.answers.len(), 1);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["next_offset"], 1);
    assert_eq!(result["pages_read"], 1);
    assert_eq!(result["items"].as_array().unwrap().len(), 1);
    assert_eq!(result["items"][0]["title"], large);
}

#[test]
fn captain_search_chats_reports_coverage_and_verifies_hits() {
    let mut script = request(
        "return search_chats('needle', filter='title:x', sort='activity', limit=5, snippet_limit=2, verify=1, before=2, after=1, include=['reasoning'])",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","filter":"title:x",
            "sort":"activity","offset":0,"limit":5,"snippetLimit":2
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":2,
            "results":[{
                "chatId":CHILD,"transcriptViewId":"view-1","score":2,
                "matchedMessageCount":1,"snippets":[{
                    "ordinal":4,"role":"assistant","timestamp":null,"text":"Synthetic needle"
                }]
            }],
            "page":{"offset":0,"limit":5,"total":2,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":1,"pendingChatCount":2,"failedChatCount":0,
                "unindexedChatCount":1,"unsupportedChatCount":1,"resultsTruncated":true,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":1
        }),
    );
    record(
        &mut script,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":4,"before":2,"after":1,
            "includedCategories":["reasoning"],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[
                {"ordinal":3,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Before"}},
                {"ordinal":4,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic verified"}},
                {"ordinal":5,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"After"}}
            ]
        }),
    );
    let (result, _) = done_value(&script);
    let window = json!({
        "chat_id":CHILD,"transcript_view_id":"view-1","truncated":false,
        "messages":[
            {"ordinal":3,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Before"}},
            {"ordinal":4,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic verified"}},
            {"ordinal":5,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"After"}}
        ]
    });
    assert_eq!(
        result,
        json!({
            "query":"needle",
            "results":[{
                "chat_id":CHILD,"transcript_view_id":"view-1","score":2,
                "matched_message_count":1,
                "snippets":[{"ordinal":4,"role":"assistant","text":"Synthetic needle"}]
            }],
            "page":{"offset":0,"limit":5,"total":2,"has_more":false},
            "index":{
                "indexed_chat_count":1,"pending_chat_count":2,"failed_chat_count":0,
                "unindexed_chat_count":1,"unsupported_chat_count":1,"results_truncated":true,
                "failed_chats":[],"failed_chats_omitted_count":0
            },
            "removed_stale_result_count":1,
            "coverage_warnings":[
                "pending_chat_count=2",
                "unindexed_chat_count=1",
                "unsupported_chat_count=1",
                "results_truncated=true",
                "removed_stale_result_count=1"
            ],
            "verified":[{
                "chat_id":CHILD,"transcript_view_id":"view-1","ordinal":4,"window":window
            }],
            "unverified":[]
        })
    );
}

#[test]
fn captain_inspects_reads_turns_and_exports_with_view_fences() {
    let mut inspected = request(
        "return inspect_chat('1700000000000001', limit=5, include=['tools'])",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut inspected,
        json!({"kind":"chat_status","chat_id":CHILD}),
        json!({
            "kind":"chat_status","chat_id":CHILD,"executor_id":"local","agent_id":"codex",
            "phase":"idle","queue_count":0,"queue_paused":false
        }),
    );
    record(
        &mut inspected,
        json!({
            "kind":"read_chat","chatId":CHILD,"before":0,"after":0,"limit":5,
            "includedCategories":["tool-calls","tool-results"]
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-5","truncated":false,
            "messages":[{"ordinal":1,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic window"}}]
        }),
    );
    let (result, _) = done_value(&inspected);
    assert_eq!(
        result,
        json!({
            "status":{
                "chat_id":CHILD,"executor_id":"local","agent_id":"codex",
                "phase":"idle","queue_count":0,"queue_paused":false
            },
            "window":{
                "chat_id":CHILD,"transcript_view_id":"view-5","truncated":false,
                "messages":[{"ordinal":1,"message":{"type":"assistant-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic window"}}]
            }
        })
    );

    let mut turn = request(
        "return read_turn('1700000000000001', 'turn-1', offset=5, max_pages=2)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut turn,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"turn-1","offset":5,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"turn-1","text":"ok",
            "next_offset":7,"status":"completed","best_effort":false
        }),
    );
    record(
        &mut turn,
        json!({"kind":"get_turn","chat_id":CHILD,"turn_id":"turn-1","offset":7,"limit_bytes":4096}),
        json!({
            "kind":"get_turn","chat_id":CHILD,"turn_id":"turn-1","text":"done",
            "status":"completed","best_effort":false
        }),
    );
    let (result, _) = done_value(&turn);
    assert_eq!(
        result,
        json!({
            "chat_id":CHILD,"turn_id":"turn-1","status":"completed",
            "best_effort":false,"text":"okdone"
        })
    );

    let cursor = format!("{:016x}{:016x}{}", 1, 1, "a".repeat(64));
    let mut exported = request(
        "return export_transcript('1700000000000001', output_format='xml', exclude=['reasoning'], max_pages=2)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut exported,
        json!({
            "kind":"export_chat","chat_id":CHILD,"format":"xml",
            "exclude":["reasoning"],"limit_bytes":4096
        }),
        json!({
            "kind":"export_chat","chat_id":CHILD,"document":"<a>",
            "total_bytes":6,"next_cursor":cursor
        }),
    );
    record(
        &mut exported,
        json!({
            "kind":"export_chat","chat_id":CHILD,"format":"xml",
            "exclude":["reasoning"],"cursor":cursor,"limit_bytes":4096
        }),
        json!({
            "kind":"export_chat","chat_id":CHILD,"document":"</a>",
            "total_bytes":6
        }),
    );
    let (result, _) = done_value(&exported);
    assert_eq!(
        result,
        json!({"chat_id":CHILD,"document":"<a></a>","total_bytes":6})
    );
}

#[test]
fn captain_search_verification_skips_matches_without_snippets() {
    let mut script = request(
        "return search_chats('needle', verify=1)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":3,
            "results":[
                {
                    "chatId":"1700000000000002","transcriptViewId":"view-2","score":3,
                    "matchedMessageCount":0,"snippets":[]
                },
                {
                    "chatId":CHILD,"transcriptViewId":"view-1","score":2,
                    "matchedMessageCount":1,"snippets":[{
                        "ordinal":4,"role":"user","timestamp":null,"text":"Synthetic needle"
                    }]
                }
            ],
            "page":{"offset":0,"limit":20,"total":2,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":2,"pendingChatCount":0,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":0
        }),
    );
    record(
        &mut script,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":4,"before":5,"after":5,
            "includedCategories":[],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[{"ordinal":4,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic verified"}}]
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["verified"][0]["chat_id"], CHILD);
    assert!(result.get("verification_stopped").is_none());
}

#[test]
fn captain_export_transcript_bounds_pages_and_escaped_accumulation() {
    let cursor = format!("{:016x}{:016x}{}", 4096, 1, "b".repeat(64));
    let mut script = request(
        "return export_transcript('1700000000000001', max_pages=16)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    let page = "\u{0}".repeat(4096);
    record(
        &mut script,
        json!({"kind":"export_chat","chat_id":CHILD,"format":"markdown","limit_bytes":4096}),
        json!({
            "kind":"export_chat","chat_id":CHILD,"document":page,
            "total_bytes":8192,"next_cursor":cursor
        }),
    );
    record(
        &mut script,
        json!({
            "kind":"export_chat","chat_id":CHILD,"format":"markdown",
            "cursor":cursor,"limit_bytes":4096
        }),
        json!({
            "kind":"export_chat","chat_id":CHILD,"document":page,
            "total_bytes":8192,"next_cursor":cursor
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(script.answers.len(), 2);
    assert_eq!(result["next_cursor"], cursor);
    assert_eq!(result["total_bytes"], 8192);
    assert_eq!(result["document"].as_str().unwrap().len(), 8192);

    let mut limited = request(
        "return export_transcript('1700000000000001', max_pages=1)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut limited,
        json!({"kind":"export_chat","chat_id":CHILD,"format":"markdown","limit_bytes":4096}),
        json!({
            "kind":"export_chat","chat_id":CHILD,"document":"doc",
            "total_bytes":8,"next_cursor":cursor
        }),
    );
    let (result, _) = done_value(&limited);
    assert_eq!(
        result,
        json!({"chat_id":CHILD,"document":"doc","total_bytes":8,"next_cursor":cursor})
    );
}

fn nested_opaque(level: usize) -> Value {
    if level == 0 {
        json!({"ratio": 0.5, "huge": 1.0e20})
    } else {
        json!({"n": nested_opaque(level - 1)})
    }
}

#[test]
fn captain_projects_deep_and_float_opaque_windows_shallowly() {
    let mut script = request(
        "return search_chats('needle', verify=1, include=['tools', 'permissions'])",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":3,
            "results":[{
                "chatId":CHILD,"transcriptViewId":"view-1","score":2,
                "matchedMessageCount":1,"snippets":[{
                    "ordinal":2,"role":"tool","timestamp":null,"text":"Synthetic needle"
                }]
            }],
            "page":{"offset":0,"limit":20,"total":1,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":1,"pendingChatCount":0,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":0
        }),
    );
    let deep = nested_opaque(27);
    record(
        &mut script,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":2,"before":5,"after":5,
            "includedCategories":["tool-calls","tool-results","permissions"],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[
                {"ordinal":1,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic query"}},
                {"ordinal":2,"message":{"type":"unknown-tool-use","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","rawName":"synthetic_deep","input":deep}},
                {"ordinal":3,"message":{"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","content":{"ratio":0.5,"huge":1.0e20},"isError":false}}
            ]
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["unverified"], json!([]));
    assert_eq!(
        result["verified"][0]["window"]["messages"],
        json!([
            {"ordinal":1,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic query"}},
            {"ordinal":2,"message":{"type":"unknown-tool-use","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","rawName":"synthetic_deep","details_omitted":true}},
            {"ordinal":3,"message":{"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","isError":false,"details_omitted":true}}
        ])
    );

    let mut inspected = request(
        "return inspect_chat('1700000000000001', limit=5, include=['tools'])",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut inspected,
        json!({"kind":"chat_status","chat_id":CHILD}),
        json!({
            "kind":"chat_status","chat_id":CHILD,"executor_id":"local","agent_id":"codex",
            "phase":"idle","queue_count":0,"queue_paused":false
        }),
    );
    record(
        &mut inspected,
        json!({
            "kind":"read_chat","chatId":CHILD,"before":0,"after":0,"limit":5,
            "includedCategories":["tool-calls","tool-results"]
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[
                {"ordinal":2,"message":{"type":"unknown-tool-use","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","rawName":"synthetic_deep","input":nested_opaque(27)}},
                {"ordinal":3,"message":{"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","content":{"ratio":0.5,"huge":1.0e20},"isError":false}}
            ]
        }),
    );
    let (result, _) = done_value(&inspected);
    assert_eq!(
        result["window"],
        json!({
            "chat_id":CHILD,"transcript_view_id":"view-1","truncated":false,
            "messages":[
                {"ordinal":2,"message":{"type":"unknown-tool-use","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","rawName":"synthetic_deep","details_omitted":true}},
                {"ordinal":3,"message":{"type":"tool-result","timestamp":"2030-01-01T00:00:00Z","toolId":"tool-1","isError":false,"details_omitted":true}}
            ]
        })
    );
}

#[test]
fn captain_search_verification_skips_tool_only_hits_and_uses_other_snippets() {
    let mut script = request(
        "return search_chats('needle', verify=1)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":3,
            "results":[{
                "chatId":CHILD,"transcriptViewId":"view-1","score":2,
                "matchedMessageCount":1,"snippets":[{
                    "ordinal":2,"role":"tool","timestamp":null,"text":"Synthetic tool needle"
                }]
            }],
            "page":{"offset":0,"limit":20,"total":1,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":1,"pendingChatCount":1,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":0
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(script.answers.len(), 1);
    assert_eq!(result["results"].as_array().unwrap().len(), 1);
    assert_eq!(result["coverage_warnings"], json!(["pending_chat_count=1"]));
    assert_eq!(result["verified"], json!([]));
    assert_eq!(
        result["unverified"],
        json!([{
            "chat_id":CHILD,"ordinal":2,"transcript_view_id":"view-1",
            "role":"tool","reason":"requires include=['tools', 'permissions']"
        }])
    );
    assert!(result.get("verification_stopped").is_none());

    let mut mixed = request(
        "return search_chats('needle', verify=1)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut mixed,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":3,
            "results":[{
                "chatId":CHILD,"transcriptViewId":"view-1","score":2,
                "matchedMessageCount":1,"snippets":[
                    {"ordinal":2,"role":"tool","timestamp":null,"text":"Synthetic tool needle"},
                    {"ordinal":5,"role":"user","timestamp":null,"text":"Synthetic user needle"}
                ]
            }],
            "page":{"offset":0,"limit":20,"total":1,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":1,"pendingChatCount":0,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":0
        }),
    );
    record(
        &mut mixed,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":5,"before":5,"after":5,
            "includedCategories":[],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[{"ordinal":5,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic user needle"}}]
        }),
    );
    let (result, _) = done_value(&mixed);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["verified"][0]["ordinal"], 5);
    assert_eq!(result["unverified"], json!([]));
}

#[test]
fn captain_find_chats_budgets_answer_history_and_mid_page_overflow() {
    let mut script = request(
        "return find_chats(limit=40, max_pages=10)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    let ids: Vec<String> = (0..40)
        .map(|index| format!("17000000000{index:05}"))
        .collect();
    let title = "x".repeat(1000);
    for page_index in 0..5u64 {
        let offset = page_index * 40;
        let items: Vec<Value> = ids.iter().map(|id| chat_summary(id, &title)).collect();
        record(
            &mut script,
            json!({"kind":"list_chats","limit":40,"offset":offset}),
            json!({
                "kind":"list_chats","items":items,
                "page":{
                    "offset":offset,"limit":40,"total":400,
                    "hasMore":true,"nextOffset":offset + 40
                }
            }),
        );
    }
    let (result, _) = done_value(&script);
    assert_eq!(script.answers.len(), 5);
    assert_eq!(result["pages_read"], 5);
    assert_eq!(result["items"].as_array().unwrap().len(), 40);
    assert_eq!(result["deduped"], 160);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["next_offset"], 200);

    let title = "x".repeat(4096);
    let mut overflow = request(
        "return find_chats(limit=9, max_pages=4)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    let ids: Vec<String> = (0..16)
        .map(|index| format!("17000000000{index:05}"))
        .collect();
    let first_page: Vec<Value> = ids[..9].iter().map(|id| chat_summary(id, &title)).collect();
    record(
        &mut overflow,
        json!({"kind":"list_chats","limit":9,"offset":0}),
        json!({
            "kind":"list_chats","items":first_page,
            "page":{"offset":0,"limit":9,"total":100,"hasMore":true,"nextOffset":9}
        }),
    );
    let mut second_page = vec![chat_summary(&ids[0], &title), chat_summary(&ids[1], &title)];
    for id in &ids[9..16] {
        second_page.push(chat_summary(id, &title));
    }
    record(
        &mut overflow,
        json!({"kind":"list_chats","limit":9,"offset":9}),
        json!({
            "kind":"list_chats","items":second_page,
            "page":{"offset":9,"limit":9,"total":100,"hasMore":true,"nextOffset":18}
        }),
    );
    let (result, _) = done_value(&overflow);
    assert_eq!(overflow.answers.len(), 2);
    assert_eq!(result["pages_read"], 2);
    assert_eq!(result["items"].as_array().unwrap().len(), 15);
    assert_eq!(result["deduped"], 2);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["next_offset"], 17);
}

#[test]
fn captain_search_chats_handles_realistic_multi_hit_pages_and_post_read_limits() {
    let mut script = request(
        "return search_chats('needle', limit=5, snippet_limit=1, verify=2)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    let snippet_text = format!("Snippet {}", "x".repeat(500));
    let results: Vec<Value> = (1..=5)
        .map(|index| {
            json!({
                "chatId":format!("170000000000000{index}"),
                "transcriptViewId":format!("view-{index}"),
                "score":6 - index,
                "matchedMessageCount":1,
                "snippets":[{
                    "ordinal":index,"role":"user","timestamp":null,"text":snippet_text
                }]
            })
        })
        .collect();
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":5,"snippetLimit":1
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":1,
            "results":results,
            "page":{"offset":0,"limit":5,"total":5,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":5,"pendingChatCount":0,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":0
        }),
    );
    for index in 1..=2u64 {
        record(
            &mut script,
            json!({
                "kind":"read_chat","chatId":format!("170000000000000{index}"),
                "ordinal":index,"before":5,"after":5,
                "includedCategories":[],"transcriptViewId":format!("view-{index}")
            }),
            json!({
                "kind":"read_chat","chatId":format!("170000000000000{index}"),
                "transcriptViewId":format!("view-{index}"),"truncated":false,
                "messages":[{"ordinal":index,"message":{
                    "type":"user-message","timestamp":"2030-01-01T00:00:00Z",
                    "content":format!("Verified hit {index}")
                }}]
            }),
        );
    }
    let (result, _) = done_value(&script);
    assert_eq!(result["results"].as_array().unwrap().len(), 5);
    assert_eq!(result["verified"].as_array().unwrap().len(), 2);
    assert_eq!(result["unverified"], json!([]));

    let mut post_read = request(
        "return search_chats('needle', verify=1)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    let small = format!("Snippet {}", "x".repeat(500));
    let many: Vec<Value> = (1..=20)
        .map(|index| {
            json!({
                "chatId":format!("1700000000000{index:03}"),
                "transcriptViewId":format!("view-{index}"),
                "score":21 - index,
                "matchedMessageCount":1,
                "snippets":[
                    {"ordinal":1,"role":"user","timestamp":null,"text":small},
                    {"ordinal":2,"role":"user","timestamp":null,"text":small},
                    {"ordinal":3,"role":"user","timestamp":null,"text":small}
                ]
            })
        })
        .collect();
    record(
        &mut post_read,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        json!({
            "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":3,
            "results":many,
            "page":{"offset":0,"limit":20,"total":20,"hasMore":false,"nextOffset":null},
            "index":{
                "indexedChatCount":20,"pendingChatCount":0,"failedChatCount":0,
                "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                "failedChats":[],"failedChatsOmittedCount":0
            },
            "removedStaleResultCount":0
        }),
    );
    let long_text = "z".repeat(8000);
    record(
        &mut post_read,
        json!({
            "kind":"read_chat","chatId":"1700000000000001","ordinal":1,
            "before":5,"after":5,"includedCategories":[],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-1",
            "truncated":false,
            "messages":[
                {"ordinal":1,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":long_text}},
                {"ordinal":2,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":long_text}},
                {"ordinal":3,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":long_text}}
            ]
        }),
    );
    let (result, _) = done_value(&post_read);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["verified"][0]["window"]["truncated"], true);
    assert!(
        result["verified"][0]["window"]["messages"]
            .as_array()
            .unwrap()
            .len()
            < 3
    );
    assert!(result.get("verification_stopped").is_none());
    assert!(serde_json::to_vec(&result).unwrap().len() <= 64 * 1024);
}

#[test]
fn captain_string_options_trap_fractional_floats_before_host_calls() {
    for source in [
        "return find_chats(filter=1.5)",
        "return find_chats(filter=0.5)",
        "return search_chats('needle', filter=1.5)",
        "return search_chats('needle', include=1.5)",
        "return inspect_chat('1700000000000001', include=1.5)",
        "return read_turn('1700000000000001', 1.5)",
        "return export_transcript('1700000000000001', cursor=1.5)",
    ] {
        let script = request(source, vec![selected(CAPTAIN, TEAM, "default")]);
        let reply = evaluate(&script);
        assert!(
            matches!(
                reply,
                ScriptStepReply::Failed {
                    code: ScriptErrorCode::Runtime,
                    ..
                }
            ),
            "{source}: {reply:?}"
        );
    }
}

fn captain_search_page(results: Value, limit: u64, snippet_limit: u64) -> Value {
    let total = results.as_array().unwrap().len();
    json!({
        "kind":"search_transcripts","query":"needle","mode":"page","snippetLimit":snippet_limit,
        "results":results,
        "page":{"offset":0,"limit":limit,"total":total,"hasMore":false,"nextOffset":null},
        "index":{
            "indexedChatCount":total,"pendingChatCount":0,"failedChatCount":0,
            "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
            "failedChats":[],"failedChatsOmittedCount":0
        },
        "removedStaleResultCount":0
    })
}

fn captain_large_search_results(text: &str) -> Value {
    let results: Vec<Value> = (1..=20u64)
        .map(|index| {
            let first = if index == 1 { 10u64 } else { 1u64 };
            json!({
                "chatId":format!("1700000000000{index:03}"),
                "transcriptViewId":format!("view-{index}"),
                "score":21 - index,
                "matchedMessageCount":1,
                "snippets":[
                    {"ordinal":first,"role":"user","timestamp":null,"text":text},
                    {"ordinal":first + 1,"role":"user","timestamp":null,"text":text},
                    {"ordinal":first + 2,"role":"user","timestamp":null,"text":text}
                ]
            })
        })
        .collect();
    Value::Array(results)
}

#[test]
fn captain_search_verification_keeps_anchor_when_context_exceeds_budget() {
    let small = format!("Snippet {}", "x".repeat(500));
    let mut script = request(
        "return search_chats('needle', verify=1, before=5, after=0)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        captain_search_page(captain_large_search_results(&small), 20, 3),
    );
    let before_text = "b".repeat(8000);
    record(
        &mut script,
        json!({
            "kind":"read_chat","chatId":"1700000000000001","ordinal":10,
            "before":5,"after":0,"includedCategories":[],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-1",
            "truncated":false,
            "messages":[
                {"ordinal":7,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":before_text}},
                {"ordinal":8,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":before_text}},
                {"ordinal":9,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":before_text}},
                {"ordinal":10,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":"Synthetic anchor"}}
            ]
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    let window = &result["verified"][0]["window"];
    assert_eq!(window["truncated"], true);
    let ordinals: Vec<u64> = window["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["ordinal"].as_u64().unwrap())
        .collect();
    assert_eq!(ordinals, vec![8, 9, 10]);
    assert!(result.get("verification_stopped").is_none());
}

#[test]
fn captain_search_verification_stops_when_anchor_exceeds_budget() {
    let small = format!("Snippet {}", "x".repeat(500));
    let mut script = request(
        "return search_chats('needle', verify=1, before=5, after=0)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        captain_search_page(captain_large_search_results(&small), 20, 3),
    );
    let huge = "h".repeat(30000);
    record(
        &mut script,
        json!({
            "kind":"read_chat","chatId":"1700000000000001","ordinal":10,
            "before":5,"after":0,"includedCategories":[],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":"1700000000000001","transcriptViewId":"view-1",
            "truncated":false,
            "messages":[
                {"ordinal":10,"message":{"type":"user-message","timestamp":"2030-01-01T00:00:00Z","content":huge}}
            ]
        }),
    );
    let (result, _) = done_value(&script);
    assert_eq!(result["verified"], json!([]));
    assert_eq!(result["unverified"], json!([]));
    assert_eq!(result["verification_stopped"], true);
    assert_eq!(script.answers.len(), 2);
}

#[test]
fn captain_inspect_chat_keeps_newest_tail_rows_when_trimmed() {
    let content = "t".repeat(16000);
    let mut script = request(
        "return inspect_chat('1700000000000001', limit=4)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({"kind":"chat_status","chat_id":CHILD}),
        json!({
            "kind":"chat_status","chat_id":CHILD,"executor_id":"local","agent_id":"codex",
            "phase":"idle","queue_count":0,"queue_paused":false
        }),
    );
    let messages: Vec<Value> = (1..=4)
        .map(|ordinal| {
            json!({
                "ordinal":ordinal,
                "message":{
                    "type":"assistant-message","timestamp":"2030-01-01T00:00:00Z",
                    "content":content
                }
            })
        })
        .collect();
    record(
        &mut script,
        json!({"kind":"read_chat","chatId":CHILD,"before":0,"after":0,"limit":4}),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1",
            "truncated":false,"messages":messages
        }),
    );
    let (result, _) = done_value(&script);
    let window = &result["window"];
    assert_eq!(window["truncated"], true);
    let ordinals: Vec<u64> = window["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["ordinal"].as_u64().unwrap())
        .collect();
    assert_eq!(ordinals, vec![2, 3, 4]);
}

#[test]
fn captain_search_chats_budgets_unverified_entries() {
    let text = format!("{}..", "\u{1f600}".repeat(494));
    let results: Vec<Value> = (1..=27u64)
        .map(|index| {
            json!({
                "chatId":format!("1700000000000{index:03}"),
                "transcriptViewId":format!("view-{index}"),
                "score":28 - index,
                "matchedMessageCount":1,
                "snippets":[{
                    "ordinal":index,"role":"tool","timestamp":null,"text":text
                }]
            })
        })
        .collect();
    let mut script = request(
        "return search_chats('needle', limit=30, snippet_limit=1, verify=5)",
        vec![selected(CAPTAIN, TEAM, "default")],
    );
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":30,"snippetLimit":1
        }),
        captain_search_page(Value::Array(results), 30, 1),
    );
    let (result, _) = done_value(&script);
    assert_eq!(script.answers.len(), 1);
    assert_eq!(result["verified"], json!([]));
    assert_eq!(result["verification_stopped"], true);
    let unverified = result["unverified"].as_array().unwrap();
    assert!(unverified.len() < 5);
    assert!(!unverified.is_empty());
    assert!(serde_json::to_vec(&result).unwrap().len() <= 64 * 1024);
}

fn captain_single_hit(role: &str, ordinal: u64, text: &str) -> Value {
    json!({
        "chatId":CHILD,"transcriptViewId":"view-1","score":2,
        "matchedMessageCount":1,
        "snippets":[{
            "ordinal":ordinal,"role":role,"timestamp":null,"text":text
        }]
    })
}

fn captain_single_search_request(source: &str) -> garcon_contract::script::ScriptStepRequest {
    request(source, vec![selected(CAPTAIN, TEAM, "default")])
}

fn captain_record_search(script: &mut garcon_contract::script::ScriptStepRequest, hit: Value) {
    record(
        script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        captain_search_page(Value::Array(vec![hit]), 20, 3),
    );
}

#[test]
fn captain_search_verification_requires_role_specific_include_categories() {
    let mut tool_calls = captain_single_search_request(
        "return search_chats('needle', verify=1, include=['tool-calls'])",
    );
    captain_record_search(
        &mut tool_calls,
        captain_single_hit("tool", 2, "Synthetic tool needle"),
    );
    let (result, _) = done_value(&tool_calls);
    assert_eq!(tool_calls.answers.len(), 1);
    assert_eq!(result["results"].as_array().unwrap().len(), 1);
    assert_eq!(result["verified"], json!([]));
    assert_eq!(result["unverified"][0]["role"], "tool");
    assert_eq!(
        result["unverified"][0]["reason"],
        "requires include=['tools', 'permissions']"
    );

    let mut tools_only =
        captain_single_search_request("return search_chats('needle', verify=1, include=['tools'])");
    captain_record_search(
        &mut tools_only,
        captain_single_hit("tool", 3, "Synthetic tool needle"),
    );
    let (result, _) = done_value(&tools_only);
    assert_eq!(tools_only.answers.len(), 1);
    assert_eq!(result["verified"], json!([]));
    assert_eq!(result["unverified"][0]["role"], "tool");
    assert_eq!(
        result["unverified"][0]["reason"],
        "requires include=['tools', 'permissions']"
    );

    let mut assistant_skip =
        captain_single_search_request("return search_chats('needle', verify=1)");
    captain_record_search(
        &mut assistant_skip,
        captain_single_hit("assistant", 4, "Synthetic thinking needle"),
    );
    let (result, _) = done_value(&assistant_skip);
    assert_eq!(assistant_skip.answers.len(), 1);
    assert_eq!(result["verified"], json!([]));
    assert_eq!(result["unverified"][0]["role"], "assistant");
    assert_eq!(
        result["unverified"][0]["reason"],
        "requires include=['reasoning']"
    );

    let mut assistant_ok = captain_single_search_request(
        "return search_chats('needle', verify=1, include=['reasoning'])",
    );
    captain_record_search(
        &mut assistant_ok,
        captain_single_hit("assistant", 4, "Synthetic thinking needle"),
    );
    record(
        &mut assistant_ok,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":4,"before":5,"after":5,
            "includedCategories":["reasoning"],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[{
                "ordinal":4,"message":{
                    "type":"thinking","timestamp":"2030-01-01T00:00:00Z",
                    "content":"Synthetic reasoning verified"
                }
            }]
        }),
    );
    let (result, _) = done_value(&assistant_ok);
    assert_eq!(assistant_ok.answers.len(), 2);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["unverified"], json!([]));
    assert_eq!(
        result["verified"][0]["window"]["messages"],
        json!([{
            "ordinal":4,"message":{
                "type":"thinking","timestamp":"2030-01-01T00:00:00Z",
                "content":"Synthetic reasoning verified"
            }
        }])
    );

    let mut system_skip = captain_single_search_request("return search_chats('needle', verify=1)");
    captain_record_search(
        &mut system_skip,
        captain_single_hit("system", 6, "Synthetic switch needle"),
    );
    let (result, _) = done_value(&system_skip);
    assert_eq!(system_skip.answers.len(), 1);
    assert_eq!(result["verified"], json!([]));
    assert_eq!(result["unverified"][0]["role"], "system");
    assert_eq!(
        result["unverified"][0]["reason"],
        "requires include=['handoffs']"
    );

    let mut system_ok = captain_single_search_request(
        "return search_chats('needle', verify=1, include=['handoffs'])",
    );
    captain_record_search(
        &mut system_ok,
        captain_single_hit("system", 6, "Synthetic switch needle"),
    );
    record(
        &mut system_ok,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":6,"before":5,"after":5,
            "includedCategories":["handoffs"],"transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[{
                "ordinal":6,"message":{
                    "type":"agent-switch","timestamp":"2030-01-01T00:00:00Z",
                    "fromAgentId":"claude","toAgentId":"codex"
                }
            }]
        }),
    );
    let (result, _) = done_value(&system_ok);
    assert_eq!(system_ok.answers.len(), 2);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["unverified"], json!([]));
    assert_eq!(
        result["verified"][0]["window"]["messages"],
        json!([{
            "ordinal":6,"message":{
                "type":"agent-switch","timestamp":"2030-01-01T00:00:00Z",
                "details_omitted":true
            }
        }])
    );

    let mut explicit_tools = captain_single_search_request(
        "return search_chats('needle', verify=1, include=['tool-calls', 'tool-results', 'permissions'])",
    );
    captain_record_search(
        &mut explicit_tools,
        captain_single_hit("tool", 7, "Synthetic tool needle"),
    );
    record(
        &mut explicit_tools,
        json!({
            "kind":"read_chat","chatId":CHILD,"ordinal":7,"before":5,"after":5,
            "includedCategories":["tool-calls","tool-results","permissions"],
            "transcriptViewId":"view-1"
        }),
        json!({
            "kind":"read_chat","chatId":CHILD,"transcriptViewId":"view-1","truncated":false,
            "messages":[{
                "ordinal":7,"message":{
                    "type":"tool-result","timestamp":"2030-01-01T00:00:00Z",
                    "toolId":"tool-1","content":"Synthetic tool result","isError":false
                }
            }]
        }),
    );
    let (result, _) = done_value(&explicit_tools);
    assert_eq!(explicit_tools.answers.len(), 2);
    assert_eq!(result["verified"].as_array().unwrap().len(), 1);
    assert_eq!(result["unverified"], json!([]));
}

#[test]
fn captain_search_verification_reserves_raw_answer_history_budget() {
    let mut script = captain_single_search_request(
        "return search_chats('needle', verify=5, before=0, after=0, include=['tools', 'permissions'])",
    );
    let results: Vec<Value> = (1..=5u64)
        .map(|index| {
            json!({
                "chatId":format!("170000000000000{index}"),
                "transcriptViewId":format!("view-{index}"),
                "score":6 - index,
                "matchedMessageCount":1,
                "snippets":[{
                    "ordinal":1,"role":"tool","timestamp":null,"text":"Synthetic tool needle"
                }]
            })
        })
        .collect();
    record(
        &mut script,
        json!({
            "kind":"search_transcripts","query":"needle","sort":"relevance",
            "offset":0,"limit":20,"snippetLimit":3
        }),
        captain_search_page(Value::Array(results), 20, 3),
    );
    let opaque = "o".repeat(58000);
    for index in 1..=3u64 {
        record(
            &mut script,
            json!({
                "kind":"read_chat","chatId":format!("170000000000000{index}"),
                "ordinal":1,"before":0,"after":0,
                "includedCategories":["tool-calls","tool-results","permissions"],
                "transcriptViewId":format!("view-{index}")
            }),
            json!({
                "kind":"read_chat","chatId":format!("170000000000000{index}"),
                "transcriptViewId":format!("view-{index}"),"truncated":false,
                "messages":[{
                    "ordinal":1,"message":{
                        "type":"tool-result","timestamp":"2030-01-01T00:00:00Z",
                        "toolId":"tool-1","content":opaque,"isError":false
                    }
                }]
            }),
        );
    }
    let (result, _) = done_value(&script);
    assert_eq!(script.answers.len(), 4);
    assert_eq!(result["results"].as_array().unwrap().len(), 5);
    assert_eq!(result["verified"].as_array().unwrap().len(), 3);
    assert_eq!(result["unverified"], json!([]));
    assert_eq!(result["verification_stopped"], true);
    assert_eq!(
        result["verified"][0]["window"]["messages"][0]["message"]["details_omitted"],
        true
    );
}
