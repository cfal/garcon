//! Ports `server/legacy/server/controller/settings/order-helpers.ts`.

use std::collections::HashSet;

use garcon_js::trim;
use serde_json::Value;

pub(super) fn dedup<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.map(trim)
        .filter(|id| !id.is_empty() && seen.insert(*id))
        .map(str::to_owned)
        .collect()
}

pub(super) fn validate_window_reorder(
    old_order: &Value,
    new_order: &Value,
) -> Result<(Vec<String>, Vec<String>), &'static str> {
    fn ids(order: &Value) -> Vec<String> {
        dedup(
            order
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
    }
    let old_order = ids(old_order);
    let new_order = ids(new_order);
    if old_order.is_empty() {
        return Err("oldOrder must not be empty");
    }
    if old_order.len() != new_order.len() {
        return Err("oldOrder and newOrder must have the same length");
    }
    let old_ids: HashSet<_> = old_order.iter().collect();
    if new_order.iter().any(|id| !old_ids.contains(id)) {
        return Err("oldOrder and newOrder must contain the same IDs");
    }
    Ok((old_order, new_order))
}

pub(super) fn apply_window_reorder(
    full: &[String],
    old_order: &[String],
    new_order: Vec<String>,
) -> Option<Vec<String>> {
    if old_order.is_empty() {
        return None;
    }
    let start = full
        .windows(old_order.len())
        .position(|window| window == old_order)?;
    let mut ordered = full[..start].to_vec();
    ordered.extend(new_order);
    ordered.extend_from_slice(&full[start + old_order.len()..]);
    Some(ordered)
}
