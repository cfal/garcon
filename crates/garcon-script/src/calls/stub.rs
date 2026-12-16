use super::ScriptFunction;
use ruff_python_ast::{Expr, Stmt, StmtFunctionDef};
use std::collections::{BTreeMap, BTreeSet};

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
    let mut always_required: BTreeSet<_> = function.optional_parameters().iter().copied().collect();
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
        for arg in &params.kwonlyargs {
            assert!(arg.parameter.annotation.is_some(), "{name}");
            keywords.insert(arg.parameter.name.as_str());
        }
        always_required.retain(|key| {
            params
                .kwonlyargs
                .iter()
                .any(|arg| arg.parameter.name.as_str() == *key && arg.default.is_none())
        });
    }
    assert!(
        always_required.is_empty(),
        "{name} requires {always_required:?}"
    );
    assert_eq!(
        keywords,
        function.optional_parameters().iter().copied().collect(),
        "{name}"
    );
}

#[test]
fn public_stub_signatures_match_interactive_calls() {
    let stub = ruff_python_parser::parse_module(include_str!("../../../../docs/garcon_script.pyi"))
        .unwrap();
    let mut signatures = BTreeMap::new();
    collect_signatures(&stub.syntax().body, "", &mut signatures);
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
