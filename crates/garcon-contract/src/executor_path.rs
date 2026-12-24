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
    fn executor_path_helpers_keep_their_behaviour_for_every_input_class() {
        let rows: &[(&str, bool, &str, &str, &str)] = &[
            ("", false, ".", "", ""),
            ("relative", false, ".", "relative", "relative"),
            ("./relative", false, ".", "./relative", ".\\relative"),
            ("/", true, "/", "/", "\\"),
            (
                "/worker/project",
                true,
                "/worker",
                "/worker/project",
                "\\worker\\project",
            ),
            (
                "/worker/project/",
                false,
                "/worker",
                "/worker/project/",
                "\\worker\\project\\",
            ),
            (
                "/worker//project",
                false,
                "/worker/",
                "/worker//project",
                "\\worker\\\\project",
            ),
            (
                "/worker/./project",
                false,
                "/worker/.",
                "/worker/./project",
                "\\worker\\.\\project",
            ),
            (
                "/worker/../project",
                false,
                "/worker/..",
                "/worker/../project",
                "\\worker\\..\\project",
            ),
            (
                "/worker/literal\\name/file",
                true,
                "/worker/literal\\name",
                "/worker/literal/name/file",
                "\\worker\\literal\\name\\file",
            ),
            (
                "/worker/caf\u{e9}",
                true,
                "/worker",
                "/worker/caf\u{e9}",
                "\\worker\\caf\u{e9}",
            ),
            (
                "/home/project with space",
                true,
                "/home",
                "/home/project with space",
                "\\home\\project with space",
            ),
            ("/worker/\0", false, "/worker", "/worker/\0", "\\worker\\\0"),
            (
                "/worker/\u{fffd}",
                true,
                "/worker",
                "/worker/\u{fffd}",
                "\\worker\\\u{fffd}",
            ),
            (" /worker", false, " ", " /worker", " \\worker"),
            (
                "//host/share/",
                true,
                "//host/share/",
                "//host/share/",
                "\\\\host\\share\\",
            ),
            (
                "//host/share/project",
                true,
                "//host/share/",
                "//host/share/project",
                "\\\\host\\share\\project",
            ),
            ("//host", false, "/", "//host", "\\\\host"),
            (
                "//host/../project",
                false,
                "//host/../",
                "//host/../project",
                "\\\\host\\..\\project",
            ),
            (
                "\\\\host\\share",
                false,
                ".",
                "//host/share",
                "\\\\host\\share",
            ),
            (
                "\\\\host\\share\\project",
                false,
                ".",
                "//host/share/project",
                "\\\\host\\share\\project",
            ),
            ("\\\\host", false, ".", "//host", "\\\\host"),
            ("C:/", true, "C:/", "C:/", "C:\\"),
            (
                "C:/worker/project",
                true,
                "C:/worker",
                "C:/worker/project",
                "C:\\worker\\project",
            ),
            ("c:/worker", true, "c:/", "c:/worker", "c:\\worker"),
            ("C:/worker/", false, "C:/", "C:/worker/", "C:\\worker\\"),
            ("C:\\", false, ".", "C:/", "C:\\"),
            (
                "C:\\worker\\project",
                false,
                ".",
                "C:/worker/project",
                "C:\\worker\\project",
            ),
            (
                "C:/worker\\project",
                false,
                "C:/worker",
                "C:/worker/project",
                "C:\\worker\\project",
            ),
            ("C:", false, ".", "C:", "C:"),
            ("C:relative", false, ".", "C:relative", "C:relative"),
            (
                "\u{e9}:/worker",
                false,
                "\u{e9}:",
                "\u{e9}:/worker",
                "\u{e9}:\\worker",
            ),
        ];
        for &(input, canonical, parent, executor_form, native_form) in rows {
            let units: Vec<u16> = input.encode_utf16().collect();
            assert_eq!(is_canonical_executor_path(input), canonical, "{input:?}");
            assert_eq!(
                is_canonical_executor_path_utf16(&units),
                canonical,
                "{input:?}"
            );
            assert_eq!(parent_executor_path(input), parent, "{input:?}");
            assert_eq!(
                to_executor_path(input, Some("\\")),
                executor_form,
                "{input:?}"
            );
            assert_eq!(to_native_path(input, Some("\\")), native_form, "{input:?}");
            assert_eq!(to_executor_path(input, Some("/")), input, "{input:?}");
            assert_eq!(to_native_path(input, Some("/")), input, "{input:?}");
            assert_eq!(
                to_executor_path(input, None),
                to_executor_path(input, Some(MAIN_SEPARATOR_STR)),
                "{input:?}"
            );
            assert_eq!(
                to_native_path(input, None),
                to_native_path(input, Some(MAIN_SEPARATOR_STR)),
                "{input:?}"
            );
        }
    }

    #[test]
    fn converts_windows_separators_or_leaves_a_posix_backslash_literal() {
        assert_eq!(to_executor_path(r"C:\dir\file", Some("\\")), "C:/dir/file");
        assert_eq!(to_native_path("C:/dir/file", Some("\\")), r"C:\dir\file");
        assert_eq!(to_executor_path(r"/dir/a\b", Some("/")), r"/dir/a\b");
        assert_eq!(to_native_path(r"/dir/a\b", Some("/")), r"/dir/a\b");
    }

    #[test]
    fn portable_path_conversion_preserves_roots_spaces_unicode_and_posix_backslashes() {
        for native in [
            r"C:\",
            r"C:\Projects\with space",
            r"\\server\share\project",
            "D:\\Projects\\\u{03bb}",
        ] {
            let portable = to_executor_path(native, Some("\\"));
            assert_eq!(to_native_path(&portable, Some("\\")), native);
            assert_eq!(to_native_path(&portable, Some("/")), portable);
        }
        for native in [
            "/",
            "/home/project with space",
            "/home/\u{03bb}",
            r"/home/literal\name",
        ] {
            assert_eq!(to_executor_path(native, Some("/")), native);
            assert_eq!(to_native_path(native, Some("/")), native);
        }
        assert_eq!(
            to_executor_path(r"\\server\share\", Some("\\")),
            "//server/share/"
        );
        assert!(is_within_executor_path("C:/", "C:/project"));
        assert!(!is_within_executor_path(
            "//server/share",
            "//server/shared/project"
        ));
    }

    #[test]
    fn validates_canonical_paths_and_preserves_their_flavor() {
        for (path, parent) in [
            ("/", "/"),
            ("/worker/project", "/worker"),
            ("C:/", "C:/"),
            ("C:/worker/project", "C:/worker"),
            ("//host/share/", "//host/share/"),
            ("//host/share/project", "//host/share/"),
            ("/worker/caf\u{e9}", "/worker"),
            ("/worker/literal\\name/file", "/worker/literal\\name"),
        ] {
            assert!(is_canonical_executor_path(path), "{path}");
            assert_eq!(parent_executor_path(path), parent);
        }
        for path in [
            "relative",
            "/worker/../project",
            "/worker/./project",
            "/worker//project",
            "/worker/project/",
            "C:/worker\\project",
            "C:/worker/",
            "//host",
            "//host/../project",
            "/worker/\0",
        ] {
            assert!(!is_canonical_executor_path(path), "{path}");
        }
        let mut unpaired: Vec<_> = "/worker/".encode_utf16().collect();
        unpaired.push(0xd800);
        assert!(!is_canonical_executor_path_utf16(&unpaired));
        assert!(is_canonical_executor_path("/worker/\u{fffd}"));
    }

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
