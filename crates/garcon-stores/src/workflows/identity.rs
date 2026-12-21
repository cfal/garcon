use garcon_contract::workflows::identity::escape;
pub use garcon_contract::workflows::identity::operation_id;

pub fn occurrence_id(producer_operation_id: &str, signal_id: &str, item_key: &str) -> String {
    format!(
        "{producer_operation_id}/signal/{}/{}",
        escape(signal_id),
        escape(item_key)
    )
}

pub fn checkpoint_id(operation_id: &str, attempt: u32) -> String {
    format!("{operation_id}{CHECKPOINT_SEPARATOR}{attempt}")
}

pub fn checkpoint_source(checkpoint_id: &str) -> Option<(&str, u32)> {
    let (operation_id, attempt) = checkpoint_id.rsplit_once(CHECKPOINT_SEPARATOR)?;
    let canonical = !operation_id.is_empty()
        && !attempt.is_empty()
        && !attempt.starts_with('0')
        && attempt.bytes().all(|byte| byte.is_ascii_digit());
    let attempt = canonical.then(|| attempt.parse().ok()).flatten()?;
    Some((operation_id, attempt))
}

const CHECKPOINT_SEPARATOR: &str = "/checkpoint/";

pub(crate) fn branch_key(branch_path: &[String]) -> String {
    serde_json::json!(branch_path).to_string()
}
