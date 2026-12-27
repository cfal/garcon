use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use garcon_contract::{
    chat_id::ChatId,
    workflows::{
        WORKFLOW_DATA_MAX_DEPTH, WorkflowBundle, WorkflowData, WorkflowObservationKind,
        WorkflowSemanticsVersion, WorkflowSimulationStatus, WorkflowValidateRequest,
    },
};
use garcon_workflows::{
    Bundle, Domain, Evaluation, EvaluationRequest, EvaluationStatus, Interrupt, JournalEntry,
    Limits, ReplayPrefix, SimulationRun, evaluate, validate,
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
    format!("\nasync def run(wf, inputs):\n{body}workflow(name='probe', run=run)\n")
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
async def run(wf, inputs):
    return await wf.run_shell_blocking("true", name="s", data={{"v":"{value}"}})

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
            .any(|d| d.code == "runtime" && d.message.contains("run_shell"))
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
    let body = "delete_chat = False\nlist_child_chats = 3\nreturn [delete_chat, list_child_chats]";
    assert_eq!(result_of(body), json!([false, 3]));
}

#[test]
fn workflow_chat_control_rejects_legacy_names_and_deletion() {
    for body in [
        "return await wf.start_agent('Draft.')",
        "return await wf.run('Draft.')",
        "return await wf.send_message(['1700000000000001'], 'Draft.')",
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
        "return asyncio.create_task(wf.start_chat_blocking('Draft.'))",
        "orphan = wf.start_chat_blocking('Draft.')\nreturn 1",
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
            bundle: bundle_of(&[("main.py", "\nawait wf.start_chat_blocking('Draft.')\n")]),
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
        "await wf.start_chat_blocking('Draft.', data={'mixed':{1:2, 'name':'x'}})",
        "t = {}\nt['self'] = t\nawait wf.start_chat_blocking('Draft.', data={'loop':t})",
        "await wf.start_chat_blocking('Draft.', data={'ratio':float('nan')})",
        "await wf.start_chat_blocking('Draft.', data={'callback':run})",
        "await wf.start_chat_blocking('Draft.', data={'gap':{1:1,3:3}})",
        "await wf.start_chat_blocking('Draft.', data={'handle':wf})",
        "await wf.start_chat_blocking('Draft.', data='text')",
    ] {
        assert_rejected(body);
    }
}

#[test]
fn forks_need_an_authentic_checkpoint_from_this_run() {
    let source = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="other")
    return await wf.fork(draft["checkpoint"], "Fix.", name="fix")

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
async def run(wf, inputs):
    return await wf.fork({"operation":"sim/1"}, "Fix.", name="fix")

workflow(name="Sample", run=run)
"#;
    let evaluation = evaluate_with(forged, Limits::SERVER, &Interrupt::new());
    assert!(evaluation.operations.is_empty());
    assert_eq!(evaluation.diagnostics[0].code, "runtime");
}

#[test]
fn a_failed_operation_cannot_be_caught_and_turned_into_success() {
    assert_rejected(
        "try:\n    return await wf.start_chat_blocking('Draft.')\nexcept Exception:\n    return 1",
    );
    let source = r#"
async def run(wf, inputs):
    draft = await wf.start_chat_blocking("Draft.", name="write")
    if not draft:
        return await wf.start_chat_blocking("Draft.", name="fallback")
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
    let validation = WorkflowValidateRequest {
        draft_revision: 1,
        bundle: bundle_of(&[
            (
                "main.py",
                "from lib.helpers import title\nprompt = bundled_text('prompts/write.md')\nasync def run(wf, inputs):\n    return await wf.start_chat_blocking(prompt, name='write')\nworkflow(name=title(),run=run)\n",
            ),
            ("lib/helpers.py", "def title():\n    return 'Bundled'\n"),
            ("prompts/write.md", "Draft from the bundled prompt."),
        ]),
    };
    let response = validate(&validation, &Interrupt::new());
    assert!(
        response.diagnostics.is_empty(),
        "{:#?}",
        response.diagnostics
    );
    let program = response.program.expect("the program loads");
    assert_eq!(program.name, "Bundled");
    assert_eq!(program.actions[0].id, "write");
    let captured = Bundle::capture(&validation.bundle, &Limits::SERVER).unwrap();
    let run = evaluate(EvaluationRequest {
        bundle: &captured,
        inputs: &WorkflowData::new(),
        domain: Domain::Simulation,
        prefix: &ReplayPrefix::default(),
        limits: &Limits::SERVER,
        interrupt: &Interrupt::new(),
    });
    assert_eq!(
        run.operations[0].request.data["prompt"],
        "Draft from the bundled prompt."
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
            "async def run(wf, inputs):\n    async def consume(branch,item): return 1\n    return await wf.each_signal('go',signal='s',schema={},callback=consume,extra=1)\nworkflow(name='w',run=run)",
            "invalid-declaration",
            "Unknown step setting extra",
        ),
        (
            "await wf.start_chat(name='a', prompt='x', extra=1)",
            "invalid-declaration",
            "Unknown step setting extra",
        ),
        (
            "await wf.start_chat(name='a', prompt='x', permission_mode='root')",
            "invalid-declaration",
            "permission_mode",
        ),
        (
            "await wf.start_chat(name='a', prompt='x')\nawait wf.start_chat(name='a', prompt='y')",
            "invalid-declaration",
            "Duplicate",
        ),
        ("await wf.start_chat('go', check=False)", "syntax", "Syntax"),
        (
            "await wf.resume_chat('1700000000000001', 'go', check=False)",
            "syntax",
            "Syntax",
        ),
        (
            "await wf.run_shell('true', check=False)",
            "syntax",
            "Syntax",
        ),
        (
            "await wf.start_chat_blocking('go', wait=False)",
            "syntax",
            "Syntax",
        ),
        (
            "await wf.start_chat('go', allow_steer=True)",
            "syntax",
            "Syntax",
        ),
        (
            "await wf.get_turn(inputs['receipt'], data={})",
            "syntax",
            "Syntax",
        ),
        ("await wf.run_shell('true', model='m')", "syntax", "Syntax"),
        (
            "await wf.start_chat('true', agent_id='shell', model=inputs['model'])",
            "syntax",
            "Syntax",
        ),
        (
            "await wf.start_chat('true', agent_id='shell', permission_mode='plan')",
            "invalid-declaration",
            "Invalid Shell settings",
        ),
        (
            "await wf.ask(name='d', prompt='x', choices=[{'id':'ok','fields':{'choice':'text'}}])",
            "invalid-declaration",
            "choice",
        ),
        (
            "await wf.collect_signals('x', signal='bad', schema={'field':'bogus'})",
            "invalid-declaration",
            "field type",
        ),
        ("a = 1", "missing-workflow", "workflow"),
    ] {
        let source = if main.starts_with("await") {
            run_body(main)
        } else {
            main.to_owned()
        };
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.py", &source)]),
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
async def run(wf, inputs):
    text = "x" * 190000
    while True:
        await wf.start_chat_blocking("Draft.", name="write", data={"text": text})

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
        "await wf.start_chat_blocking('Draft.', data={'data':{True:1,2.5:2}})",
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
async def run(wf, inputs):
    options = inputs["options"]
    options["filled"].pop("key")
    return await wf.start_chat_blocking("Draft.", name="write", data={"options": options, "literal": {}, "nested": options["nested"]})

workflow(name="Sample", run=run, inputs={"options":"json"})
"#;
    let options = json!({ "nested": { "empty": {}, "list": [] }, "filled": { "key": 1 } });
    let run = simulate(&request(source, json!({ "options": options }), json!([])));
    assert_status(&run.response, WorkflowSimulationStatus::AwaitingFixture);
    let write = operation(&run.response, "sim/1");
    assert_eq!(
        write.data["data"],
        json!({
            "literal":{}, "nested":{"empty":{},"list":[]},
            "options":{"filled":{}, "nested":{"empty":{},"list":[]}}
        })
    );
    let again = simulate(&request(source, json!({ "options": options }), json!([])));
    assert_eq!(
        run.evaluation.operations[0].intent,
        again.evaluation.operations[0].intent
    );
    let decision_source = r#"
async def run(wf, inputs):
    verdict = await wf.ask("Review.", name="review", choices=[{"id":"ok","fields":{"meta":"json"}}])
    return (await wf.start_chat_blocking("Draft.", name="write", data={"meta":verdict["meta"]}))["text"]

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
        operation(&run.response, "sim/2").data["data"],
        json!({"meta":{}})
    );
}

#[test]
fn rust_side_copies_are_bounded_before_they_grow() {
    let actions = (0..257)
        .map(|i| format!("await wf.start_chat('Draft', name='a{i}')"))
        .collect::<Vec<_>>()
        .join("\n");
    let declarations = run_body(&actions);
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
fn signal_subscriptions_have_their_own_count_at_the_branch_limit_in_live_runs_and_simulation() {
    for live in [false, true] {
        for (second_subscribers, within_limit) in [
            ("\"c\": consume, \"d\": consume", true),
            ("\"c\": consume, \"d\": consume, \"e\": consume", false),
        ] {
            let source = format!(
                r#"
async def consume(branch, item):
    return item["key"]
async def first(branch):
    return await branch.each("First.", name="first", signal="finding", schema={{"claim": "text"}}, subscribers={{"a": consume, "b": consume}})
async def second(branch):
    return await branch.each("Second.", name="second", signal="finding", schema={{"claim": "text"}}, subscribers={{{second_subscribers}}})
async def run(wf, inputs):
    return await wf.parallel({{"first": first, "second": second}})
workflow(name="Subscription budget", run=run)
"#
            );
            let limits = Limits {
                max_branches: 4,
                ..Limits::SERVER
            };
            let bundle = Bundle::capture(&bundle_of(&[("main.py", &source)]), &limits).unwrap();
            let domain = if live {
                Domain::Live {
                    run_id: "1700000000000000".into(),
                    launch_digest: "synthetic-launch".into(),
                }
            } else {
                Domain::Simulation
            };
            let evaluation = evaluate(EvaluationRequest {
                bundle: &bundle,
                inputs: &WorkflowData::new(),
                domain,
                prefix: &ReplayPrefix::default(),
                limits: &limits,
                interrupt: &Interrupt::new(),
            });
            if within_limit {
                assert_eq!(evaluation.status, EvaluationStatus::Waiting, "live={live}");
                assert_eq!(evaluation.operations.len(), 2, "live={live}");
                assert!(evaluation.diagnostics.is_empty(), "live={live}");
            } else {
                assert_eq!(evaluation.status, EvaluationStatus::Error, "live={live}");
                let diagnostic = &evaluation.diagnostics[0];
                assert_eq!(diagnostic.code, "branch-limit", "live={live}");
                assert_eq!(
                    diagnostic.message, "The workflow registered more than 4 signal subscribers.",
                    "live={live}"
                );
            }
        }
    }
}

const SUBSCRIPTION_HISTORY: &str = r#"
async def consume(branch, item):
    return item["key"]
async def run(wf, inputs):
    await wf.each("First.", name="first", signal="finding", schema={"claim": "text"}, subscribers={"a": consume, "b": consume})
    await wf.each("Second.", name="second", signal="finding", schema={"claim": "text"}, subscribers={"c": consume, "d": consume})
    await wf.each("Third.", name="third", signal="finding", schema={"claim": "text"}, subscribers={"e": consume, "f": consume})
    return await wf.ask("Continue?", name="gate", choices=[{"id": "ok"}])

workflow(name="Subscription history", run=run)
"#;

fn recorded_step(
    prefix: &mut ReplayPrefix,
    evaluate: impl Fn(&ReplayPrefix) -> Evaluation,
    action: &str,
    observed: Value,
    live_chat: Option<&ChatId>,
) -> Evaluation {
    let before = evaluate(prefix);
    assert!(
        before.diagnostics.is_empty(),
        "{action}: {:#?}",
        before.diagnostics
    );
    let target = before
        .operations
        .iter()
        .rev()
        .find(|operation| operation.request.action_id == action && !operation.accepts.is_empty())
        .unwrap_or_else(|| panic!("no pending {action}"));
    for operation in &before.operations {
        prefix
            .intents
            .insert(operation.key.clone(), operation.intent.clone());
    }
    let turn = live_chat
        .filter(|_| observed.get("agent").is_some())
        .map(|chat| (chat.clone(), prefix.journal.len()));
    prefix.journal.push(JournalEntry {
        operation: target.key.clone(),
        intent: target.intent.clone(),
        attempt: target.next_attempt,
        observation: serde_json::from_value(observed).expect("a well-formed observation"),
        agent_chat_id: turn.as_ref().map(|(chat, _)| chat.clone()),
        admitted_turn_id: turn.as_ref().map(|(_, index)| format!("turn-{index}")),
        checkpoint: turn.as_ref().map(|(_, index)| format!("point-{index}")),
        occurrence_id: None,
    });
    evaluate(prefix)
}

#[test]
fn recorded_signal_subscriptions_do_not_count_in_live_runs_or_simulation() {
    for (domain, chat) in [
        (Domain::Simulation, None),
        (
            Domain::Live {
                run_id: "1700000000000000".into(),
                launch_digest: "synthetic-launch".into(),
            },
            Some(ChatId::parse_str("1700000000000001").unwrap()),
        ),
    ] {
        let limits = Limits {
            max_branches: 4,
            ..Limits::SERVER
        };
        let bundle =
            Bundle::capture(&bundle_of(&[("main.py", SUBSCRIPTION_HISTORY)]), &limits).unwrap();
        let evaluate_with = |prefix: &ReplayPrefix| {
            evaluate(EvaluationRequest {
                bundle: &bundle,
                inputs: &WorkflowData::new(),
                domain: domain.clone(),
                prefix,
                limits: &limits,
                interrupt: &Interrupt::new(),
            })
        };
        let mut prefix = ReplayPrefix::default();
        for producer in ["first", "second", "third"] {
            for observed in [agent("done"), close("finding")] {
                let next = recorded_step(
                    &mut prefix,
                    evaluate_with,
                    producer,
                    observed,
                    chat.as_ref(),
                );
                assert_eq!(
                    next.status,
                    EvaluationStatus::Waiting,
                    "{producer}: {:#?}",
                    next.diagnostics
                );
            }
        }
        let gate = evaluate_with(&prefix);
        assert_eq!(gate.status, EvaluationStatus::Waiting, "{domain:?}");
        let pending_gate = gate.frontier().next().expect("the pending decision");
        assert_eq!(pending_gate.request.action_id, "gate");
        assert!(
            pending_gate
                .accepts
                .contains(&WorkflowObservationKind::Decision)
        );
        let answered = recorded_step(
            &mut prefix,
            evaluate_with,
            "gate",
            decision("ok", json!({})),
            chat.as_ref(),
        );
        assert_eq!(answered.status, EvaluationStatus::Completed, "{domain:?}");
        assert_eq!(answered.result, Some(json!({"choice": "ok"})));
    }
}

#[test]
fn a_simulation_counts_signal_subscriptions_again_after_each_answer() {
    let subscribers = (0..Limits::SERVER.max_branches / 2 + 1)
        .map(|index| format!("\"s{index}\": consume"))
        .collect::<Vec<_>>()
        .join(", ");
    let producer = |receiver: &str, name: &str| {
        format!(
            r#"await {receiver}.each("Find.", name="{name}", signal="finding", schema={{"claim": "text"}}, subscribers={{{subscribers}}})"#
        )
    };
    let sequential = format!(
        "\nasync def consume(branch, item):\n    return item[\"key\"]\nasync def run(wf, inputs):\n    {}\n    {}\n    return \"done\"\n\nworkflow(name=\"Sequential\", run=run)\n",
        producer("wf", "first"),
        producer("wf", "second")
    );
    let parallel = format!(
        "\nasync def consume(branch, item):\n    return item[\"key\"]\nasync def first(branch):\n    {}\nasync def second(branch):\n    {}\nasync def run(wf, inputs):\n    await wf.parallel({{\"first\": first, \"second\": second}})\n    return \"done\"\n\nworkflow(name=\"Parallel\", run=run)\n",
        producer("branch", "first"),
        producer("branch", "second")
    );
    let answers = json!([
        fixture(&[], "first", 1, agent("done")),
        fixture(&[], "first", 1, close("finding")),
        fixture(&[], "second", 1, agent("done")),
        fixture(&[], "second", 1, close("finding")),
    ]);

    let history = simulate(&request(&sequential, json!({}), answers.clone()));
    assert_status(&history.response, WorkflowSimulationStatus::Completed);
    assert_eq!(history.response.result, Some(json!("done")));

    let at_once = simulate(&request(&parallel, json!({}), answers));
    assert_status(&at_once.response, WorkflowSimulationStatus::Error);
    assert_eq!(codes(&at_once.response), ["branch-limit"]);
    assert_eq!(
        at_once.response.diagnostics[0].message,
        format!(
            "The workflow registered more than {} signal subscribers.",
            Limits::SERVER.max_branches
        )
    );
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
async def run(wf, inputs):
    verdict = await wf.ask("Keep the supplied data?", name="review", choices=[{"id":"keep","fields":{"note":"json"}}], data=inputs)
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
    let run = simulate(&request(DATA_DECISION, json!({ "data": null }), json!([])));
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(codes(&run.response), ["invalid-inputs"]);
    assert_eq!(
        messages(&run),
        [r#"the workflow inputs field "data" cannot be null"#]
    );
    for data in [json!([1.0, null]), json!({"a":{"b":null}})] {
        let run = simulate(&request(
            DATA_DECISION,
            json!({"data":data}),
            json!([fixture(
                &[],
                "review",
                1,
                decision("keep", json!({"note":data}))
            )]),
        ));
        assert_status(&run.response, WorkflowSimulationStatus::Completed);
        assert_eq!(run.response.result.unwrap()["note"], data);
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
            decision("keep", json!({ "note": null }))
        )]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Invalid);
    assert_eq!(
        messages(&run),
        ["Fixture 0: The keep answer field \"note\" cannot be null"]
    );
}

#[test]
fn branches_reject_parent_and_sibling_receivers_and_duplicate_names() {
    for body in [
        r#"async def member(branch):
    return await wf.start_chat_blocking('Draft.')
return await wf.parallel({"a": member})"#,
        r#"shared = []
async def a(branch):
    shared.append(branch)
async def b(branch):
    return await shared[0].start_chat_blocking('Draft.')
return await wf.parallel({"a": a, "b": b})"#,
        r#"async def member(branch):
    return await branch.start_chat_blocking('Draft.')
return await wf.parallel({"a": member, "a": member})"#,
    ] {
        assert_rejected(body);
    }
}

#[test]
fn explicit_step_settings_override_run_defaults_in_validation_and_simulation() {
    let source = r#"
async def run(wf, inputs):
    await wf.start_chat("Read", name="first", project=create_project_spec(executor_id="remote", project_path="/repo"))
    await wf.start_chat("Review", name="second", model=create_model_spec(executor_id="remote", agent_id="writer", model="override"), permission_mode="plan", script_permissions="privileged")
    await wf.start_chat("Check", name="third", script_permissions={"read_chats":"allow"})
workflow(name="sample", run=run)
"#;
    let mut bundle = bundle_of(&[("main.py", source)]);
    let original = bundle.digest();
    bundle.run_defaults = Some(
        serde_json::from_value(json!({
            "modelSpec":{"kind":"model","executorId":"remote","agentId":"writer","model":"base",
                "apiProviderId":"provider","modelEndpointId":"endpoint","thinkingMode":"high"},
            "permissionMode":"default","scriptPermissions":"off"
        }))
        .unwrap(),
    );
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
    let mut expected = json!({
        "executorId":"remote","agentId":"writer","model":"base","apiProviderId":"provider",
        "modelEndpointId":"endpoint","thinkingMode":"high",
        "permissionMode":"default","scriptPermissions":"off"
    });
    expected["projectPath"] = json!("/repo");
    expected["inheritsModel"] = json!(true);
    assert_eq!(json!(program.actions[0].settings), expected);
    assert_eq!(
        json!(program.actions[1].settings),
        json!({"inheritsProject":true,"executorId":"remote","agentId":"writer","model":"override","permissionMode":"plan","scriptPermissions":"privileged"})
    );
    expected.as_object_mut().unwrap().remove("projectPath");
    expected["inheritsProject"] = json!(true);
    expected["scriptPermissions"] = json!({"rules":{"read_chats":"allow"}});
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
fn launch_model_selection_replaces_only_inherited_routes_and_replays_unchanged() {
    let source = r#"
async def run(wf, inputs):
    await wf.start_chat("Draft", name="first")
    await wf.start_chat("Check", name="second", model=create_model_spec(executor_id="remote", agent_id="fixed", model="explicit", reasoning_effort="low"))
    await wf.start_chat("Edit", name="third", model=create_model_spec(executor_id="remote", agent_id="saved", model="old", reasoning_effort="medium"))
    await wf.start_chat("Check", name="fourth", agent_id="fixed")
    await wf.start_chat("Check", name="fifth", agent_id="chosen")
workflow(name="test", run=run)
"#;
    let mut bundle = bundle_of(&[("main.py", source)]);
    bundle.run_defaults = Some(serde_json::from_value(json!({
        "modelSpec":{"kind":"model","executorId":"remote","agentId":"saved","model":"old","apiProviderId":"saved-provider","modelEndpointId":"old-endpoint",
        "thinkingMode":"high"},"permissionMode":"plan","scriptPermissions":"off"
    })).unwrap());
    let request = WorkflowValidateRequest {
        draft_revision: 1,
        bundle,
    };
    let original = validate(&request, &Interrupt::new());
    let target: garcon_contract::workflows::WorkflowTarget = serde_json::from_value(json!({
        "executorId":"remote","projectPath":"/project","agentId":"chosen",
        "modelSpec":{"kind":"model","executorId":"remote","agentId":"chosen","model":"new","apiProviderId":null,"modelEndpointId":null,"thinkingMode":"none"}
    }))
    .unwrap();
    let launched = garcon_workflows::validate_for_target(
        &request,
        Some(target.clone()),
        None,
        &Interrupt::new(),
    );
    assert_eq!(launched.bundle_digest, original.bundle_digest);
    let program = launched.program.unwrap();
    assert_eq!(
        json!(program.actions[0].settings),
        json!({
            "inheritsModel":true,"inheritsProject":true,
            "executorId":"remote","agentId":"chosen","model":"new","thinkingMode":"none",
            "permissionMode":"plan","scriptPermissions":"off"
        })
    );
    assert_eq!(
        program.actions[1],
        original.program.as_ref().unwrap().actions[1]
    );
    let saved = original.program.as_ref().unwrap();
    assert_eq!(program.actions[2], saved.actions[2]);
    assert_eq!(program.actions[3], saved.actions[3]);
    assert!(program.actions[3].settings.inherits_model);
    assert!(program.actions[3].settings.model.is_none());
    assert_eq!(
        json!(program.actions[4].settings),
        json!({
            "inheritsModel":true,"inheritsProject":true,
            "executorId":"remote","agentId":"chosen","model":"new","thinkingMode":"none",
            "permissionMode":"plan","scriptPermissions":"off"
        })
    );
    let frozen = serde_json::from_value(json!(target)).unwrap();
    let captured = Bundle::capture(&request.bundle, &Limits::SERVER)
        .unwrap()
        .with_target(Some(frozen));
    let replay = garcon_workflows::evaluate_approved(
        EvaluationRequest {
            bundle: &captured,
            inputs: &WorkflowData::new(),
            domain: Domain::Simulation,
            prefix: &ReplayPrefix::default(),
            limits: &Limits::SERVER,
            interrupt: &Interrupt::new(),
        },
        &program,
    );
    assert_eq!(
        replay.status,
        EvaluationStatus::Waiting,
        "{:?}",
        replay.diagnostics
    );
    assert_eq!(replay.program, Some(program));
    assert_eq!(validate(&request, &Interrupt::new()), original);
}

#[test]
fn reject_invalid_selections_and_forms_in_untaken_branches() {
    for declaration in [
        "wf.start_chat('Check', model_input='role')",
        "wf.start_chat('Check', api_provider_id='fixed')",
        "wf.start_chat('Check', model_endpoint_id='fixed')",
        "wf.collect_signals('Check', signal='done', schema={'role':'model'})",
        "wf.ask('Check', fields={})",
        "wf.ask('Check', choices=[])",
        "wf.ask('Check', fields={'role':'model'}, choices=[{'id':'go'}])",
        "wf.run_shell('pwd', model_input='role')",
    ] {
        let source = format!(
            "async def run(wf, inputs):\n    if inputs['go']:\n        await {declaration}\n    return 1\nworkflow(name='test', inputs={{'go':'boolean'}}, run=run)\n"
        );
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.py", &source)]),
            },
            &Interrupt::new(),
        );
        assert!(response.program.is_none(), "{source}");
        assert!(
            matches!(
                response.diagnostics[0].code.as_str(),
                "syntax" | "invalid-declaration"
            ),
            "{source}"
        );
    }
}

#[test]
fn model_input_defaults_share_the_workflow_field_count_limit() {
    let mut bundle = bundle_of(&[("main.py", "")]);
    let choice = json!({"kind":"model","executorId":"local","agentId":"writer","model":"native","apiProviderId":null,"modelEndpointId":null,"thinkingMode":null});
    let defaults = bundle.run_defaults.get_or_insert_default();
    for index in 0..256 {
        defaults.input_defaults.insert(
            format!("role_{index}"),
            serde_json::from_value(choice.clone()).unwrap(),
        );
    }
    assert!(Bundle::capture(&bundle, &Limits::SERVER).is_ok());
    bundle
        .run_defaults
        .as_mut()
        .unwrap()
        .input_defaults
        .insert("extra".into(), serde_json::from_value(choice).unwrap());
    assert!(Bundle::capture(&bundle, &Limits::SERVER).is_err());
}

#[test]
fn workflow_selection_errors_identify_the_argument_without_its_value() {
    for (setting, expected) in [
        ("model='private'", "model must be a record, not text"),
        ("project=None", "project must be a record, not None"),
        ("model=42", "model must be a record, not a number"),
        ("project={'kind':'private'}", "Invalid project record"),
        ("model={'private':1}", "Invalid model record"),
        (
            "project_path='private'",
            "Unknown step setting project_path",
        ),
        (
            "reasoning_effort='private'",
            "Unknown step setting reasoning_effort",
        ),
    ] {
        let source = run_body(&format!("await wf.start_chat('go', {setting})"));
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.py", &source)]),
            },
            &Interrupt::new(),
        );
        let error = &response.diagnostics[0];
        assert_eq!(error.source.as_ref().unwrap().line, 3);
        assert!(error.message.contains(expected), "{error:?}");
        assert!(!error.message.contains("private"));
    }
}

#[test]
fn computed_model_is_checked_at_the_step() {
    let source = run_body("value = 'private'\nawait wf.start_chat('go', model=value)");
    let result = evaluate_with(&source, Limits::SERVER, &Interrupt::new());
    assert!(result.operations.is_empty());
    let error = &result.diagnostics[0];
    assert_eq!(error.source.as_ref().unwrap().line, 4);
    assert!(error.message.contains("model must be a record, not text"));
    assert!(error.message.contains("create_model_spec"));
    assert!(!error.message.contains("private"));
}

#[test]
fn literal_selection_records_keep_the_pinned_dynamic_program() {
    let source = run_body(
        "await wf.start_chat('go', model={'kind':'model','executor_id':'remote','agent_id':'claude','model':'small','provider_id':None,'endpoint_id':None,'reasoning_effort':'none'}, project={'kind':'project','executor_id':'remote','project_path':'/work'})",
    );
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[("main.py", &source)]),
        },
        &Interrupt::new(),
    );
    assert!(response.diagnostics.is_empty(), "{response:?}");
    let program = response.program.unwrap();
    let settings = &program.actions[0].settings;
    assert!(settings.dynamic_project && settings.dynamic_model);
    assert!(settings.project_path.is_none() && settings.model.is_none());
}
