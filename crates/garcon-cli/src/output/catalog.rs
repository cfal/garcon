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

fn automatic_label(entry: &Value) -> String {
    let list = |value: &Value| {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let filter = &entry["tagFilter"];
    let tags = list(&filter["tags"])
        .iter()
        .map(|tag| format!("tag:{tag}"))
        .collect::<Vec<_>>()
        .join(if filter["mode"] == "all" { " + " } else { ", " });
    [
        scope_places(&entry["scope"]),
        list(&entry["agentIds"]).join(", "),
        tags,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("; ")
}

fn scope_places(scope: &Value) -> String {
    if scope["type"] == "global" {
        return "all projects".into();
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
        "prompts" | "scripts" => {
            let scripts = resource == "scripts";
            let headers = if scripts {
                headings(&["ALIAS", "AUTOMATIC", "GROUPS", "TITLE", "ABOUT"])
            } else {
                headings(&["ALIAS", "AUTOMATIC", "TITLE", "ABOUT"])
            };
            (
                headers,
                rows(payload, resource, |entry| {
                    let mut row = vec![
                        entry["alias"]
                            .as_str()
                            .unwrap_or_else(|| field(entry, "id"))
                            .to_owned(),
                        if entry["automatic"] == true {
                            automatic_label(entry)
                        } else {
                            "-".into()
                        },
                    ];
                    if scripts {
                        row.push(
                            entry["groups"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .filter(|group| *group != "default")
                                .collect::<Vec<_>>()
                                .join(" "),
                        );
                    }
                    row.push(field(entry, "title").into());
                    row.push(if entry["error"].is_null() {
                        field(entry, "about").into()
                    } else {
                        "unavailable".into()
                    });
                    row
                }),
            )
        }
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
    fn a_preamble_whose_script_no_longer_works_is_listed_as_unavailable() {
        let payload = json!({"revision": 1, "prompts": [
            {"id":"a","title":"Old team","error":"Line 3: Unsupported call removed_call"},
            {"id":"b","title":"Text","automatic":true,"scope":{"type":"global"}},
            {"id":"c","title":"Broken","error":"Missing file"}
        ]});
        let table = format_catalog_query_result("prompts", &payload, false).unwrap();
        let row = |title: &str| table.lines().find(|line| line.contains(title)).unwrap();
        assert!(row("Old team").contains("unavailable"), "{table}");
        assert!(row("Broken").contains("unavailable"), "{table}");
        assert!(row("Text").contains("all projects"), "{table}");
    }

    #[test]
    fn automatic_names_places_agents_and_tags() {
        let entry = json!({
            "scope":{"type":"project-paths","rules":[
                {"projectPath":"/work/site","includeNested":true},{"projectPath":"/work/docs"}]},
            "agentIds":["claude","codex"],"tagFilter":{"mode":"all","tags":["draft","web"]},
        });
        assert_eq!(
            automatic_label(&entry),
            "/work/site/**, /work/docs; claude, codex; tag:draft + tag:web"
        );
    }
}
