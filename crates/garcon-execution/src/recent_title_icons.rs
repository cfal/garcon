use std::{cell::RefCell, num::NonZeroUsize, sync::LazyLock};

use indexmap::IndexSet;
use regress::Regex;

use crate::title_generator::RecentTitleIconSource;

pub(crate) const RECENT_TITLE_ICON_LIMIT: usize = 20;

pub fn extract_title_icons(title: &str) -> Vec<String> {
    static EMOJI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(include_str!("recent_title_icons/emoji-pattern.txt"))
            .expect("emoji-regex pattern")
    });
    let title: Vec<_> = title.encode_utf16().collect();
    EMOJI
        .find_from_ucs2(&title, 0)
        .map(|found| String::from_utf16_lossy(&title[found.range]))
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect()
}

pub struct RecentTitleIconStore {
    capacity: usize,
    icons: RefCell<IndexSet<String>>,
}

impl Default for RecentTitleIconStore {
    fn default() -> Self {
        Self {
            capacity: RECENT_TITLE_ICON_LIMIT,
            icons: RefCell::default(),
        }
    }
}

impl RecentTitleIconStore {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity: capacity.get(),
            icons: RefCell::default(),
        }
    }

    pub fn record_title(&self, title: &str) {
        let mut icons = self.icons.borrow_mut();
        for icon in extract_title_icons(title) {
            icons.shift_remove(&icon);
            icons.insert(icon);
        }
        let overflow = icons.len().saturating_sub(self.capacity);
        icons.drain(..overflow);
    }
}

impl RecentTitleIconSource for RecentTitleIconStore {
    fn recent_icons(&self) -> Vec<String> {
        self.icons.borrow().iter().rev().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_cases::{CaseError, replay, text};
    use serde_json::json;

    #[test]
    fn emoji_sequences_match_the_original() {
        replay(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/cases/recent-title-icons"
            ),
            |function, args| match function {
                "extractTitleIcons" => {
                    let title = text(function, args.first())?
                        .ok_or_else(|| CaseError::undeliverable("missing title"))?;
                    Ok(json!(extract_title_icons(title)))
                }
                _ => Err(CaseError::unhandled(function)),
            },
        );
    }

    #[test]
    fn title_icons_are_distinct_reordered_on_reuse_and_evicted_at_capacity() {
        let icons = RecentTitleIconStore::new(NonZeroUsize::new(3).unwrap());
        icons.record_title("One 1\u{fe0f}\u{20e3} two 2\u{fe0f}\u{20e3} three 3\u{fe0f}\u{20e3}");
        icons.record_title("Touch 1\u{fe0f}\u{20e3} and add 4\u{fe0f}\u{20e3}");
        let mut snapshot = icons.recent_icons();
        assert_eq!(
            snapshot,
            [
                "4\u{fe0f}\u{20e3}",
                "1\u{fe0f}\u{20e3}",
                "3\u{fe0f}\u{20e3}"
            ]
        );
        snapshot.clear();
        assert_eq!(icons.recent_icons().len(), 3);
        assert!(RecentTitleIconStore::default().recent_icons().is_empty());
    }
}
