use std::borrow::Cow;
use std::path::MAIN_SEPARATOR_STR;

use garcon_js::path::{posix, win32};

pub type ExecutorPath = String;

pub fn is_within_executor_path(root: &str, candidate: &str) -> bool {
    if candidate == root {
        return true;
    }
    let below_root = if root.ends_with('/') {
        root.to_owned()
    } else {
        format!("{root}/")
    };
    candidate.starts_with(&below_root)
}

fn windows_path(value: &str) -> bool {
    value.starts_with("//")
        || matches!(value.as_bytes(), [letter, b':', b'/', ..] if letter.is_ascii_alphabetic())
}

pub fn is_canonical_executor_path(value: &str) -> bool {
    if value.contains('\0')
        || value
            .split('/')
            .any(|segment| matches!(segment, "." | ".."))
    {
        return false;
    }
    if windows_path(value) {
        !value.contains('\\')
            && win32::is_absolute(value)
            && (!value.ends_with('/') || win32::parse_root(value) == value)
            && win32::normalize(value).replace('\\', "/") == value
    } else {
        posix::is_absolute(value)
            && (!value.ends_with('/') || value == "/")
            && posix::normalize(value) == value
    }
}

pub fn is_canonical_executor_path_utf16(value: &[u16]) -> bool {
    String::from_utf16(value).is_ok_and(|value| is_canonical_executor_path(&value))
}

pub fn parent_executor_path(value: &str) -> String {
    if windows_path(value) {
        win32::dirname(value).replace('\\', "/")
    } else {
        posix::dirname(value)
    }
}

pub fn to_executor_path(native_path: &str, separator: Option<&str>) -> ExecutorPath {
    if separator.unwrap_or(MAIN_SEPARATOR_STR) == "\\" {
        native_path.replace('\\', "/")
    } else {
        native_path.into()
    }
}

pub fn to_native_path<'a>(executor_path: &'a str, separator: Option<&str>) -> Cow<'a, str> {
    if separator.unwrap_or(MAIN_SEPARATOR_STR) == "\\" {
        Cow::Owned(executor_path.replace('/', "\\"))
    } else {
        Cow::Borrowed(executor_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_root_and_what_lies_below_it() {
        assert!(is_within_executor_path("/work", "/work"));
        assert!(is_within_executor_path("/work", "/work/src/a.ts"));
        assert!(is_within_executor_path("/work/", "/work/src"));
        assert!(is_within_executor_path("/", "/work/src"));
    }

    #[test]
    fn rejects_a_sibling_or_a_longer_root() {
        assert!(!is_within_executor_path("/work", "/worker"));
        assert!(!is_within_executor_path("/work", "/other/work"));
        assert!(!is_within_executor_path("/work/src", "/work"));
        assert!(is_within_executor_path("/work", "/work/src\\a"));
        assert!(!is_within_executor_path("/work", "/work\\src"));
    }
}
