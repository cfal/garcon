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
    WorkflowBundle {
        entry: "main.lua".into(),
        semantics_version: Default::default(),
        files: files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect(),
    }
}

fn run_body(body: &str) -> String {
    format!(
        "local writer = agent {{ id = \"write\", prompt = \"Draft.\" }}\nreturn workflow {{ name = \"probe\", run = function(wf)\n{body}\nend }}\n"
    )
}

fn evaluate_with(source: &str, limits: Limits, interrupt: &Interrupt) -> Evaluation {
    let bundle =
        Bundle::capture(&bundle_of(&[("main.lua", source)]), &limits).expect("valid bundle");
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
        max_instructions: 5_000_000,
        ..Limits::SERVER
    }
}

#[test]
fn literal_shell_arguments_must_fit_in_the_transport_before_an_intent_is_emitted() {
    let limit = garcon_contract::workflows::WORKFLOW_INPUT_JSON_MAX_BYTES;
    let evaluate_input = |size| {
        let value = "a".repeat(size);
        let source = format!(
            r#"local cmd = shell {{id="s",script="true"}}
return workflow {{name="Check arguments", run=function() return cmd:run {{v="{value}"}} end}}"#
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
            .any(|d| d.message.contains("Shell input exceeds"))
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
fn ambient_authority_and_nondeterminism_are_absent() {
    let present = result_of(
        r#"
local probes = {
  os = os, io = io, load = load, loadstring = loadstring, dofile = dofile, loadfile = loadfile,
  debug = debug, package = package, collectgarbage = collectgarbage, setmetatable = setmetatable,
  getmetatable = getmetatable, rawget = rawget, rawset = rawset, next = next, coroutine = coroutine,
  print = print, global = _G, dump = string.dump, rep = string.rep, gsub = string.gsub,
  match = string.match, gmatch = string.gmatch, method_dump = ("x").dump, method_rep = ("x").rep,
  method_gsub = ("x").gsub, random = math.random, randomseed = math.randomseed, exp = math.exp,
  move = table.move, pack_string = string.pack, version = _VERSION,
}
local present = {}
for name in pairs(probes) do present[#present + 1] = name end
return present
"#,
    );
    assert_eq!(present, json!([]));
}

#[test]
fn printing_iteration_and_sorting_are_deterministic() {
    let result = result_of(
        r#"
local keys = {}
for key in pairs({ b = 1, a = 2, [3] = 1, [1] = 2, [true] = 0, [2.5] = 0 }) do
  keys[#keys + 1] = tostring(key)
end
local records = {
  { group = 2, name = "first" }, { group = 1, name = "second" },
  { group = 2, name = "third" }, { group = 1, name = "fourth" },
}
table.sort(records, function(left, right) return left.group < right.group end)
local order = {}
for _, record in ipairs(records) do order[#order + 1] = record.name end
local list = { 5, 3 }
table.insert(list, 1, 9)
table.insert(list, 7)
local removed = table.remove(list, 2)
return {
  keys = table.concat(keys, ","),
  order = table.concat(order, ","),
  list = table.concat(list, ","),
  removed = removed,
  table_text = tostring({}),
  handle_text = tostring(writer),
  found = string.find("a.b.c", ".", 3, true),
  formatted = string.format("%d-%s-%5.2f", 7, "x", 1.5),
}
"#,
    );
    assert_eq!(
        result,
        json!({
            "keys": "1,2.5,3,a,b,true",
            "order": "second,fourth,first,third",
            "list": "9,3,7",
            "removed": 5,
            "table_text": "table",
            "handle_text": "action write",
            "found": 4,
            "formatted": "7-x- 1.50",
        })
    );
}

#[test]
fn address_based_text_and_patterns_are_refused() {
    for (body, fragment) in [
        ("return string.format('%p', {})", "%p"),
        ("return string.format('%s', {})", "cannot print a table"),
        ("return ('a.b'):find('.')", "plain search"),
        (
            "return string.format('%s', writer)",
            "cannot print a userdata",
        ),
    ] {
        let (status, code, message) = failure_of(body, Limits::SERVER);
        assert_eq!(status, EvaluationStatus::Error, "{body}");
        assert_eq!(code, "lua-runtime", "{body}");
        assert!(message.contains(fragment), "{body}: {message}");
    }
}

#[test]
fn uncatchable_budgets_end_tight_loops_and_hostile_catches() {
    for (body, expected) in [
        ("while true do end", "instruction-limit"),
        (
            "while true do pcall(function() while true do end end) end",
            "instruction-limit",
        ),
        (
            "while true do xpcall(function() error('x') end, function() while true do end end) end",
            "instruction-limit",
        ),
        (
            "local t = { 1, 2, 3, 4, 5 }\nt[8] = 1\nt[9] = 1\nfor i = 4, 62 do t[2 ^ i] = 1 end\nassert(#t > 2 ^ 40, \"border \" .. #t)\ntable.insert(t, 1, 0)",
            "instruction-limit",
        ),
        (
            "while true do pcall(function() local s = 'x' while true do s = s .. s end end) end",
            "memory-limit",
        ),
        (
            "local function deep(n) return 1 + deep(n + 1) end\nwhile true do pcall(deep, 1) end",
            "depth-limit",
        ),
    ] {
        let started = Instant::now();
        let (status, code, _) = failure_of(body, small_budget());
        assert_eq!(status, EvaluationStatus::Error, "{body}");
        assert_eq!(code, expected, "{body}");
        assert!(started.elapsed() < Duration::from_secs(20), "{body}");
    }
}

#[test]
fn the_server_instruction_cap_ends_an_endless_load() {
    let started = Instant::now();
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 3,
            bundle: bundle_of(&[("main.lua", "while true do end")]),
        },
        &Interrupt::new(),
    );
    println!("server instruction cap reached in {:?}", started.elapsed());
    assert_eq!(response.draft_revision, 3);
    assert!(response.program.is_none());
    assert_eq!(response.diagnostics[0].code, "instruction-limit");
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
    let evaluation = evaluate_with(&run_body("while true do end"), Limits::SERVER, &interrupt);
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
    let (status, code, _) = failure_of("while true do end", deadline);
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
                "main.lua",
                "local writer = agent { id = \"write\", prompt = \"Draft.\" }\nwriter:run {}\nreturn workflow { name = \"x\", run = function() end }\n",
            )]),
        },
        &Interrupt::new(),
    );
    let diagnostic = &load_call.diagnostics[0];
    assert_eq!(diagnostic.code, "lua-runtime");
    assert!(
        diagnostic.message.contains("run function"),
        "{}",
        diagnostic.message
    );
    assert_eq!(
        diagnostic.source.as_ref().map(|source| source.line),
        Some(2)
    );

    let (status, code, message) =
        failure_of("agent { id = \"late\", prompt = \"x\" }", Limits::SERVER);
    assert_eq!(
        (status, code.as_str()),
        (EvaluationStatus::Error, "lua-runtime")
    );
    assert!(
        message.contains("only available while the workflow loads"),
        "{message}"
    );

    let (_, _, message) = failure_of("require(\"lib\")", Limits::SERVER);
    assert!(
        message.contains("only available while the workflow loads"),
        "{message}"
    );
}

#[test]
fn data_crossing_into_an_operation_must_be_plain_bounded_data() {
    for (body, fragment) in [
        (
            "writer:run { mixed = { 1, 2, name = \"x\" } }",
            "cannot mix",
        ),
        (
            "local t = {}\nt.self = t\nwriter:run { loop = t }",
            "cycles",
        ),
        ("writer:run { ratio = 0 / 0 }", "finite"),
        (
            "writer:run { callback = print or function() end }",
            "function is not data",
        ),
        ("writer:run { gap = { [1] = 1, [3] = 3 } }", "without holes"),
        ("writer:run { handle = writer }", "handle is not data"),
        ("writer:run(\"text\")", "record"),
    ] {
        let (status, code, message) = failure_of(body, Limits::SERVER);
        assert_eq!(
            (status, code.as_str()),
            (EvaluationStatus::Error, "lua-runtime"),
            "{body}"
        );
        assert!(message.contains(fragment), "{body}: {message}");
    }
}

#[test]
fn forks_need_a_declared_source_checkpoint_from_this_run() {
    let source = r#"
local writer = agent { id = "write", prompt = "Draft." }
local other = agent { id = "other", prompt = "Other." }
local fixer = agent { id = "fix", fork_sources = { "write" }, prompt = "Fix." }
return workflow {
  name = "forks",
  run = function(wf)
    local draft = other:run {}
    return fixer:fork(draft.checkpoint, {})
  end
}
"#;
    let run = simulate(&request(
        source,
        json!({}),
        json!([fixture(&[], "other", 1, agent("O"))]),
    ));
    assert_status(&run.response, WorkflowSimulationStatus::Error);
    assert!(
        run.response.diagnostics[0]
            .message
            .contains("cannot fork from other")
    );
    let (_, _, message) = failure_of(
        "local fixer = agent { id = \"x\", prompt = \"x\" }",
        Limits::SERVER,
    );
    assert!(message.contains("only available while the workflow loads"));
    let forged = r#"
local fixer = agent { id = "fix", fork_sources = { "fix" }, prompt = "Fix." }
return workflow { name = "forged", run = function(wf) return fixer:fork({ operation = "sim/1" }, {}) end }
"#;
    let evaluation = evaluate_with(forged, Limits::SERVER, &Interrupt::new());
    assert_eq!(evaluation.status, EvaluationStatus::Error);
    assert!(
        evaluation.diagnostics[0]
            .message
            .contains("needs a checkpoint")
    );
}

#[test]
fn a_failed_operation_cannot_be_caught_and_turned_into_success() {
    let source = r#"
local writer = agent { id = "write", prompt = "Draft." }
local fallback = agent { id = "fallback", prompt = "Fallback." }
return workflow {
  name = "catch",
  run = function(wf)
    local ok, draft = pcall(function() return writer:run {} end)
    if not ok then return fallback:run {} end
    return draft
  end
}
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
                    "main.lua",
                    "local helpers = require(\"lib.helpers\")\nlocal writer = agent { id = \"write\", prompt = bundled_text(\"prompts/write.md\") }\nreturn workflow { name = helpers.name(), run = function(wf) end }\n",
                ),
                (
                    "lib/helpers.lua",
                    "return { name = function() return \"Bundled\" end }\n",
                ),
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

    for (main, fragment) in [
        ("require(\"missing\")", "found no bundled file"),
        ("require(\"../escape\")", "must name a bundled module"),
        ("bundled_text(\"/etc/passwd\")", "names no bundled file"),
    ] {
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.lua", main)]),
            },
            &Interrupt::new(),
        );
        assert!(
            response.diagnostics[0].message.contains(fragment),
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
            bundle: bundle_of(&[("main.lua", "local a = 1\nlocal b = = 2\n")]),
        },
        &Interrupt::new(),
    );
    let diagnostic = &syntax.diagnostics[0];
    assert_eq!(diagnostic.code, "lua-syntax");
    let source = diagnostic.source.as_ref().expect("a source location");
    assert_eq!(
        (source.relative_file.as_str(), source.line),
        ("main.lua", 2)
    );
    assert_eq!(source.bundle_digest, syntax.bundle_digest);

    let binary = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[("main.lua", "\u{1b}Lua\u{54}\u{0}")]),
        },
        &Interrupt::new(),
    );
    assert_eq!(binary.diagnostics[0].code, "lua-syntax");

    let evaluation = evaluate_with(
        &run_body("local x = nil\nreturn x.field"),
        Limits::SERVER,
        &Interrupt::new(),
    );
    let diagnostic = &evaluation.diagnostics[0];
    assert_eq!(
        diagnostic.source.as_ref().map(|source| source.line),
        Some(4)
    );
    assert!(
        diagnostic.message.contains("attempt to index"),
        "{}",
        diagnostic.message
    );
    assert!(!diagnostic.message.contains("stack traceback"));

    let (_, _, message) = failure_of("error({})", Limits::SERVER);
    assert_eq!(message, "(error object is a table value)");
}

#[test]
fn declarations_and_inputs_are_validated() {
    for (main, code, fragment) in [
        (
            "agent { id = \"a\", prompt = \"x\", extra = 1 }",
            "lua-runtime",
            "no setting named \"extra\"",
        ),
        (
            "agent { id = \"a\", prompt = \"x\", permission_mode = \"root\" }",
            "lua-runtime",
            "not a known mode",
        ),
        (
            "agent { id = \"a\", prompt = \"x\" }\nagent { id = \"a\", prompt = \"y\" }",
            "lua-runtime",
            "declared twice",
        ),
        (
            "shell { id = \"s\", script = \"true\", model = \"m\" }",
            "lua-runtime",
            "no setting named \"model\"",
        ),
        (
            "user_decision { id = \"d\", prompt = \"x\", choices = { { id = \"ok\", fields = { choice = \"text\" } } } }",
            "lua-runtime",
            "cannot be named",
        ),
        (
            "agent { id = \"a\", prompt = \"x\", fork_sources = { \"missing\" } }\nreturn workflow { name = \"x\", run = function() end }",
            "unknown-fork-source",
            "missing",
        ),
        ("return 1", "missing-workflow", "must return workflow"),
    ] {
        let response = validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[("main.lua", main)]),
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
fn bundles_are_bounded_and_pinned() {
    let mut files = BTreeMap::new();
    files.insert("main.lua".to_owned(), "return 1".to_owned());
    files.insert("Main.lua".to_owned(), "return 2".to_owned());
    files.insert("../x.lua".to_owned(), String::new());
    let rejected = Bundle::capture(
        &WorkflowBundle {
            entry: "main.lua".into(),
            semantics_version: Default::default(),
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

    let source = bundle_of(&[("main.lua", "return 1")]);
    let pinned = source.digest();
    assert!(Bundle::capture_pinned(&source, &Limits::SERVER, &pinned).is_ok());
    let changed = bundle_of(&[("main.lua", "return 2")]);
    let rejected =
        Bundle::capture_pinned(&changed, &Limits::SERVER, &pinned).expect_err("changed bytes");
    assert_eq!(rejected.diagnostics[0].code, "bundle-digest-mismatch");
}

#[test]
fn invalid_bundles_keep_their_digest_in_validation_and_simulation() {
    for (entry, source, code) in [
        ("absent.lua", "return 1", "bundle-missing-entry"),
        ("main.lua", "return !", "lua-syntax"),
    ] {
        let mut request = request(source, json!({}), json!([]));
        request.bundle.entry = entry.into();
        request.bundle.semantics_version = WorkflowSemanticsVersion::V2;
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
local writer = agent { id = "write", prompt = "Draft." }
return workflow {
  name = "large",
  run = function(wf)
    local block = {}
    for i = 1, 2000 do block[i] = "0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklm" end
    local text = table.concat(block)
    while true do writer:run { text = text } end
  end
}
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
fn caught_validation_errors_are_identical_in_every_fresh_vm() {
    let body = r#"
local ok, data_error = pcall(function()
  return writer:run { data = { [true] = 1, [2.5] = 2, [writer] = 3 } }
end)
local loaded, pairs_error = pcall(function()
  for _ in pairs({ [writer] = 1, [print or function() end] = 2 }) do end
end)
return { data = data_error, pairs = pairs_error }
"#;
    let first = result_of(body);
    assert!(
        first["data"]
            .as_str()
            .is_some_and(|message| message.contains("a number key")),
        "{first}"
    );
    assert!(
        first["pairs"]
            .as_str()
            .is_some_and(|message| message.contains("type function")),
        "{first}"
    );
    for _ in 0..40 {
        assert_eq!(result_of(body), first);
    }
    let schema = || {
        validate(
            &WorkflowValidateRequest {
                draft_revision: 1,
                bundle: bundle_of(&[(
                    "main.lua",
                    "return workflow { name = \"x\", inputs = { zeta = \"bogus\", alpha = \"bogus\", [1] = \"text\" }, run = function() end }",
                )]),
            },
            &Interrupt::new(),
        )
        .diagnostics[0]
            .message
            .clone()
    };
    let message = schema();
    assert!(message.contains("field names must be text"), "{message}");
    for _ in 0..40 {
        assert_eq!(schema(), message);
    }
}

#[test]
fn json_objects_keep_their_shape_and_literal_empty_tables_become_arrays() {
    let source = r#"
local writer = agent { id = "write", prompt = "Draft." }
return workflow {
  name = "Shapes",
  inputs = { options = "json" },
  run = function(wf, inputs)
    local nested = inputs.options.nested
    inputs.options.filled.key = nil
    return writer:run { options = inputs.options, literal = {}, nested = nested }
  end
}
"#;
    let options = json!({ "nested": { "empty": {}, "list": [] }, "filled": { "key": 1 } });
    let run = simulate(&request(source, json!({ "options": options }), json!([])));
    assert_status(&run.response, WorkflowSimulationStatus::AwaitingFixture);
    let write = operation(&run.response, "sim/1");
    assert_eq!(
        write.data,
        [
            ("literal".to_owned(), json!([])),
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
local review = user_decision {
  id = "review", prompt = "Review.", choices = { { id = "ok", fields = { meta = "json" } } }
}
local writer = agent { id = "write", prompt = "Draft." }
return workflow {
  name = "Decision shape",
  run = function(wf)
    local verdict = review:ask {}
    return writer:run({ meta = verdict.meta }).text
  end
}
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
    let declarations = r#"
local block = {}
for i = 1, 4000 do block[i] = "0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmn" end
local prompt = table.concat(block)
for i = 1, 200 do agent { id = "a" .. i, prompt = prompt } end
return workflow { name = "x", run = function() end }
"#;
    let response = validate(
        &WorkflowValidateRequest {
            draft_revision: 1,
            bundle: bundle_of(&[("main.lua", declarations)]),
        },
        &Interrupt::new(),
    );
    assert!(response.program.is_none());
    assert!(
        response.diagnostics[0]
            .message
            .contains("declarations exceed"),
        "{:#?}",
        response.diagnostics
    );

    let (status, _, message) = failure_of(
        "local members = {}\nfor i = 1, 2000 do members[\"m\" .. i] = function() end end\nwf:parallel(members)",
        Limits::SERVER,
    );
    assert_eq!(status, EvaluationStatus::Error);
    assert!(message.contains("at most 1000 functions"), "{message}");

    let (status, code, _) = failure_of(
        "local members = {}\nfor i = 1, 600 do members[\"m\" .. i] = function() end end\nwf:parallel(members)\nwf:parallel(members)",
        Limits::SERVER,
    );
    assert_eq!(
        (status, code.as_str()),
        (EvaluationStatus::Error, "branch-limit")
    );

    let (_, _, message) = failure_of(
        "error(string.format(\"%5000d\", 1) .. (\"x\"):upper())",
        Limits::SERVER,
    );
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
local review = user_decision {
  id = "review", prompt = "Keep the supplied data?",
  choices = { { id = "keep", fields = { note = "json" } } }
}
return workflow {
  name = "Synthetic data",
  inputs = { data = "json" },
  run = function(wf, inputs)
    local verdict = review:ask { data = inputs.data }
    return { choice = verdict.choice, note = verdict.note }
  end
}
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
