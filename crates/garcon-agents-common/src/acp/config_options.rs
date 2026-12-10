use serde_json::Value;

pub fn find_config_option<'a>(options: &'a Value, id: &str) -> Option<&'a Value> {
    options
        .as_array()?
        .iter()
        .find(|option| option.get("id").and_then(Value::as_str) == Some(id))
}

pub fn config_option_value(option: &Value) -> Option<&str> {
    option.get("currentValue").and_then(Value::as_str)
}

pub fn config_option_choices(option: &Value) -> Vec<&str> {
    choices(option)
        .flat_map(|choice| match choice.get("value") {
            Some(_) => vec![choice],
            None => choices(choice).collect(),
        })
        .filter_map(|choice| choice.get("value").and_then(Value::as_str))
        .collect()
}

fn choices(value: &Value) -> impl Iterator<Item = &Value> {
    value
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_options_values_and_grouped_choices() {
        let options = json!([
            {"id": "mode", "currentValue": "plan", "options": [{"value": "default"}, {"value": "plan"}]},
            {"id": "model", "currentValue": "a", "options": [
                {"group": "g", "options": [{"value": "a"}, {"value": "b"}]},
                {"value": "c"},
            ]},
        ]);
        let mode = find_config_option(&options, "mode").unwrap();
        assert_eq!(config_option_value(mode), Some("plan"));
        assert_eq!(config_option_choices(mode), ["default", "plan"]);
        let model = find_config_option(&options, "model").unwrap();
        assert_eq!(config_option_choices(model), ["a", "b", "c"]);
        assert_eq!(find_config_option(&options, "missing"), None);
        assert_eq!(find_config_option(&json!(false), "mode"), None);
        assert_eq!(
            config_option_choices(&json!({"id": "x"})),
            Vec::<&str>::new()
        );
    }
}
