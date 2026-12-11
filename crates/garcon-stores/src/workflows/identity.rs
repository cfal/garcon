use std::fmt::Write;

pub fn operation_id(run_id: &str, branch_path: &[String], sequence: u32) -> String {
    let mut id = format!("run/{}/", escape(run_id));
    for segment in branch_path {
        id.push_str(segment);
        id.push('/');
    }
    let _ = write!(id, "{sequence}");
    id
}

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

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            escaped.push(char::from(byte));
        } else {
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}
