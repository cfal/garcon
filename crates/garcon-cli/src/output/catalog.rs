use serde_json::Value;

use crate::output::text_table::format_text_table;

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn rows(value: &Value, key: &str, project: impl Fn(&Value) -> Vec<String>) -> Vec<Vec<String>> {
    value[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(project)
        .collect()
}

fn string_fields(value: &Value, fields: &[&str]) -> Vec<String> {
    fields
        .iter()
        .map(|key| field(value, key).to_owned())
        .collect()
}

fn preamble_scope_label(preamble: &Value) -> String {
    let scope = &preamble["scope"];
    if scope["type"] == "global" {
        return "global".into();
    }
    scope["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|rule| {
            format!(
                "{}{}",
                field(rule, "projectPath"),
                if rule["includeNested"] == true {
                    "/**"
                } else {
                    ""
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn format_catalog_query_result(
    resource: &str,
    payload: &Value,
    json: bool,
) -> Result<String, serde_json::Error> {
    if json {
        return serde_json::to_string_pretty(&garcon_js::json::Opaque::from(payload.clone()));
    }
    let headings = |names: &[&str]| {
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    let (headers, rows) = match resource {
        "agents" => (
            headings(&["AGENT", "LABEL", "DEFAULT SELECTION"]),
            rows(payload, "agents", |agent| {
                string_fields(agent, &["id", "label", "defaultModel"])
            }),
        ),
        "preambles" => (
            headings(&["ID", "TITLE", "ENABLED", "SCOPE"]),
            rows(payload, "preambles", |preamble| {
                vec![
                    field(preamble, "id").into(),
                    field(preamble, "title").into(),
                    if payload["textErrors"].get(field(preamble, "id")).is_some() {
                        "unavailable"
                    } else if payload["scriptErrors"].get(field(preamble, "id")).is_some() {
                        "outdated"
                    } else if preamble["enabled"] == true {
                        "yes"
                    } else {
                        "no"
                    }
                    .into(),
                    preamble_scope_label(preamble),
                ]
            }),
        ),
        "providers" => (
            headings(&["PROVIDER", "LABEL", "ENDPOINTS"]),
            rows(payload, "providers", |provider| {
                vec![
                    field(provider, "id").into(),
                    field(provider, "label").into(),
                    provider["endpoints"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                ]
            }),
        ),
        "endpoints" => (
            headings(&["PROVIDER", "ENDPOINT", "PROTOCOL", "DEFAULT MODEL"]),
            rows(payload, "endpoints", |endpoint| {
                string_fields(endpoint, &["providerId", "id", "protocol", "defaultModel"])
            }),
        ),
        "models" => (
            headings(&[
                &field(payload, "selectionLabel").to_uppercase(),
                "LABEL",
                "PROVIDER",
                "ENDPOINT",
                "DEFAULT",
            ]),
            rows(payload, "models", |model| {
                vec![
                    field(model, "value").into(),
                    field(model, "label").into(),
                    model["providerId"].as_str().unwrap_or("native").into(),
                    field(model, "endpointId").into(),
                    if model["isDefault"] == true {
                        "yes"
                    } else {
                        ""
                    }
                    .into(),
                ]
            }),
        ),
        "permissions" => (
            headings(&["PERMISSION", "DEFAULT"]),
            mode_rows(payload, "permissions", "defaultPermission"),
        ),
        "reasoning-efforts" => (
            headings(&["REASONING EFFORT", "DEFAULT"]),
            mode_rows(payload, "reasoningEfforts", "defaultReasoningEffort"),
        ),
        _ => return Ok(String::new()),
    };
    Ok(format_text_table(&headers, &rows))
}

fn mode_rows(value: &Value, modes: &str, default: &str) -> Vec<Vec<String>> {
    value[modes]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|mode| {
            vec![
                mode.into(),
                if value[default] == mode { "yes" } else { "" }.into(),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_preamble_whose_script_no_longer_works_is_listed_as_outdated() {
        let preamble = |id: &str, title: &str| json!({"id":id, "title":title, "enabled":true, "scope":{"type":"global"}});
        let payload = json!({
            "revision": 1,
            "preambles": [preamble("a", "Old team"), preamble("b", "Text"),preamble("c","Broken")],
            "textErrors":{"c":"Missing file"},
            "scriptErrors": {"a": "Line 3: Unsupported call removed_call"},
        });
        let table = format_catalog_query_result("preambles", &payload, false).unwrap();
        let row = |title: &str| table.lines().find(|line| line.contains(title)).unwrap();
        assert!(row("Old team").contains("outdated"), "{table}");
        assert!(row("Broken").contains("unavailable"), "{table}");
        assert!(row("Text").contains("yes"), "{table}");
    }
}
