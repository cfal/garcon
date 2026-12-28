use garcon_contract::script::{
    SCRIPT_VERSION, ScriptAnswer, ScriptCall, ScriptErrorCode, ScriptOutcome, ScriptProfile,
    ScriptReturn, ScriptStepReply, ScriptStepRequest,
};
use garcon_contract::script_library::{
    MAX_LIBRARY_BYTES, MAX_SELECTED_BYTES, ScriptLibrary, parse_library,
};
use garcon_script::Interrupt;
use serde_json::{Value, json};

const MANAGER: &str = include_str!("../../../../docs/examples/garcon-manager.py");
const AMP: &str = include_str!("../../../../docs/examples/garcon-amp.py");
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
            chat_data: None,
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
    let reply = evaluate(script);
    let ScriptStepReply::Need {
        chat_data: _,
        index,
        call,
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(index as usize, script.answers.len());
    assert_eq!(
        call,
        serde_json::from_value::<ScriptCall>(expected).unwrap()
    );
    script.answers.push(ScriptAnswer {
        index,
        call_digest: call.digest().unwrap(),
        outcome: ScriptOutcome::Success(serde_json::from_value(receipt).unwrap()),
    });
}

fn location(script: &ScriptStepRequest, code: ScriptErrorCode, file: &str, line: u32) {
    let reply = evaluate(script);
    let ScriptStepReply::Failed {
        code: actual,
        library_id,
        line: position,
        message,
        ..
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

#[test]
fn manager_replays_roster_launch_steering_and_archival_and_skips_archived_children() {
    let mut script = request(
        "ROSTER = 'local'\nadd_agent(task='Assess', label='review')\nmessage_team('review', 'Check')\nreturn remove_agent('review')",
        vec![selected(MANAGER, TEAM, "default")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(Default::default()),
    };
    record(
        &mut script,
        json!({"kind":"list_child_chats","limit":100,"offset":0}),
        json!({"kind":"list_child_chats","items":[{
            "chat_id":"1700000000000009","executor_id":"local","title":"Synthetic",
            "agent_id":"codex","project_path":"/synthetic","tags":[],"pinned":false,"unread":false,"archived":true,"ref":"team-review","phase":"idle"
        }],"total":1}),
    );
    record(
        &mut script,
        json!({"kind":"start_child_chat","prompt":"Assess","ref":"team-review","preambles":[format!("{TEAM}:member")]}),
        json!({"kind":"start_child_chat","chat_id":CHILD,"turn_id":"a"}),
    );
    record(
        &mut script,
        json!({"kind":"resume_child_chat","chat_id":CHILD,"prompt":"Check","allow_steer":true}),
        json!({"kind":"resume_child_chat","chat_id":CHILD,"turn_id":"a","delivery":"steered"}),
    );
    record(
        &mut script,
        json!({"kind":"archive_child_chat","chat_id":CHILD}),
        json!({"kind":"archive_child_chat","chat_id":CHILD}),
    );
    assert_eq!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value(json!({"chat_id":CHILD})).unwrap()),
            chat_data: Some(serde_json::from_value(json!({"garcon_manager_roster":{}})).unwrap())
        }
    );
    script.answers[1].call_digest = "f".repeat(64);
    location(&script, ScriptErrorCode::HistoryMismatch, TEAM, 29);
}

#[test]
fn amp_uses_its_own_specialist_and_replays_ordered_turns() {
    let mut script = request(
        "def specialist(batch, role, task):\n    return 0\nwatch = consult('audit7','Assess')\nreturn read_answer(watch['turns'][0], offset=0)",
        vec![
            selected(MANAGER, TEAM, "member"),
            selected(AMP, PANEL, "default"),
        ],
    );
    let other = "1700000000000002";
    for (role, id, turn) in [("design", CHILD, "a"), ("testing", other, "b")] {
        record(
            &mut script,
            json!({"kind":"start_child_chat","prompt":format!("{role}: Assess"),"title":role,"ref":format!("audit7-{role}")}),
            json!({"kind":"start_child_chat","chat_id":id,"turn_id":turn}),
        );
    }
    record(
        &mut script,
        json!({"kind":"watch_child_turns","turns":[{"chat_id":CHILD,"turn_id":"a"},{"chat_id":other,"turn_id":"b"}],"ref":"audit7","type":"info","title":"Amp results","collapsible":true}),
        json!({"kind":"watch_child_turns","watch_id":"w"}),
    );
    record(
        &mut script,
        json!({"kind":"get_child_turn","chat_id":CHILD,"turn_id":"a","offset":0,"limit_bytes":4096}),
        json!({"kind":"get_child_turn","chat_id":CHILD,"turn_id":"a","text":"ok","next_offset":2,"status":"completed","incomplete":false}),
    );
    let ScriptStepReply::Done {
        result: ScriptReturn::Value(answer),
        chat_data: None,
    } = evaluate(&script)
    else {
        panic!("missing answer")
    };
    assert_eq!(json!(answer)["text"], "ok");
    script.answers[0].outcome = ScriptOutcome::Refused {
        message: "sensitive".into(),
    };
    location(&script, ScriptErrorCode::HostRefused, PANEL, 3);
}

#[test]
fn amp_cleanup_deletes_only_the_specialists_of_its_batch() {
    let other = "1700000000000002";
    let mut script = request(
        "return cleanup([{'chat_id':'1700000000000002','turn_id':'b'}, {'chat_id':'1700000000000001','turn_id':'a'}])",
        vec![selected(AMP, PANEL, "default")],
    );
    for id in [other, CHILD] {
        record(
            &mut script,
            json!({"kind":"delete_child_chat","chat_id":id}),
            json!({"kind":"delete_child_chat","chat_id":id}),
        );
    }
    assert_eq!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value(json!([other, CHILD])).unwrap()),
            chat_data: None,
        }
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
            chat_data: None
        }
    );
    script.answers.clear();
    for source in [
        "return garcon_manager_init()",
        "return specialist('x','y','z')",
        "return chat_data",
    ] {
        script.source = source.into();
        location(&script, ScriptErrorCode::Syntax, "main", 1);
    }
    script.source = "return message_manager(' ')".into();
    location(&script, ScriptErrorCode::InvalidArgument, TEAM, 47);
}

#[test]
fn replayed_library_calls_do_not_own_later_failures() {
    let mut script = request(
        "message_manager('ready')",
        vec![selected(MANAGER, TEAM, "member")],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(Default::default()),
    };
    record(
        &mut script,
        json!({"kind":"reply_parent","body":"ready"}),
        json!({"kind":"reply_parent","turn_id":"a","delivery":"steered"}),
    );
    for (suffix, code, line) in [
        (
            "return reply_parent((1, 2))",
            ScriptErrorCode::InvalidArgument,
            2,
        ),
        ("return str({})", ScriptErrorCode::InvalidArgument, 2),
        ("return 'bad' % 1", ScriptErrorCode::InvalidArgument, 2),
    ] {
        script.source = format!("message_manager('ready')\n{suffix}");
        location(&script, code, "main", line);
    }
    script.source = "message_manager('ready')\nchat_data['bad'] = None".into();
    let reply = evaluate(&script);
    assert!(matches!(
        reply,
        ScriptStepReply::Failed {
            code: ScriptErrorCode::InvalidChatData,
            line: None,
            message,
            ..
        } if message == "Python evaluation failed in main.py."
    ));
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
        "return message_team('sensitive', 'check')",
        vec![
            selected(AMP, PANEL, "default"),
            selected(MANAGER, TEAM, "default"),
        ],
    );
    location(&script, ScriptErrorCode::Syntax, TEAM, 15);
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(Default::default()),
    };
    location(&script, ScriptErrorCode::Runtime, TEAM, 35);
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
            chat_data: None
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
fn two_realistic_libraries_near_the_file_limit_evaluate_and_return_results() {
    let realistic_library = |id: &str, entry: &str, seed: i64| {
        let mut source = format!(
            "def base():\n    return {seed}\ndef {entry}():\n    return base() + len('{entry}')\n"
        );
        let mut i = 0;
        while source.len() + 512 < MAX_LIBRARY_BYTES - 128 {
            source.push_str(&format!(
                "\ndef consult{i}(role, request, specs, protocol):\n    saved = chat_data.get('state', {{}})\n    number = saved.get('count', 0) + 1\n    saved['count'] = number\n    chat_data['state'] = saved\n    ref = 'amp-' + role + '-' + str(number)\n    turns = []\n    for spec in specs or [role]:\n        turns.append(start_child_chat(protocol + request, title=role + ' [' + spec + '] #' + str(number), ref=ref + '-' + str(len(turns) + 1)))\n    watch_child_turns(turns, ref=ref)\n    return turns\n"
            ));
            i += 1;
        }
        ScriptLibrary {
            data_unavailable: false,
            data: None,
            id: id.into(),
            group: "default".into(),
            source,
            exports: vec![entry.into()],
        }
    };
    let mut script = request(
        "return [entry_a(), entry_b()]",
        vec![
            realistic_library("realistic-a", "entry_a", 7),
            realistic_library("realistic-b", "entry_b", 10),
        ],
    );
    script.profile = ScriptProfile::Interactive {
        args: None,
        chat_data: Some(Default::default()),
    };
    script.validate().unwrap();
    assert_eq!(
        evaluate(&script),
        ScriptStepReply::Done {
            result: ScriptReturn::Value(
                serde_json::from_value(json!([7 + "entry_a".len(), 10 + "entry_b".len()])).unwrap()
            ),
            chat_data: Some(Default::default()),
        }
    );
}

#[test]
fn library_errors_beyond_65536_lines_are_reported_on_that_library_line() {
    let mut source = "\n".repeat(65_998);
    source.push_str("def report():\n    1 / 0\ndef host_error():\n    return reply_parent(body=' ')\npreamble(name='Lines', groups={'default': {'exports': [report, host_error]}})\n");
    let library = selected(&source, TEAM, "default");

    let mut script = request("return report()", vec![library]);
    location(&script, ScriptErrorCode::Runtime, TEAM, 66_000);
    script.source = "return host_error()".into();
    location(&script, ScriptErrorCode::InvalidArgument, TEAM, 66_002);
}

#[test]
fn preamble_data_belongs_to_the_library_and_changes_at_the_write() {
    let source = r#"def helper():
    before = get_preamble_data("count", default=0)
    set_preamble_data("count", before + 1)
    return [before, get_preamble_data("count")]
def increment():
    return helper()
preamble(name="Example", groups={"default":{"exports":[increment]}, "second":{"exports":[increment]}})"#;
    let other = r#"def read_other():
    return get_preamble_data("count", default=0)
preamble(name="Other", groups={"default":{"exports":[read_other]}})"#;
    for group in ["default", "second"] {
        let mut script = request(
            "return [increment(), read_other()]",
            vec![
                selected(source, TEAM, group),
                selected(other, PANEL, "default"),
            ],
        );
        record(
            &mut script,
            json!({"kind":"set_preamble_data","id":TEAM,"key":"count","value":1}),
            json!({"kind":"preamble_data"}),
        );
        let reply = evaluate(&script);
        let ScriptStepReply::Done { result, .. } = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(
            serde_json::to_value(result).unwrap()["value"],
            json!([[0, 1], 0])
        );
    }
}

#[test]
fn ordinary_blocks_cannot_access_preamble_data() {
    for source in [
        "get_preamble_data()",
        "set_preamble_data('x', 1)",
        "delete_preamble_data('x')",
    ] {
        assert!(matches!(
            evaluate(&request(source, vec![])),
            ScriptStepReply::Failed {
                code: ScriptErrorCode::Syntax,
                ..
            }
        ));
    }
}

#[test]
fn reads_copy_nested_values_without_using_the_call_budget() {
    let source = r#"def read():
    for i in range(18):
        copy = get_preamble_data()
        copy["items"].append(i)
    return get_preamble_data("items")
preamble(name="Example", groups={"default":{"exports":[read]}})"#;
    let mut library = selected(source, TEAM, "default");
    library.data = Some(serde_json::from_value(json!({"items":[1]})).unwrap());
    let reply = evaluate(&request("return read()", vec![library]));
    assert_eq!(
        reply,
        ScriptStepReply::Done {
            result: ScriptReturn::Value(serde_json::from_value(json!([1])).unwrap()),
            chat_data: None,
        }
    );
}

#[test]
fn unavailable_data_only_fails_when_a_data_function_runs() {
    let source = r#"def setting():
    return get_preamble_data("counter", default=0)
preamble(name="Example", groups={"default":{"exports":[setting]}})"#;
    let mut library = selected(source, TEAM, "default");
    library.data_unavailable = true;
    let mut script = request("return 1", vec![library]);
    assert!(matches!(evaluate(&script), ScriptStepReply::Done { .. }));
    script.source = "return setting()".into();
    location(&script, ScriptErrorCode::InvalidArgument, TEAM, 2);
}

#[test]
fn explicit_failure_keeps_the_block_line_on_replay() {
    let library = selected(
        r#"def helper():
    fail(message="Unknown alias: opsu")
def lookup():
    chat_id()
    helper()
preamble(name="Lookup", groups={"default":{"exports":[lookup]}})"#,
        TEAM,
        "default",
    );
    let mut script = request("x = 1\nlookup()\nchat_id()", vec![library]);
    record(
        &mut script,
        json!({"kind":"chat_id"}),
        json!({"kind":"chat_id","chat_id":CHILD}),
    );
    assert_eq!(failure_message(&script), "Unknown alias: opsu");
    location(&script, ScriptErrorCode::Runtime, "main", 2);
}

fn failure_message(script: &ScriptStepRequest) -> String {
    let reply = evaluate(script);
    let ScriptStepReply::Failed {
        code: ScriptErrorCode::Runtime,
        detail: Some(garcon_contract::script::ScriptFailureDetail::ScriptFailed { message }),
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    message
}

#[test]
fn fail_requires_one_nonblank_string_and_bounds_utf8() {
    for args in ["", "123", "'  '", "'x', 'y'", "other='x'"] {
        super::assert_failed(
            &super::request(&format!("fail({args})")),
            ScriptErrorCode::InvalidArgument,
        );
    }
    super::assert_failed(&super::request("fail = 1"), ScriptErrorCode::Syntax);
    assert_eq!(
        failure_message(&request("fail('a' + 'é' * 512)", vec![])),
        format!("a{}", "é".repeat(511))
    );
    assert_eq!(
        failure_message(&request("fail(' ' * 1024 + 'x')", vec![])),
        "x"
    );
    let library = selected(
        "def check(value):\n    fail(value)\npreamble(name='Check', groups={'default':{'exports':[check]}})",
        TEAM,
        "default",
    );
    location(
        &request("check(1)", vec![library]),
        ScriptErrorCode::InvalidArgument,
        TEAM,
        2,
    );
}
