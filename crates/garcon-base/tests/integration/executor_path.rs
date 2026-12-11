use garcon_base::executor_path::{to_executor_path, to_native_path};
use garcon_cases::{CaseError, replay, text};
use serde_json::{Value, json};

#[test]
fn executor_path_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/server-common/executor-path"
        ),
        |function, args| {
            let path =
                text(function, args.first())?.ok_or_else(|| CaseError::unhandled(function))?;
            let separator = args.get(1).and_then(Value::as_str);
            match function {
                "toExecutorPath" => Ok(json!(to_executor_path(path, separator))),
                "toNativePath" => Ok(json!(to_native_path(path, separator))),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.with_wildcards, 0);
    assert_eq!(stats.passed, stats.total);
}

const INPUT_CLASSES: &[&str] = &[
    "",
    "relative",
    "./relative",
    "/",
    "/worker/project",
    "/worker/project/",
    "/worker//project",
    "/worker/./project",
    "/worker/../project",
    "/worker/literal\\name/file",
    "/worker/caf\u{e9}",
    "/home/project with space",
    "/worker/\0",
    "/worker/\u{fffd}",
    " /worker",
    "//host/share/",
    "//host/share/project",
    "//host",
    "//host/../project",
    "\\\\host\\share",
    "\\\\host\\share\\project",
    "\\\\host",
    "C:/",
    "C:/worker/project",
    "c:/worker",
    "C:/worker/",
    "C:\\",
    "C:\\worker\\project",
    "C:/worker\\project",
    "C:",
    "C:relative",
    "\u{e9}:/worker",
];

#[test]
fn contract_copies_match_base_for_every_input_class() {
    use garcon_base::portable_path;
    use garcon_contract::executor_path as contract;
    for &input in INPUT_CLASSES {
        let units: Vec<u16> = input.encode_utf16().collect();
        assert_eq!(
            contract::is_canonical_executor_path(input),
            portable_path::is_canonical_executor_path(input),
            "{input:?}"
        );
        assert_eq!(
            contract::is_canonical_executor_path_utf16(&units),
            portable_path::is_canonical_executor_path_utf16(&units),
            "{input:?}"
        );
        assert_eq!(
            contract::parent_executor_path(input),
            portable_path::parent_executor_path(input),
            "{input:?}"
        );
        for separator in [Some("\\"), Some("/"), None] {
            assert_eq!(
                contract::to_executor_path(input, separator),
                to_executor_path(input, separator),
                "{input:?} {separator:?}"
            );
            assert_eq!(
                contract::to_native_path(input, separator),
                to_native_path(input, separator),
                "{input:?} {separator:?}"
            );
        }
        eprintln!(
            "TABLE ({input:?}, {}, {:?}, {:?}, {:?}),",
            portable_path::is_canonical_executor_path(input),
            portable_path::parent_executor_path(input),
            to_executor_path(input, Some("\\")),
            to_native_path(input, Some("\\")),
        );
    }
    let mut unpaired: Vec<u16> = "/worker/".encode_utf16().collect();
    unpaired.push(0xd800);
    assert_eq!(
        contract::is_canonical_executor_path_utf16(&unpaired),
        portable_path::is_canonical_executor_path_utf16(&unpaired)
    );
}
