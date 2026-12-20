use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use garcon_contract::workflows::{
    WORKFLOW_DATA_MAX_DEPTH, WorkflowBundle, WorkflowData, WorkflowSemanticsVersion,
    WorkflowSimulationStatus, WorkflowValidateRequest,
};
use garcon_workflows::{
    Bundle, Domain, Evaluation, EvaluationRequest, EvaluationStatus, Interrupt, Limits,
    ReplayPrefix, SimulationRun, evaluate, validate,
};
use serde_json::{Value, json};

use crate::support::*;

fn bundle_of(files: &[(&str, &str)]) -> WorkflowBundle {
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    WorkflowBundle {
        run_defaults: None,
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect(),
    }
}

fn run_body(body: &str) -> String {
    let body = body
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect::<String>();
    format!(
        "writer = agent(name='write', prompt='Draft.')\nasync def run(wf, inputs):\n{body}workflow(name='probe', run=run)\n"
    )
}

fn evaluate_with(source: &str, limits: Limits, interrupt: &Interrupt) -> Evaluation {
    let bundle =
        Bundle::capture(&bundle_of(&[("main.py", source)]), &limits).expect("valid bundle");
    evaluate(EvaluationRequest {
        bundle: &bundle,
        inputs: &WorkflowData::new(),
        domain: Domain::Simulation,
        prefix: &ReplayPrefix::default(),
        limits: &limits,
        interrupt,
    })
}

fn small_budget() -> Limits {
    Limits {
        wall_clock: Duration::from_secs(2),
        ..Limits::SERVER
    }
}

#[test]
fn literal_shell_arguments_must_fit_in_the_transport_before_an_intent_is_emitted() {
    let limit = garcon_contract::workflows::WORKFLOW_INPUT_JSON_MAX_BYTES;
    let evaluate_input = |size| {
        let value = "a".repeat(size);
        let source = format!(
            r#"
cmd = shell(name="s", script="true")

async def run(wf, inputs):
    return await wf.run(cmd, {{"v":"{value}"}})

workflow(name="Sample", run=run)
"#
        );
        evaluate_with(&source, Limits::SERVER, &Interrupt::new())
    };
    let fits = limit - r#"{"v":""}"#.len();
    assert_eq!(evaluate_input(fits).operations.len(), 1);
    let refused = evaluate_input(fits + 1);
    assert!(refused.operations.is_empty());
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|d| d.code == "runtime" && d.message.contains("run"))
    );
}

fn result_of(body: &str) -> Value {
    let evaluation = evaluate_with(&run_body(body), Limits::SERVER, &Interrupt::new());
    assert_eq!(
        evaluation.status,
        EvaluationStatus::Completed,
        "{:#?}",
        evaluation.diagnostics
    );
    evaluation.result.unwrap_or(Value::Null)
}

fn failure_of(body: &str, limits: Limits) -> (EvaluationStatus, String, String) {
    let evaluation = evaluate_with(&run_body(body), limits, &Interrupt::new());
    let diagnostic = evaluation
        .diagnostics
        .first()
        .unwrap_or_else(|| panic!("no diagnostic for {body}: {:?}", evaluation.status));
    (
        evaluation.status,
        diagnostic.code.clone(),
        diagnostic.message.clone(),
    )
}

#[test]
fn interactive_chat_names_are_valid_workflow_locals() {
    let body = "delete_chat = False\nlist_children = 3\nreturn [delete_chat, list_children]";
    assert_eq!(result_of(body), json!([false, 3]));
}

#[test]
fn workflow_chat_control_rejects_legacy_names_and_deletion() {
    for body in [
        "return await wf.start_agent(writer)",
        "return await wf.resume_agent('1700000000000001', 'Continue.')",
        "return await wf.stop_agent('1700000000000001')",
        "return await wf.delete_chat('1700000000000001')",
        "return await wf.stop_chat('1700000000000001', remove=True)",
    ] {
        assert_rejected(body);
    }
}

#[test]
fn ambient_authority_and_nondeterminism_are_absent() {
    for body in [
        "import os",
        "import random",
        "import time",
        "import asyncio",
        "return open('sample')",
        "return globals()",
        "return locals()",
        "return eval('1')",
        "return exec('pass')",
        "return __import__('sys')",
        "return getattr(wf, 'run')",
        "return wf.__class__",
        "return hash('x')",
        "return list({'a', 'b'})",
        "return asyncio.create_task(wf.run(writer))",
        "orphan = wf.run(writer)\nreturn 1",
        "return wf.tickets.clear",
    ] {
        assert_rejected(body);
    }
}

fn assert_rejected(body: &str) {
    let evaluation = evaluate_with(&run_body(body), Limits::SERVER, &Interrupt::new());
    assert!(evaluation.operations.is_empty(), "{body}");
    assert!(
        matches!(
            evaluation.status,
            EvaluationStatus::Invalid | EvaluationStatus::Error
        ),
        "{body}: {:?}",
        evaluation.status
    );
    assert!(
        matches!(
            evaluation.diagnostics[0].code.as_str(),
            "syntax" | "runtime" | "invalid-declaration"
        ),
        "{body}: {:?}",
        evaluation.diagnostics
    );
}

#[test]
fn iteration_and_sorting_are_deterministic() {
    let body = r#"records = [(2, "first"), (1, "second"), (2, "third"), (1, "fourth")]
values = [5, 3]
values.insert(0, 9)
values.append(7)
removed = values.pop(1)
order = [item[1] for group in sorted([2, 1]) for item in records if item[0] == group]
return {"keys": list({"b":1, "a":2}), "order":order, "values":values, "removed":removed, "found":"a.b.c".find(".", 2), "formatted":"7-x-" + " 1.50"}"#;
    let expected = json!({"keys":["b","a"],"order":["second","fourth","first","third"],"values":[9,3,7],"removed":5,"found":3,"formatted":"7-x- 1.50"});
    assert_eq!(result_of(body), expected);
    assert_eq!(result_of(body), expected);
}

#[test]
fn address_based_text_and_patterns_are_refused() {
    for body in [
        "return id(writer)",
        "return id({})",
        "return repr(wf)",
        "import re\nreturn re.search('.', 'x')",
    ] {
        assert_rejected(body);
    }
}

#[test]
fn uncatchable_budgets_end_tight_loops_and_hostile_catches() {
    for body in [
        "try:\n    while True:\n        pass\nexcept Exception:\n    return 1",
        "try:\n    return 1/0\nexcept Exception:\n    while True:\n        pass",
        "try:\n    s = 'x'\n    while True:\n        s += s\nexcept Exception:\n    return 1",
    ] {
        assert_eq!(failure_of(body, small_budget()).1, "syntax");
    }
    for (body, expected) in [
        ("while True:\n    pass", "deadline-exceeded"),
        ("for i in range(2**40):\n    pass", "deadline-exceeded"),
        ("s = 'x'\nwhile True:\n    s += s", "memory-limit"),
        (
            "def deep(n):\n    return 1 + deep(n+1)\nreturn deep(1)",
            "runtime",
        ),
    ] {
        let started = Instant::now();
        let (status, code, message) = failure_of(body, small_budget());
        assert_eq!(status, EvaluationStatus::Error, "{body}: {message}");
        assert_eq!(code, expected, "{body}: {message}");
        assert!(started.elapsed() < Duration::from_secs(5), "{body}");
    }
    assert_eq!(result_of("return 1"), json!(1));
}

#[test]
fn validation_bounds_an_endless_load() {
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 3,
            bundle: bundle_of(&[("main.py", "while True:\n    pass")]),
        },
        &Interrupt::new(),
    );
    assert_eq!(response.draft_revision, 3);
    assert!(response.program.is_none());
    assert!(matches!(
        response.diagnostics[0].code.as_str(),
        "deadline-exceeded" | "syntax" | "runtime"
    ));
}

#[test]
fn cancellation_and_the_wall_clock_interrupt_a_pure_loop() {
    let interrupt = Interrupt::new();
    let canceller = interrupt.clone();
    let started = Instant::now();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        canceller.cancel();
        Instant::now()
    });
    let evaluation = evaluate_with(
        &run_body("while True:\n    pass"),
        Limits::SERVER,
        &interrupt,
    );
    let returned = Instant::now();
    let cancelled = handle.join().expect("the cancelling thread finishes");
    println!(
        "cancellation returned {:?} after cancel()",
        returned.saturating_duration_since(cancelled)
    );
    assert_eq!(evaluation.status, EvaluationStatus::Cancelled);
    assert_eq!(evaluation.diagnostics[0].code, "cancelled");
    assert!(returned.saturating_duration_since(cancelled) < Duration::from_millis(500));
    assert!(started.elapsed() < Duration::from_secs(5));

    let deadline = Limits {
        wall_clock: Duration::from_millis(100),
        ..Limits::SERVER
    };
    let started = Instant::now();
    let (status, code, _) = failure_of("while True:\n    pass", deadline);
    assert_eq!(
        (status, code.as_str()),
        (EvaluationStatus::Error, "deadline-exceeded")
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn load_and_run_phases_keep_their_own_capabilities() {
    let load_call = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[(
                "main.py",
                "writer = agent(name='write', prompt='Draft.')\nawait wf.run(writer)\n",
            )]),
        },
        &Interrupt::new(),
    );
    let diagnostic = &load_call.diagnostics[0];
    assert!(matches!(diagnostic.code.as_str(), "syntax" | "runtime"));
    assert_eq!(
        diagnostic.source.as_ref().map(|source| source.line),
        Some(2)
    );
    assert_rejected("agent(name='late', prompt='x')");
    assert_rejected("bundled_text('prompt.md')");
    assert_rejected("import lib");
}

#[test]
fn data_crossing_into_an_operation_must_be_plain_bounded_data() {
    for body in [
        "await wf.run(writer, {'mixed':{1:2, 'name':'x'}})",
        "t = {}\nt['self'] = t\nawait wf.run(writer, {'loop':t})",
        "await wf.run(writer, {'ratio':float('nan')})",
        "await wf.run(writer, {'callback':run})",
        "await wf.run(writer, {'gap':{1:1,3:3}})",
        "await wf.run(writer, {'handle':writer})",
        "await wf.run(writer, 'text')",
    ] {
        assert_rejected(body);
    }
}

#[test]
fn forks_need_an_authentic_checkpoint_from_this_run() {
    let source = r#"
other = agent(name="other", prompt="Draft.")
fixer = agent(name="fix", prompt="Fix.")

async def run(wf, inputs):
    draft = await wf.run(other)
    return await wf.fork(fixer, draft["checkpoint"])

workflow(name="Sample", run=run)
"#;
    let run = simulate(&request(
        source,
        json!({}),
        json!([fixture(&[], "other", 1, agent("O"))]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::AwaitingFixture);
    assert_eq!(
        operation(&run.response, "sim/2").fork_from.as_deref(),
        Some("sim/1")
    );
    let forged = r#"
fixer = agent(name="fix", prompt="Fix.")

async def run(wf, inputs):
    return await wf.fork(fixer, {"operation":"sim/1"})

workflow(name="Sample", run=run)
"#;
    let evaluation = evaluate_with(forged, Limits::SERVER, &Interrupt::new());
    assert!(evaluation.operations.is_empty());
    assert_eq!(evaluation.diagnostics[0].code, "runtime");
}

#[test]
fn a_failed_operation_cannot_be_caught_and_turned_into_success() {
    assert_rejected("try:\n    return await wf.run(writer)\nexcept Exception:\n    return 1");
    let source = r#"
writer = agent(name="write", prompt="Draft.")
fallback = agent(name="fallback", prompt="Draft.")

async def run(wf, inputs):
    draft = await wf.run(writer)
    if not draft:
        return await wf.run(fallback)
    return draft

workflow(name="Sample", run=run)
"#;
    let run = simulate(&request(
        source,
        json!({}),
        json!([fixture(
            &[],
            "write",
            1,
            failure("The synthetic agent failed.")
        )]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Failed);
    assert_eq!(ids(&run.response), ["sim/1"]);
}

#[test]
fn bundled_modules_and_prompt_files_load_only_from_the_bundle() {
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[
                (
                    "main.py",
                    "from lib.helpers import title\nwriter = agent(name='write', prompt=bundled_text('prompts/write.md'))\nasync def run(wf, inputs):\n    pass\nworkflow(name=title(),run=run)\n",
                ),
                ("lib/helpers.py", "def title():\n    return 'Bundled'\n"),
                ("prompts/write.md", "Draft from the bundled prompt."),
            ]),
        },
        &Interrupt::new(),
    );
    assert!(
        response.diagnostics.is_empty(),
        "{:#?}",
        response.diagnostics
    );
    let program = response.program.expect("the program loads");
    assert_eq!(program.name, "Bundled");
    assert_eq!(
        program.actions[0].prompt.as_deref(),
        Some("Draft from the bundled prompt.")
    );

    for main in [
        "import missing",
        "from ..escape import title",
        "bundled_text('/etc/passwd')",
    ] {
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.py", main)]),
            },
            &Interrupt::new(),
        );
        assert!(
            response.program.is_none()
                && matches!(
                    response.diagnostics[0].code.as_str(),
                    "syntax" | "runtime" | "invalid-declaration"
                ),
            "{main}: {:#?}",
            response.diagnostics
        );
    }
}

#[test]
fn diagnostics_carry_the_file_and_line() {
    let syntax = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[("main.py", "a = 1\nb = = 2\n")]),
        },
        &Interrupt::new(),
    );
    let diagnostic = &syntax.diagnostics[0];
    assert_eq!(diagnostic.code, "syntax");
    let source = diagnostic.source.as_ref().expect("a source location");
    assert_eq!((source.relative_file.as_str(), source.line), ("main.py", 2));
    assert_eq!(source.bundle_digest, syntax.bundle_digest);

    let binary = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[("main.py", "\u{0}bad")]),
        },
        &Interrupt::new(),
    );
    assert_eq!(binary.diagnostics[0].code, "syntax");

    let evaluation = evaluate_with(
        &run_body("x = {}\nreturn x['missing']"),
        Limits::SERVER,
        &Interrupt::new(),
    );
    let diagnostic = &evaluation.diagnostics[0];
    assert_eq!(
        diagnostic.source.as_ref().map(|source| source.line),
        Some(4)
    );
    assert_eq!(diagnostic.code, "runtime");
    assert!(!diagnostic.message.contains("_g_"));
    let (_, code, message) = failure_of("return 1 / 0", Limits::SERVER);
    assert_eq!(code, "runtime");
    assert!(!message.is_empty());
}

#[test]
fn declarations_and_inputs_are_validated() {
    for (main, code, fragment) in [
        (
            "a = agent(name='a', prompt='x', extra=1)",
            "invalid-declaration",
            "extra",
        ),
        (
            "a = agent(name='a', prompt='x', permission_mode='root')",
            "invalid-declaration",
            "permission_mode",
        ),
        (
            "a = agent(name='a', prompt='x')\nb = agent(name='a', prompt='y')",
            "invalid-declaration",
            "Duplicate",
        ),
        (
            "s = shell(name='s', script='true', model='m')",
            "invalid-declaration",
            "model",
        ),
        (
            "d = user_decision(name='d', prompt='x', choices=[{'id':'ok','fields':{'choice':'text'}}])",
            "invalid-declaration",
            "choice",
        ),
        (
            "a = agent(name='a', prompt='x', signals={'bad':{'field':'bogus'}})",
            "invalid-declaration",
            "bogus",
        ),
        ("a = 1", "missing-workflow", "workflow"),
    ] {
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.py", main)]),
            },
            &Interrupt::new(),
        );
        assert!(response.program.is_none(), "{main}");
        let diagnostic = &response.diagnostics[0];
        assert_eq!(diagnostic.code, code, "{main}: {:#?}", response.diagnostics);
        assert!(
            diagnostic.message.contains(fragment),
            "{main}: {}",
            diagnostic.message
        );
    }
    for inputs in [
        json!({}),
        json!({ "topic": 3 }),
        json!({ "topic": "x", "extra": true }),
    ] {
        let run = simulate(&request(REVIEW_LOOP, inputs.clone(), json!([])));
        assert_status(&run.response, WorkflowSimulationStatus::Invalid);
        assert_eq!(codes(&run.response), ["invalid-inputs"], "{inputs}");
    }
}

#[test]
fn bundle_paths_reject_escape_and_case_aliases() {
    let mut files = BTreeMap::new();
    files.insert("main.py".to_owned(), "return 1".to_owned());
    files.insert("Main.py".to_owned(), "return 2".to_owned());
    files.insert("../x.py".to_owned(), String::new());
    let rejected = Bundle::capture(
        &WorkflowBundle {
            run_defaults: None,
            entry: "main.py".into(),
            semantics_version: WorkflowSemanticsVersion::Monty,
            files,
        },
        &Limits::SERVER,
    )
    .expect_err("the bundle is invalid");
    let codes: Vec<&str> = rejected
        .diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, ["bundle-invalid-path", "bundle-duplicate-path"]);
}

#[test]
fn invalid_bundles_keep_their_digest_in_validation_and_simulation() {
    for (entry, source, code) in [
        ("absent.py", "return 1", "bundle-missing-entry"),
        ("main.py", "return !", "syntax"),
    ] {
        let mut request = request(source, json!({}), json!([]));
        request.bundle.entry = entry.into();

        let digest = request.bundle.digest();
        let validation = validate(
            &WorkflowValidateRequest {
                draft_revision: request.draft_revision,
                bundle: request.bundle.clone(),
            },
            &Interrupt::new(),
        );
        assert_eq!(validation.bundle_digest, digest);
        assert!(validation.program.is_none());
        assert_eq!(validation.diagnostics[0].code, code);

        let run = simulate(&request);
        assert_eq!(run.evaluation.bundle_digest, digest);
        assert_eq!(run.response.bundle_digest, digest);
        assert_status(&run.response, WorkflowSimulationStatus::Invalid);
        assert_eq!(codes(&run.response), [code]);
    }
}

#[test]
fn aggregate_recorded_data_is_bounded() {
    let source = r#"
writer = agent(name="write", prompt="Draft.")

async def run(wf, inputs):
    text = "x" * 190000
    while True:
        await wf.run(writer, {"text": text})

workflow(name="Sample", run=run)
"#;
    let scenario: Vec<Value> = (1..=40)
        .map(|occurrence| fixture(&[], "write", occurrence, agent("ok")))
        .collect();
    let run = simulate(&request(source, json!({}), json!(scenario)));
    assert_status(&run.response, WorkflowSimulationStatus::Error);
    assert_eq!(codes(&run.response), ["trace-limit"]);
    let recorded: usize = run
        .response
        .trace
        .iter()
        .map(|operation| {
            serde_json::to_string(operation)
                .map(|text| text.len())
                .unwrap_or(0)
        })
        .sum();
    assert!(
        recorded <= Limits::SERVER.max_trace_bytes + 4096,
        "{recorded}"
    );
    assert!(run.response.trace.len() < 12);
}

#[test]
fn validation_errors_are_identical_in_every_fresh_vm() {
    for body in [
        "await wf.run(writer, {'data':{True:1,2.5:2}})",
        "return {writer:1, run:2}",
    ] {
        let first = failure_of(body, Limits::SERVER);
        assert!(!first.2.is_empty());
        for _ in 0..40 {
            assert_eq!(failure_of(body, Limits::SERVER), first);
        }
    }
    let schema = || {
        validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[(
                    "main.py",
                    "async def run(wf, inputs):\n    pass\nworkflow(name='x', inputs={'zeta':'bogus', 'alpha':'bogus', 1:'text'}, run=run)",
                )]),
            },
            &Interrupt::new(),
        )
        .diagnostics[0]
            .message
            .clone()
    };
    let message = schema();
    assert!(!message.is_empty(), "{message}");
    for _ in 0..40 {
        assert_eq!(schema(), message);
    }
}

#[test]
fn json_objects_and_literal_empty_dictionaries_keep_their_shape() {
    let source = r#"
writer = agent(name="write", prompt="Draft.")

async def run(wf, inputs):
    options = inputs["options"]
    options["filled"].pop("key")
    return await wf.run(writer, {"options": options, "literal": {}, "nested": options["nested"]})

workflow(name="Sample", run=run, inputs={"options":"json"})
"#;
    let options = json!({ "nested": { "empty": {}, "list": [] }, "filled": { "key": 1 } });
    let run = simulate(&request(source, json!({ "options": options }), json!([])));
    assert_status(&run.response, WorkflowSimulationStatus::AwaitingFixture);
    let write = operation(&run.response, "sim/1");
    assert_eq!(
        write.data,
        [
            ("literal".to_owned(), json!({})),
            ("nested".to_owned(), json!({ "empty": {}, "list": [] })),
            (
                "options".to_owned(),
                json!({ "filled": {}, "nested": { "empty": {}, "list": [] } })
            ),
        ]
        .into()
    );
    let again = simulate(&request(source, json!({ "options": options }), json!([])));
    assert_eq!(
        run.evaluation.operations[0].intent,
        again.evaluation.operations[0].intent
    );
    let decision_source = r#"
writer = agent(name="write", prompt="Draft.")
review = user_decision(name="review", prompt="Review.", choices=[{"id":"ok","fields":{"meta":"json"}}])

async def run(wf, inputs):
    verdict = await wf.ask(review)
    return (await wf.run(writer, {"meta":verdict["meta"]}))["text"]

workflow(name="Sample", run=run)
"#;
    let run = simulate(&request(
        decision_source,
        json!({}),
        json!([fixture(
            &[],
            "review",
            1,
            decision("ok", json!({ "meta": {} }))
        )]),
    ));
    assert_eq!(
        operation(&run.response, "sim/2").data,
        [("meta".to_owned(), json!({}))].into()
    );
}

#[test]
fn rust_side_copies_are_bounded_before_they_grow() {
    let actions = (0..200)
        .map(|i| format!("a{i} = agent(name='a{i}', prompt=prompt)"))
        .collect::<Vec<_>>()
        .join("\n");
    let declarations = format!(
        r#"
prompt = "x" * 240000
{actions}

async def run(wf, inputs):
    pass

workflow(name="Sample", run=run)
"#
    );
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[("main.py", &declarations)]),
        },
        &Interrupt::new(),
    );
    assert!(response.program.is_none());
    assert_eq!(response.diagnostics[0].code, "invalid-declaration");
    let group = |count| {
        let members = parallel_members(count, "member");
        format!("await wf.parallel({{{members}}})")
    };
    let callback = "async def member(branch):\n    pass";
    assert_eq!(
        failure_of(&format!("{callback}\n{}", group(2000)), Limits::SERVER).1,
        "branch-limit"
    );
    let (status, code, _) =
        failure_of(&format!("{callback}\n{0}\n{0}", group(600)), Limits::SERVER);
    assert_eq!(
        (status, code.as_str()),
        (EvaluationStatus::Error, "branch-limit")
    );

    let (_, _, message) = failure_of("return {}['x' * 5000]", Limits::SERVER);
    assert!(message.len() < 4096, "{}", message.len());
}

#[test]
fn diagnostics_stop_growing_after_their_cap() {
    let mut scenario = vec![fixture(
        &[],
        "research",
        1,
        signal("finding", "F-1", json!({ "claim": "c" })),
    )];
    for _ in 0..80 {
        scenario.push(fixture(
            &[],
            "research",
            1,
            signal("finding", "F-1", json!({ "claim": "c" })),
        ));
    }
    let run = simulate(&request(FAN_OUT, json!({ "topic": "t" }), json!(scenario)));
    assert_eq!(run.response.diagnostics.len(), 65);
    assert_eq!(
        run.response
            .diagnostics
            .last()
            .map(|diagnostic| diagnostic.code.as_str()),
        Some("diagnostics-truncated")
    );
}

const DATA_DECISION: &str = r#"
review = user_decision(name="review", prompt="Keep the supplied data?", choices=[{"id":"keep","fields":{"note":"json"}}])

async def run(wf, inputs):
    verdict = await wf.ask(review, inputs)
    return {"choice": verdict["choice"], "note": verdict["note"]}

workflow(name="Sample", run=run, inputs={"data":"json"})
"#;

fn messages(run: &SimulationRun) -> Vec<&str> {
    run.response
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.as_str())
        .collect()
}

#[test]
fn inputs_and_answers_follow_the_shared_record_rules() {
    for data in [json!(false), json!(0), json!(""), json!([]), json!({})] {
        let run = simulate(&request(
            DATA_DECISION,
            json!({ "data": data }),
            json!([fixture(
                &[],
                "review",
                1,
                decision("keep", json!({ "note": 0 }))
            )]),
        ));
        assert_status(&run.response, WorkflowSimulationStatus::Completed);
        assert_eq!(run.response.diagnostics, [], "{data}");
    }
    for data in [json!(null), json!([1, null]), json!({ "a": { "b": null } })] {
        let run = simulate(&request(DATA_DECISION, json!({ "data": data }), json!([])));
        assert_status(&run.response, WorkflowSimulationStatus::Invalid);
        assert_eq!(codes(&run.response), ["invalid-inputs"], "{data}");
        assert_eq!(
            messages(&run),
            [
                "the workflow inputs field \"data\" contains null, which workflow data does not support"
            ]
        );
    }
    let mut deep = request(DATA_DECISION, json!({ "data": 1 }), json!([]));
    let nested = (0..=WORKFLOW_DATA_MAX_DEPTH).fold(json!(1), |inner, _| json!([inner]));
    deep.inputs.insert("data".to_owned(), nested);
    let run = simulate(&deep);
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(
        messages(&run),
        ["the workflow inputs field \"data\" is nested deeper than 32 levels"]
    );
    let run = simulate(&request(
        DATA_DECISION,
        json!({ "data": 1 }),
        json!([fixture(
            &[],
            "review",
            1,
            decision("keep", json!({ "note": [null] }))
        )]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(
        messages(&run),
        [
            "Fixture 0: The keep answer field \"note\" contains null, which workflow data does not support"
        ]
    );
}

#[test]
fn branches_reject_parent_and_sibling_receivers_and_duplicate_names() {
    for body in [
        r#"async def member(branch):
    return await wf.run(writer)
return await wf.parallel({"a": member})"#,
        r#"shared = []
async def a(branch):
    shared.append(branch)
async def b(branch):
    return await shared[0].run(writer)
return await wf.parallel({"a": a, "b": b})"#,
        r#"async def member(branch):
    return await branch.run(writer)
return await wf.parallel({"a": member, "a": member})"#,
    ] {
        assert_rejected(body);
    }
}

#[test]
fn explicit_step_settings_override_run_defaults_in_validation_and_simulation() {
    let source = r#"
first = agent(name="first", prompt="Read", executor_id="remote")
second = agent(name="second", prompt="Review", model="override", permission_mode="plan", script_permissions={"mode":"executor"}, signals={"done":{}})
third = agent(name="third", prompt="Check", script_permissions={"mode":"custom","rules":{"chat_id":"allow"}})
async def run(wf, inputs):
    return await wf.start_chat(first)
workflow(name="sample", run=run)
"#;
    let mut bundle = bundle_of(&[("main.py", source)]);
    let original = bundle.digest();
    let defaults = json!({
        "agentId":"writer", "model":"base", "apiProviderId":"provider",
        "modelEndpointId":"endpoint", "thinkingMode":"high",
        "permissionMode":"default", "scriptPermissions":{"mode":"off"}
    });
    bundle.run_defaults = Some(serde_json::from_value(defaults.clone()).unwrap());
    assert_ne!(original, bundle.digest());
    let captured = Bundle::capture(&bundle, &Limits::SERVER).unwrap();
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle,
        },
        &Interrupt::new(),
    );
    assert!(
        response.diagnostics.is_empty(),
        "{:?}",
        response.diagnostics
    );
    let program = response.program.unwrap();
    let mut expected = defaults.clone();
    expected["executorId"] = json!("remote");
    assert_eq!(json!(program.actions[0].settings), expected);
    let mut expected = defaults.clone();
    expected["model"] = json!("override");
    expected["permissionMode"] = json!("plan");
    expected["scriptPermissions"] = json!({"mode":"executor"});
    assert_eq!(json!(program.actions[1].settings), expected);
    let mut expected = defaults;
    expected["scriptPermissions"] = json!({"mode":"custom","rules":{"chat_id":"allow"}});
    assert_eq!(json!(program.actions[2].settings), expected);
    let simulation = evaluate(EvaluationRequest {
        bundle: &captured,
        inputs: &WorkflowData::new(),
        domain: Domain::Simulation,
        prefix: &ReplayPrefix::default(),
        limits: &Limits::SERVER,
        interrupt: &Interrupt::new(),
    });
    assert_eq!(
        simulation.status,
        EvaluationStatus::Waiting,
        "{:?}",
        simulation.diagnostics
    );
    assert_eq!(simulation.program, Some(program));
}

#[test]
fn run_defaults_reject_target_overrides_and_blank_selections() {
    let mut bundle = bundle_of(&[("main.py", "")]);
    let mut payload = json!(bundle);
    payload["runDefaults"] = json!({"executorId":"local"});
    assert!(serde_json::from_value::<WorkflowBundle>(payload).is_err());
    bundle.run_defaults = Some(serde_json::from_value(json!({"model":" "})).unwrap());
    assert!(Bundle::capture(&bundle, &Limits::SERVER).is_err());
}
