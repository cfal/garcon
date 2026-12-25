use std::collections::HashSet;

use garcon_js::trim;

use crate::project_path_preferences::project_path_key;

pub const PROJECT_PIN_LIMIT: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledProjectPins {
    pub pinned_paths: Vec<String>,
    pub recent_paths: Vec<String>,
}

pub fn ordered_project_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| !trim(path).is_empty() && seen.insert(project_path_key(path)))
        .map(str::to_owned)
        .collect()
}

pub fn reconcile_project_pins(
    previous: &[String],
    requested: &[String],
    recents: &[String],
) -> ReconciledProjectPins {
    let before = ordered_project_paths(previous.iter().map(String::as_str));
    let desired = ordered_project_paths(requested.iter().map(String::as_str));
    let before_keys = path_keys(&before);
    let desired_keys = path_keys(&desired);
    let ordered: Vec<&str> = before
        .iter()
        .filter(|path| desired_keys.contains(&project_path_key(path)))
        .chain(
            desired
                .iter()
                .filter(|path| !before_keys.contains(&project_path_key(path))),
        )
        .map(String::as_str)
        .collect();
    let pinned = &ordered[ordered.len().saturating_sub(PROJECT_PIN_LIMIT)..];
    let pinned_keys: HashSet<_> = pinned.iter().map(|path| project_path_key(path)).collect();
    let unpinned = before
        .iter()
        .map(String::as_str)
        .chain(ordered.iter().copied())
        .filter(|path| !pinned_keys.contains(&project_path_key(path)));
    ReconciledProjectPins {
        pinned_paths: pinned.iter().map(|path| (*path).to_owned()).collect(),
        recent_paths: ordered_project_paths(unpinned.chain(recents.iter().map(String::as_str))),
    }
}

fn path_keys(paths: &[String]) -> HashSet<std::borrow::Cow<'_, str>> {
    paths.iter().map(|path| project_path_key(path)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(values: &[&str]) -> Vec<String> {
        values.iter().map(|path| (*path).to_owned()).collect()
    }

    fn reconcile(previous: &[&str], requested: &[&str], recents: &[&str]) -> ReconciledProjectPins {
        reconcile_project_pins(&paths(previous), &paths(requested), &paths(recents))
    }

    #[test]
    fn deduplicates_windows_slash_aliases_and_keeps_exact_posix_paths() {
        assert_eq!(
            ordered_project_paths([
                "D:\\projects\\one",
                "D:/projects/one",
                "/one\\two",
                "/one/two",
                " /one ",
                "",
                "\u{feff}",
            ]),
            ["D:\\projects\\one", "/one\\two", "/one/two", " /one "]
        );
    }

    #[test]
    fn a_new_pin_replaces_the_oldest_without_refreshing_the_survivors() {
        assert_eq!(
            reconcile(
                &["/z", "/b", "/c", "/d", "/a"],
                &["/a", "/b", "/c", "/d", "/z", "/new"],
                &["/recent"],
            ),
            ReconciledProjectPins {
                pinned_paths: paths(&["/b", "/c", "/d", "/a", "/new"]),
                recent_paths: paths(&["/z", "/recent"]),
            }
        );
    }

    #[test]
    fn legacy_overflow_moves_to_recents_once() {
        let saved: Vec<_> = (0..18).map(|index| format!("/project-{index}")).collect();
        let normalized = reconcile_project_pins(&[], &saved, &paths(&["/recent"]));
        assert_eq!(normalized.pinned_paths, saved[13..]);
        assert_eq!(
            normalized.recent_paths,
            [&saved[..13], &paths(&["/recent"])].concat()
        );
        assert_eq!(
            reconcile_project_pins(&[], &normalized.pinned_paths, &normalized.recent_paths),
            normalized
        );
    }

    #[test]
    fn unpinned_projects_stay_saved_and_aliases_keep_the_surviving_spelling() {
        assert_eq!(
            reconcile(&["D:\\one", "/two"], &["D:/one"], &["/recent", "/two"]),
            ReconciledProjectPins {
                pinned_paths: paths(&["D:\\one"]),
                recent_paths: paths(&["/two", "/recent"]),
            }
        );
    }
}
