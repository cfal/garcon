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
        let matches_stub = variants.iter().any(|(required, allowed)| {
            required.is_subset(&supplied) && supplied.is_subset(allowed)
        });
        assert_eq!(
            function.accepts_fields(&fields),
            matches_stub,
            "{name} {supplied:?}"
        );
    }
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
