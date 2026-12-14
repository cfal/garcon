pub const WORKFLOW_SIGNAL_NAME_MAX_BYTES: usize = 64;
pub const WORKFLOW_SIGNAL_KEY_MAX_BYTES: usize = 256;
pub const WORKFLOW_SIGNAL_PAYLOAD_MAX_BYTES: usize = 16 * 1024;
pub const WORKFLOW_SIGNALS_PER_MESSAGE_MAX: usize = 64;

#[derive(Default)]
pub(crate) struct CodeFence(Option<(u8, usize)>);

impl CodeFence {
    pub(crate) fn accept(&mut self, line: &str) -> bool {
        let indent = line.bytes().take_while(|&byte| byte == b' ').count();
        let rest = &line[indent..];
        let Some(marker @ (b'`' | b'~')) = rest.bytes().next() else {
            return self.0.is_some();
        };
        let run = rest.bytes().take_while(|&byte| byte == marker).count();
        if indent > 3 || run < 3 {
            return self.0.is_some();
        }
        let info = &rest[run..];
        self.0 = match self.0 {
            Some((opened, length))
                if marker == opened && run >= length && info.trim().is_empty() =>
            {
                None
            }
            Some(fence) => Some(fence),
            None if marker == b'`' && info.contains('`') => None,
            None => Some((marker, run)),
        };
        true
    }
}

pub fn is_signal_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= WORKFLOW_SIGNAL_NAME_MAX_BYTES
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

pub fn is_item_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= WORKFLOW_SIGNAL_KEY_MAX_BYTES
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_identifiers_are_bounded_lowercase_names() {
        assert!(is_signal_name("item_2"));
        assert!(is_signal_name(&"a".repeat(WORKFLOW_SIGNAL_NAME_MAX_BYTES)));
        assert!(!is_signal_name(
            &"a".repeat(WORKFLOW_SIGNAL_NAME_MAX_BYTES + 1)
        ));
        for name in ["", "2items", "_private", "Item", "name-x", "a b"] {
            assert!(!is_signal_name(name));
        }
    }

    #[test]
    fn item_keys_are_bounded_by_encoded_bytes_and_preserve_interior_spaces() {
        let key = "é".repeat(WORKFLOW_SIGNAL_KEY_MAX_BYTES / 2);
        assert!(is_item_key(&key));
        assert!(!is_item_key(&format!("{key}x")));
        assert!(is_item_key("part one"));
        for key in ["", " a", "a ", "a\nb", "a\0b"] {
            assert!(!is_item_key(key));
        }
    }

    #[test]
    fn only_a_matching_fence_reopens_script_intake() {
        let mut fence = CodeFence::default();
        for line in [
            "````python",
            "~~~",
            "```",
            "```` trailing",
            "<garcon-script>",
            "````",
        ] {
            assert!(fence.accept(line));
        }
        assert!(!fence.accept("<garcon-script>"));
    }
}
