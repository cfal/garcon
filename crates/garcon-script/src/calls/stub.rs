use super::ScriptFunction;
use ruff_python_ast::Stmt;
use std::{collections::BTreeMap, ops::RangeInclusive};

fn collect_signatures(
    body: &[Stmt],
    prefix: &str,
    signatures: &mut BTreeMap<String, RangeInclusive<usize>>,
) {
    for statement in body {
        match statement {
            Stmt::ClassDef(class) if class.name.as_str() == "_Tickets" => {
                collect_signatures(&class.body, "tickets.", signatures);
            }
            Stmt::FunctionDef(function) if !function.name.as_str().starts_with('_') => {
                let name = format!("{prefix}{}", function.name.as_str());
                let params = &function.parameters;
                assert!(
                    params.args.is_empty() && params.kwonlyargs.is_empty(),
                    "{name}"
                );
                assert!(params.vararg.is_none() && params.kwarg.is_none(), "{name}");
                assert!(!function.is_async && function.returns.is_some(), "{name}");
                let mut args = &params.posonlyargs[..];
                if !prefix.is_empty() {
                    let (receiver, rest) = args.split_first().expect("missing self");
                    assert_eq!(receiver.parameter.name.as_str(), "self", "{name}");
                    args = rest;
                }
                assert!(
                    args.iter().all(|arg| arg.parameter.annotation.is_some()),
                    "{name}"
                );
                let required = args.iter().filter(|arg| arg.default.is_none()).count();
                assert!(
                    signatures
                        .insert(name.clone(), required..=args.len())
                        .is_none(),
                    "duplicate {name}"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn public_stub_signatures_match_interactive_calls() {
    let stub = ruff_python_parser::parse_module(include_str!("../../../../docs/garcon_script.pyi"))
        .unwrap();
    let mut signatures = BTreeMap::new();
    collect_signatures(&stub.syntax().body, "", &mut signatures);
    let expected = ScriptFunction::all()
        .map(|function| {
            assert_eq!(
                ScriptFunction::from_qualified_name(function.qualified_name()),
                Some(function)
            );
            (
                function.qualified_name().to_owned(),
                function.argument_count(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(signatures, expected);
    for name in [
        "tickets.comment_edit",
        "tickets.comment_delete",
        "tickets.unknown",
        "edit_comment",
    ] {
        assert_eq!(ScriptFunction::from_qualified_name(name), None, "{name}");
    }
}
