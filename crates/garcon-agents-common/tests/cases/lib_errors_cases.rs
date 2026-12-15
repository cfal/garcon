use garcon_agents_common::errors::{error_message, has_node_error_code};
use garcon_base::errors::ErrorInput;
use serde_json::json;

#[test]
fn renders_json_error_inputs() {
    assert_eq!(error_message(ErrorInput::Undefined), "undefined");
    for (value, expected) in [
        (json!(null), "null"),
        (json!(5), "5"),
        (json!(0.5), "0.5"),
        (json!(0), "0"),
        (json!(1e+21), "1e+21"),
        (json!(true), "true"),
        (json!(false), "false"),
        (json!("text"), "text"),
        (json!([]), ""),
        (json!([1, null, 2]), "1,,2"),
        (json!(["a", ["b", ["c"]]]), "a,b,c"),
        (json!([{}]), "[object Object]"),
        (json!({}), "[object Object]"),
        (json!({"message": "x"}), "[object Object]"),
        (json!({"a": {"b": 1}}), "[object Object]"),
        (json!({"b": 1}), "[object Object]"),
        (json!("Ḱ"), "Ḱ"),
        (json!("日本😀"), "日本😀"),
        (json!("__proto__"), "__proto__"),
        (json!("constructor"), "constructor"),
        (json!("\u{a0}"), "\u{a0}"),
        (json!({"message": "K"}), "[object Object]"),
        (json!({"message": "日本", "name": "😀"}), "[object Object]"),
    ] {
        assert_eq!(
            error_message(ErrorInput::Json(&value)),
            expected,
            "{value:?}"
        );
    }
}

#[test]
fn matches_only_exact_string_error_codes() {
    assert!(!has_node_error_code(ErrorInput::Undefined, "ENOENT"));
    for (value, code, expected) in [
        (json!({"code": "ENOENT"}), "ENOENT", true),
        (json!({"code": "ENOENT"}), "enonent", false),
        (json!({"code": "EACCES"}), "ENOENT", false),
        (json!({"code": null}), "ENOENT", false),
        (json!({"code": 1}), "ENOENT", false),
        (json!({"code": true}), "ENOENT", false),
        (json!({}), "ENOENT", false),
        (json!(null), "ENOENT", false),
        (json!("ENOENT"), "ENOENT", false),
        (json!(5), "5", false),
        (json!(true), "true", false),
        (json!(["ENOENT"]), "ENOENT", false),
        (json!({"code": "ENOENT"}), "", false),
        (json!({"code": "ENOENT"}), "__proto__", false),
        (json!({"code": "__proto__"}), "__proto__", true),
        (json!({"code": "constructor"}), "constructor", true),
        (json!({"code": "toString"}), "toString", true),
        (json!({"code": "hasOwnProperty"}), "hasOwnProperty", true),
        (json!({"code": "ENOENT", "name": "Error"}), "ENOENT", true),
        (json!({"Code": "ENOENT"}), "ENOENT", false),
        (json!({"code": "enoent"}), "ENOENT", false),
        (json!({"code": "K"}), "K", true),
        (json!({"code": "K"}), "K", false),
        (json!({"code": "ENOENT"}), "ENOENT\u{a0}", false),
        (json!({"code": "hasOwnProperty"}), "toString", false),
        (json!({"__proto__": {"code": "ENOENT"}}), "ENOENT", false),
        (json!({"code": "ENOENT", "__proto__": null}), "ENOENT", true),
        (json!({"code": "ENOENT", "toString": "x"}), "ENOENT", true),
        (json!({"code": null}), "null", false),
        (json!({"code": 1}), "1", false),
    ] {
        assert_eq!(
            has_node_error_code(ErrorInput::Json(&value), code),
            expected,
            "{value:?}"
        );
    }
}
