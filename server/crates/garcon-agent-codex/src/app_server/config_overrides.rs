use garcon_js::{array_index, json::as_number, number_to_string};
use serde_json::{Map, Value};

// Both walks recurse once per nested object or array. No Codex setting nests
// more than a few levels; the bound keeps a hostile value that the JSON
// limit (3,072 levels) still admits from exhausting a small stack.
const MAX_CONFIG_OVERRIDE_DEPTH: usize = 128;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct CodexConfigOverrideError(String);

pub fn append_codex_config_args(
    args: &mut Vec<String>,
    config: Option<&Value>,
) -> Result<(), CodexConfigOverrideError> {
    let Some(config) = config else {
        return Ok(());
    };
    let mut overrides = Vec::new();
    flatten_codex_config_overrides(config, "", &mut overrides, 0)?;
    for entry in overrides {
        args.push("--config".into());
        args.push(entry);
    }
    Ok(())
}

fn flatten_codex_config_overrides(
    value: &Value,
    prefix: &str,
    overrides: &mut Vec<String>,
    depth: usize,
) -> Result<(), CodexConfigOverrideError> {
    check_depth(depth, prefix)?;
    if prefix == "model_providers" || !value.is_object() {
        if prefix.is_empty() {
            return Err(CodexConfigOverrideError(
                "Codex config overrides must be a plain object".into(),
            ));
        }
        overrides.push(format!("{prefix}={}", to_toml_value(value, prefix, depth)?));
        return Ok(());
    }
    if let Some(entries) = value.as_object() {
        if entries.is_empty() && !prefix.is_empty() {
            overrides.push(format!("{prefix}={{}}"));
        }
        for (key, child) in ordered_entries(entries) {
            if key.is_empty() {
                return Err(CodexConfigOverrideError(
                    "Codex config override keys must be non-empty strings".into(),
                ));
            }
            let path = if prefix.is_empty() {
                key.to_owned()
            } else {
                format!("{prefix}.{key}")
            };
            if child.is_object() {
                flatten_codex_config_overrides(child, &path, overrides, depth + 1)?;
            } else {
                overrides.push(format!(
                    "{path}={}",
                    to_toml_value(child, &path, depth + 1)?
                ));
            }
        }
    }
    Ok(())
}

fn to_toml_value(
    value: &Value,
    path: &str,
    depth: usize,
) -> Result<String, CodexConfigOverrideError> {
    if value.is_array() || value.is_object() {
        check_depth(depth, path)?;
    }
    Ok(match value {
        Value::String(value) => quote(value),
        Value::Number(_) => {
            let number = as_number(value)
                .filter(|number| number.is_finite())
                .ok_or_else(|| {
                    CodexConfigOverrideError(format!(
                        "Codex config override at {path} must be a finite number"
                    ))
                })?;
            number_to_string(number)
        }
        Value::Bool(value) => value.to_string(),
        Value::Array(items) => {
            let values = items
                .iter()
                .enumerate()
                .map(|(index, item)| to_toml_value(item, &format!("{path}[{index}]"), depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            format!("[{}]", values.join(", "))
        }
        Value::Object(entries) => {
            let values = ordered_entries(entries)
                .into_iter()
                .map(|(key, child)| {
                    Ok(format!(
                        "{} = {}",
                        format_toml_key(key),
                        to_toml_value(child, &format!("{path}.{key}"), depth + 1)?
                    ))
                })
                .collect::<Result<Vec<_>, _>>()?;
            format!("{{{}}}", values.join(", "))
        }
        Value::Null => {
            return Err(CodexConfigOverrideError(format!(
                "Unsupported Codex config override value at {path}: object"
            )));
        }
    })
}

fn check_depth(depth: usize, path: &str) -> Result<(), CodexConfigOverrideError> {
    if depth > MAX_CONFIG_OVERRIDE_DEPTH {
        return Err(CodexConfigOverrideError(format!(
            "Codex config override at {path} nests more than {MAX_CONFIG_OVERRIDE_DEPTH} levels"
        )));
    }
    Ok(())
}

fn ordered_entries(entries: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by_key(|(key, _)| array_index(key).unwrap_or(u64::MAX));
    entries
}

fn format_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        key.to_owned()
    } else {
        quote(key)
    }
}

fn quote(value: &str) -> String {
    // INFALLIBLE: JSON serialization of a Rust string cannot fail.
    serde_json::to_string(value).expect("serialize a config string")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MIB: usize = 1024 * 1024;
    // The JSON boundary admits 3,072 levels.
    const JSON_LIMIT: usize = 3_072;

    fn nested_arrays(depth: usize) -> Value {
        (1..depth).fold(json!([1]), |value, _| json!([value]))
    }

    fn nested_objects(depth: usize) -> Value {
        (1..depth).fold(json!(1), |value, _| json!({ "a": value }))
    }

    // Builds and drops the deep value on a large stack, since a deep
    // serde_json value drops recursively; only the walk runs on `stack`.
    fn args_on(
        stack: usize,
        config: impl FnOnce() -> Value + Send + 'static,
    ) -> Result<Vec<String>, String> {
        std::thread::Builder::new()
            .stack_size(64 * MIB)
            .spawn(move || {
                let config = config();
                std::thread::scope(|scope| {
                    std::thread::Builder::new()
                        .stack_size(stack)
                        .spawn_scoped(scope, || {
                            let mut args = Vec::new();
                            append_codex_config_args(&mut args, Some(&config))
                                .map(|()| args)
                                .map_err(|error| error.to_string())
                        })
                        .unwrap()
                        .join()
                        .unwrap()
                })
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn overrides_at_the_depth_bound_flatten_and_deeper_ones_are_refused_on_small_stacks() {
        for stack in [8 * MIB, 2 * MIB, MIB] {
            let within = |value| json!({ "tools": value });
            assert!(
                args_on(stack, move || within(nested_arrays(
                    MAX_CONFIG_OVERRIDE_DEPTH
                )))
                .is_ok()
            );
            assert!(args_on(stack, || nested_objects(MAX_CONFIG_OVERRIDE_DEPTH + 1)).is_ok());
            let arrays = args_on(stack, move || within(nested_arrays(JSON_LIMIT))).unwrap_err();
            let objects = args_on(stack, || nested_objects(JSON_LIMIT)).unwrap_err();
            for (error, path) in [(arrays, "tools"), (objects, "a.a")] {
                assert!(
                    error.starts_with(&format!("Codex config override at {path}"))
                        && error.ends_with("nests more than 128 levels"),
                    "{error}"
                );
            }
        }
    }
}
