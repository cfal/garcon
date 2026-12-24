use garcon_agents_common::shared::tool_use_helpers::first_present;
pub(crate) use garcon_agents_common::shared::tool_use_helpers::{
    as_number as number, canonicalize_tool_name as canonicalize,
};
use serde_json::{Map, Value};

pub(crate) fn first_value<'a>(object: &'a Map<String, Value>, keys: &[&str]) -> &'a Value {
    first_present(keys.iter().map(|key| object.get(*key)))
}

pub(crate) fn string(object: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    first_value(object, keys).as_str().map(str::to_owned)
}
