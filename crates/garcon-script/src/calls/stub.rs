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
        let required: Vec<_> = args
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
        for arg in &params.kwonlyargs {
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
        assert_eq!(
            matches,
            usize::from(function.accepts_fields(&fields)),
            "{name} {supplied:?}"
        );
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
    assert_eq!(return_type(signatures["chat_id"][0]), Some("str"));
    for def in &signatures["start_chat"] {
        assert_eq!(
            param_annotation(def, "prompt").and_then(name_of),
            Some("str")
        );
        assert_eq!(
            param_annotation(def, "notify").and_then(name_of),
            Some("bool")
        );
        assert_eq!(return_type(def), Some("ChatTurn"));
    }
    let add_row = &signatures["add_row"];
    assert_eq!(add_row.len(), 2);
    assert_eq!(
        param_annotation(add_row[0], "type").and_then(literal_strings),
        Some(vec!["notice", "info", "error"])
    );
    assert!(param_annotation(add_row[0], "color").is_none());
    assert_eq!(return_type(add_row[0]), Some("AddedRow"));
    assert_eq!(
        param_annotation(add_row[1], "color").and_then(name_of),
        Some("str")
    );
    assert_eq!(
        param_annotation(add_row[1], "type").and_then(literal_strings),
        Some(vec!["custom"])
    );
    assert_eq!(return_type(add_row[1]), Some("AddedRow"));
    for name in ["reply_parent", "watch_turns"] {
        let call = &signatures[name];
        assert_eq!(call.len(), 2);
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
        return_type(signatures["reply_parent"][1]),
        Some("ParentReply")
    );
    for def in &signatures["watch_turns"] {
        assert_eq!(return_type(def), Some("WatchReceipt"));
        assert_eq!(
            param_annotation(def, "archive").and_then(name_of),
            Some("bool")
        );
        assert_eq!(param_annotation(def, "ref").and_then(name_of), Some("str"));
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
fn stub_permission_literals_match_script_permissions() {
    use garcon_contract::script_permissions::{
        ScriptPermissionMode::{Custom, Executor, Off},
        ScriptPermissionValue::{Allow, Ask, Deny},
    };

    let stub = ruff_python_parser::parse_module(STUB).unwrap();
    let mut literals = BTreeMap::new();
    for stmt in &stub.syntax().body {
        match stmt {
            Stmt::Assign(assign) => {
                if let [target] = &assign.targets[..]
                    && let Some(name @ ("Rule" | "DirectRule")) = name_of(target)
                {
                    literals.insert(name, literal_strings(&assign.value).unwrap());
                }
            }
            Stmt::ClassDef(class)
                if matches!(
                    class.name.as_str(),
                    "PermissionPreset" | "CustomPermissions"
                ) =>
            {
                for field in &class.body {
                    if let Stmt::AnnAssign(field) = field
                        && name_of(&field.target) == Some("mode")
                    {
                        literals.insert(
                            class.name.as_str(),
                            literal_strings(&field.annotation).unwrap(),
                        );
                    }
                }
            }
            _ => {}
        }
    }
    for (name, expected) in [
        ("Rule", serde_json::json!([Allow, Deny, Ask])),
        ("DirectRule", serde_json::json!([Allow, Deny])),
        ("PermissionPreset", serde_json::json!([Executor, Off])),
        ("CustomPermissions", serde_json::json!([Custom])),
    ] {
        assert_eq!(serde_json::json!(literals[name]), expected, "{name}");
    }
}
