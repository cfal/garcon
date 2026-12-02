use std::borrow::Cow;
use std::path::MAIN_SEPARATOR_STR;

use garcon_contract::executor_path::ExecutorPath;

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
    fn converts_windows_separators_or_leaves_a_posix_backslash_literal() {
        assert_eq!(to_executor_path(r"C:\dir\file", Some("\\")), "C:/dir/file");
        assert_eq!(to_native_path("C:/dir/file", Some("\\")), r"C:\dir\file");
        assert_eq!(to_executor_path(r"/dir/a\b", Some("/")), r"/dir/a\b");
        assert_eq!(to_native_path(r"/dir/a\b", Some("/")), r"/dir/a\b");
    }

    #[test]
    fn portable_path_conversion_preserves_roots_spaces_unicode_and_posix_backslashes() {
        use garcon_contract::executor_path::is_within_executor_path;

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
}
