use super::*;

const FILE: &str = r#"HELP = "Use message(body) in {{chat_id}}"
PREFIX = "prefix self:member"
def helper(body):
    return PREFIX + body

def manage():
    chat_data["child"] = start_child_chat("Review", preambles=["self:member", 'self:default'])

def message(body):
    return helper(body)

preamble(name="Demo", description="Roles", version="1", groups={
    "default": {"exports": [manage]},
    "member": {"guidance": HELP, "exports": [message]},
    "guide": {"guidance": "Read this"},
})
"#;

#[test]
fn isolates_dependencies_and_resolves_only_whole_literals() -> Result<(), String> {
    let library = parse_library(FILE)?;
    assert_eq!(library.name, "Demo");
    assert_eq!(library.description.as_deref(), Some("Roles"));
    assert_eq!(library.version.as_deref(), Some("1"));
    let role = &library.groups["member"];
    assert_eq!(role.guidance, "Use message(body) in {{chat_id}}");
    assert_eq!(role.signatures, ["message(body)"]);
    let member = library.select("demo", "member")?;
    assert_eq!(member.exports, ["message"]);
    assert_eq!(member.source.lines().nth(8), Some("def message(body):"));
    assert!(member.source.contains("def helper"));
    assert!(member.source.contains("prefix self:member"));
    for absent in ["chat_data", "manage", "HELP", "preamble("] {
        assert!(!member.source.contains(absent))
    }
    for id in ["first", "second"] {
        let parent = library.select(id, "default")?;
        assert!(
            parent
                .source
                .contains(&format!(r#"["{id}:member", "{id}"]"#))
        );
        assert!(!parent.source.contains("helper"));
    }
    assert!(library.select("demo", "guide")?.source.is_empty());
    assert!(library.select("demo", "invalid").is_err());
    assert!(library.select("bad\"", "default").is_err());
    Ok(())
}

#[test]
fn accepts_crlf_but_rejects_unpaired_carriage_returns() {
    assert!(parse_library(&FILE.replace('\n', "\r\n")).is_ok());
    for suffix in ["\r", "\r\r\n", "\r ", "\0"] {
        assert!(parse_library(&format!("{FILE}{suffix}")).is_err());
    }
}

#[test]
fn tickets_clear_is_read_only() {
    assert!(parse_library(&format!("def patch(): return tickets.clear\n{FILE}")).is_ok());
    assert!(parse_library(&format!("def patch(): tickets.clear = 1\n{FILE}")).is_err());
}

#[test]
fn rejects_invalid_unused_code_and_declarations() {
    for name in [
        "start_child_workflow",
        "get_child_workflow",
        "answer_child_workflow",
        "retry_child_workflow",
        "stop_child_workflow",
        "list_child_workflows",
        "list_saved_workflows",
    ] {
        let error = parse_library(&format!("def {name}(): pass\n{FILE}")).unwrap_err();
        assert!(error.contains(name), "{error}");
    }
    for prefix in [
        "import os",
        "start_child_chat({})",
        "VALUE = chat_id()",
        "HELP = 2",
        "def chat_id(): pass",
        "def eval(): pass",
        "def hidden(args): pass",
        "def hidden(a, a): pass",
        "@decorator\ndef hidden(): pass",
        "def hidden(a=chat_id()): pass",
        "def hidden(): return unknown()",
        "def hidden(): return reply_parent()",
        "def hidden(): return tickets.list({}, {})",
        "def hidden(): return missing",
        "def hidden(): return 'self:absent'",
        "def hidden(): return {'x': 1, 'x': 2}",
        "def hidden(): return helper()",
        "def hidden(): return lambda: 1",
        "def hidden(): import os",
        "preamble(name='Duplicate')",
    ] {
        assert!(
            parse_library(&format!("{prefix}\n{FILE}")).is_err(),
            "{prefix}"
        );
    }
    for (from, to) in [
        ("default", "Default"),
        ("member", "bad-id"),
        ("member", "3member"),
        ("member", "default"),
        ("guidance", "unknown"),
        ("HELP,", "missing,"),
        ("[message]", "[message,message]"),
        ("[manage]", "[HELP]"),
        ("return PREFIX + body", "return manage()"),
        ("version=", "name="),
        ("name=", "other="),
        (
            "self:member\", 'self:default",
            "self:missing\", 'self:default",
        ),
    ] {
        assert!(parse_library(&FILE.replace(from, to)).is_err(), "{to}");
    }
}

#[test]
fn validates_host_arguments_in_unused_functions() -> Result<(), String> {
    let source = |call: &str| format!("def hidden(x, k): return {call}\n{FILE}");
    for call in [
        "start_child_chat(title='Review', prompt='Check')",
        "start_child_chat(**{'prompt': 'Check'})",
        "start_child_chat(**{'prompt': 'Check', 'copy_history': True})",
        "start_child_chat('Check', copy_history=True)",
        "start_child_chat('Check', model='m')",
        "start_child_chat('Check', agent_id='agent', **args)",
        "start_child_chat(**{k: 'Check'})",
        "start_child_chat(**{'prompt': {}, k: 'Review'})",
        "read_chat('1700000000000001', before=2, **args)",
        "add_row('x', color='abcdef')",
        "add_row('x', type='info')",
        "reply_parent('x', color='abcdef')",
        "reply_parent('x', type='info', title='Report', collapsible=True)",
        "watch_child_turns(x, color='abcdef')",
        "watch_child_turns(x, type='info', title='Results', collapsible=True)",
        "add_chat_row('1700000000000002', 'x', color='abcdef')",
        "add_chat_row('1700000000000002', 'x', type='info', idempotency_key='note-1')",
        "create_schedule(**args)",
        "create_schedule(after='5m', end_at='later', **args)",
        "create_schedule(at='2028-02-01T00:00:00Z', every='2h')",
        "tickets.list(before_number=2, expected_collection_revision=1)",
        "tickets.list(before_number=1, **args)",
        "tickets.read('G-1', comment_limit=0)",
        "tickets.read('G-1', before_comment_sequence=1, **args)",
        "tickets.read('G-1', before_comment_sequence=2, expected_collection_revision=1, **{'comment_limit': 0, k: 1})",
        "get_child_turn({'chat_id':'1700000000000001','turn_id':'t'}, limit_bytes=100)",
        "tickets.update('G-1', 1, {'title': 'x'})",
        "tickets.update(patch={'assignee': tickets.clear}, expected_revision=1, ticket_id='G-1')",
    ] {
        parse_library(&source(call))?;
    }
    for call in [
        "start_child_chat(title='Review')",
        "start_child_chat({'prompt': 'Review'})",
        "start_child_chat(prompt={'prompt': 'Review'})",
        "tickets.create({'title': 'x'})",
        "list_models({'agent_id': 'codex'})",
        "add_row({'body': 'x'})",
        "add_row('x', type='custom')",
        "add_row('x', type='info', color='abcdef')",
        "add_row('x', type='info', color='abcdef', **args)",
        "add_row('x', **{k: 'custom', 'type': 'info'}, color='abcdef')",
        "add_row('x', type='info', **{k: 'custom'}, color='abcdef')",
        "add_row('x', type='unknown')",
        "add_row('x', chat_id='1700000000000002')",
        "add_chat_row('x', type='info')",
        "add_chat_row('1700000000000002', 'x', type='custom')",
        "reply_parent({'body': 'x'})",
        "reply_parent('x', type='custom')",
        "reply_parent('x', type='info', color='abcdef')",
        "reply_parent('x', type='unknown')",
        "reply_parent('x', markdown=True)",
        "watch_child_turns(x, type='custom')",
        "watch_child_turns(x, type='info', color='abcdef')",
        "watch_child_turns(x, markdown=True)",
        "start_child_chat(**{k: 'Review', 'prompt': {}})",
        "tickets.read('G-1', before_comment_sequence=2, expected_collection_revision=1, **{k: 1, 'comment_limit': 0})",
        "start_child_chat('Check', agent_id='agent')",
        "start_child_chat('Check', **{'provider_id': 'provider'})",
        "start_child_chat(**[])",
        "start_child_chat(**[x])",
        "start_child_chat(**(x,))",
        "start_child_chat(**[y for y in x])",
        "start_child_chat(**(x == 1))",
        "start_child_chat(**(-x))",
        "start_child_chat(**{1: 'Check'})",
        "start_child_chat('Check', **{(x,): 'v'})",
        "start_child_chat('Check', **{[x]: 'v'})",
        "start_child_chat('Check', **{{'a': x}: 'v'})",
        "start_child_chat('Check', **{k: True, 'bad': 1})",
        "start_child_chat('Check', **{k: True, 'prompt': 'dup'})",
        "create_schedule()",
        "create_schedule(after='1m', end_at='later')",
        "create_schedule(after='1m', at='later', **args)",
        "update_schedule('abc', 1, body='missing timing')",
        "update_schedule('job', after='5m', at='later', **args)",
        "update_schedule('job', after='5m', end_at='later')",
        "read_chat('1700000000000001', before=2)",
        "read_chat('1700000000000001', limit=3, ordinal=3)",
        "read_chat('1700000000000001', limit=3, after=1, **args)",
        "tickets.list(before_number=1)",
        "tickets.read('G-1', before_comment_sequence=1)",
        "tickets.read('G-1', before_comment_sequence=2, expected_collection_revision=1, comment_limit=0)",
        "tickets.close('G-1', 1)",
        "start_child_chat(**{})",
        "list_child_chats(**{'bad': 1})",
        "start_child_chat('one', **{'prompt': 'two'})",
        "start_child_chat(**{'prompt': 'one'}, **{'prompt': 'two'})",
        "start_child_chat('Check', 'Review')",
        "start_child_chat('Check', prompt='Repeat')",
        "start_child_chat(prompt='Check', prompt='Repeat')",
        "start_child_chat('Check', options={})",
        "get_child_turn('1700000000000001', 't', {'offset': 1})",
        "list_child_chats({'limit': 1})",
        "tickets.update('G-1', patch={})",
        "tickets.list(includeClosed=True)",
    ] {
        assert!(parse_library(&source(call)).is_err(), "{call}");
    }
    Ok(())
}

#[test]
fn binds_helper_keywords_and_hides_literal_defaults_in_signatures() -> Result<(), String> {
    let source = r#"def forward(text, *, prefix, suffix='private'):
    return reply_parent(body=prefix + text + suffix)
def report(body, *, label, ending='private'):
    return forward(prefix=label, text=body, suffix=ending)
preamble(name='Demo', groups={'default': {'exports': [report]}})"#;
    let library = parse_library(source)?;
    let role = &library.groups["default"];
    assert_eq!(role.signatures, ["report(body, *, label, ending=...)"]);
    assert!(role.source.contains("def forward("));
    let use_helper =
        |args: &str| parse_library(&source.replace("prefix=label, text=body, suffix=ending", args));
    use_helper("body, prefix=label")?;
    for args in [
        "body",
        "body, label",
        "body, prefix=label, text=body",
        "body, prefix=label, prefix=ending",
        "body, prefix=label, other=ending",
        "body, prefix=unknown",
        "**args",
        "**{'text': body, 'prefix': label}",
    ] {
        assert!(use_helper(args).is_err(), "{args}");
    }
    let kwonly = parse_library(
        "def kwonly(*, flag=True):\n    return flag\ndef use():\n    return [kwonly(), kwonly(flag=False)]\npreamble(name='Demo', groups={'default': {'exports': [kwonly, use]}})",
    )?;
    assert_eq!(
        kwonly.groups["default"].signatures,
        ["kwonly(*, flag=...)", "use()"]
    );
    assert!(
        parse_library(
            "def kwonly(*, flag=True):\n    return flag\ndef bad():\n    return kwonly(True)\npreamble(name='Demo', groups={'default': {'exports': [bad]}})",
        )
        .is_err()
    );
    for invalid in ["chat_id()", "missing", "{'x': 1, 'x': 2}"] {
        assert!(parse_library(&source.replace("'private'", invalid)).is_err());
    }
    Ok(())
}

#[test]
fn bounds_input_and_follows_cycles_once() -> Result<(), String> {
    assert!(!valid_group(&"a".repeat(65)));
    assert!(valid_group(&"a".repeat(64)));
    assert!(parse_library(&" ".repeat(MAX_LIBRARY_BYTES + 1)).is_err());
    assert!(
        parse_library(&format!(
            "X={}1{}\n{FILE}",
            "(".repeat(3000),
            ")".repeat(3000)
        ))
        .is_err()
    );
    let library = parse_library(&FILE.replace("PREFIX + body", "helper(body)"))?;
    assert_eq!(
        library.groups["member"]
            .source
            .matches("def helper")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn rejects_unknown_wire_fields() {
    assert!(
        garcon_js::json::from_str::<ScriptLibrary>(
            r#"{"id":"x","group":"default","source":"","exports":[],"extra":1}"#
        )
        .is_err()
    );
}

#[test]
fn keeps_defaults_out_of_guidance_and_scopes_comprehensions() -> Result<(), String> {
    let source = FILE.replace("def message(body):", "def message(body='private'):");
    let library = parse_library(&source)?;
    assert_eq!(library.groups["member"].signatures, ["message(body=...)"]);
    assert!(library.groups["member"].source.contains("body='private'"));
    let bad = "def unused():\n    values = [x for x in args]\n    return x";
    assert!(parse_library(&format!("{bad}\n{FILE}")).is_err());
    Ok(())
}

#[test]
fn bounds_shared_guidance_and_function_expansion() {
    let source = |count: usize, size: usize, fields: &str| {
        let groups = std::iter::once("default".to_owned())
            .chain((1..count).map(|index| format!("g{index}")))
            .map(|id| format!("'{id}': {{{fields}}}"))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "TEXT = '{}'\ndef show(): return TEXT\npreamble(name='Test', groups={{{groups}}})",
            "a".repeat(size)
        )
    };
    for fields in ["'guidance': TEXT", "'exports': [show]"] {
        assert!(parse_library(&source(MAX_GROUPS, 8, fields)).is_ok());
        assert!(
            parse_library(&source(MAX_GROUPS + 1, 8, fields))
                .unwrap_err()
                .contains("at most")
        );
        let expanded = source(5, 220_000, fields);
        assert!(expanded.len() < MAX_LIBRARY_BYTES);
        assert!(parse_library(&expanded).unwrap_err().contains("1 MiB"));
    }
}

#[test]
fn manager_example_isolates_the_member_from_roster_and_parent_operations() -> Result<(), String> {
    let library = parse_library(include_str!("../../../../docs/examples/garcon-manager.py"))?;
    assert_eq!(library.name, "Garcon Manager");
    assert!(library.groups["default"].requires_chat_data);
    assert!(!library.groups["member"].requires_chat_data);
    let manager = library.select("team", "default")?;
    assert_eq!(
        manager.exports,
        [
            "garcon_manager_init",
            "add_agent",
            "message_team",
            "remove_agent"
        ]
    );
    assert!(manager.source.contains("team:member"));
    assert!(manager.source.contains("chat_data"));
    assert!(manager.source.contains("garcon_manager_roster"));
    assert!(manager.source.contains("not child[\"archived\"]"));
    assert!(manager.source.contains("archive_child_chat("));
    assert!(!manager.source.contains("reply_parent"));
    let member = library.select("team", "member")?;
    assert_eq!(member.exports, ["message_manager"]);
    assert_eq!(
        library.groups["member"].signatures,
        ["message_manager(body)"]
    );
    assert!(member.source.contains("reply_parent(body)"));
    for private in [
        "garcon_manager_init",
        "ROSTER",
        "garcon_manager_roster",
        "chat_data",
        "start_child_chat",
        "resume_child_chat",
        "archive_child_chat",
    ] {
        assert!(!member.source.contains(private), "{private}");
    }
    Ok(())
}

#[test]
fn amp_example_uses_a_private_specialist_and_cleans_up_after_the_results() -> Result<(), String> {
    let library = parse_library(include_str!("../../../../docs/examples/garcon-amp.py"))?;
    assert_eq!(library.name, "Garcon Amp");
    let amp = library.select("amp", "default")?;
    assert_eq!(amp.exports, ["consult", "read_answer", "cleanup"]);
    assert_eq!(
        library.groups["default"].signatures,
        [
            "consult(batch, task)",
            "read_answer(turn, *, offset=...)",
            "cleanup(turns)"
        ]
    );
    for included in [
        "def specialist(",
        "watch_child_turns(",
        "get_child_turn(",
        "delete_child_chat(",
    ] {
        assert!(amp.source.contains(included), "{included}");
    }
    assert!(!amp.source.contains("preamble("));
    Ok(())
}

#[test]
fn validates_nested_code_even_outside_the_export_graph() {
    for inner in [
        "def nested(): pass",
        "import os",
        "return [eval(x) for x in args]",
        "return {x: missing(x) for x in args}",
        "return [x for x in x]",
        "return [x for x in args if missing()]",
        "return [x async for x in args]",
        "return (lambda: 1)()",
        "return {'key': {'a': 1, 'a': 2}}",
        "return {'x': [1, )]}",
        "break",
        "continue",
    ] {
        let body = format!("if body:\n        {inner}");
        let selected = FILE.replace("return helper(body)", &body);
        let unused = format!("def unused(body):\n    {body}\n{FILE}");
        for source in [selected, unused] {
            assert!(parse_library(&source).is_err(), "{source}");
        }
    }
}

#[test]
fn multiline_defaults_keep_exact_lines_and_replay_the_same_selection() -> Result<(), String> {
    let function = r#"def message(
    body="""first
  second
third""",
    options={"groups": ["self:member", "self:default"]},
):"#;
    let source = FILE.replace("def message(body):", function);
    let library = parse_library(&source)?;
    assert_eq!(
        library.groups["member"].signatures,
        ["message(body=..., options=...)"]
    );
    let selected = library.select("original", "member")?;
    let expected = function
        .replace("self:member", "original:member")
        .replace("self:default", "original");
    assert!(selected.source.contains(&expected));
    assert_eq!(
        source.lines().position(|s| s.contains("return helper")),
        selected
            .source
            .lines()
            .position(|s| s.contains("return helper"))
    );
    assert!(
        library
            .select("another", "member")?
            .source
            .contains("another:member")
    );
    assert_eq!(library.select("original", "member")?, selected);
    let wire = serde_json::to_string(&selected).map_err(|e| e.to_string())?;
    assert_eq!(
        garcon_js::json::from_str::<ScriptLibrary>(&wire).map_err(|e| e.to_string())?,
        selected
    );
    for invalid in ["chat_id()", "[chat_id()]", "{'x': 1, 'x': 2}"] {
        let bad = source.replace(r#"["self:member", "self:default"]"#, invalid);
        assert!(parse_library(&bad).is_err());
    }
    Ok(())
}

#[test]
fn rejects_recursive_expression_shapes_before_ast_construction() {
    for expression in [
        format!("{}1", "-".repeat(180)),
        format!("{}1", "not ".repeat(180)),
        format!("{}1", "1**".repeat(90)),
        format!("{}1", "1 if 1 else ".repeat(50)),
        format!("{}1{}", "(".repeat(15000), ")".repeat(15000)),
    ] {
        let source = format!("def unused(): return {expression}\n{FILE}");
        assert!(parse_library(&source).unwrap_err().contains("too complex"));
    }
}

#[test]
fn traverses_a_long_cyclic_dependency_graph_once() -> Result<(), String> {
    let mut source = String::new();
    for i in 0..1500 {
        source.push_str(&format!("def f{i}(): return f{}()\n", (i + 1) % 1500));
    }
    source.push_str("preamble(name='Graph', groups={'default': {'exports': [f0]}})");
    let selected = parse_library(&source)?.select("graph", "default")?;
    assert_eq!(selected.source.matches("def f").count(), 1500);
    Ok(())
}

#[test]
fn comprehension_iterables_see_outer_bindings() -> Result<(), String> {
    let source = FILE.replace(
        "return helper(body)",
        "return [[x for x in items] for items in body if items]",
    );
    let library = parse_library(&source)?;
    assert!(!library.groups["member"].source.contains("helper"));
    Ok(())
}

#[test]
fn expanded_source_must_fit_the_worker_file_limit() -> Result<(), String> {
    let source = format!(
        "def choose():\n{}preamble(name='Size', groups={{'default': {{'exports': [choose]}}}})",
        "    value = 'self:default'\n".repeat(6000)
    );
    assert!(source.len() <= MAX_LIBRARY_BYTES);
    let library = parse_library(&source)?;
    assert!(library.select("main", "default").is_err());
    assert!(library.select("small", "default").is_ok());
    assert!(
        library
            .select("11111111-1111-4111-8111-111111111111", "default")
            .unwrap_err()
            .contains("256 KiB")
    );
    Ok(())
}

#[test]
fn byte_limits_accept_the_exact_maximum_and_refuse_one_more_byte() -> Result<(), String> {
    use crate::script::{SCRIPT_VERSION, ScriptErrorCode, ScriptProfile, ScriptStepRequest};

    let base = "preamble(name='Exact', groups={'default': {'guidance': 'g'}})";
    let exact_file = format!("{base}{}", " ".repeat((256 << 10) - base.len()));
    parse_library(&exact_file)?;
    assert_eq!(
        parse_library(&format!("{exact_file} ")).unwrap_err(),
        "Preamble exceeds 256 KiB"
    );

    let request = |total: usize| ScriptStepRequest {
        version: SCRIPT_VERSION,
        source: "return 1".into(),
        profile: ScriptProfile::Interactive {
            args: None,
            chat_data: None,
        },
        libraries: vec![
            ScriptLibrary {
                data_unavailable: false,
                data: None,
                id: "a".into(),
                group: "default".into(),
                source: "x".repeat(total / 2),
                exports: vec!["a".into()],
            },
            ScriptLibrary {
                data_unavailable: false,
                data: None,
                id: "b".into(),
                group: "default".into(),
                source: "x".repeat(total - total / 2),
                exports: vec!["b".into()],
            },
        ],
        answers: vec![],
    };
    assert!(request(512 << 10).validate().is_ok());
    assert_eq!(
        request((512 << 10) + 1).validate(),
        Err((
            ScriptErrorCode::InvalidArgument,
            "Invalid script preamble selection."
        ))
    );
    Ok(())
}

#[test]
fn preserves_definition_order_independently_of_export_order() -> Result<(), String> {
    let source = r#"def last(body): return helper(body)
UNUSED = 'hidden'
def helper(body): return PREFIX + body
PREFIX = 'é'
def first(): return helper("self:default")
preamble(name='Order', groups={'default': {'exports': [first, last]}})"#;
    let library = parse_library(source)?;
    let role = &library.groups["default"];
    assert_eq!(role.signatures, ["first()", "last(body)"]);
    let selected = library.select("example", "default")?;
    assert_eq!(selected.exports, ["first", "last"]);
    assert_eq!(
        selected.source,
        r#"def last(body): return helper(body)

def helper(body): return PREFIX + body
PREFIX = 'é'
def first(): return helper("example")
"#
    );
    Ok(())
}

#[test]
fn materialized_limit_counts_source_guidance_signatures_and_exports_in_bytes() -> Result<(), String>
{
    let groups = std::iter::once("default".to_string())
        .chain((1..8).map(|i| format!("role{i}")))
        .map(|id| format!("'{id}': {{'guidance': TEXT, 'exports': [show]}}"))
        .collect::<Vec<_>>()
        .join(",");
    let body = "\ndef show(): return 1\n";
    let bytes = (1 << 20) / 8 - body.len() - "show()".len() - "show".len();
    let guidance = format!("é{}", "x".repeat(bytes - 2));
    let source = |extra: &str| {
        format!("TEXT = '{guidance}{extra}'{body}preamble(name='Bounds', groups={{{groups}}})")
    };
    let library = parse_library(&source(""))?;
    assert_eq!(library.groups.len(), 8);
    for role in library.groups.values() {
        assert_eq!(role.source, body);
        assert_eq!(role.guidance.len(), bytes);
    }
    assert!(parse_library(&source("x")).unwrap_err().contains("1 MiB"));
    Ok(())
}

#[test]
fn persistence_depends_only_on_reachable_identifier_access() -> Result<(), String> {
    let source = r#"KEY = "chat_data"
def shared(): return KEY
def read_value(): return chat_data.get(shared())
def indirect(): return read_value()
def manager(): return indirect()
def member(): return {"chat_data": shared()}
def save(value): chat_data[KEY] = value
preamble(name="Roles", groups={
    "default": {"exports": [manager]},
    "member": {"guidance": "chat_data", "exports": [member]},
    "writer": {"exports": [save]},
    "guide": {"guidance": KEY},
})"#;
    let library = parse_library(source)?;
    assert!(library.groups["default"].requires_chat_data);
    assert!(library.groups["writer"].requires_chat_data);
    assert!(!library.groups["member"].requires_chat_data);
    assert!(!library.groups["guide"].requires_chat_data);
    let disconnected = parse_library(&source.replace("return indirect()", "return shared()"))?;
    assert!(!disconnected.groups["default"].requires_chat_data);
    let selected = library.select("team", "default")?;
    let wire = serde_json::to_value(&selected).map_err(|e| e.to_string())?;
    assert_eq!(
        wire,
        serde_json::json!({
            "id": "team", "group": "default", "source": selected.source, "exports": ["manager"]
        })
    );
    Ok(())
}

#[test]
fn formatted_groups_and_wide_literal_tables_fit_the_expression_budget() -> Result<(), String> {
    let rows = (0..350)
        .map(|i| format!("    'item{i}': [-{i}, {i}, 'value'],"))
        .collect::<Vec<_>>()
        .join("\n");
    let groups = std::iter::once("default".to_owned())
        .chain((1..MAX_GROUPS).map(|i| format!("role{i}")))
        .map(|id| {
            format!(
                r#"        "{id}": {{
            "guidance": "Look up a row",
            "exports": [
                lookup,
                count_rows,
                describe,
            ],
        }},"#
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!(
        r#"ROWS = {{
{rows}
}}
def lookup(key): return ROWS[key]
def count_rows(): return len(ROWS)
def describe(): return "table"
preamble(
    name="Table",
    groups={{
{groups}
    }},
)"#
    );
    let library = parse_library(&source)?;
    assert_eq!(library.groups.len(), MAX_GROUPS);
    for role in library.groups.values() {
        assert_eq!(
            role.signatures,
            ["lookup(key)", "count_rows()", "describe()"]
        );
        assert!(role.source.contains("'item349'"));
    }
    Ok(())
}

#[test]
fn layout_does_not_consume_or_reset_expression_limits() -> Result<(), String> {
    let layout = "    # spacing\n\n".repeat(300);
    let decorated = FILE.replace("preamble(", &format!("preamble(\n{layout}"));
    assert_eq!(parse_library(&decorated)?.name, "Demo");
    for expression in [
        format!("1{}", " / 2".repeat(300)),
        format!("1{}", " + 2".repeat(150)),
        format!("value{}", "(1, 2)".repeat(150)),
        format!("value{}", ".get(1, 2)".repeat(150)),
        format!("value{}", "[1, 2]".repeat(150)),
        format!("{}value{}", "call(0, ".repeat(100), ")".repeat(100)),
        format!("1{}", " / (2, 3)[0]\n".repeat(150)),
        format!("1{}", " + 1 # spacing\n".repeat(150)),
    ] {
        let source = format!("def unused(value): return ({expression})\n{FILE}");
        assert!(
            parse_library(&source).unwrap_err().contains("too complex"),
            "{expression}"
        );
    }
    Ok(())
}

#[test]
fn preamble_access_follows_only_reachable_helpers_and_rejects_owner_arguments() {
    let source = r#"def change():
    set_preamble_data("example", {"ok": True})
def update():
    change()
def read():
    return get_preamble_data()
def remove():
    delete_preamble_data("example")
preamble(name="Example", groups={
    "default":{"exports":[update]},
    "reader":{"exports":[read]},
    "delete":{"exports":[remove]}
})"#;
    let library = parse_library(source).unwrap();
    let writer = &library.groups["default"];
    assert!(writer.sets_data && !writer.reads_data && !writer.deletes_data);
    let reader = &library.groups["reader"];
    assert!(reader.reads_data && !reader.sets_data && !reader.deletes_data);
    assert!(library.groups["delete"].deletes_data);
    assert!(
        parse_library(&source.replace("get_preamble_data()", "get_preamble_data(id='other')"))
            .is_err()
    );
    assert!(
        parse_library(&source.replace("delete_preamble_data(", "delete_preamble_data('other', "))
            .is_err()
    );
}

#[test]
fn selected_data_is_limited_to_128_kib() {
    use crate::script::{SCRIPT_VERSION, ScriptProfile, ScriptStepRequest, ScriptValue};
    let library = parse_library(
        r#"def read(): return get_preamble_data()
preamble(name="Example", groups={"default":{"exports":[read]}})"#,
    )
    .unwrap();
    let mut request = ScriptStepRequest {
        version: SCRIPT_VERSION,
        source: "return read()".into(),
        profile: ScriptProfile::Interactive {
            chat_data: None,
            args: None,
        },
        libraries: vec![],
        answers: vec![],
    };
    for id in ["one", "two"] {
        let mut selected = library.select(id, "default").unwrap();
        selected.data = Some(
            [
                ("a".into(), ScriptValue::String("a".repeat(32766))),
                ("b".into(), ScriptValue::String("b".repeat(32755))),
            ]
            .into(),
        );
        request.libraries.push(selected);
    }
    assert!(request.validate().is_ok());
    let mut extra = library.select("three", "default").unwrap();
    extra.data = Some(Default::default());
    request.libraries.push(extra);
    assert!(request.validate().is_err());
}
