use proptest::prelude::*;

use crate::path::{posix, win32};

fn segment() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["", ".", "..", "...", "a", "b", ".a", "a b"])
}

fn posix_path() -> impl Strategy<Value = String> {
    (
        any::<bool>(),
        prop::collection::vec(segment(), 0..6),
        any::<bool>(),
    )
        .prop_map(|(absolute, segments, trailing)| {
            let mut path = segments.join("/");
            if absolute {
                path.insert(0, '/');
            }
            if trailing {
                path.push('/');
            }
            path
        })
}

fn posix_absolute_path() -> impl Strategy<Value = String> {
    posix_path().prop_map(|path| format!("/{path}"))
}

fn win32_path() -> impl Strategy<Value = String> {
    let root = prop::sample::select(vec![
        "",
        "c:",
        "c:\\",
        "D:/",
        "\\",
        "/",
        "\\\\server\\share",
        "//server/share/",
        "\\\\server\\",
    ]);
    let separator = prop::sample::select(vec!["\\", "/", "\\\\"]);
    (
        root,
        prop::collection::vec((segment(), separator), 0..5),
        any::<bool>(),
    )
        .prop_map(|(root, segments, trailing)| {
            let mut path = root.to_owned();
            for (index, (segment, separator)) in segments.iter().enumerate() {
                if index > 0 {
                    path.push_str(separator);
                }
                path.push_str(segment);
            }
            if trailing {
                path.push('\\');
            }
            path
        })
}

fn win32_drive_path() -> impl Strategy<Value = String> {
    (
        prop::sample::select(vec!["c:\\", "d:\\"]),
        prop::collection::vec(segment(), 0..5),
    )
        .prop_map(|(drive, segments)| format!("{drive}{}", segments.join("\\")))
}

proptest! {
    #[test]
    fn posix_normalize_is_idempotent(path in posix_path()) {
        let normalized = posix::normalize(&path);
        prop_assert_eq!(posix::normalize(&normalized), normalized.clone(), "{:?}", path);
    }

    #[test]
    fn posix_resolve_returns_a_canonical_absolute_path(
        cwd in posix_absolute_path(),
        paths in prop::collection::vec(posix_path(), 0..3),
    ) {
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let resolved = posix::resolve(&cwd, &paths);
        prop_assert!(posix::is_absolute(&resolved), "{:?}", resolved);
        prop_assert_eq!(posix::normalize(&resolved), resolved.clone());
        prop_assert!(resolved == "/" || !resolved.ends_with('/'), "{:?}", resolved);
        prop_assert!(
            resolved[1..].split('/').all(|segment| !matches!(segment, "." | "..")),
            "{:?}",
            resolved
        );
    }

    #[test]
    fn posix_relative_leads_back_to_the_destination(
        cwd in posix_absolute_path(),
        from in posix_path(),
        to in posix_path(),
    ) {
        let relative = posix::relative(&cwd, &from, &to);
        prop_assert!(!posix::is_absolute(&relative), "{:?}", relative);
        prop_assert_eq!(
            posix::resolve(&cwd, &[from.as_str(), relative.as_str()]),
            posix::resolve(&cwd, &[to.as_str()]),
            "{:?} from {:?} to {:?}",
            relative,
            from,
            to
        );
    }

    #[test]
    fn posix_dirname_and_basename_join_back_to_the_path(
        cwd in posix_absolute_path(),
        path in posix_path(),
    ) {
        let resolved = posix::resolve(&cwd, &[path.as_str()]);
        prop_assume!(resolved != "/");
        let basename = posix::basename(&resolved);
        prop_assert!(!basename.is_empty() && !basename.contains('/'), "{:?}", resolved);
        let dirname = posix::dirname(&resolved);
        prop_assert_eq!(posix::join(&[dirname.as_str(), basename.as_str()]), resolved);
    }

    #[test]
    fn win32_normalize_is_idempotent(path in win32_path()) {
        let normalized = win32::normalize(&path);
        prop_assert_eq!(win32::normalize(&normalized), normalized.clone(), "{:?}", path);
    }

    #[test]
    fn win32_relative_leads_back_to_the_destination(
        from in win32_drive_path(),
        to in win32_drive_path(),
    ) {
        let cwd = "c:\\work";
        let relative = win32::relative(cwd, &from, &to);
        prop_assert_eq!(
            win32::resolve(cwd, &[from.as_str(), relative.as_str()]),
            win32::resolve(cwd, &[to.as_str()]),
            "{:?} from {:?} to {:?}",
            relative,
            from,
            to
        );
    }

    #[test]
    fn win32_dirname_and_basename_join_back_to_the_path(path in win32_drive_path()) {
        let resolved = win32::resolve("c:\\work", &[path.as_str()]);
        prop_assume!(win32::parse_root(&resolved) != resolved);
        let basename = win32::basename(&resolved);
        let dirname = win32::dirname(&resolved);
        prop_assert_eq!(win32::join(&[dirname.as_str(), basename.as_str()]), resolved);
    }
}
