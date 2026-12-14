use std::fmt::Write;

pub fn operation_id(run_id: &str, branch_path: &[String], sequence: u32) -> String {
    let mut id = format!("run/{}/", escape(run_id));
    append_operation(&mut id, branch_path, sequence);
    id
}

pub fn local_id(branch_path: &[String], sequence: u32) -> String {
    let mut id = String::new();
    append_operation(&mut id, branch_path, sequence);
    id
}

fn append_operation(id: &mut String, branch_path: &[String], sequence: u32) {
    for segment in branch_path {
        id.push_str(segment);
        id.push('/');
    }
    let _ = write!(id, "{sequence}");
}

pub fn escape(text: &str) -> String {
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

#[test]
fn operation_paths_preserve_encoded_branch_segments() {
    let branch = ["1:review%2Fnotes".to_owned(), "2:done:ok".to_owned()];
    assert_eq!(local_id(&[], 1), "1");
    assert_eq!(escape("a-Z_9.~"), "a-Z_9.~");
    assert_eq!(
        operation_id("café/2%", &branch, 3),
        "run/caf%C3%A9%2F2%25/1:review%2Fnotes/2:done:ok/3"
    );
}
