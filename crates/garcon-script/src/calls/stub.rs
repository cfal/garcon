use super::ScriptFunction;
use ruff_python_ast::{Expr, Stmt, StmtFunctionDef};
use std::collections::{BTreeMap, BTreeSet};

const STUB: &str = include_str!("../../../../docs/garcon_script.pyi");

fn name_of(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(name.id.as_str()),
        _ => None,
    }
}

fn literal_strings(expr: &Expr) -> Option<Vec<&str>> {
    let Expr::Subscript(subscript) = expr else {
        return None;
    };
    if name_of(&subscript.value) != Some("Literal") {
        return None;
    }
    match subscript.slice.as_ref() {
        Expr::StringLiteral(value) => Some(vec![value.value.to_str()]),
        Expr::Tuple(tuple) => tuple
            .elts
            .iter()
            .map(|elt| match elt {
                Expr::StringLiteral(value) => Some(value.value.to_str()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

fn collect_signatures<'a>(
    body: &'a [Stmt],
    prefix: &str,
    signatures: &mut BTreeMap<String, Vec<&'a StmtFunctionDef>>,
) {
    for statement in body {
        match statement {
            Stmt::ClassDef(class) if class.name.as_str() == "_Tickets" => {
                collect_signatures(&class.body, "tickets.", signatures);
            }
            Stmt::FunctionDef(function) if !function.name.as_str().starts_with('_') => {
                let name = format!("{prefix}{}", function.name.as_str());
                signatures.entry(name).or_default().push(function);
            }
            _ => {}
        }
    }
}

fn check_signatures(function: ScriptFunction, signatures: &[&StmtFunctionDef]) {
    let name = function.qualified_name();
    let mut keywords = BTreeSet::new();
    let mut variants = Vec::new();
    for signature in signatures {
        let overloaded = matches!(signature.decorator_list.as_slice(), [decorator]
            if matches!(&decorator.expression, Expr::Name(n) if n.id.as_str() == "overload"));
        assert_eq!(overloaded, signatures.len() > 1, "{name}");
        assert!(!signature.is_async && signature.returns.is_some(), "{name}");
        let params = &signature.parameters;
        assert!(params.posonlyargs.is_empty(), "{name}");
        assert!(params.vararg.is_none() && params.kwarg.is_none(), "{name}");
        let mut args = params.args.iter();
        if matches!(function, ScriptFunction::Ticket(_)) {
            let receiver = args.next().expect("missing self");
            assert_eq!(receiver.parameter.name.as_str(), "self", "{name}");
        }
        let positional: Vec<_> = args
            .clone()
            .map(|arg| arg.parameter.name.as_str())
            .collect();
        if function != ScriptFunction::GetPreambleData || !positional.is_empty() {
            assert_eq!(positional, function.positional_parameters(), "{name}");
        }
        let mut keyword_only = params.kwonlyargs.iter();
        let required: Vec<_> = args
            .by_ref()
            .chain(keyword_only.by_ref())
            .take(function.required_parameters().len())
            .map(|arg| {
                assert!(
                    arg.parameter.annotation.is_some() && arg.default.is_none(),
                    "{name}"
                );
                arg.parameter.name.as_str()
            })
            .collect();
        assert_eq!(required, function.required_parameters(), "{name}");
        let mut allowed = BTreeSet::new();
        let mut required = BTreeSet::new();
        for arg in args.chain(keyword_only) {
            assert!(arg.parameter.annotation.is_some(), "{name}");
            let key = arg.parameter.name.as_str();
            keywords.insert(key);
            assert!(allowed.insert(key), "{name} repeats {key}");
            if let Some(default) = arg.default.as_deref() {
                assert!(matches!(default, Expr::EllipsisLiteral(_)), "{name} {key}");
            } else {
                required.insert(key);
            }
        }
        variants.push((required, allowed));
    }
    let options = function.optional_parameters();
    assert_eq!(keywords, options.iter().copied().collect(), "{name}");
    for mask in 0..(1 << options.len()) {
        let supplied = options
            .iter()
            .enumerate()
            .filter_map(|(i, key)| (mask & (1 << i) != 0).then_some(*key))
            .collect::<BTreeSet<_>>();
        let fields = function
            .required_parameters()
            .iter()
            .copied()
            .chain(supplied.iter().copied())
            .map(|key| (key.to_owned(), serde_json::Value::Null))
            .collect();
        let matches = variants
            .iter()
            .filter(|(required, allowed)| {
                required.is_subset(&supplied) && supplied.is_subset(allowed)
            })
            .count();
        let steering_only = matches!(
            function,
            ScriptFunction::ResumeChat | ScriptFunction::ResumeChildChat
        ) && supplied.contains("allow_steer")
            && supplied.iter().all(|key| {
                matches!(
                    *key,
                    "allow_steer" | "message_title" | "type" | "color" | "collapsible"
                )
            });
        let export_file = matches!(
            function,
            ScriptFunction::ExportChat | ScriptFunction::ExportHandoff
        ) && supplied.contains("to_file")
            && !supplied.contains("cursor")
            && !supplied.contains("limit_bytes");
        let missing_key = function == ScriptFunction::GetPreambleData
            && supplied.contains("default")
            && !supplied.contains("key");
        let expected = usize::from(function.accepts_fields(&fields) && !missing_key)
            + usize::from(steering_only || export_file);
        assert_eq!(matches, expected, "{name} {supplied:?}");
    }
}

fn param_annotation<'a>(def: &'a StmtFunctionDef, param: &str) -> Option<&'a Expr> {
    def.parameters
        .args
        .iter()
        .chain(&def.parameters.kwonlyargs)
        .find(|arg| arg.parameter.name.as_str() == param)
        .and_then(|arg| arg.parameter.annotation.as_deref())
}

fn return_type(def: &StmtFunctionDef) -> Option<&str> {
    def.returns.as_deref().and_then(name_of)
}

fn check_typed_annotations(signatures: &BTreeMap<String, Vec<&StmtFunctionDef>>) {
    for name in ["export_chat", "export_handoff"] {
        assert_eq!(signatures[name].len(), 2);
        for def in &signatures[name] {
            let file = return_type(def) == Some("ExportFile");
            assert!(file || return_type(def) == Some("Document"));
            assert!(
                matches!(param_annotation(def,"to_file"), Some(Expr::Subscript(literal))
                if name_of(&literal.value) == Some("Literal")
                    && matches!(literal.slice.as_ref(), Expr::BooleanLiteral(value) if value.value == file))
            );
            for key in ["cursor", "limit_bytes"] {
                assert_eq!(param_annotation(def, key).is_none(), file);
            }
        }
    }
    assert_eq!(return_type(signatures["chat_id"][0]), Some("str"));
    for def in signatures["start_child_chat"]
        .iter()
        .chain(&signatures["start_chat"])
    {
        assert_eq!(
            param_annotation(def, "prompt").and_then(name_of),
            Some("str")
        );
        assert_eq!(return_type(def), Some("ChatTurn"));
    }
    let add_row = &signatures["add_row"];
    assert_eq!(add_row.len(), 1);
    assert_eq!(
        param_annotation(add_row[0], "type").and_then(literal_strings),
        Some(vec!["notice", "info", "error"])
    );
    assert_eq!(
        param_annotation(add_row[0], "color").and_then(name_of),
        Some("str")
    );
    assert_eq!(return_type(add_row[0]), Some("AddedRow"));
    let add_chat_row = &signatures["add_chat_row"];
    assert_eq!(add_chat_row.len(), 1);
    for (row, other) in add_row.iter().zip(add_chat_row) {
        for option in [
            "title",
            "collapsible",
            "color",
            "markdown",
            "idempotency_key",
        ] {
            let annotation = |def| param_annotation(def, option).and_then(name_of);
            assert_eq!(annotation(row), annotation(other), "{option}");
        }
        let types = |def| param_annotation(def, "type").and_then(literal_strings);
        assert_eq!(types(row), types(other));
        assert_eq!(return_type(other), Some("AddedRow"));
    }
    assert_eq!(
        param_annotation(add_chat_row[0], "chat_id").and_then(name_of),
        Some("str")
    );
    for name in ["reply_parent", "watch_child_turns"] {
        let call = &signatures[name];
        assert_eq!(call.len(), 1);
        for (styled, row) in call.iter().zip(add_row) {
            for option in ["title", "collapsible", "color"] {
                let annotation = |def| param_annotation(def, option).and_then(name_of);
                assert_eq!(annotation(styled), annotation(row), "{name} {option}");
            }
            let types = |def| param_annotation(def, "type").and_then(literal_strings);
            assert_eq!(types(styled), types(row), "{name}");
        }
    }
    assert_eq!(
        return_type(signatures["reply_parent"][0]),
        Some("ParentReply")
    );
    for def in signatures["watch_child_turns"]
        .iter()
        .chain(&signatures["watch_turns"])
    {
        assert_eq!(return_type(def), Some("WatchReceipt"));
        assert_eq!(param_annotation(def, "ref").and_then(name_of), Some("str"));
    }
    for def in signatures["resume_child_chat"]
        .iter()
        .chain(&signatures["resume_chat"])
    {
        assert_eq!(return_type(def), Some("ResumedTurn"));
        let steer = param_annotation(def, "allow_steer").unwrap();
        if param_annotation(def, "model").is_some() {
            assert!(matches!(steer, Expr::Subscript(literal)
                if name_of(&literal.value) == Some("Literal")
                    && matches!(literal.slice.as_ref(), Expr::BooleanLiteral(value) if !value.value)));
        } else {
            assert_eq!(name_of(steer), Some("bool"));
        }
        assert_eq!(
            param_annotation(def, "prompt").and_then(name_of),
            Some("str")
        );
    }
    for name in [
        "stop_chat",
        "stop_child_chat",
        "archive_child_chat",
        "delete_child_chat",
        "rename_chat",
        "archive_chat",
        "unarchive_chat",
        "pin_chat",
        "unpin_chat",
        "set_chat_tags",
    ] {
        assert_eq!(
            return_type(signatures[name][0]),
            Some("ChatReceipt"),
            "{name}"
        );
    }
    for def in &signatures["tickets.list"] {
        assert_eq!(return_type(def), Some("TicketPage"));
    }
    let close = signatures["tickets.close"][0];
    assert_eq!(
        param_annotation(close, "resolution").and_then(name_of),
        Some("Resolution")
    );
    assert_eq!(return_type(close), Some("TicketReceipt"));
}

#[test]
fn public_stub_signatures_match_interactive_calls() {
    let stub = ruff_python_parser::parse_module(STUB).unwrap();
    let mut signatures = BTreeMap::new();
    collect_signatures(&stub.syntax().body, "", &mut signatures);
    assert_eq!(
        return_type(signatures.remove("fail").unwrap()[0]),
        Some("NoReturn")
    );
    check_typed_annotations(&signatures);
    for function in ScriptFunction::all() {
        let name = function.qualified_name();
        assert_eq!(ScriptFunction::from_qualified_name(name), Some(function));
        let definitions = signatures
            .remove(name)
            .unwrap_or_else(|| panic!("missing {name}"));
        check_signatures(function, &definitions);
    }
    assert!(
        signatures.is_empty(),
        "unexpected names: {:?}",
        signatures.keys()
    );
    for name in [
        "tickets.comment_edit",
        "tickets.comment_delete",
        "tickets.unknown",
        "edit_comment",
    ] {
        assert_eq!(ScriptFunction::from_qualified_name(name), None, "{name}");
    }
}

#[test]
fn stub_permission_types_match_script_permissions() {
    use garcon_contract::script_permissions::{
        ScriptPermissionKey,
        ScriptPermissionValue::{Allow, Ask, Deny},
        ScriptPreset::{Off, Privileged, ReadOnly, Standard},
    };

    let stub = ruff_python_parser::parse_module(STUB).unwrap();
    let mut literals = BTreeMap::new();
    let mut rule_keys = Vec::new();
    for stmt in &stub.syntax().body {
        match stmt {
            Stmt::Assign(assign) => {
                let [target] = &assign.targets[..] else {
                    continue;
                };
                match name_of(target) {
                    Some("Rule") => {
                        literals.insert("Rule", literal_strings(&assign.value).unwrap());
                    }
                    Some("ScriptPermissions") => {
                        let Expr::BinOp(binop) = assign.value.as_ref() else {
                            panic!("ScriptPermissions is a preset or rules");
                        };
                        assert_eq!(binop.op, ruff_python_ast::Operator::BitOr);
                        assert_eq!(name_of(&binop.right), Some("Rules"));
                        literals.insert("ScriptPermissions", literal_strings(&binop.left).unwrap());
                    }
                    _ => {}
                }
            }
            Stmt::ClassDef(class) if class.name.as_str() == "Rules" => {
                for field in &class.body {
                    let Stmt::AnnAssign(field) = field else {
                        panic!("Rules lists rule keys");
                    };
                    let Expr::Subscript(annotation) = field.annotation.as_ref() else {
                        panic!("each rule is NotRequired");
                    };
                    assert_eq!(name_of(&annotation.value), Some("NotRequired"));
                    assert_eq!(name_of(annotation.slice.as_ref()), Some("Rule"));
                    rule_keys.push(name_of(&field.target).unwrap());
                }
            }
            _ => {}
        }
    }
    for (name, expected) in [
        ("Rule", serde_json::json!([Allow, Deny, Ask])),
        (
            "ScriptPermissions",
            serde_json::json!([Off, ReadOnly, Standard, Privileged]),
        ),
    ] {
        assert_eq!(serde_json::json!(literals[name]), expected, "{name}");
    }
    let keys: Vec<String> = ScriptPermissionKey::ALL
        .into_iter()
        .map(|key| {
            serde_json::to_value(key)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(rule_keys, keys);
}

#[test]
fn message_fields_match_the_stub() {
    use garcon_contract::{
        chat_types::parse_chat_message, chat_view::TranscriptMessage,
        workspace_reads::ReadChatWindow,
    };
    use serde_json::{Value, json};

    let stub = ruff_python_parser::parse_module(STUB).unwrap();
    let mut classes = BTreeMap::new();
    for statement in &stub.syntax().body {
        let Stmt::ClassDef(class) = statement else {
            continue;
        };
        let mut fields = BTreeMap::new();
        let mut kinds = Vec::new();
        for field in &class.body {
            let Stmt::AnnAssign(field) = field else {
                continue;
            };
            let key = name_of(&field.target).unwrap();
            if key == "type" {
                kinds = literal_strings(&field.annotation).unwrap_or_default();
            }
            let optional = matches!(field.annotation.as_ref(), Expr::Subscript(s) if name_of(&s.value) == Some("NotRequired"));
            fields.insert(key, optional);
        }
        for kind in kinds {
            classes.insert(kind, fields.clone());
        }
    }
    let seeds: Value = garcon_js::json::from_str(include_str!(
        "../../../garcon-contract/tests/fixtures/message-seeds.json"
    ))
    .unwrap();
    let mut samples = BTreeMap::new();
    for seed in seeds["chatMessages"].as_array().unwrap() {
        let kind = seed["type"].as_str().unwrap();
        if !kind.ends_with("-tool-use") || kind == "bash-tool-use" {
            samples
                .entry(kind)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap()
                .extend(seed.as_object().unwrap().clone());
        }
    }
    samples.get_mut("permission-resolved").unwrap()["questionResponse"] =
        json!({"type":"ask-user-question-response","outcome":"skipped"});
    let update = samples.get_mut("garcon-script-update").unwrap();
    update["status"] = json!("error");
    update["code"] = json!("FAILED");
    let result = samples.get_mut("tool-result").unwrap();
    result["content"] = json!({"items":[{"type":"text","text":"ok"}]});
    result["primaryTextItems"] = json!([0]);
    assert_eq!(samples.len(), 18);
    for (kind, mut sample) in samples {
        for full in [true, false] {
            if !full {
                let optional = match kind {
                    "user-message" => "images metadata presentation",
                    "assistant-message" => "questions",
                    "tool-result" => "primaryTextItems",
                    "transcript-notice" => "detail title",
                    "cli-row" => "title",
                    "permission-request" | "permission-cancelled" => "reason",
                    "permission-resolved" => "questionResponse",
                    "compaction" => "preTokens postTokens",
                    "agent-switch" => "fromModel toModel fromExecutorId toExecutorId",
                    "garcon-script-update" => "code",
                    _ => "",
                };
                for key in optional.split_whitespace() {
                    sample.as_object_mut().unwrap().remove(key);
                }
                if kind == "command-output" {
                    sample["context"] = Value::Null;
                }
            }
            let message = parse_chat_message(&sample)
                .unwrap()
                .unwrap_or_else(|| panic!("{sample}"));
            let data = crate::read_window_data(&ReadChatWindow {
                chat_id: "chat",
                transcript_view_id: "view".into(),
                truncated: false,
                messages: vec![garcon_contract::workspace_reads::ReadChatRow {
                    text_truncated: false,
                    entry: TranscriptMessage {
                        ordinal: 1.0.into(),
                        message,
                    },
                }],
            })
            .unwrap();
            let message = &data["messages"][0]["message"];
            let fields = &classes[message["type"].as_str().unwrap()];
            let expected: BTreeSet<_> = fields
                .iter()
                .filter_map(|(&key, &optional)| (full || !optional).then_some(key))
                .collect();
            let actual: BTreeSet<_> = message
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(actual, expected, "{kind} full={full}");
        }
    }
}

#[test]
fn agent_input_examples_match_the_rendered_messages() {
    use garcon_contract::{
        chat_id::ChatId, garcon_commands::garcon_message_with_name,
        garcon_schedule::garcon_schedule_action_content, preamble_prefix::render_preamble_prefix,
    };

    let id = ChatId::parse_str("1787974832309199").unwrap();
    let name = || Some("audit: Forms & links".into());
    let first = |preambles: &[&str]| {
        format!(
            "{}Review the sign-in page.",
            render_preamble_prefix(preambles)
        )
    };
    for input in [
        first(&[]),
        first(&["Check keyboard access."]),
        garcon_message_with_name(Some(&id), name(), "Print </garcon-message> in the example."),
        garcon_message_with_name(Some(&id), None, "Review complete."),
        garcon_message_with_name(None, name(), "Review complete."),
        garcon_message_with_name(None, None, "Review complete."),
        garcon_schedule_action_content("Check A & B."),
        garcon_schedule_action_content(""),
    ] {
        let example: String = input
            .lines()
            .map(|line| {
                if line.is_empty() {
                    "#\n".to_owned()
                } else {
                    format!("#     {line}\n")
                }
            })
            .collect();
        assert!(STUB.contains(&example), "Missing agent input:\n{example}");
    }
}
